#!/usr/bin/env node
// Client Scripts engine smoke (Frappe script_manager semantics): refresh +
// field handlers, custom buttons, wildcard '*' scripts, disable_save /
// enable_save, disabled scripts skipped, and a broken script that must not
// break the form. Console errors from the deliberately broken script are
// expected and filtered; anything else is a failure.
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
const PORT = Number(process.env.CLIENT_SCRIPT_PORT || 8506)
const BASE = `http://127.0.0.1:${PORT}`
const WORK = '/tmp/opencode/client-script-smoke'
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

  await api('POST', '/api/resource/Module%20Def', token, { module_name: 'Test', app_name: 'cssmoke' })
  const dt = await api('POST', '/api/doctype', token, {
    name: 'CItem',
    module: 'Test',
    track_seen: 1,
    fields: [
      { fieldname: 'title', fieldtype: 'Data', label: 'Title', in_list_view: 1 },
      { fieldname: 'qty', fieldtype: 'Int', label: 'Qty', in_list_view: 1 },
      { fieldname: 'note', fieldtype: 'Data', label: 'Note' },
      { fieldname: 'secret', fieldtype: 'Data', label: 'Secret' },
      { fieldname: 'conditional', fieldtype: 'Data', label: 'Conditional', depends_on: 'fn:gate' },
    ],
    permissions: [
      { role: 'System Manager', read: 1, write: 1, create: 1, delete: 1, report: 1 },
      { role: 'All', read: 1, create: 1, write: 1 },
    ],
  })
  if (![200, 201].includes(dt.status)) fail(`doctype: ${JSON.stringify(dt.body).slice(0, 300)}`)

  const scripts = [
    {
      dt: 'CItem',
      view: 'Form',
      enabled: 1,
      script: [
        "frappe.ui.form.on('CItem', {",
        "  refresh(frm) {",
        "    frm.set_value('note', 'refreshed');",
        "    frm.add_custom_button('Stamp Qty', () => { frm.set_value('qty', 42); frm.enable_save(); });",
        "    frm.disable_save();",
        "  },",
        "  title(frm) { frm.set_value('qty', 7); },",
        "  gate(frm) { return !!frm.doc.title; },",
        "});",
      ].join('\n'),
    },
    {
      dt: '*',
      view: 'Form',
      enabled: 1,
      script: "frappe.ui.form.on('*', { refresh(frm) { frm.set_value('secret', 'wild'); } });",
    },
    {
      dt: 'CItem',
      view: 'Form',
      enabled: 0,
      script: "frappe.ui.form.on('CItem', { refresh(frm) { frm.set_value('note', 'disabled-script'); } });",
    },
    {
      dt: 'CItem',
      view: 'Form',
      enabled: 1,
      script: "this is not valid javascript {{{",
    },
  ]
  for (const s of scripts) {
    const r = await api('POST', '/api/resource/Client%20Script', token, s)
    if (![200, 201].includes(r.status)) fail(`client script: ${JSON.stringify(r.body).slice(0, 300)}`)
  }
  console.log('PASS CItem + 4 Client Scripts seeded (enabled, wildcard, disabled, broken)')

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

  await page.goto(`${BASE}/admin/doctypes/CItem/new`, { waitUntil: 'domcontentloaded' })
  await page.getByText('Note', { exact: true }).waitFor({ state: 'visible', timeout: 30000 })

  const inputValue = (label) =>
    page.evaluate((lbl) => {
      const label = [...document.querySelectorAll('label')].find((l) => l.textContent.trim().startsWith(lbl))
      const input = label?.parentElement?.querySelector('input')
      return input ? input.value : null
    }, label)

  await page.waitForFunction(() => {
    const label = [...document.querySelectorAll('label')].find((l) => l.textContent.trim().startsWith('Note'))
    return label?.parentElement?.querySelector('input')?.value === 'refreshed'
  }, null, { timeout: 20000 })
  console.log('PASS refresh handler set the Note field')

  // track_seen: the form header shows seen-by avatars (title = email).
  await page.locator('[title="admin@example.com"]').first().waitFor({ state: 'visible', timeout: 10000 })
  console.log('PASS seen-by avatar renders for track_seen')

  if ((await inputValue('Secret')) !== 'wild') fail(`wildcard script did not run: Secret=${await inputValue('Secret')}`)
  console.log("PASS wildcard '*' script ran")

  if ((await inputValue('Note')) === 'disabled-script') fail('disabled script ran')
  console.log('PASS disabled script was skipped')

  const saveBtn = page.getByRole('button', { name: 'Save', exact: true }).first()
  if (!(await saveBtn.isDisabled())) fail('disable_save did not disable the Save button')
  console.log('PASS disable_save disabled Save')

  await page.getByRole('button', { name: 'Stamp Qty' }).waitFor({ state: 'visible', timeout: 10000 })
  await page.getByRole('button', { name: 'Stamp Qty' }).click()
  if ((await inputValue('Qty')) !== '42') fail(`custom button did not set Qty: ${await inputValue('Qty')}`)
  if (await saveBtn.isDisabled()) fail('enable_save did not re-enable Save')
  console.log('PASS custom button ran and enable_save re-enabled Save')

  await page.evaluate(() => {
    const label = [...document.querySelectorAll('label')].find((l) => l.textContent.trim().startsWith('Title'))
    const input = label?.parentElement?.querySelector('input')
    if (!input) throw new Error('title input not found')
    const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set
    setter.call(input, 'changed')
    input.dispatchEvent(new Event('input', { bubbles: true }))
  })
  await page.waitForFunction(() => {
    const label = [...document.querySelectorAll('label')].find((l) => l.textContent.trim().startsWith('Qty'))
    return label?.parentElement?.querySelector('input')?.value === '7'
  }, null, { timeout: 10000 })
  console.log('PASS field-change handler ran on Title change (Qty=7)')

  // fn: depends_on reads the gate handler result; the title change above
  // re-triggered it, so the conditional field is now visible.
  const conditionalVisible = await page.evaluate(() => {
    const label = [...document.querySelectorAll('label')].find((l) => l.textContent.trim().startsWith('Conditional'))
    const input = label?.parentElement?.querySelector('input')
    return !!input && input.offsetParent !== null
  })
  if (!conditionalVisible) fail('fn: depends_on field stayed hidden after the gate returned true')
  console.log('PASS fn: depends_on shows the field after the gate event returns true')

  const realErrors = errors.filter(
    (e) => !/Client Script|invalid javascript|Unexpected token|SyntaxError/.test(e),
  )
  if (realErrors.length) fail(`unexpected console/page errors: ${realErrors.slice(0, 5).join(' | ')}`)
  console.log('PASS broken script logged without breaking the form (expected errors filtered)')
  console.log('client-script-smoke: all checks passed')
} finally {
  if (browser) await browser.close().catch(() => {})
  server.kill('SIGTERM')
}
