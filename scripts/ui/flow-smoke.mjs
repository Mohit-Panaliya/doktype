#!/usr/bin/env node
// Flow Desk UI smoke: agent picker -> new chat (Confirm mode) ->
// send -> approval banner parks the tool call -> Approve executes it
// and the model's final reply lands in the transcript. The LLM is a
// local fake OpenAI-compatible endpoint (same flavour as flow.sh).
import { spawn } from 'node:child_process'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { fileURLToPath, pathToFileURL } from 'node:url'

const HOME = os.homedir()
const REPO =
  process.env.DOKTYPE_REPO ||
  path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..')
const BIN = process.env.DOKTYPE_BIN || path.join(REPO, 'target/debug/doktype-cli')
const PORT = Number(process.env.FLOW_UI_PORT || 8515)
const FAKE_PORT = 8797
const BASE = `http://127.0.0.1:${PORT}`
const WORK = '/tmp/opencode/flow-ui-smoke'
fs.rmSync(WORK, { recursive: true, force: true })
fs.mkdirSync(WORK, { recursive: true })

let chromium
try {
  ;({ chromium } = await import('playwright-core'))
} catch {
  ;({ chromium } = await import(pathToFileURL('/tmp/opencode/uitest/node_modules/playwright-core/index.mjs').href))
}

function findChrome() {
  const cache = path.join(HOME, '.cache/ms-playwright')
  const dirs = fs.readdirSync(cache).filter((d) => d.includes('chromium')).sort((a, b) => b.localeCompare(a))
  for (const dir of dirs) {
    for (const rel of ['chrome-headless-shell-linux64/chrome-headless-shell', 'chrome-linux64/chrome', 'chrome-linux/headless_shell', 'chrome-linux/chrome']) {
      const p = path.join(cache, dir, rel)
      if (fs.existsSync(p)) return p
    }
  }
  throw new Error('no chromium found')
}

// Fake OpenAI-compatible model: first call asks for create_document,
// then answers with the tool result echoed back.
fs.writeFileSync(`${WORK}/fake_model.py`, `
import http.server, json
class H(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        n = int(self.headers.get("Content-Length", 0))
        body = json.loads(self.rfile.read(n) or b"{}")
        msgs = body.get("messages") or []
        has_tool_result = any(m.get("role") == "tool" for m in msgs)
        if not has_tool_result:
            msg = {"role": "assistant", "content": None, "tool_calls": [{
                "id": "call_ui", "type": "function",
                "function": {"name": "create_document",
                             "arguments": json.dumps({"doctype": "ToDo", "data": {"description": "flow made this"}})},
            }]}
        else:
            last = ""
            for m in msgs:
                if m.get("role") == "tool":
                    last = m.get("content") or ""
            msg = {"role": "assistant", "content": "Created from tool result: " + last[:60]}
        payload = json.dumps({"choices": [{"message": msg}]}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers(); self.wfile.write(payload)
    def log_message(self, *a):
        pass
http.server.HTTPServer(("127.0.0.1", ${FAKE_PORT}), H).serve_forever()
`)
const fake = spawn('python3', [`${WORK}/fake_model.py`], { stdio: 'ignore' })

const server = spawn(BIN, ['start'], {
  cwd: REPO,
  env: { ...process.env, DOKTYPE_DB: `${WORK}/doktype.db`, DATABASE_URL: `sqlite://${WORK}/app.db?mode=rwc`, PORT: String(PORT), BINDING: '127.0.0.1', LOG_LEVEL: 'warn' },
  stdio: ['ignore', 'pipe', 'pipe'],
})
let serverLog = ''
server.stdout.on('data', (d) => (serverLog += d))
server.stderr.on('data', (d) => (serverLog += d))
const fail = (msg) => { throw new Error(msg) }

async function api(method, pathName, token, body) {
  const res = await fetch(`${BASE}${pathName}`, {
    method,
    headers: { 'Content-Type': 'application/json', ...(token ? { Authorization: `Bearer ${token}` } : {}) },
    body: body ? JSON.stringify(body) : undefined,
  })
  const text = await res.text()
  let json = {}
  try { json = JSON.parse(text) } catch {}
  return { status: res.status, body: json }
}

async function todoCount(token) {
  const r = await api(
    'GET',
    `/api/resource/ToDo?limit_page_length=50&fields=${encodeURIComponent(JSON.stringify(['description']))}`,
    token,
  )
  return (r.body.data || []).filter((d) => d.description === 'flow made this').length
}

