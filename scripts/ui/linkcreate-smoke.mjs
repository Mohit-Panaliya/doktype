#!/usr/bin/env node
// Link-field create-from-link smoke: from a new LC Book form, create a new
// LC Author via the Link control's + button (Quick Entry dialog), land the
// created name in the field, save; a non-quick-entry target (User) falls
// back to the full form in a new tab.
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
const PORT = Number(process.env.LINKCREATE_PORT || 8500)
const BASE = `http://127.0.0.1:${PORT}`
const WORK = '/tmp/opencode/linkcreate-smoke'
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

  await api('POST', '/api/resource/Module%20Def', token, { module_name: 'Test', app_name: 'lcsmoke' })
  const author = await api('POST', '/api/doctype', token, {
    name: 'LC Author',
    module: 'Test',
    autoname: 'prompt',
    quick_entry: 1,
    fields: [
      { fieldname: 'display_name', fieldtype: 'Data', label: 'Display Name', reqd: 1, in_list_view: 1 },
    ],
    permissions: perms,
  })
  if (![200, 201].includes(author.status)) fail(`LC Author create: ${JSON.stringify(author.body).slice(0, 300)}`)

  const book = await api('POST', '/api/doctype', token, {
    name: 'LC Book',
    module: 'Test',
    fields: [
      { fieldname: 'title', fieldtype: 'Data', label: 'Title', reqd: 1, in_list_view: 1 },
      { fieldname: 'author', fieldtype: 'Link', label: 'Author', options: 'LC Author' },
      { fieldname: 'reviewer', fieldtype: 'Link', label: 'Reviewer', options: 'User' },
    ],
    permissions: perms,
  })
  if (![200, 201].includes(book.status)) fail(`LC Book create: ${JSON.stringify(book.body).slice(0, 300)}`)
  console.log('PASS LC Author (quick_entry) + LC Book seeded')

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
  await page.getByTitle('Create new LC Author').waitFor({ state: 'visible', timeout: 30000 })
  console.log('PASS link create button visible')
  await page.getByTitle('Create new LC Author').click()

  const dialog = page.locator('[role="dialog"]')
  await dialog.getByText('New LC Author').waitFor({ state: 'visible', timeout: 15000 })
  console.log('PASS quick-create dialog opens from the Link field')
  const inputs = dialog.locator('input')
  const count = await inputs.count()
  if (count !== 2) fail(`expected prompt-name + display_name inputs, got ${count}`)
  await inputs.nth(0).fill('Jane Writer')
  await inputs.nth(1).fill('Jane W.')
  await dialog.getByRole('button', { name: 'Save', exact: true }).click()
  await page.waitForTimeout(1200)

  const authorValue = await page.evaluate(() => {
    const el = [...document.querySelectorAll('input')].find((i) => i.value === 'Jane Writer')
    return el ? el.value : null
  })
  if (authorValue !== 'Jane Writer') fail(`link field was not set to the created doc (got ${authorValue})`)
  console.log('PASS created author name landed in the Link field')

  // Fallback: User has no quick_entry opt-in -> full form in a new tab.
  const popupPromise = page.waitForEvent('popup', { timeout: 15000 })
  await page.getByTitle('Create new User').click()
  const popup = await popupPromise.catch(() => null)
  if (!popup) fail('no popup opened for the ineligible target')
  await popup.waitForURL(/\/doctypes\/User\/new/, { timeout: 15000 })
  console.log('PASS ineligible target falls back to the full form (new tab):', popup.url())
  await popup.close()

  // Fill the book and save it with the created author linked.
  await page.evaluate(() => {
    const label = [...document.querySelectorAll('label')].find((l) =>
      l.textContent.trim().startsWith('Title'),
    )
    const input = label?.parentElement?.querySelector('input')
    if (!input) throw new Error('title input not found')
    const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set
    setter.call(input, 'Jane Book')
    input.dispatchEvent(new Event('input', { bubbles: true }))
  })
  await page.getByRole('button', { name: 'Save', exact: true }).first().click()
  await page.waitForURL(/\/doctypes\/LC%20Book\//, { timeout: 20000 })
  console.log('PASS book saved with the quick-created author')

  if (errors.length) fail(`console/page errors: ${errors.slice(0, 5).join(' | ')}`)
  console.log('linkcreate-smoke: all checks passed')
} finally {
  if (browser) await browser.close().catch(() => {})
  server.kill('SIGTERM')
}
