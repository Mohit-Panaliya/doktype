#!/usr/bin/env node
// Kanban board-config persistence smoke: choose a non-default group-by in
// the kanban view, reload, and assert the choice was restored from the
// server-side user settings (frappe.model.utils.user_settings).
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
const PORT = Number(process.env.KANBAN_PORT || 8499)
const BASE = `http://127.0.0.1:${PORT}`
const WORK = '/tmp/opencode/kanban-smoke'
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

  await api('POST', '/api/resource/Module%20Def', token, { module_name: 'Test', app_name: 'kbansmoke' })
  const dt = await api('POST', '/api/doctype', token, {
    name: 'KBoard',
    module: 'Test',
    fields: [
      { fieldname: 'title', fieldtype: 'Data', label: 'Title', reqd: 1, in_list_view: 1 },
      { fieldname: 'status', fieldtype: 'Select', label: 'Status', options: 'Open\nDoing\nDone', in_list_view: 1 },
      { fieldname: 'stage', fieldtype: 'Select', label: 'Stage', options: 'New\nReview\nApproved', in_list_view: 1 },
    ],
    permissions: [
      { role: 'System Manager', read: 1, write: 1, create: 1, delete: 1, report: 1 },
      { role: 'All', read: 1, create: 1, write: 1 },
    ],
  })
  if (![200, 201].includes(dt.status)) fail(`doctype create: ${dt.status} ${JSON.stringify(dt.body).slice(0, 300)}`)

  for (const [title, stage] of [['Alpha card', 'Review'], ['Beta card', 'Approved']]) {
    const c = await api('POST', '/api/resource/KBoard', token, { title, status: 'Open', stage })
    if (![200, 201].includes(c.status)) fail(`create ${title}: ${JSON.stringify(c.body).slice(0, 200)}`)
  }

  // Drives user_settings.get before any save: Frappe shape is a JSON string.
  const before = await api('POST', '/api/method/frappe.model.utils.user_settings.get', token, { doctype: 'KBoard' })
  if (before.status !== 200 || before.body.message !== '{}') {
    fail(`user_settings.get default: ${before.status} ${JSON.stringify(before.body).slice(0, 200)}`)
  }
  console.log('PASS user_settings.get defaults to {}')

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

  await page.goto(`${BASE}/admin/doctypes/KBoard/list?view=kanban`, { waitUntil: 'domcontentloaded' })
  // Default grouping prefers the status-like Select field.
  await page.getByText('Doing', { exact: true }).waitFor({ state: 'visible', timeout: 30000 })
  console.log('PASS default kanban group-by is Status')

  // Switch the group-by to Stage via the Reka select.
  const trigger = page.locator('button').filter({ hasText: 'Status' }).first()
  await trigger.click()
  await page.getByRole('option', { name: 'Stage' }).click()
  await page.getByText('Approved', { exact: true }).waitFor({ state: 'visible', timeout: 15000 })
  console.log('PASS switching group-by to Stage re-groups the board')
  await page.waitForTimeout(800)

  const saved = await api('POST', '/api/method/frappe.model.utils.user_settings.get', token, { doctype: 'KBoard' })
  const savedSettings = JSON.parse(saved.body.message || '{}')
  if (savedSettings.kanban_group_by !== 'stage') {
    fail(`settings not persisted server-side: ${JSON.stringify(saved.body).slice(0, 200)}`)
  }
  console.log('PASS group-by persisted via user_settings.save')

  // Reload: the board must come back grouped by Stage without touching the select.
  await page.reload({ waitUntil: 'domcontentloaded' })
  await page.getByText('Approved', { exact: true }).waitFor({ state: 'visible', timeout: 30000 })
  console.log('PASS board config restored after reload')

  if (errors.length) fail(`console/page errors: ${errors.slice(0, 5).join(' | ')}`)
  console.log('kanban-smoke: all checks passed')
} finally {
  if (browser) await browser.close().catch(() => {})
  server.kill('SIGTERM')
}
