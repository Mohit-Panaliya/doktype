#!/usr/bin/env node
// Database tools browser smoke (TrailBase borrowings): System Console
// SQL tab runs a read-only query and renders a results table, the
// link-integrity button reports orphans, the ERD tab draws the schema
// neighborhood graph, and Ctrl+S saves a document form.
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
const PORT = Number(process.env.DBCONSOLE_UI_PORT || 8507)
const BASE = `http://127.0.0.1:${PORT}`
const WORK = '/tmp/opencode/dbconsole-smoke'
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
  env: { ...process.env, DOKTYPE_DB: `${WORK}/doktype.db`, DATABASE_URL: `sqlite://${WORK}/app.db?mode=rwc`, PORT: String(PORT), BINDING: '127.0.0.1', LOG_LEVEL: 'warn' },
  stdio: ['ignore', 'pipe', 'pipe'],
})
let serverLog = ''
server.stdout.on('data', (d) => (serverLog += d))
server.stderr.on('data', (d) => (serverLog += d))
const fail = (msg) => { throw new Error(msg) }

let browser
try {
  for (let i = 0; i < 300; i++) {
    try { const r = await fetch(`${BASE}/api/health`); if (r.ok) break } catch {}
    if (server.exitCode !== null) fail(`server exited\n${serverLog.slice(-1500)}`)
    await new Promise((r) => setTimeout(r, 500))
  }
  { const r = await fetch(`${BASE}/api/health`).catch(() => null); if (!r?.ok) fail(`server health timeout\n${serverLog.slice(-1500)}`) }
  // Health can precede the boot-seeded admin; poll the login API.
  let apiToken = null
  for (let i = 0; i < 120; i++) {
    const r = await fetch(`${BASE}/api/auth/login`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ email: 'admin@example.com', password: 'admin' }),
    }).catch(() => null)
    if (r?.ok) {
      apiToken = (await r.json().catch(() => null))?.token ?? null
      break
    }
    await new Promise((res) => setTimeout(res, 500))
  }
  if (!apiToken) fail('API login poll timed out')
  // Seed one ToDo so the SQL tab has rows (and therefore columns) to render.
  const todoRes = await fetch(`${BASE}/api/resource/ToDo`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json', Authorization: `Bearer ${apiToken}` },
    body: JSON.stringify({ description: 'seeded for sql tab', status: 'Open' }),
  })
  if (!todoRes.ok) fail(`ToDo seed failed: ${todoRes.status}`)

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

  // --- SQL tab ---
  await page.goto(`${BASE}/admin/console`, { waitUntil: 'domcontentloaded' })
  await page.getByRole('heading', { name: 'System Console' }).waitFor({ state: 'visible', timeout: 20000 })
  await page.getByRole('button', { name: 'SQL', exact: true }).click()
  await page.locator('textarea').first().fill('SELECT "name", "status" FROM "tabToDo" LIMIT 3')
  await page.getByRole('button', { name: 'Run' }).click()
  await page.waitForFunction(
    () => document.querySelector('pre')?.textContent.includes('row(s)'),
    null,
    { timeout: 20000 },
  )
  console.log('PASS SQL tab executes and reports row count')
  await page.getByRole('columnheader', { name: 'status' }).waitFor({ state: 'visible', timeout: 10000 })
  console.log('PASS SQL results render as a table')

  // --- Link integrity button ---
  await page.getByRole('button', { name: 'Check link integrity' }).click()
  await page.waitForFunction(
    () => document.querySelector('pre')?.textContent.includes('"orphans"'),
    null,
    { timeout: 20000 },
  )
  console.log('PASS link integrity audit runs from the console')

  // --- ERD tab ---
  await page.getByRole('button', { name: 'ERD', exact: true }).click()
  await page.locator('button', { hasText: 'tabToDo' }).first().waitFor({ state: 'visible', timeout: 20000 })
  console.log('PASS ERD graph renders DocType nodes')
  await page.getByText('Relationships', { exact: true }).waitFor({ state: 'visible', timeout: 10000 })
  console.log('PASS ERD shows selected DocType relationships')

  // --- Ctrl+S saves a document form ---
  await page.goto(`${BASE}/admin/doctypes/ToDo/new`, { waitUntil: 'domcontentloaded' })
  const desc = page.locator('[data-fieldname="description"] input, [data-fieldname="description"] textarea').first()
  await desc.waitFor({ state: 'visible', timeout: 30000 })
  await desc.fill('Ctrl+S smoke task')
  await page.keyboard.press('ControlOrMeta+s')
  await page.waitForURL(/\/doctypes\/ToDo\/(?!new$)[^/]+$/, { timeout: 20000 })
  console.log('PASS Ctrl+S saves the form and routes to the saved document')

  if (errors.length) fail(`console/page errors: ${errors.slice(0, 5).join(' | ')}`)
  console.log('dbconsole-smoke: all checks passed')
} finally {
  if (browser) await browser.close().catch(() => {})
  server.kill('SIGTERM')
}
