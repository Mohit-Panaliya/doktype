#!/usr/bin/env node
// Website templates browser smoke: Settings -> Website templates card
// publishes a Tailwind landing page live at /webpages/<route>.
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
const PORT = Number(process.env.TEMPLATES_UI_PORT || 8513)
const BASE = `http://127.0.0.1:${PORT}`
const WORK = '/tmp/opencode/templates-smoke'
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
  for (let i = 0; i < 120; i++) {
    const r = await fetch(`${BASE}/api/auth/login`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ email: 'admin@example.com', password: 'admin' }),
    }).catch(() => null)
    if (r?.ok) break
    await new Promise((res) => setTimeout(res, 500))
  }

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

  await page.goto(`${BASE}/admin/settings`, { waitUntil: 'domcontentloaded' })
  await page.getByText('Website templates', { exact: true }).waitFor({ state: 'visible', timeout: 20000 })
  console.log('PASS templates card renders for admins')

  await page.getByPlaceholder('home').fill('ui-home')
  await page.getByPlaceholder('Template default').fill('UI Bakery')
  await page.getByRole('button', { name: 'Publish template page' }).click()
  await page.waitForFunction(
    () => document.body.innerText.includes('Live at /webpages/ui-home'),
    null,
    { timeout: 20000 },
  )
  console.log('PASS publish shows the live URL toast')

  const res = await fetch(`${BASE}/webpages/ui-home`)
  const html = await res.text()
  if (!res.ok || !html.includes('cdn.tailwindcss.com') || !html.includes('UI Bakery')) {
    fail(`published page wrong: status ${res.status}, head: ${html.slice(0, 200)}`)
  }
  console.log('PASS published page serves Tailwind template with the title')

  if (errors.length) fail(`console/page errors: ${errors.slice(0, 5).join(' | ')}`)
  console.log('templates-smoke: all checks passed')
} finally {
  if (browser) await browser.close().catch(() => {})
  server.kill('SIGTERM')
}
