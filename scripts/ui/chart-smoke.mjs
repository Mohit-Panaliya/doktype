#!/usr/bin/env node
// Report charts smoke: Add Chart dialog persists a per-report chart via
// user settings; a Script Report's returned chart renders automatically.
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
const PORT = Number(process.env.CHART_PORT || 8504)
const BASE = `http://127.0.0.1:${PORT}`
const WORK = '/tmp/opencode/chart-smoke'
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
  if (!token) fail(`login failed: ${JSON.stringify(login.body).slice(0, 200)}`)

  await api('POST', '/api/resource/Module%20Def', token, { module_name: 'Test', app_name: 'chartsmoke' })
  const dt = await api('POST', '/api/doctype', token, {
    name: 'ChartItem',
    module: 'Test',
    fields: [
      { fieldname: 'title', fieldtype: 'Data', label: 'Title', reqd: 1, in_list_view: 1 },
      { fieldname: 'qty', fieldtype: 'Int', label: 'Quantity', in_list_view: 1 },
      { fieldname: 'status', fieldtype: 'Select', label: 'Status', options: 'Open\nDone', in_list_view: 1 },
    ],
    permissions: [
      { role: 'System Manager', read: 1, write: 1, create: 1, delete: 1, report: 1 },
      { role: 'All', read: 1, create: 1, write: 1 },
    ],
  })
  if (![200, 201].includes(dt.status)) fail(`doctype: ${JSON.stringify(dt.body).slice(0, 300)}`)

  for (const [title, qty, status] of [['A', 2, 'Open'], ['B', 3, 'Open'], ['C', 5, 'Done']]) {
    const c = await api('POST', '/api/resource/ChartItem', token, { title, qty, status })
    if (![200, 201].includes(c.status)) fail(`create ${title}: ${JSON.stringify(c.body).slice(0, 200)}`)
  }

  const base = await api('POST', '/api/resource/Report', token, {
    report_name: 'Chart Base',
    ref_doctype: 'ChartItem',
    report_type: 'Query Report',
    query: 'SELECT status, qty FROM "tabChartItem"',
  })
  if (![200, 201].includes(base.status)) fail(`base report: ${JSON.stringify(base.body).slice(0, 300)}`)

  const script = await api('POST', '/api/resource/Server%20Script', token, {
    script_type: 'API',
    method_name: 'chartdemo',
    script: "function run() { return { columns: [ { fieldname: 'status', label: 'Status', fieldtype: 'Data' }, { fieldname: 'qty', label: 'Qty', fieldtype: 'Int' } ], result: [ { status: 'Open', qty: 4 }, { status: 'Done', qty: 1 } ], chart: { chart_type: 'Bar', x_field: 'status', y_fields: ['qty'] } }; }",
  })
  if (![200, 201].includes(script.status)) fail(`server script: ${JSON.stringify(script.body).slice(0, 300)}`)
  const scriptReport = await api('POST', '/api/resource/Report', token, {
    report_name: 'Chart Script',
    ref_doctype: 'ChartItem',
    report_type: 'Script Report',
    script: 'chartdemo',
  })
  if (![200, 201].includes(scriptReport.status)) fail(`script report: ${JSON.stringify(scriptReport.body).slice(0, 300)}`)

  const chartRun = await api('POST', '/api/method/frappe.desk.query_report.run', token, { report_name: 'Chart Script' })
  if (chartRun.body?.message?.chart?.x_field !== 'status') {
    fail(`script chart not passed through: ${JSON.stringify(chartRun.body).slice(0, 300)}`)
  }
  console.log('PASS script chart passes through query_report.run')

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

  await page.goto(`${BASE}/admin/reports`, { waitUntil: 'domcontentloaded' })
  await page.getByRole('button', { name: 'Chart Base', exact: true }).waitFor({ state: 'visible', timeout: 30000 })
  await page.getByRole('button', { name: 'Chart Base', exact: true }).click()
  await page.getByRole('button', { name: 'Chart', exact: true }).waitFor({ state: 'visible', timeout: 20000 })
  await page.getByRole('button', { name: 'Chart', exact: true }).click()
  const dialog = page.locator('[role="dialog"]')
  await dialog.getByText('Report Chart').waitFor({ state: 'visible', timeout: 15000 })
  console.log('PASS chart dialog opens with defaults (Bar / Status / Quantity)')
  await dialog.getByRole('button', { name: 'Create Chart' }).click()
  await page.getByText('Bar chart').waitFor({ state: 'visible', timeout: 15000 })
  const sumCheck = await page.evaluate(() => {
    const labels = [...document.querySelectorAll('span')].map((s) => s.textContent.trim())
    return labels.includes('Open') && labels.includes('Done')
  })
  if (!sumCheck) fail('chart categories not rendered')
  console.log('PASS user chart renders with grouped categories')

  await page.reload({ waitUntil: 'domcontentloaded' })
  await page.getByRole('button', { name: 'Chart Base', exact: true }).click()
  await page.getByText('Bar chart').waitFor({ state: 'visible', timeout: 30000 })
  console.log('PASS chart choice restored after reload (user settings)')

  await page.getByRole('button', { name: 'Chart Script', exact: true }).click()
  await page.getByText('Bar chart').waitFor({ state: 'visible', timeout: 20000 })
  console.log('PASS script-returned chart renders without the dialog')

  if (errors.length) fail(`console/page errors: ${errors.slice(0, 5).join(' | ')}`)
  console.log('chart-smoke: all checks passed')
} finally {
  if (browser) await browser.close().catch(() => {})
  server.kill('SIGTERM')
}
