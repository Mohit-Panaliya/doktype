#!/usr/bin/env node
// Custom Report builder dialog smoke: seed a base Query Report + ToDo,
// open Customize, hide the Status column, add a User.full_name lookup via
// owner, save, and assert the custom run shows the lookup column only.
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
const PORT = Number(process.env.CUSTOMIZER_PORT || 8503)
const BASE = `http://127.0.0.1:${PORT}`
const WORK = '/tmp/opencode/customizer-smoke'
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

  const todo = await api('POST', '/api/resource/ToDo', token, { description: 'customizer todo' })
  if (![200, 201].includes(todo.status)) fail(`todo: ${JSON.stringify(todo.body).slice(0, 200)}`)
  const report = await api('POST', '/api/resource/Report', token, {
    report_name: 'Cust Base',
    ref_doctype: 'ToDo',
    report_type: 'Query Report',
    query: 'SELECT name, status, owner FROM "tabToDo" WHERE docstatus = 0',
  })
  if (![200, 201].includes(report.status)) fail(`report: ${JSON.stringify(report.body).slice(0, 300)}`)
  console.log('PASS base report seeded')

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
  await page.getByRole('button', { name: 'Cust Base', exact: true }).waitFor({ state: 'visible', timeout: 30000 })
  await page.getByRole('button', { name: 'Cust Base', exact: true }).click()
  await page.getByRole('button', { name: 'Customize' }).waitFor({ state: 'visible', timeout: 20000 })
  await page.getByRole('button', { name: 'Customize' }).click()

  const dialog = page.locator('[role="dialog"]')
  await dialog.getByText('Customize Cust Base').waitFor({ state: 'visible', timeout: 20000 })
  console.log('PASS customizer dialog opens')

  // Hide the Status column.
  const statusBox = dialog.locator('label', { hasText: 'Status' }).locator('input[type="checkbox"]')
  await statusBox.uncheck()
  console.log('PASS Status column unchecked')

  // Add lookup: User.full_name via Owner.
  await dialog.locator('button').filter({ hasText: 'Target DocType' }).first().click()
  await page.getByRole('option', { name: 'User', exact: true }).click()
  await dialog.locator('button').filter({ hasText: 'Field' }).first().click()
  await page.getByRole('option', { name: 'Full Name', exact: true }).click()
  await dialog.locator('button').filter({ hasText: 'Via column' }).first().click()
  await page.getByRole('option', { name: 'Owner', exact: true }).click()
  await dialog.getByRole('button', { name: 'Add lookup' }).click()
  await dialog.getByText('User.full_name via owner').waitFor({ state: 'visible', timeout: 10000 })
  console.log('PASS lookup column added')

  await dialog.getByRole('button', { name: 'Save Customization' }).click()
  await page.waitForTimeout(1200)

  // The saved custom report is selected and run: Full Name header present,
  // Status header gone, Administrator stamped for the admin-owned ToDo.
  await page.locator('th', { hasText: 'Full Name' }).first().waitFor({ state: 'visible', timeout: 30000 })
  console.log('PASS custom run shows the lookup column')
  const headers = await page.locator('th').allInnerTexts()
  if (headers.some((h) => h.trim() === 'Status')) fail(`Status column should be hidden, headers: ${JSON.stringify(headers)}`)
  console.log('PASS hidden column stays hidden')
  await page.getByText('Administrator').first().waitFor({ state: 'visible', timeout: 15000 })
  console.log('PASS lookup value stamped (Administrator)')

  if (errors.length) fail(`console/page errors: ${errors.slice(0, 5).join(' | ')}`)
  console.log('customizer-smoke: all checks passed')
} finally {
  if (browser) await browser.close().catch(() => {})
  server.kill('SIGTERM')
}
