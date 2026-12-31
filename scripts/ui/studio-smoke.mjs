#!/usr/bin/env node
// Studio block editor smoke: edit blocks in the Desk (palette add,
// drag-and-drop reorder, data-list wiring), press Save & publish, and
// the page is live at /studio/<route> on the next request — server
// rendered from the database, no rebuild. Also checks the editor
// stays usable at a mobile viewport.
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
const PORT = Number(process.env.STUDIO_UI_PORT || 8514)
const BASE = `http://127.0.0.1:${PORT}`
const WORK = '/tmp/opencode/studio-smoke'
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
  { const r = await fetch(`${BASE}/api/health`).catch(() => null); if (!r?.ok) fail(`server health timeout\n${serverLog.slice(-1500)}`) }

  let token = null
  for (let i = 0; i < 120; i++) {
    const r = await fetch(`${BASE}/api/auth/login`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ email: 'admin@example.com', password: 'admin' }),
    }).catch(() => null)
    if (r?.ok) {
      token = (await r.json().catch(() => null))?.token ?? null
      break
    }
    await new Promise((res) => setTimeout(res, 500))
  }
  if (!token) fail('API login poll timed out')

  const app = await api('POST', '/api/resource/Studio%20App', token, {
    app_name: 'bakery', app_title: 'Bakery', route: 'bakery',
  })
  if (![200, 201].includes(app.status)) fail(`studio app: ${JSON.stringify(app.body).slice(0, 250)}`)
  const page = await api('POST', '/api/resource/Studio%20Page', token, {
    page_name: 'Home', page_title: 'Bakery Home', route: 'bakery-home',
    studio_app: 'bakery', published: 1, allow_guest: 1,
    blocks: JSON.stringify([
      { type: 'heading', text: 'Fresh bread daily' },
      { type: 'text', text: 'Opening soon.' },
    ]),
  })
  if (![200, 201].includes(page.status)) fail(`studio page: ${JSON.stringify(page.body).slice(0, 250)}`)
  await api('POST', '/api/resource/ToDo', token, { description: 'Alpha task' })
  await api('POST', '/api/resource/ToDo', token, { description: 'Beta task' })
  console.log('PASS Studio App + Page + data-list source rows seeded via API')

  browser = await chromium.launch({ executablePath: findChrome(), headless: true, args: ['--no-sandbox'] })
  const pageUi = await browser.newPage()
  const errors = []
  pageUi.on('pageerror', (e) => errors.push(String(e)))
  pageUi.on('console', (m) => { if (m.type() === 'error') errors.push(m.text()) })

  await pageUi.goto(`${BASE}/admin`, { waitUntil: 'domcontentloaded' })
  await pageUi.getByPlaceholder('you@example.com').fill('admin@example.com')
  await pageUi.locator('input[type="password"]').fill('admin')
  await pageUi.locator('button[type="submit"]').click()
  await pageUi.waitForURL((u) => u.pathname.endsWith('/doctypes'), { timeout: 15000 })
  console.log('PASS UI login')

  await pageUi.goto(`${BASE}/admin/studio`, { waitUntil: 'domcontentloaded' })
  await pageUi.getByText('Studio Editor', { exact: true }).waitFor({ state: 'visible', timeout: 20000 })
  await pageUi.waitForFunction(
    () => [...document.querySelectorAll('textarea')].some((t) => t.value.includes('Fresh bread daily')),
    null,
    { timeout: 20000 },
  )
  console.log('PASS editor loads the seeded page blocks')

  // Edit the heading block text.
  await pageUi.locator('textarea').first().fill('Baked at sunrise')

  // Palette: add a Tailwind hero block.
  await pageUi.getByRole('button', { name: /Hero section/ }).click()
  await pageUi.waitForFunction(
    () => [...document.querySelectorAll('textarea')].some((t) => t.value.includes('Your headline here')),
    null,
    { timeout: 10000 },
  )
  console.log('PASS palette adds a Tailwind hero block')

  // Drag & drop: move block 1 (heading) below block 2 (text) via
  // synthesized HTML5 drag events on the grip handle.
  const before = await pageUi.evaluate(() =>
    [...document.querySelectorAll('textarea')].map((t) => t.value.slice(0, 24)),
  )
  await pageUi.evaluate(() => {
    const handles = [...document.querySelectorAll('span[draggable="true"]')]
    const cards = handles.map((h) => h.parentElement.parentElement)
    const first = handles[0]
    const second = cards[1]
    const rect = second.getBoundingClientRect()
    first.dispatchEvent(new DragEvent('dragstart', { bubbles: true, cancelable: true }))
    second.dispatchEvent(
      new DragEvent('dragover', { bubbles: true, cancelable: true, clientY: rect.bottom - 2 }),
    )
    second.dispatchEvent(new DragEvent('drop', { bubbles: true, cancelable: true }))
    first.dispatchEvent(new DragEvent('dragend', { bubbles: true }))
  })
  const after = await pageUi.evaluate(() =>
    [...document.querySelectorAll('textarea')].map((t) => t.value.slice(0, 24)),
  )
  if (JSON.stringify(before) === JSON.stringify(after)) {
    fail(`drag reorder had no effect: before=${before.join(' | ')} after=${after.join(' | ')}`)
  }
  console.log('PASS drag & drop reorders blocks')

  // Data list block wired to ToDo.
  await pageUi.getByRole('button', { name: 'Data list' }).click()
  await pageUi.getByPlaceholder('DocType (e.g. ToDo)').fill('ToDo')
  await pageUi.getByPlaceholder('Heading (optional)').fill('Open tasks')

  // Mobile viewport: editor remains usable (Save visible in layout).
  await pageUi.setViewportSize({ width: 390, height: 844 })
  const saveBtn = pageUi.getByRole('button', { name: 'Save & publish' })
  await saveBtn.scrollIntoViewIfNeeded()
  await saveBtn.waitFor({ state: 'visible', timeout: 10000 })
  const box = await saveBtn.boundingBox()
  if (!box || box.x < 0 || box.x >= 390) fail(`save button off-screen on mobile: ${JSON.stringify(box)}`)
  console.log('PASS editor is usable at mobile width')
  await pageUi.setViewportSize({ width: 1280, height: 900 })

  await saveBtn.scrollIntoViewIfNeeded()
  await saveBtn.click()
  await pageUi.waitForFunction(
    () => document.body.innerText.includes('Live at /studio/bakery-home'),
    null,
    { timeout: 20000 },
  )
  console.log('PASS save confirms the live URL')

  const res = await fetch(`${BASE}/studio/bakery-home`)
  const html = await res.text()
  if (!res.ok) fail(`live page status ${res.status}`)
  if (!html.includes('Baked at sunrise')) fail(`edited heading not live: ${html.slice(0, 250)}`)
  if (!html.includes('Your headline here')) fail('palette hero block not live')
  if (!html.includes('Alpha task') || !html.includes('Beta task')) fail('data_list block did not render ToDo rows')
  if (!html.includes('Open tasks')) fail('data_list heading missing')
  if (!(html.indexOf('Opening soon.') < html.indexOf('Baked at sunrise'))) {
    fail('drag order not reflected live (text block should precede heading)')
  }
  console.log('PASS edits + palette + drag order + data list all live with no rebuild')

  // Unpublish takes the page offline immediately (content gone, even
  // if the SPA fallback answers the shell).
  await api('PUT', '/api/resource/Studio%20Page/Home', token, { published: 0 })
  const hidden = await fetch(`${BASE}/studio/bakery-home`)
  const hiddenText = await hidden.text()
  if (hiddenText.includes('Baked at sunrise')) fail('unpublished page still served')
  console.log('PASS unpublish takes the page offline immediately')

  if (errors.length) fail(`console/page errors: ${errors.slice(0, 5).join(' | ')}`)
  console.log('studio-smoke: all checks passed')
} finally {
  if (browser) await browser.close().catch(() => {})
  server.kill('SIGTERM')
}
