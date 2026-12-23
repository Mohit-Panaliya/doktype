/**
 * Client Scripts engine (Frappe `frappe/public/js/frappe/form/script_manager.js`
 * behaviour, v1): enabled `Client Script` docs for a DocType's Form view are
 * evaluated once per session; they register handlers through
 * `frappe.ui.form.on(doctype, {event(frm) {...}})` (or
 * `on(doctype, 'event', fn)`). Events run serially in registration order,
 * exact-doctype handlers before `*` handlers, and a throwing handler is
 * logged without breaking the form or later handlers.
 */
import { ref } from 'vue'
import { listDocs } from './api'
import { toast } from './toast'

export interface FrmShim {
  doctype: string
  docname: string
  doc: Record<string, unknown>
  [key: string]: unknown
}

type Handler = (frm: FrmShim, dt?: string, dn?: string) => unknown

const handlers = new Map<string, Map<string, Handler[]>>()
const loaded = new Set<string>()
/// Last handler return value per (doctype, event) — read by `fn:` depends_on
/// expressions (Frappe evaluate_depends_on_value triggers the event and uses
/// its return value).
const eventResults = new Map<string, Map<string, unknown>>()
/// `frappe.listview_settings[doctype]` objects from List-view Client Scripts.
const listSettings = new Map<string, Record<string, unknown>>()
/// Bumped whenever handler results change so depends_on computeds re-render.
export const scriptTick = ref(0)

function bucket(doctype: string, event: string): Handler[] {
  let byEvent = handlers.get(doctype)
  if (!byEvent) {
    byEvent = new Map()
    handlers.set(doctype, byEvent)
  }
  let list = byEvent.get(event)
  if (!list) {
    list = []
    byEvent.set(event, list)
  }
  return list
}

function register(doctype: string, fieldnameOrObj: unknown, fn?: Handler) {
  if (typeof fieldnameOrObj === 'string' && typeof fn === 'function') {
    bucket(doctype, fieldnameOrObj).push(fn)
    return
  }
  if (fieldnameOrObj && typeof fieldnameOrObj === 'object') {
    for (const [event, handler] of Object.entries(fieldnameOrObj)) {
      if (typeof handler === 'function') bucket(doctype, event).push(handler as Handler)
    }
  }
}

export function hasHandler(doctype: string, event: string): boolean {
  return (handlers.get(doctype)?.get(event)?.length ?? 0) > 0 || (handlers.get('*')?.get(event)?.length ?? 0) > 0
}

/** Serial trigger (Frappe `trigger` + `run_serially`). */
export async function triggerEvent(doctype: string, event: string, frm: FrmShim): Promise<void> {
  const list = [
    ...(handlers.get(doctype)?.get(event) ?? []),
    ...(handlers.get('*')?.get(event) ?? []),
  ]
  if (!list.length) return
  let last: unknown
  for (const fn of list) {
    try {
      let out = fn(frm, doctype, frm.docname)
      if (out && typeof (out as Promise<unknown>).then === 'function') out = await out
      if (out !== undefined) last = out
    } catch (e) {
      console.error(`Error in Client Script (${doctype}.${event})`, e)
      toast.error(`Error in Client Script: ${e instanceof Error ? e.message : String(e)}`)
    }
  }
  if (last !== undefined) {
    let byEvent = eventResults.get(doctype)
    if (!byEvent) {
      byEvent = new Map()
      eventResults.set(doctype, byEvent)
    }
    byEvent.set(event, last)
    scriptTick.value++
  }
}

/// Frappe truthiness for a handler result: null until the event ran, arrays
/// by length (evaluate_depends_on_value), everything else by JS truthiness.
export function eventResult(doctype: string, event: string): boolean | null {
  const value = eventResults.get(doctype)?.get(event)
  if (value === undefined) return null
  if (Array.isArray(value)) return value.length > 0
  return !!value
}

/// Events referenced by `fn:` depends_on expressions, for re-triggering
/// after a document change (Frappe re-evaluates depends_on on every change).
export function fnEvents(fields: { depends_on?: unknown }[]): string[] {
  const out = new Set<string>()
  for (const f of fields) {
    const dep = String(f.depends_on ?? '').trim()
    if (dep.startsWith('fn:')) out.add(dep.slice(3).trim())
  }
  return [...out]
}

/** The merged list-view settings for a DocType, when a List Client Script
/// defined `frappe.listview_settings[doctype]` (or `['*']`). */
export function getListSettings(doctype: string): Record<string, unknown> | null {
  return listSettings.get(doctype) ?? null
}

/** Load + evaluate enabled Client Scripts for a DocType view (once). */
export async function loadClientScripts(doctype: string, view: 'Form' | 'List' = 'Form'): Promise<void> {
  const loadKey = `${view}:${doctype}`
  if (loaded.has(loadKey)) return
  loaded.add(loadKey)
  let scripts
  try {
    scripts = await listDocs('Client Script', {
      filters: [
        // '*' scripts apply to every DocType (Frappe script manager merges
        // frappe.ui.form.handlers["*"] after the doctype's own handlers).
        ['dt', 'in', [doctype, '*']],
        ['enabled', '=', 1],
        ['view', '=', view],
      ],
      limit_page_length: 100,
    })
  } catch {
    return
  }
  const msg = (m: unknown) => {
    const text =
      typeof m === 'string' ? m : String((m as { message?: unknown })?.message ?? JSON.stringify(m))
    toast.info(text)
  }
  const listShim: Record<string, Record<string, unknown>> = {}
  const frappeShim = {
    ui: {
      form: {
        on: (d: string, f: unknown, fn?: Handler) => register(d, f, fn),
        trigger: () => undefined,
      },
    },
    // List-view scripts assign frappe.listview_settings[doctype] = {...}.
    listview_settings: listShim,
    msgprint: msg,
    show_alert: (m: unknown) => msg(m),
    utils: {},
  }
  for (const s of scripts) {
    const code = String(s.script ?? '').trim()
    if (!code) continue
    try {
      // Frappe runs client scripts through `new Function(...)` in page scope;
      // we pass the `frappe` shim explicitly instead of mutating the global.
      new Function('frappe', 'cur_frm', code)(frappeShim, null)
    } catch (e) {
      console.error(`Client Script ${String(s.name)} failed to load`, e)
      toast.error(`Client Script ${String(s.name)} failed to load`)
    }
  }
  if (view === 'List') {
    const merged: Record<string, unknown> = {
      ...(listShim['*'] ?? {}),
      ...(listShim[doctype] ?? {}),
    }
    if (Object.keys(merged).length) listSettings.set(doctype, merged)
  }
}

/** Test/regression helper: forget loaded scripts (fresh eval after re-seed). */
export function resetClientScripts(): void {
  handlers.clear()
  loaded.clear()
  eventResults.clear()
  listSettings.clear()
  scriptTick.value++
}
