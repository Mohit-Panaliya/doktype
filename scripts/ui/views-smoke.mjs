#!/usr/bin/env node
// Gallery / Map / Inbox views smoke: seed a DocType with an image + a
// Geolocation field, upload a photo, assign a doc, then drive the Desk.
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
const PORT = Number(process.env.VIEWS_SMOKE_PORT || 8497)
const BASE = `http://127.0.0.1:${PORT}`
const WORK = '/tmp/opencode/views-smoke'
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

  await api('POST', '/api/resource/Module%20Def', token, { module_name: 'Test', app_name: 'viewssmoke' })
  const dt = await api('POST', '/api/doctype', token, {
    name: 'Viewpoint',
    module: 'Test',
    fields: [
      { fieldname: 'title', fieldtype: 'Data', label: 'Title', reqd: 1, in_list_view: 1 },
      { fieldname: 'photo', fieldtype: 'Attach Image', label: 'Photo' },
      { fieldname: 'place', fieldtype: 'Geolocation', label: 'Place' },
      { fieldname: 'status', fieldtype: 'Select', label: 'Status', options: 'Open\nClosed', in_list_view: 1 },
    ],
    permissions: [
      { role: 'System Manager', read: 1, write: 1, create: 1, delete: 1, report: 1 },
      { role: 'All', read: 1, create: 1, write: 1 },
    ],
  })
  if (![200, 201].includes(dt.status)) fail(`doctype create: ${dt.status} ${JSON.stringify(dt.body).slice(0, 300)}`)

  const created = await api('POST', '/api/resource/Viewpoint', token, {
    title: 'Hill Viewpoint', status: 'Open', place: { lat: 19.076, lng: 72.8777 },
  })
  const docName = created.body?.data?.name || created.body?.name
  if (!docName) fail(`viewpoint create: ${JSON.stringify(created.body).slice(0, 300)}`)

  const png = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8Xw8AAwMCAO+ip1sAAAAASUVORK5CYII=', 'base64')
  const form = new FormData()
  form.append('file', new Blob([png], { type: 'image/png' }), 'hill.png')
  form.append('doctype', 'Viewpoint')
  form.append('docname', docName)
  const upRes = await fetch(`${BASE}/api/method/upload_file`, { method: 'POST', headers: { Authorization: `Bearer ${token}` }, body: form })
  const up = await upRes.json()
  const fileUrl = up?.message?.file_url
  if (!fileUrl) fail(`upload failed: ${JSON.stringify(up).slice(0, 300)}`)
  const upd = await api('PUT', `/api/resource/Viewpoint/${encodeURIComponent(docName)}`, token, { photo: fileUrl })
  if (![200, 201].includes(upd.status)) fail(`photo update: ${JSON.stringify(upd.body).slice(0, 200)}`)

  const assign = await api('POST', '/api/method/frappe.desk.form.assign_to.add', token, {
    doctype: 'Viewpoint', name: docName, assign_to: ['admin@example.com'], description: 'Review the hill photo',
  })
  if (assign.status !== 200) fail(`assign failed: ${JSON.stringify(assign.body).slice(0, 300)}`)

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

  await page.goto(`${BASE}/admin/doctypes/Viewpoint/list?view=gallery`, { waitUntil: 'domcontentloaded' })
  await page.getByText('Hill Viewpoint').waitFor({ state: 'visible', timeout: 30000 })
  console.log('PASS gallery card renders')
  const cardImg = page.locator(`img[alt="${docName}"]`)
  await cardImg.waitFor({ state: 'visible', timeout: 20000 })
  await page.waitForFunction(
    (name) => {
      const img = document.querySelector(`img[alt="${name}"]`)
      return !!img && img.complete && img.naturalWidth > 0
    },
    docName,
    { timeout: 20000 },
  )
  console.log('PASS gallery image blob loaded')

  await page.goto(`${BASE}/admin/doctypes/Viewpoint/list?view=map`, { waitUntil: 'domcontentloaded' })
  const pin = page.locator('button[title*="72.8777"]')
  await pin.first().waitFor({ state: 'visible', timeout: 30000 })
  console.log('PASS map pin renders:', await pin.first().getAttribute('title'))
  await pin.first().click()
  await page.waitForURL(/\/doctypes\/Viewpoint\//, { timeout: 15000 })
  console.log('PASS pin opens the document')

  await page.goto(`${BASE}/admin/inbox`, { waitUntil: 'domcontentloaded' })
  await page.getByText('Review the hill photo').waitFor({ state: 'visible', timeout: 30000 })
  console.log('PASS inbox lists the assignment')
  await page.getByRole('button', { name: /Complete/ }).first().click()
  await page.getByText('Inbox zero').waitFor({ state: 'visible', timeout: 20000 })
  console.log('PASS complete clears the inbox')

  await page.screenshot({ path: '/tmp/opencode/views-shot.png', fullPage: true })
  if (errors.length) fail(`console/page errors: ${errors.slice(0, 5).join(' | ')}`)
  console.log('views-smoke: all checks passed')
} finally {
  if (browser) await browser.close().catch(() => {})
  server.kill('SIGTERM')
}
