#!/usr/bin/env node
// Web Form subroutes smoke: /new creates, /list shows the submission,
// view bounces to edit (allow_edit), edit persists. Guest flow.
import { spawn } from 'node:child_process'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { pathToFileURL } from 'node:url'

const HOME = os.homedir()
const REPO = process.env.DOKTYPE_REPO || path.resolve(path.dirname(new URL(import.meta.url).pathname), '../..')
const BIN = process.env.DOKTYPE_BIN || path.join(REPO, 'target/debug/doktype-cli')
const PORT = Number(process.env.WEBFORM_PORT || 8515)
const BASE = `http://127.0.0.1:${PORT}`
const WORK = '/tmp/opencode/webform-smoke'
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

  const dt = await api('POST', '/api/doctype', token, {
    name: 'WfSmoke', module: 'Custom',
    fields: [
      { fieldname: 'title', fieldtype: 'Data', label: 'Title', reqd: 1 },
      { fieldname: 'notes', fieldtype: 'Data', label: 'Notes' },
    ],
    permissions: [
      { role: 'System Manager', read: 1, write: 1, create: 1, delete: 1, report: 1 },
    ],
  })
  if (dt.status >= 400) fail(`doctype create: ${JSON.stringify(dt.body).slice(0, 300)}`)

  const wf = await api('POST', '/api/resource/Web%20Form', token, {
    title: 'Smoke Form', route: 'smokeform', doc_type: 'WfSmoke',
    published: 1, login_required: 0, allow_edit: 1, allow_multiple: 1,
    success_message: 'Thanks!',
    web_form_fields: [
      { fieldname: 'title', label: 'Title', fieldtype: 'Data', reqd: 1 },
      { fieldname: 'notes', label: 'Notes', fieldtype: 'Data' },
    ],
  })
  if (wf.status >= 400) fail(`web form create: ${JSON.stringify(wf.body).slice(0, 300)}`)
  console.log('PASS web form seeded via API')

  browser = await chromium.launch({ executablePath: findChrome(), headless: true, args: ['--no-sandbox'] })
  const page = await browser.newPage({ viewport: { width: 1100, height: 800 } })
  // Field helpers: labels are siblings of the inputs (no for= wiring),
  // so locate the input inside the label's field container.
  async function fillField(label, value) {
    await page.evaluate(([lbl, val]) => {
      const labels = [...document.querySelectorAll('label')]
      const el = labels.find((l) => l.textContent.replace('*', '').trim() === lbl)
      const input = el?.parentElement?.querySelector('input, textarea, select')
      if (!input) throw new Error(`field not found: ${lbl}`)
      input.focus()
      const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value')?.set
      setter?.call(input, val)
      input.dispatchEvent(new Event('input', { bubbles: true }))
      input.dispatchEvent(new Event('change', { bubbles: true }))
    }, [label, value])
  }
  async function readField(label) {
    return page.evaluate((lbl) => {
      const labels = [...document.querySelectorAll('label')]
      const el = labels.find((l) => l.textContent.replace('*', '').trim() === lbl)
      const input = el?.parentElement?.querySelector('input, textarea, select')
      return input ? input.value : null
    }, label)
  }
  const errors = []
  page.on('pageerror', (e) => errors.push(String(e)))
  page.on('console', (m) => { if (m.type() === 'error') errors.push(m.text()) })

  // /new: guest creates a document.
  await page.goto(`${BASE}/webform/smokeform/new`, { waitUntil: 'domcontentloaded' })
  await page.getByText('Smoke Form').waitFor({ state: 'visible', timeout: 20000 })
  await fillField('Title', 'Smoke doc')
  await fillField('Notes', 'hello')
  await page.getByRole('button', { name: 'Submit' }).click()
  await page.getByText('Thanks!').waitFor({ state: 'visible', timeout: 20000 })
  console.log('PASS /new creates via the web form')

  // /list: the guest submission is listed.
  await page.getByRole('button', { name: 'Back to list' }).click()
  await page.waitForURL(/\/webform\/smokeform\/list/, { timeout: 15000 })
  await page.getByText('Smoke doc').waitFor({ state: 'visible', timeout: 20000 })
  console.log('PASS /list shows the submission')

  // Clicking the row lands in edit mode (allow_edit bounces view->edit)
  // with values prefilled; saving persists.
  await page.getByText('Smoke doc').click()
  await page.waitForURL(/\/edit$/, { timeout: 15000 })
  await page.waitForFunction(() => {
    const labels = [...document.querySelectorAll('label')]
    const el = labels.find((l) => l.textContent.replace('*', '').trim() === 'Notes')
    const input = el?.parentElement?.querySelector('input, textarea, select')
    return input && input.value === 'hello'
  }, null, { timeout: 20000 })
  await fillField('Notes', 'edited notes')
  await page.getByRole('button', { name: 'Save' }).click()
  await page.getByText('Thanks!').waitFor({ state: 'visible', timeout: 20000 })
  console.log('PASS /<doc>/edit saves through the web form')

  await page.getByRole('button', { name: 'Back to list' }).click()
  await page.getByText('Smoke doc').click()
  await page.waitForURL(/\/edit$/, { timeout: 15000 })
  await page.waitForFunction(() => {
    const labels = [...document.querySelectorAll('label')]
    const el = labels.find((l) => l.textContent.replace('*', '').trim() === 'Notes')
    const input = el?.parentElement?.querySelector('input, textarea, select')
    return input && input.value === 'edited notes'
  }, null, { timeout: 20000 })
  console.log('PASS edited value persists on revisit')

  if (errors.length) fail(`console/page errors: ${errors.slice(0, 5).join(' | ')}`)
  console.log('webform-smoke: all checks passed')
} finally {
  if (browser) await browser.close().catch(() => {})
  server.kill('SIGTERM')
}
