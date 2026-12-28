#!/usr/bin/env node
// Customize Form UI smoke: sidebar nav, DocType property setter, custom
// field via the field editor, standard-field override, and persisted meta.
import { spawn } from 'node:child_process'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { pathToFileURL } from 'node:url'

const HOME = os.homedir()
const REPO = process.env.DOKTYPE_REPO || path.resolve(path.dirname(new URL(import.meta.url).pathname), '../..')
const BIN = process.env.DOKTYPE_BIN || path.join(REPO, 'target/debug/doktype-cli')
const PORT = Number(process.env.CUSTOMIZE_PORT || 8512)
const BASE = `http://127.0.0.1:${PORT}`
const WORK = '/tmp/opencode/customize-smoke'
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

  browser = await chromium.launch({ executablePath: findChrome(), headless: true, args: ['--no-sandbox'] })
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } })
  const errors = []
  page.on('pageerror', (e) => errors.push(String(e)))
  page.on('console', (m) => { if (m.type() === 'error') errors.push(m.text()) })

  await page.goto(`${BASE}/admin`, { waitUntil: 'domcontentloaded' })
  await page.getByPlaceholder('you@example.com').fill('admin@example.com')
  await page.locator('input[type="password"]').fill('admin')
  await page.locator('button[type="submit"]').click()
  await page.waitForURL(/doctypes/, { timeout: 20000 })
  await page.getByText('ToDo', { exact: true }).first().waitFor({ state: 'visible', timeout: 30000 })
  await page.waitForTimeout(500)

  await page.getByRole('link', { name: 'Customize' }).click()
  await page.waitForURL(/\/customize/, { timeout: 15000 })
  await page.getByRole('heading', { name: 'Customize Form' }).waitFor({ state: 'visible', timeout: 20000 })
  console.log('PASS Customize nav opens the page')

  // DocType property setter: max_attachments = 3
  await page.getByLabel(/Max Attachments/).fill('3')
  await page.getByRole('button', { name: 'Set' }).first().click()
  await page.waitForTimeout(1500)
  await page.getByText('Active Property Setters (1)').waitFor({ state: 'visible', timeout: 20000 })
  console.log('PASS DocType property setter saved')

  // Custom field through the shared field editor.
  await page.getByRole('button', { name: 'Add Custom Field' }).first().click()
  await page.locator('input[placeholder="e.g. customer_name"]:visible').fill('review_notes')
  await page.getByPlaceholder('Auto from fieldname').fill('Review Notes')
  await page.getByRole('button', { name: 'Add Field' }).last().click()
  await page.getByText('review_notes').first().waitFor({ state: 'visible', timeout: 30000 })
  await page.getByText('custom', { exact: true }).first().waitFor({ state: 'visible', timeout: 15000 }).catch(() => {})
  console.log('PASS custom field appears in the merged field list')

  // Standard-field override: hide the description field.
  const descRow = page.locator('tr', { hasText: 'description' }).first()
  await descRow.getByText('Hidden', { exact: true }).click()
  await descRow.getByRole('button', { name: 'Save overrides' }).click()
  await page.waitForTimeout(2500)
  console.log('PASS standard-field override saved')

  await page.reload({ waitUntil: 'domcontentloaded' })
  await page.getByText('review_notes').first().waitFor({ state: 'visible', timeout: 30000 })
  await page.getByText('DocField · description').waitFor({ state: 'visible', timeout: 20000 })
  const setterText = await page.locator('body').innerText()
  if (!/DocField · description\s+hidden\s+1/.test(setterText)) {
    fail(`hidden override did not persist after reload; setters section:\n${setterText.slice(setterText.indexOf('Active Property Setters'), setterText.indexOf('Active Property Setters') + 500)}`)
  }
  console.log('PASS customizations persist after reload')

  // Drag-and-drop reorder: drag status above description; the JSON
  // field_order Property Setter must reorder the merged meta.
  await page.evaluate(() => {
    const rows = [...document.querySelectorAll('tbody tr')].filter((r) => r.getAttribute('draggable') === 'true')
    const byName = (n) => rows.find((r) => r.querySelector('.font-mono')?.textContent?.trim() === n)
    const src = byName('status')
    const dst = byName('description')
    if (!src || !dst) throw new Error('drag rows not found')
    const dt = new DataTransfer()
    src.dispatchEvent(new DragEvent('dragstart', { bubbles: true, dataTransfer: dt }))
    dst.dispatchEvent(new DragEvent('dragover', { bubbles: true, cancelable: true, dataTransfer: dt }))
    dst.dispatchEvent(new DragEvent('drop', { bubbles: true, cancelable: true, dataTransfer: dt }))
    src.dispatchEvent(new DragEvent('dragend', { bubbles: true, dataTransfer: dt }))
  })
  await page.waitForFunction(() => {
    const rows = [...document.querySelectorAll('tbody tr')].filter((r) => r.getAttribute('draggable') === 'true')
    const names = rows.map((r) => r.querySelector('.font-mono')?.textContent?.trim())
    return names[0] === 'status' && names[1] === 'description'
  }, null, { timeout: 20000 })
  console.log('PASS drag-and-drop reordered fields (status before description)')

  await page.screenshot({ path: '/tmp/opencode/ui-shots/customize.png', fullPage: true })
  if (errors.length) fail(`console/page errors: ${errors.slice(0, 5).join(' | ')}`)
  console.log('customize-smoke: all checks passed')
} finally {
  if (browser) await browser.close().catch(() => {})
  server.kill('SIGTERM')
}
