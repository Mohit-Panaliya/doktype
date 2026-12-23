#!/usr/bin/env node
/**
 * Browser smoke for the doktype Desk (/admin): login, create a DocType from
 * the UI (DocType Builder), create a record through the generated form,
 * and toggle a feature flag in Settings. Deterministic Playwright script —
 * deliberately not an LLM browser agent.
 *
 * Setup (once, browsers are already cached on this machine):
 *   mkdir -p /tmp/opencode/uitest && cd /tmp/opencode/uitest
 *   npm init -y && npm i playwright-core
 *   cp <repo>/scripts/ui-smoke.mjs .
 * Run:
 *   UI_SMOKE_BIN=<repo>/target/release/doktype-cli node ui-smoke.mjs
 * Env: DOKTYPE_BIN, DOKTYPE_REPO (server cwd, default ~/rweb),
 *      UI_SMOKE_PORT (default 8493), CHROME_BIN (override browser binary).
 */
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
  path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..')
const BIN = process.env.DOKTYPE_BIN || path.join(REPO, 'target/release/doktype-cli')
const PORT = Number(process.env.UI_SMOKE_PORT || 8493)
const BASE = `http://127.0.0.1:${PORT}`
const WORK = '/tmp/opencode/ui-smoke'
const SHOTS = '/tmp/opencode/ui-shots'
fs.rmSync(WORK, { recursive: true, force: true })
fs.mkdirSync(WORK, { recursive: true })
fs.mkdirSync(SHOTS, { recursive: true })

let chromium
try {
  ;({ chromium } = await import('playwright-core'))
} catch {
  const fallback = process.env.PLAYWRIGHT_CORE_PATH || '/tmp/opencode/uitest/node_modules/playwright-core/index.mjs'
  ;({ chromium } = await import(pathToFileURL(fallback).href))
}

function findChrome() {
  if (process.env.CHROME_BIN) return process.env.CHROME_BIN
  const cache = path.join(HOME, '.cache/ms-playwright')
  const candidates = []
  if (fs.existsSync(cache)) {
    const revision = (dir) => {
      const m = dir.match(/(\d+)$/)
      return m ? Number(m[1]) : 0
    }
    const dirs = fs
      .readdirSync(cache)
      .filter((d) => d.includes('chromium'))
      .sort((a, b) => revision(b) - revision(a) || a.localeCompare(b))
    for (const dir of dirs) {
      candidates.push(
        path.join(cache, dir, 'chrome-headless-shell-linux64', 'chrome-headless-shell'),
        path.join(cache, dir, 'chrome-linux64', 'chrome'),
        path.join(cache, dir, 'chrome-linux', 'headless_shell'),
        path.join(cache, dir, 'chrome-linux', 'chrome'),
      )
    }
  }
  const found = candidates.find((c) => fs.existsSync(c))
  if (!found) throw new Error(`no chromium found under ${cache}; set CHROME_BIN`)
  return found
}

const server = spawn(BIN, ['start'], {
  cwd: REPO,
  env: {
    ...process.env,
    DOKTYPE_DB: `${WORK}/doktype.db`,
    DATABASE_URL: `sqlite://${WORK}/app.db?mode=rwc`,
    PORT: String(PORT),
    BINDING: '127.0.0.1',
    LOG_LEVEL: 'info',
  },
  stdio: ['ignore', 'pipe', 'pipe'],
})
let serverLog = ''
server.stdout.on('data', (d) => (serverLog += d))
server.stderr.on('data', (d) => (serverLog += d))

async function waitHealth() {
  for (let i = 0; i < 300; i++) {
    if (server.exitCode !== null) throw new Error(`server exited rc=${server.exitCode}\n${serverLog.slice(-2000)}`)
    try {
      const r = await fetch(`${BASE}/api/health`)
      if (r.ok) return
    } catch { /* retry */ }
    await new Promise((r) => setTimeout(r, 500))
  }
  throw new Error('server health timeout')
}