let browser
try {
  for (let i = 0; i < 300; i++) {
    try { const r = await fetch(`${BASE}/api/health`); if (r.ok) break } catch {}
    if (server.exitCode !== null) fail(`server exited\n${serverLog.slice(-1500)}`)
    await new Promise((r) => setTimeout(r, 500))
  }
  { const r = await fetch(`${BASE}/api/health`).catch(() => null); if (!r?.ok) fail(`server health timeout\n${serverLog.slice(-1500)}`) }

  let token = null
  for (let i = 0; i < 120; i++) {
    const r = await fetch(`${BASE}/api/auth/login`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ email: 'admin@example.com', password: 'admin' }),
    }).catch(() => null)
    if (r?.ok) {
      token = (await r.json().catch(() => null))?.token ?? null
      break
    }
    await new Promise((res) => setTimeout(res, 500))
  }
  if (!token) fail('API login poll timed out')

  const provider = await api('POST', '/api/resource/Flow%20Provider', token, {
    provider: 'FakeLocal', enabled: 1, base_url: `http://127.0.0.1:${FAKE_PORT}/v1`, api_key: 'fake-key',
  })
  if (![200, 201].includes(provider.status)) fail(`provider: ${JSON.stringify(provider.body).slice(0, 250)}`)
  const model = await api('POST', '/api/resource/Flow%20Model', token, {
    title: 'Fake Chat', enabled: 1, provider: 'FakeLocal', model_id: 'fake-chat-1', context_window: 8192,
  })
  if (![200, 201].includes(model.status)) fail(`model: ${JSON.stringify(model.body).slice(0, 250)}`)
  const tool = await api('POST', '/api/resource/Flow%20Tool', token, {
    title: 'Create Document', slug: 'create_document', type: 'MCP Tool', enabled: 1,
  })
  if (![200, 201].includes(tool.status)) fail(`tool: ${JSON.stringify(tool.body).slice(0, 250)}`)
  const toolName = tool.body.data?.name
  const agent = await api('POST', '/api/resource/Flow%20Agent', token, {
    title: 'Test Assistant', enabled: 1, model: 'Fake Chat', max_iterations: 5,
    instructions: 'You are a test assistant. Create todos when asked.',
    tools: [{ tool: toolName }],
  })
  if (![200, 201].includes(agent.status)) fail(`agent: ${JSON.stringify(agent.body).slice(0, 250)}`)
  console.log('PASS Flow provider/model/tool/agent seeded via API')

  browser = await chromium.launch({ executablePath: findChrome(), headless: true, args: ['--no-sandbox'] })
  const page = await browser.newPage()
  const errors = []
  page.on('pageerror', (e) => errors.push(String(e)))
  page.on('console', (m) => { if (m.type() === 'error') errors.push(m.text()) })

  await page.goto(`${BASE}/admin`, { waitUntil: 'domcontentloaded' })
  await page.getByPlaceholder('you@example.com').fill('admin@example.com')
  await page.locator('input[type="password"]').fill('admin')
  await page.locator('button[type="submit"]').click()
  await page.waitForURL((u) => u.pathname.endsWith('/doctypes'), { timeout: 15000 })
  console.log('PASS UI login')

  const baseline = await todoCount(token)

  await page.goto(`${BASE}/admin/flow`, { waitUntil: 'domcontentloaded' })
  await page.getByText('Test Assistant').waitFor({ state: 'visible', timeout: 20000 })
  console.log('PASS Flow page lists the agent')

  // Require approval, then start a new chat.
  await page.evaluate(() => {
    const label = [...document.querySelectorAll('label')].find((l) =>
      l.textContent.includes('Require approval'),
    )
    const control = label?.querySelector('button,input,label,span[role="checkbox"]')
    ;(control || label)?.click()
  })
  await page.getByRole('button', { name: 'New chat' }).click()
  await page.getByPlaceholder(/Message the agent/).waitFor({ state: 'visible', timeout: 15000 })
  console.log('PASS new Confirm-mode chat started')

  await page.getByPlaceholder(/Message the agent/).fill('Please create a todo')
  await page.getByRole('button', { name: 'Send' }).click()
  await page.getByText(/Approval required before this tool call runs/).waitFor({ state: 'visible', timeout: 30000 })
  console.log('PASS tool call parked with approval banner')

  if ((await todoCount(token)) !== baseline) fail('tool executed before approval!')
  console.log('PASS nothing executed before approval')

  await page.getByRole('button', { name: 'Approve & run' }).click()
  await page.waitForFunction(
    () => document.body.innerText.includes('Created from tool result'),
    null,
    { timeout: 30000 },
  )
  console.log('PASS approval resumes and the reply lands in the transcript')
  if ((await todoCount(token)) !== baseline + 1) fail('approved tool call did not create the ToDo')
  console.log('PASS approved tool call created the ToDo')

  // Mobile viewport: composer stays usable.
  await page.setViewportSize({ width: 390, height: 844 })
  const composer = page.getByPlaceholder(/Message the agent/)
  await composer.scrollIntoViewIfNeeded()
  await composer.waitFor({ state: 'visible', timeout: 10000 })
  const box = await composer.boundingBox()
  if (!box || box.x < 0 || box.x >= 390) fail(`composer off-screen on mobile: ${JSON.stringify(box)}`)
  console.log('PASS composer usable at mobile width')

  if (errors.length) fail(`console/page errors: ${errors.slice(0, 5).join(' | ')}`)
  console.log('flow-smoke: all checks passed')
} finally {
  if (browser) await browser.close().catch(() => {})
  server.kill('SIGTERM')
  fake.kill('SIGTERM')
}
