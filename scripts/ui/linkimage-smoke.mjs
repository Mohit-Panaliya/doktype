#!/usr/bin/env node
// Link widget images smoke: search_link returns the target's image_field;
// the Link dropdown renders the thumbnail (authed blob) next to the label.
import { spawn } from 'node:child_process'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { fileURLToPath, pathToFileURL } from 'node:url'

const HOME = os.homedir()
// Resolve the repo from this file, not $HOME: CI checks out under
// /home/runner/work/... and any machine may clone anywhere.
const REPO =
  process.env.DOKTYPE_REPO ||
  path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..')
const BIN = process.env.DOKTYPE_BIN || path.join(REPO, 'target/debug/doktype-cli')
const PORT = Number(process.env.LINKIMAGE_PORT || 8505)
const BASE = `http://127.0.0.1:${PORT}`
const WORK = '/tmp/opencode/linkimage-smoke'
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

const server = spawn(BIN, ['start'], {
  cwd: REPO,
  env: { ...process.env, DOKTYPE_DB: `${WORK}/doktype.db`, DATABASE_URL: `sqlite://${WORK}/app.db?mode=rwc`, PORT: String(PORT), BINDING: '127.0.0.1', LOG_LEVEL: 'info' },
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

const perms = [
  { role: 'System Manager', read: 1, write: 1, create: 1, delete: 1, report: 1 },
  { role: 'All', read: 1, create: 1, write: 1 },
]

let browser
try {
  for (let i = 0; i < 300; i++) {
    try { const r = await fetch(`${BASE}/api/health`); if (r.ok) break } catch {}
    if (server.exitCode !== null) fail(`server exited\n${serverLog.slice(-1500)}`)
    await new Promise((r) => setTimeout(r, 500))
  }
  { const r = await fetch(`${BASE}/api/health`).catch(() => null); if (!r?.ok) fail(`server health timeout\n${serverLog.slice(-1500)}`) }

  const login = await api('POST', '/api/auth/login', null, { email: 'admin@example.com', password: 'admin' })
  const token = login.body.token
  if (!token) fail(`login failed: ${JSON.stringify(login.body).slice(0, 200)}`)

  await api('POST', '/api/resource/Module%20Def', token, { module_name: 'Test', app_name: 'lismsoke' })
  const authorDt = await api('POST', '/api/doctype', token, {
    name: 'LC Author',
    module: 'Test',
    autoname: 'prompt',
    title_field: 'display_name',
    image_field: 'photo',
    fields: [
      { fieldname: 'display_name', fieldtype: 'Data', label: 'Display Name', reqd: 1, in_list_view: 1 },
      { fieldname: 'photo', fieldtype: 'Attach Image', label: 'Photo' },
    ],
    permissions: perms,
  })
  if (![200, 201].includes(authorDt.status)) fail(`LC Author: ${JSON.stringify(authorDt.body).slice(0, 300)}`)

  const author = await api('POST', '/api/resource/LC%20Author', token, {
    name: 'Jane Writer',
    display_name: 'Jane W.',
  })
  if (![200, 201].includes(author.status)) fail(`author create: ${JSON.stringify(author.body).slice(0, 300)}`)

  const png = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8Xw8AAwMCAO+ip1sAAAAASUVORK5CYII=', 'base64')
  const form = new FormData()
  form.append('file', new Blob([png], { type: 'image/png' }), 'jane.png')
  form.append('doctype', 'LC Author')
  form.append('docname', 'Jane Writer')
  const upRes = await fetch(`${BASE}/api/method/upload_file`, { method: 'POST', headers: { Authorization: `Bearer ${token}` }, body: form })
  const up = await upRes.json()
  const fileUrl = up?.message?.file_url
  if (!fileUrl) fail(`upload failed: ${JSON.stringify(up).slice(0, 300)}`)
  const upd = await api('PUT', '/api/resource/LC%20Author/Jane%20Writer', token, { photo: fileUrl })
  if (![200, 201].includes(upd.status)) fail(`photo update: ${JSON.stringify(upd.body).slice(0, 200)}`)

  const bookDt = await api('POST', '/api/doctype', token, {
    name: 'LC Book',
    module: 'Test',
    fields: [
      { fieldname: 'title', fieldtype: 'Data', label: 'Title', reqd: 1, in_list_view: 1 },
      { fieldname: 'author', fieldtype: 'Link', label: 'Author', options: 'LC Author' },
    ],
    permissions: perms,
  })
  if (![200, 201].includes(bookDt.status)) fail(`LC Book: ${JSON.stringify(bookDt.body).slice(0, 300)}`)

  const search = await api('POST', '/api/method/frappe.desk.search.search_link', token, { doctype: 'LC Author', txt: 'Jane' })
  const first = search.body?.message?.[0]
  if (!first?.image) fail(`search_link image missing: ${JSON.stringify(search.body).slice(0, 300)}`)
  console.log('PASS search_link returns image:', first.image)

  browser = await chromium.launch({ executablePath: findChrome(), headless: true, args: ['--no-sandbox'] })
  const page = await browser.newPage()
  const errors = []
  page.on('pageerror', (e) => errors.push(String(e)))
  page.on('console', (m) => { if (m.type() === 'error') errors.push(m.text()) })

  await page.goto(`${BASE}/admin`, { waitUntil: 'domcontentloaded' })
  await page.getByPlaceholder('you@example.com').fill('admin@example.com')
  await page.locator('input[type="password"]').fill('admin')
  await page.locator('button[type="submit"]').click()
  await page.waitForURL(/doctypes/, { timeout: 15000 })
  await page.getByText('ToDo', { exact: true }).first().waitFor({ state: 'visible', timeout: 20000 })
  await page.waitForTimeout(500)

  await page.goto(`${BASE}/admin/doctypes/LC%20Book/new`, { waitUntil: 'domcontentloaded' })
  await page.getByText('Author', { exact: true }).waitFor({ state: 'visible', timeout: 30000 })
  await page.evaluate(() => {
    const label = [...document.querySelectorAll('label')].find((l) =>
      l.textContent.trim().startsWith('Author'),
    )
    const input = label?.parentElement?.querySelector('input')
    if (!input) throw new Error('author input not found')
    input.focus()
    const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set
    setter.call(input, 'Jane')
    input.dispatchEvent(new Event('input', { bubbles: true }))
  })
  await page.waitForFunction(
    () => {
      const img = document.querySelector('button img')
      return !!img && img.complete && img.naturalWidth > 0
    },
    null,
    { timeout: 20000 },
  )
  console.log('PASS dropdown renders the author thumbnail (blob decoded)')

  await page.locator('button', { hasText: 'Jane W.' }).first().click()
  await page.waitForFunction(
    () => [...document.querySelectorAll('input')].some((i) => i.value === 'Jane Writer'),
    null,
    { timeout: 10000 },
  )
  console.log('PASS picking the result sets the link value')

  if (errors.length) fail(`console/page errors: ${errors.slice(0, 5).join(' | ')}`)
  console.log('linkimage-smoke: all checks passed')
} finally {
  if (browser) await browser.close().catch(() => {})
  server.kill('SIGTERM')
}