let browser
try {
  await waitHealth()
  const executablePath = findChrome()
  browser = await chromium.launch({ executablePath, headless: true, args: ['--no-sandbox'] })
  const page = await browser.newPage()
  const shot = async (name) => page.screenshot({ path: path.join(SHOTS, name), fullPage: true })

  // 1) Login through the real form.
  await page.goto(`${BASE}/admin`, { waitUntil: 'domcontentloaded' })
  await page.getByPlaceholder('you@example.com').fill('admin@example.com')
  await page.locator('input[type="password"]').fill('admin')
  await page.locator('button[type="submit"]').click()
  await page.waitForURL(/doctypes/, { timeout: 15000 })
  await page.getByText('ToDo', { exact: true }).first().waitFor({ state: 'visible', timeout: 15000 })
  await shot('01-after-login.png')
  console.log('login UI ok')

  // 2) Create a DocType from the UI (builder + field editor).
  await page.getByRole('button', { name: 'New DocType' }).first().click()
  await page.waitForURL(/doctypes\/new/, { timeout: 15000 })
  await page.getByRole('button', { name: 'Settings', exact: true }).click()
  await page.getByPlaceholder('DocType name, e.g. Customer').fill('UITask')
  await page.getByRole('button', { name: /Fields/ }).click()
  await page.getByRole('button', { name: /Add Field/ }).first().click()
  await page.locator('input[placeholder="e.g. customer_name"]:visible').fill('title')
  await page.getByPlaceholder('Auto from fieldname').fill('Task Title')
  await page.getByText('In list view', { exact: true }).click()
  await page.getByRole('button', { name: 'Add Field' }).last().click()
  await page.getByRole('button', { name: 'Save', exact: true }).first().click()
  try {
    // DocType creation can take ~15s on a loaded debug build.
    await page.getByText(/DocType UITask saved/).waitFor({ state: 'visible', timeout: 60000 })
  } catch (e) {
    console.log('TOASTS:', JSON.stringify(await page.locator('[data-sonner-toast], [role="status"]').allInnerTexts().catch(() => [])))
    await shot('02-failed-builder.png')
    throw e
  }
  await shot('02-doctype-builder.png')
  console.log('doctype created via UI ok')

  // 3) Create a record through the generated form.
  await page.goto(`${BASE}/admin/doctypes/UITask/new`, { waitUntil: 'domcontentloaded' })
  const fieldWrap = page.locator('label:has-text("Task Title")').first().locator('..')
  await fieldWrap.locator('input').first().fill('UI created task')
  await page.getByRole('button', { name: 'Save', exact: true }).first().click()
  await page.waitForTimeout(800)
  await page.goto(`${BASE}/admin/doctypes/UITask/list`, { waitUntil: 'domcontentloaded' })
  await page.getByText('UI created task').waitFor({ state: 'visible', timeout: 15000 })
  await shot('03-record-created.png')
  console.log('record created via UI form ok')

  // 4) Toggle a feature flag in Settings (full edition: supervisor default on).
  await page.goto(`${BASE}/admin/settings`, { waitUntil: 'domcontentloaded' })
  await page.getByText('Feature flags').waitFor({ state: 'visible', timeout: 15000 })
  const row = page.locator('li', { hasText: 'Process supervisor' })
  await row.getByRole('button', { name: 'Disable' }).click()
  await row.getByText('Off', { exact: true }).waitFor({ state: 'visible', timeout: 15000 })
  await row.getByRole('button', { name: 'Enable' }).click()
  await row.getByText('On', { exact: true }).waitFor({ state: 'visible', timeout: 15000 })
  await shot('04-settings-flags.png')
  console.log('feature flag toggle via UI ok')

  console.log('UI SMOKE OK')
} finally {
  if (browser) await browser.close().catch(() => {})
  server.kill('SIGTERM')
  await new Promise((r) => setTimeout(r, 500))
  if (server.exitCode === null) server.kill('SIGKILL')
}
