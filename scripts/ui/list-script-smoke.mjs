#!/usr/bin/env node
// List-view Client Scripts smoke (frappe.listview_settings): onload/refresh
// hooks run, add_fields feeds non-list fields to get_indicator, and the
// indicator replaces the docstatus pill in the list.
import { spawn } from 'node:child_process'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { pathToFileURL } from 'node:url'

const HOME = os.homedir()
const REPO = process.env.DOKTYPE_REPO || path.join(HOME, 'rweb')
const BIN = process.env.DOKTYPE_BIN || path.join(REPO, 'target/debug/doktype-cli')
const PORT = Number(process.env.LIST_SCRIPT_PORT || 8507)
const BASE = `http://127.0.0.1:${PORT}`
const WORK = '/tmp/opencode/list-script-smoke'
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

  const login = await api('POST', '/api/auth/login', null, { email: 'admin@example.com', password: 'admin' })
  const token = login.body.token
  if (!token) fail(`login failed: ${JSON.stringify(login.body).slice(0, 200)}`)

  await api('POST', '/api/resource/Module%20Def', token, { module_name: 'Test', app_name: 'lssmoke' })
  const dt = await api('POST', '/api/doctype', token, {
    name: 'LItem',
    module: 'Test',
    fields: [
      { fieldname: 'title', fieldtype: 'Data', label: 'Title', reqd: 1, in_list_view: 1 },
      { fieldname: 'status', fieldtype: 'Select', label: 'Status', options: 'Open\nClosed' },
      { fieldname: 'priority', fieldtype: 'Select', label: 'Priority', options: 'High\nLow' },
    ],
    permissions: [
      { role: 'System Manager', read: 1, write: 1, create: 1, delete: 1, report: 1 },
      { role: 'All', read: 1, create: 1, write: 1 },
    ],
  })
  if (![200, 201].includes(dt.status)) fail(`doctype: ${JSON.stringify(dt.body).slice(0, 300)}`)

  const item = await api('POST', '/api/resource/LItem', token, { title: 'Open item', status: 'Open', priority: 'High' })
  if (![200, 201].includes(item.status)) fail(`item: ${JSON.stringify(item.body).slice(0, 200)}`)

  const script = await api('POST', '/api/resource/Client%20Script', token, {
    dt: 'LItem',
    view: 'List',
    enabled: 1,
    script: [
      "frappe.listview_settings['LItem'] = {",
      "  add_fields: ['status'],",
      "  get_indicator(doc) { if (doc.status === 'Open') return ['Live', 'green', 'status,=,Open'] },",
      "  onload(lv) { window.__lvOnload = (window.__lvOnload || 0) + 1 },",
      "  refresh(lv) { window.__lvRefresh = (window.__lvRefresh || 0) + 1 },",
      "};",
    ].join('\n'),
  })
  if (![200, 201].includes(script.status)) fail(`client script: ${JSON.stringify(script.body).slice(0, 300)}`)
  console.log('PASS LItem + List Client Script seeded')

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

  await page.goto(`${BASE}/admin/doctypes/LItem/list`, { waitUntil: 'domcontentloaded' })
  await page.getByText('Live', { exact: true }).waitFor({ state: 'visible', timeout: 30000 })
  console.log('PASS get_indicator pill rendered (add_fields delivered status)')

  const hooks = await page.evaluate(() => ({ onload: window.__lvOnload, refresh: window.__lvRefresh }))
  if (hooks.onload !== 1) fail(`onload ran ${hooks.onload} times, expected 1`)
  if (!(hooks.refresh >= 1)) fail(`refresh did not run (${hooks.refresh})`)
  console.log('PASS onload ran once and refresh after each load', JSON.stringify(hooks))

  await page.reload({ waitUntil: 'domcontentloaded' })
  await page.getByText('Live', { exact: true }).waitFor({ state: 'visible', timeout: 30000 })
  console.log('PASS indicator restored after reload')

  if (errors.length) fail(`console/page errors: ${errors.slice(0, 5).join(' | ')}`)
  console.log('list-script-smoke: all checks passed')
} finally {
  if (browser) await browser.close().catch(() => {})
  server.kill('SIGTERM')
}
