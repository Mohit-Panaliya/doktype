/**
 * Client Scripts engine (Frappe `frappe/public/js/frappe/form/script_manager.js`
 * behaviour, v1): enabled `Client Script` docs for a DocType's Form view are
 * evaluated once per session; they register handlers through
 * `frappe.ui.form.on(doctype, {event(frm) {...}})` (or
 * `on(doctype, 'event', fn)`). Events run serially in registration order,
 * exact-doctype handlers before `*` handlers, and a throwing handler is
 * logged without breaking the form or later handlers.
 */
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
  for (const fn of list) {
    try {
      const out = fn(frm, doctype, frm.docname)
      if (out && typeof (out as Promise<unknown>).then === 'function') await out
    } catch (e) {
      console.error(`Error in Client Script (${doctype}.${event})`, e)
      toast.error(`Error in Client Script: ${e instanceof Error ? e.message : String(e)}`)
    }
  }
}

/** Load + evaluate enabled Form-view Client Scripts for a DocType (once). */
export async function loadClientScripts(doctype: string): Promise<void> {
  if (loaded.has(doctype)) return
  loaded.add(doctype)
  let scripts
  try {
    scripts = await listDocs('Client Script', {
      filters: [
        // '*' scripts apply to every DocType (Frappe script manager merges
        // frappe.ui.form.handlers["*"] after the doctype's own handlers).
        ['dt', 'in', [doctype, '*']],
        ['enabled', '=', 1],
        ['view', '=', 'Form'],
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
  const frappeShim = {
    ui: {
      form: {
        on: (d: string, f: unknown, fn?: Handler) => register(d, f, fn),
        trigger: () => undefined,
      },
    },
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
}

/** Test/regression helper: forget loaded scripts (fresh eval after re-seed). */
export function resetClientScripts(): void {
  handlers.clear()
  loaded.clear()
}
