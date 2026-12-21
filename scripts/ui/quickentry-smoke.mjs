#!/usr/bin/env node
// List Add quick-entry regression check after the shared-component refactor.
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
const PORT = Number(process.env.QE2_PORT || 8501)
const BASE = `http://127.0.0.1:${PORT}`
const WORK = '/tmp/opencode/quickentry2-smoke'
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
  if (!token) fail('login failed')
  await api('POST', '/api/resource/Module%20Def', token, { module_name: 'Test', app_name: 'qe2' })
  const dt = await api('POST', '/api/doctype', token, {
    name: 'QItem',
    module: 'Test',
    autoname: 'prompt',
    quick_entry: 1,
    fields: [
      { fieldname: 'title', fieldtype: 'Data', label: 'Title', reqd: 1, in_list_view: 1 },
      { fieldname: 'qty', fieldtype: 'Int', label: 'Quantity', allow_in_quick_entry: 1 },
      { fieldname: 'note', fieldtype: 'Data', label: 'Note' },
    ],
    permissions: [
      { role: 'System Manager', read: 1, write: 1, create: 1, delete: 1, report: 1 },
      { role: 'All', read: 1, create: 1, write: 1 },
    ],
  })
  if (![200, 201].includes(dt.status)) fail(`doctype: ${JSON.stringify(dt.body).slice(0, 250)}`)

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

  await page.goto(`${BASE}/admin/doctypes/QItem/list`, { waitUntil: 'domcontentloaded' })
  await page.getByRole('button', { name: /Add QItem/ }).first().waitFor({ state: 'visible', timeout: 30000 })
  await page.getByRole('button', { name: /Add QItem/ }).first().click()
  const dialog = page.locator('[role="dialog"]')
  await dialog.getByText('New QItem').waitFor({ state: 'visible', timeout: 15000 })
  console.log('PASS list Add opens shared quick-entry dialog')
  const inputs = dialog.locator('input')
  if ((await inputs.count()) !== 3) fail(`expected 3 inputs, got ${await inputs.count()}`)
  await inputs.nth(0).fill('Quick One')
  await inputs.nth(1).fill('Quick One Title')
  await inputs.nth(2).fill('3')
  await dialog.getByRole('button', { name: 'Save', exact: true }).click()
  await page.getByText('Quick One Title').waitFor({ state: 'visible', timeout: 20000 })
  console.log('PASS shared dialog saves and reloads the list')

  if (errors.length) fail(`console/page errors: ${errors.slice(0, 5).join(' | ')}`)
  console.log('quickentry2-smoke: all checks passed')
} finally {
  if (browser) await browser.close().catch(() => {})
  server.kill('SIGTERM')
}
