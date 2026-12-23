#!/usr/bin/env node
// Print-preview embed smoke: login, open a ToDo form, click Preview,
// assert the PDF iframe embed renders in the dialog, close it cleanly.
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
const PORT = Number(process.env.PREVIEW_SMOKE_PORT || 8495)
const BASE = `http://127.0.0.1:${PORT}`
const WORK = '/tmp/opencode/preview-smoke'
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
let browser
try {
  for (let i = 0; i < 300; i++) {
    try { const r = await fetch(`${BASE}/api/health`); if (r.ok) break } catch {}
    if (server.exitCode !== null) fail(`server exited\n${serverLog.slice(-1500)}`)
    await new Promise((r) => setTimeout(r, 500))
  }
  { const r = await fetch(`${BASE}/api/health`).catch(() => null); if (!r?.ok) fail(`server health timeout\n${serverLog.slice(-1500)}`) }

  const loginRes = await fetch(`${BASE}/api/auth/login`, {
    method: 'POST', headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ email: 'admin@example.com', password: 'admin' }),
  })
  const { token } = await loginRes.json()
  const todoRes = await fetch(`${BASE}/api/resource/ToDo`, {
    method: 'POST', headers: { 'Content-Type': 'application/json', Authorization: `Bearer ${token}` },
    body: JSON.stringify({ description: 'preview todo' }),
  })
  const todoBody = await todoRes.json()
  const todoName = todoBody?.data?.name || todoBody?.name
  if (!todoName) fail(`ToDo create failed: ${JSON.stringify(todoBody).slice(0, 300)}`)
  console.log('todo:', todoName)

  // Jinja/HTML print format for the same DocType: the Desk preview renders
  // it as HTML (server-side) instead of fetching a PDF.
  const fmtRes = await fetch(`${BASE}/api/resource/Print Format`, {
    method: 'POST', headers: { 'Content-Type': 'application/json', Authorization: `Bearer ${token}` },
    body: JSON.stringify({
      format_name: 'ToDo HTML',
      doc_type: 'ToDo',
      print_format_type: 'Jinja',
      html: "<h1>{{ doc.description }}</h1><p class='tag'>html format</p>",
      css: 'p.tag { color: rgb(200, 0, 0); }',
    }),
  })
  if (!fmtRes.ok) fail(`jinja format create failed: ${fmtRes.status} ${(await fmtRes.text()).slice(0, 200)}`)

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

  await page.goto(`${BASE}/admin/doctypes/ToDo/${encodeURIComponent(todoName)}`, { waitUntil: 'domcontentloaded' })
  const previewBtn = page.getByRole('button', { name: /Preview/ })
  await previewBtn.waitFor({ state: 'visible', timeout: 20000 })
  console.log('PASS preview button visible')
  await previewBtn.click()

  const dialogTitle = page.getByText(/Print Preview/)
  await dialogTitle.waitFor({ state: 'visible', timeout: 20000 })
  console.log('PASS preview dialog opened:', await dialogTitle.first().innerText())

  const frame = page.locator('iframe[title="Print preview"]')
  await frame.waitFor({ state: 'visible', timeout: 20000 })
  const src = await frame.getAttribute('src')
  if (!src || !src.startsWith('blob:')) fail(`iframe src is not a blob URL: ${src}`)
  console.log('PASS iframe embedded with blob src')

  await page.waitForTimeout(1500)
  await page.screenshot({ path: '/tmp/opencode/preview-shot.png', fullPage: true })

  await page.getByRole('button', { name: 'Close', exact: true }).last().click()
  await page.waitForTimeout(500)
  if (await frame.count() > 0 && await frame.first().isVisible().catch(() => false)) fail('dialog did not close')
  console.log('PASS dialog closed')

  // HTML preview: pick the Jinja format and assert the iframe carries the
  // rendered HTML page (not a PDF blob).
  await page.locator('select[title="Print format"]').selectOption({ label: 'ToDo HTML' })
  await page.getByRole('button', { name: /Preview/ }).click()
  await frame.waitFor({ state: 'visible', timeout: 20000 })
  const htmlText = await page.evaluate(async () => {
    const iframe = document.querySelector('iframe[title="Print preview"]')
    if (!iframe) return ''
    const res = await fetch(iframe.getAttribute('src'))
    return res.text()
  })
  if (!htmlText.startsWith('<!doctype html>')) fail(`HTML preview is not a page: ${htmlText.slice(0, 120)}`)
  if (!htmlText.includes('preview todo') || !htmlText.includes('html format')) {
    fail(`HTML preview missing rendered content: ${htmlText.slice(0, 300)}`)
  }
  console.log('PASS HTML/Jinja format previews as rendered HTML')
  await page.getByRole('button', { name: 'Close', exact: true }).last().click()
  await page.waitForTimeout(400)

  if (errors.length) fail(`console/page errors: ${errors.slice(0, 5).join(' | ')}`)
  console.log('preview-smoke: all checks passed')
} finally {
  if (browser) await browser.close().catch(() => {})
  server.kill('SIGTERM')
}
