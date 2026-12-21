#!/usr/bin/env node
// Files page smoke: login, open /admin/files, upload via the file input,
// move into a new folder, delete with confirmation. No console errors.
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
const PORT = Number(process.env.FILES_SMOKE_PORT || 8496)
const BASE = `http://127.0.0.1:${PORT}`
const WORK = '/tmp/opencode/files-smoke'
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

  await page.goto(`${BASE}/admin/files`, { waitUntil: 'domcontentloaded' })
  await page.getByText('No files in Home').waitFor({ state: 'visible', timeout: 20000 })
  console.log('PASS files page empty state')

  await page.locator('input[type="file"]').setInputFiles({
    name: 'hello-files.txt',
    mimeType: 'text/plain',
    buffer: Buffer.from('hello from the files page smoke'),
  })
  await page.getByText('hello-files.txt').waitFor({ state: 'visible', timeout: 20000 })
  console.log('PASS upload appears in Home')

  await page.getByTitle('Move to folder').click()
  await page.getByText('Move to folder').first().waitFor({ state: 'visible', timeout: 10000 })
  await page.getByPlaceholder('Or new subfolder name').fill('Docs')
  await page.getByRole('button', { name: 'Move', exact: true }).click()
  await page.waitForTimeout(800)
  await page.getByText('No files in Home').waitFor({ state: 'visible', timeout: 15000 })
  console.log('PASS moved out of Home')

  await page.locator('aside button', { hasText: 'Docs' }).first().click()
  await page.getByText('hello-files.txt').waitFor({ state: 'visible', timeout: 15000 })
  console.log('PASS file visible under Docs folder')

  await page.getByTitle('Delete').click()
  await page.getByText('Delete file?').waitFor({ state: 'visible', timeout: 10000 })
  await page.locator('[role="dialog"]').getByRole('button', { name: 'Delete', exact: true }).click()
  await page.getByText('No files in Home').waitFor({ state: 'visible', timeout: 15000 })
  console.log('PASS delete removes the file')

  await page.screenshot({ path: '/tmp/opencode/files-shot.png', fullPage: true })
  if (errors.length) fail(`console/page errors: ${errors.slice(0, 5).join(' | ')}`)
  console.log('files-smoke: all checks passed')
} finally {
  if (browser) await browser.close().catch(() => {})
  server.kill('SIGTERM')
}
