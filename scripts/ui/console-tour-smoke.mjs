#!/usr/bin/env node
// Form Tour + System Console smoke: tour steps highlight fields in the
// form; console runs a whitelisted method and a sandboxed script eval
// (admin-gated server-side).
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
const PORT = Number(process.env.CONSOLE_TOUR_PORT || 8502)
const BASE = `http://127.0.0.1:${PORT}`
const WORK = '/tmp/opencode/console-tour-smoke'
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

  await api('POST', '/api/resource/Module%20Def', token, { module_name: 'Test', app_name: 'ctsmoke' })
  const dt = await api('POST', '/api/doctype', token, {
    name: 'TourItem',
    module: 'Test',
    fields: [
      { fieldname: 'title', fieldtype: 'Data', label: 'Title', reqd: 1, in_list_view: 1 },
      { fieldname: 'qty', fieldtype: 'Int', label: 'Quantity', in_list_view: 1 },
    ],
    permissions: [
      { role: 'System Manager', read: 1, write: 1, create: 1, delete: 1, report: 1 },
      { role: 'All', read: 1, create: 1, write: 1 },
    ],
  })
  if (![200, 201].includes(dt.status)) fail(`doctype: ${JSON.stringify(dt.body).slice(0, 300)}`)

  const tour = await api('POST', '/api/resource/Form%20Tour', token, {
    title: 'TourItem',
    reference_doctype: 'TourItem',
    save_on_complete: 0,
    include_name_field: 0,
    steps: [
      { title: 'Title step', description: 'Enter the title', fieldname: 'title' },
      { title: 'Qty step', description: 'Enter the quantity', fieldname: 'qty' },
    ],
  })
  if (![200, 201].includes(tour.status)) fail(`form tour create: ${tour.status} ${JSON.stringify(tour.body).slice(0, 300)}`)
  console.log('PASS Form Tour seeded')

  // Console eval gate (API level): outsider rejected, admin runs sandboxed JS.
  await api('POST', '/api/auth/register', null, { name: 'ct outsider', email: 'ct-outsider@example.com', password: '12341234' })
  const outsiderLogin = await api('POST', '/api/auth/login', null, { email: 'ct-outsider@example.com', password: '12341234' })
  const outsider = outsiderLogin.body.token
  const denied = await api('POST', '/api/method/doktype.console.eval', outsider, { code: 'function run(){ return 1; }' })
  if (denied.status !== 403) fail(`outsider eval not rejected: ${denied.status} ${JSON.stringify(denied.body).slice(0, 200)}`)
  console.log('PASS console eval rejects non-admins')

  const evaluated = await api('POST', '/api/method/doktype.console.eval', token, {
    code: 'function run() { return { answer: 42, adminExists: frappe.db.exists("User", "admin@example.com") }; }',
  })
  const msg = evaluated.body?.message
  if (evaluated.status !== 200 || msg?.answer !== 42 || msg?.adminExists !== true) {
    fail(`admin eval failed: ${evaluated.status} ${JSON.stringify(evaluated.body).slice(0, 300)}`)
  }
  console.log('PASS console eval runs sandboxed JS with frappe.db bridge')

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

  // Form tour on the new-doc form.
  await page.goto(`${BASE}/admin/doctypes/TourItem/new`, { waitUntil: 'domcontentloaded' })
  await page.getByRole('button', { name: 'Tour' }).waitFor({ state: 'visible', timeout: 30000 })
  console.log('PASS Tour button appears when a tour exists')
  await page.getByRole('button', { name: 'Tour' }).click()
  await page.getByText('Title step').waitFor({ state: 'visible', timeout: 15000 })
  const highlightedTitle = await page.evaluate(() =>
    document.querySelector('[data-fieldname="title"]')?.classList.contains('tour-highlight'),
  )
  if (!highlightedTitle) fail('title field not highlighted on step 1')
  console.log('PASS step 1 highlights the title field')

  await page.getByRole('button', { name: 'Next' }).click()
  await page.getByText('Qty step').waitFor({ state: 'visible', timeout: 10000 })
  const highlightedQty = await page.evaluate(() =>
    document.querySelector('[data-fieldname="qty"]')?.classList.contains('tour-highlight'),
  )
  if (!highlightedQty) fail('qty field not highlighted on step 2')
  console.log('PASS step 2 highlights the qty field')

  await page.getByRole('button', { name: 'Done' }).click()
  await page.waitForTimeout(600)
  const stillHighlighted = await page.evaluate(() =>
    document.querySelector('[data-fieldname="qty"]')?.classList.contains('tour-highlight'),
  )
  if (stillHighlighted) fail('highlight not cleared after Done')
  console.log('PASS Done clears the highlight')

  // System console: method runner, then script mode.
  await page.goto(`${BASE}/admin/console`, { waitUntil: 'domcontentloaded' })
  await page.getByRole('heading', { name: 'System Console' }).waitFor({ state: 'visible', timeout: 20000 })
  await page.getByText('WARNING: code executed here').waitFor({ state: 'visible', timeout: 20000 })
  await page.getByRole('button', { name: 'Run' }).click()
  await page.waitForFunction(
    () => document.querySelector('pre') && /^\d+$/.test(document.querySelector('pre').textContent.trim()),
    null,
    { timeout: 20000 },
  )
  console.log('PASS method runner executes frappe.client.get_count')

  await page.getByRole('button', { name: 'Script', exact: true }).click()
  await page.locator('textarea').first().fill('function run() { return { answer: 42 }; }')
  await page.getByRole('button', { name: 'Run' }).click()
  await page.waitForFunction(
    () => document.querySelector('pre')?.textContent.includes('"answer": 42'),
    null,
    { timeout: 20000 },
  )
  console.log('PASS script mode evaluates and prints the result')

  if (errors.length) fail(`console/page errors: ${errors.slice(0, 5).join(' | ')}`)
  console.log('console-tour-smoke: all checks passed')
} finally {
  if (browser) await browser.close().catch(() => {})
  server.kill('SIGTERM')
}
