#!/usr/bin/env node
// Translations smoke: the Desk loads the dict for the user's language and
// __() resolves the wired strings (the Save buttons).
import { spawn } from 'node:child_process'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { pathToFileURL } from 'node:url'

const HOME = os.homedir()
const REPO = process.env.DOKTYPE_REPO || path.join(HOME, 'rweb')
const BIN = process.env.DOKTYPE_BIN || path.join(REPO, 'target/debug/doktype-cli')
const PORT = Number(process.env.TRANSLATION_PORT || 8508)
const BASE = `http://127.0.0.1:${PORT}`
const WORK = '/tmp/opencode/translation-smoke'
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

  if ((await api('POST', '/api/resource/Language', token, { language_code: 'hi', language_name: 'Hindi' })).status >= 400) fail('language create failed')
  for (const [src, dst] of [
    // Plain Save intentionally differs: the form context must win.
    ['Save', 'सेव-प्लेन'],
    ['Reports', 'रिपोर्ट्स'],
    ['Kanban', 'कानबन'],
    ['No matches found', 'कोई मेल नहीं मिला'],
  ]) {
    const tr = await api('POST', '/api/resource/Translation', token, { language: 'hi', source_text: src, translated_text: dst })
    if (tr.status >= 400) fail(`translation create ${src}: ${JSON.stringify(tr.body).slice(0, 200)}`)
  }
  const ctxTr = await api('POST', '/api/resource/Translation', token, {
    language: 'hi', source_text: 'Save', translated_text: 'सहेजें', context: 'form',
  })
  if (ctxTr.status >= 400) fail(`context translation create: ${JSON.stringify(ctxTr.body).slice(0, 200)}`)
  const user = await api('PUT', '/api/resource/User/admin%40example.com', token, { language: 'hi' })
  if (user.status >= 400) fail(`user language: ${JSON.stringify(user.body).slice(0, 200)}`)
  console.log('PASS language, translation and user language seeded')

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
  await page.waitForTimeout(800)

  await page.getByText('रिपोर्ट्स', { exact: true }).first().waitFor({ state: 'visible', timeout: 20000 })
  console.log('PASS sidebar label renders translated')

  await page.goto(`${BASE}/admin/doctypes/ToDo/list`, { waitUntil: 'domcontentloaded' })
  await page.getByRole('button', { name: 'कानबन' }).first().waitFor({ state: 'visible', timeout: 30000 })
  console.log('PASS view-switcher label renders translated')

  await page.goto(`${BASE}/admin/doctypes/ToDo/new`, { waitUntil: 'domcontentloaded' })
  await page.getByRole('button', { name: 'सहेजें' }).first().waitFor({ state: 'visible', timeout: 30000 })
  console.log('PASS Save renders translated in the Desk')

  // Context precedence: the plain 'Save' translation differs, so the
  // visible button text proves the 'form' context key was used.
  const saveText = await page.getByRole('button', { name: 'सहेजें' }).first().textContent()
  if (!saveText || !saveText.includes('सहेजें')) fail(`context Save not used: ${saveText}`)
  console.log('PASS Save uses the form-context translation over the plain one')

  // Search palette strings are adopted too.
  await page.getByPlaceholder('Search DocTypes and records…').fill('zzqqx')
  await page.getByText('कोई मेल नहीं मिला', { exact: true }).waitFor({ state: 'visible', timeout: 20000 })
  console.log('PASS search palette renders translated no-matches text')

  if (errors.length) fail(`console/page errors: ${errors.slice(0, 5).join(' | ')}`)
  console.log('translation-smoke: all checks passed')
} finally {
  if (browser) await browser.close().catch(() => {})
  server.kill('SIGTERM')
}
