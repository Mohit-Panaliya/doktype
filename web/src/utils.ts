import type { DocField } from './api'

/** Layout fieldtypes which carry no stored value. */
const LAYOUT_TYPES = new Set([
  'Section Break',
  'Column Break',
  'Tab Break',
  'HTML',
  'Heading',
  'Button',
  'Fold',
])

export function isLayoutField(f: Pick<DocField, 'fieldtype'>): boolean {
  return LAYOUT_TYPES.has(f.fieldtype)
}

export function isTableField(f: Pick<DocField, 'fieldtype'>): boolean {
  return f.fieldtype === 'Table' || f.fieldtype === 'Table MultiSelect'
}

export const FIELD_TYPE_GROUPS: { group: string; types: string[] }[] = [
  {
    group: 'Layout',
    types: ['Section Break', 'Column Break', 'Tab Break', 'HTML', 'Heading'],
  },
  {
    group: 'Text',
    types: ['Data', 'Text', 'Small Text', 'Long Text', 'Text Editor', 'Markdown Editor', 'HTML Editor', 'Code', 'JSON'],
  },
  {
    group: 'Number',
    types: ['Int', 'Float', 'Currency', 'Percent', 'Rating', 'Duration', 'Check'],
  },
  {
    group: 'Date',
    types: ['Date', 'Datetime', 'Time'],
  },
  {
    group: 'Select',
    types: ['Select'],
  },
  {
    group: 'Link',
    types: ['Link', 'Dynamic Link'],
  },
  {
    group: 'Attach',
    types: ['Attach', 'Attach Image', 'Image', 'Barcode', 'Password', 'Color', 'Phone', 'Geolocation'],
  },
  {
    group: 'Table',
    types: ['Table', 'Table MultiSelect'],
  },
  {
    group: 'Other',
    types: ['Data'],
  },
]

export const ALL_FIELD_TYPES = Array.from(
  new Set(FIELD_TYPE_GROUPS.flatMap((g) => g.types)),
)

export const ROLES = [
  'Administrator',
  'All',
  'System Manager',
  'Sales User',
  'Purchase User',
  'Accounts User',
]

const SNAKE = /^[a-z][a-z0-9_]*$/

export function isSnakeCase(s: string): boolean {
  return SNAKE.test(s)
}

export function titleCaseFromFieldname(fieldname: string): string {
  return fieldname
    .split('_')
    .filter(Boolean)
    .map((w) => /\d/.test(w) ? w.toUpperCase() : w.charAt(0).toUpperCase() + w.slice(1))
    .join(' ')
}

/* ------------------------------------------------------------------ */
/* Dates                                                               */
/* ------------------------------------------------------------------ */

const pad = (n: number) => String(n).padStart(2, '0')

/**
 * Display a timestamp as `YYYY-MM-DD HH:mm` in local time.
 * Accepts ISO strings, `YYYY-MM-DD HH:mm:ss` (server/UTC), or epoch numbers.
 * Returns '' for empty input rather than crashing.
 */
export function formatDateTime(value: unknown): string {
  if (value === null || value === undefined || value === '') return ''
  if (value instanceof Date) {
    if (Number.isNaN(value.getTime())) return ''
    return `${value.getFullYear()}-${pad(value.getMonth() + 1)}-${pad(value.getDate())} ${pad(value.getHours())}:${pad(value.getMinutes())}`
  }
  if (typeof value === 'number') {
    const d = new Date(value)
    return Number.isNaN(d.getTime()) ? '' : formatDateTime(d)
  }
  const s = String(value).trim()
  if (!s) return ''
  // `2025-01-02 10:30:00` (no timezone) is interpreted as UTC by the backend.
  let iso = s
  if (/^\d{4}-\d{2}-\d{2} \d{2}:\d{2}/.test(s) && !/[zZ]|[+-]\d{2}:?\d{2}$/.test(s)) {
    iso = s.replace(' ', 'T') + 'Z'
  }
  const d = new Date(iso)
  if (Number.isNaN(d.getTime())) return ''
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`
}

export function formatDate(value: unknown): string {
  const s = formatDateTime(value)
  return s ? s.slice(0, 10) : ''
}

const DATETIME_INPUT_RE = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}(:\d{2})?$/

/** Convert a stored datetime to an `<input type="datetime-local">` value. */
export function toDatetimeLocal(value: unknown): string {
  const s = formatDateTime(value)
  if (!s) return ''
  const [date, time] = s.split(' ')
  return `${date}T${time}`
}

/** Convert `<input type="datetime-local">` value back to `YYYY-MM-DD HH:mm:ss` (server shape). */
export function fromDatetimeLocal(value: string | null | undefined): string | null {
  if (!value) return null
  const v = String(value)
  if (!DATETIME_INPUT_RE.test(v)) return null
  const normalized = v.length === 16 ? `${v}:00` : v
  return normalized.replace('T', ' ')
}

/** Convert a stored date to `<input type="date">`. */
export function toDateInput(value: unknown): string {
  if (!value) return ''
  const s = String(value)
  if (/^\d{4}-\d{2}-\d{2}$/.test(s)) return s
  return formatDate(s)
}

/** Ensure a time value fits `<input type="time">` (`HH:mm:ss` or `HH:mm`). */
export function normalizeTimeInput(value: unknown): string {
  if (!value) return ''
  const s = String(value)
  const m = s.match(/^(\d{2}):(\d{2})(?::(\d{2}))?$/)
  return m ? (m[3] ? `${m[1]}:${m[2]}:${m[3]}` : `${m[1]}:${m[2]}`) : ''
}

/* ------------------------------------------------------------------ */
/* Numbers                                                             */
/* ------------------------------------------------------------------ */

/** Number input → null when empty/invalid; never coerces empty to 0. */
export function parseNumberInput(value: unknown, integer = false): number | null {
  if (value === null || value === undefined) return null
  const s = String(value).trim()
  if (s === '') return null
  const n = Number(s)
  if (!Number.isFinite(n)) return null
  return integer ? Math.trunc(n) : n
}

export const NUMERIC_FIELD_TYPES = new Set([
  'Int',
  'Float',
  'Currency',
  'Percent',
  'Rating',
  'Duration',
])

/**
 * Display a numeric field value. Int/Rating truncate; Currency/Percent default
 * to 2 decimals; Float/Duration without a declared precision drop binary noise
 * (0.1 + 0.2 → 0.3) while keeping the stored decimals.
 */
export function formatNumber(
  value: unknown,
  fieldtype: string,
  precision?: string | number,
): string {
  if (value === null || value === undefined || value === '') return ''
  const n = typeof value === 'number' ? value : Number(String(value).trim())
  if (!Number.isFinite(n)) return toText(value)
  if (fieldtype === 'Int' || fieldtype === 'Rating') return String(Math.trunc(n))
  let p = Number(precision)
  if (!Number.isInteger(p) || p < 0) {
    p = fieldtype === 'Currency' || fieldtype === 'Percent' ? 2 : -1
  }
  if (p >= 0) return n.toFixed(Math.min(p, 9))
  return String(Number.parseFloat(n.toPrecision(12)))
}

export function toText(v: unknown): string {
  if (v === null || v === undefined) return ''
  if (typeof v === 'string') return v
  if (typeof v === 'number' || typeof v === 'boolean') return String(v)
  try {
    return JSON.stringify(v)
  } catch {
    return ''
  }
}

/* ------------------------------------------------------------------ */
/* depends_on / mandatory_depends_on                                   */
/* ------------------------------------------------------------------ */

/** Evaluate a Frappe depends_on expression against doc values.
 *
 * Frappe evaluates these client-side (`eval:` JS via frappe.utils.eval,
 * `fn:` script triggers, or bare field truthiness). We implement a safe
 * subset — doc/parent field refs, literals, comparisons and &&/||/! —
 * with a small recursive-descent parser instead of JS eval. Unsupported
 * expressions (function calls, `fn:` triggers) return null so callers
 * can choose their fallback (visible by default; NOT mandatory/readonly
 * unless proven true). The server deliberately enforces only `reqd`,
 * mirroring Frappe's `_get_missing_mandatory_fields`. */

type DepTok =
  | { k: 'str'; v: string }
  | { k: 'num'; v: number }
  | { k: 'id'; v: string }
  | { k: 'op'; v: string }
  | { k: 'lp' | 'rp' | 'dot' }

function depTokens(src: string): DepTok[] {
  const toks: DepTok[] = []
  let i = 0
  while (i < src.length) {
    const ch = src[i]
    if (ch === ' ' || ch === '\t' || ch === '\n') { i++; continue }
    if (ch === "'" || ch === '"') {
      let j = i + 1
      let out = ''
      while (j < src.length && src[j] !== ch) {
        if (src[j] === '\\' && j + 1 < src.length) { out += src[j + 1]; j += 2 } else { out += src[j]; j++ }
      }
      if (j >= src.length) throw new Error('unterminated string')
      toks.push({ k: 'str', v: out })
      i = j + 1
      continue
    }
    const num = /^-?\d+(\.\d+)?/.exec(src.slice(i))
    if (num && (ch >= '0' && ch <= '9')) {
      toks.push({ k: 'num', v: Number(num[0]) })
      i += num[0].length
      continue
    }
    const id = /^[A-Za-z_$][A-Za-z0-9_$]*/.exec(src.slice(i))
    if (id) {
      toks.push({ k: 'id', v: id[0] })
      i += id[0].length
      continue
    }
    const three = src.slice(i, i + 3)
    const two = src.slice(i, i + 2)
    if (three === '===' || three === '!==') { toks.push({ k: 'op', v: three }); i += 3; continue }
    if (['==', '!=', '>=', '<=', '&&', '||'].includes(two)) { toks.push({ k: 'op', v: two }); i += 2; continue }
    if (ch === '(') { toks.push({ k: 'lp' }); i++; continue }
    if (ch === ')') { toks.push({ k: 'rp' }); i++; continue }
    if (ch === '.') { toks.push({ k: 'dot' }); i++; continue }
    if (ch === '!' || ch === '>' || ch === '<') { toks.push({ k: 'op', v: ch }); i++; continue }
    throw new Error(`unsupported token ${ch}`)
  }
  return toks
}

function depTruthy(v: unknown): boolean {
  if (Array.isArray(v)) return v.length > 0
  return !!v
}

function depCompare(op: string, a: unknown, b: unknown): boolean {
  const strictEq = a === b
  const looseEq = strictEq || (a != null && b != null && String(a) === String(b))
  switch (op) {
    case '===': return strictEq
    case '!==': return !strictEq
    case '==': return looseEq
    case '!=': return !looseEq
    default: {
      const na = Number(a)
      const nb = Number(b)
      const [x, y] = !Number.isNaN(na) && !Number.isNaN(nb) && a !== '' && b !== ''
        ? [na, nb]
        : [String(a), String(b)]
      if (op === '>') return x > y
      if (op === '<') return x < y
      if (op === '>=') return x >= y
      if (op === '<=') return x <= y
      throw new Error(`bad op ${op}`)
    }
  }
}

/** Returns true/false for supported expressions, null when unsupported. */
export function evalCondition(
  expr: string | undefined,
  values: Record<string, unknown>,
  parent?: Record<string, unknown>,
): boolean | null {
  if (!expr || !expr.trim()) return true
  let e = expr.trim()
  if (e.startsWith('fn:')) return null
  if (e.startsWith('eval:')) e = e.slice(5).trim()
  else if (/^[A-Za-z0-9_]+$/.test(e)) return depTruthy(values[e])
  try {
    const toks = depTokens(e)
    let pos = 0
    const peek = () => toks[pos]
    const parseOr = (): unknown => {
      let left = parseAnd()
      while (peek()?.k === 'op' && (peek() as { v: string }).v === '||') {
        pos++
        const right = parseAnd()
        left = depTruthy(left) || depTruthy(right)
      }
      return left
    }
    const parseAnd = (): unknown => {
      let left = parseCmp()
      while (peek()?.k === 'op' && (peek() as { v: string }).v === '&&') {
        pos++
        const right = parseCmp()
        left = depTruthy(left) && depTruthy(right)
      }
      return left
    }
    const parseCmp = (): unknown => {
      const left = parseUnary()
      const tk = peek()
      if (tk?.k === 'op' && ['===', '!==', '==', '!=', '>=', '<=', '>', '<'].includes((tk as { v: string }).v)) {
        pos++
        const right = parseUnary()
        return depCompare((tk as { v: string }).v, left, right)
      }
      return left
    }
    const parseUnary = (): unknown => {
      const tk = peek()
      if (tk?.k === 'op' && (tk as { v: string }).v === '!') {
        pos++
        return !depTruthy(parseUnary())
      }
      return parsePrimary()
    }
    const parsePrimary = (): unknown => {
      const tk = toks[pos++]
      if (!tk) throw new Error('unexpected end')
      if (tk.k === 'lp') {
        const v = parseOr()
        if (peek()?.k !== 'rp') throw new Error('expected )')
        pos++
        return v
      }
      if (tk.k === 'str' || tk.k === 'num') return tk.v
      if (tk.k === 'id') {
        if (tk.v === 'true') return true
        if (tk.v === 'false') return false
        if (tk.v === 'null' || tk.v === 'undefined') return null
        if (tk.v === 'doc' || tk.v === 'parent') {
          if (peek()?.k !== 'dot') throw new Error('expected . after ' + tk.v)
          pos++
          const fieldTok = toks[pos++]
          if (fieldTok?.k !== 'id') throw new Error('expected field name')
          // Function calls like doc.is_new() are unsupported.
          if (peek()?.k === 'lp') throw new Error('function calls unsupported')
          const src = tk.v === 'doc' ? values : (parent ?? values)
          return src[fieldTok.v]
        }
        throw new Error('unsupported identifier ' + tk.v)
      }
      throw new Error('unexpected token')
    }
    const out = parseOr()
    if (pos !== toks.length) return null
    return depTruthy(out)
  } catch {
    return null
  }
}

/** Legacy boolean wrapper: unsupported expressions default to true
 *  (Frappe hides a field only when its depends_on evaluates false). */
export function evalDepends(expr: string | undefined, values: Record<string, unknown>): boolean {
  return evalCondition(expr, values) ?? true
}

/* ------------------------------------------------------------------ */
/* Misc                                                                */
/* ------------------------------------------------------------------ */

export function docstatusLabel(docstatus: number | undefined): string {
  if (docstatus === 1) return 'Submitted'
  if (docstatus === 2) return 'Cancelled'
  return 'Draft'
}

export function docstatusClass(docstatus: number | undefined): string {
  if (docstatus === 1) return 'bg-surface-green-1 text-ink-green-7'
  if (docstatus === 2) return 'bg-surface-red-1 text-ink-red-7'
  return 'bg-surface-gray-2 text-ink-gray-5'
}

export function pluralize(count: number, word: string): string {
  return `${count} ${word}${count === 1 ? '' : 's'}`
}

export function deepClone<T>(v: T): T {
  if (v === undefined || v === null) return v
  return JSON.parse(JSON.stringify(v)) as T
}
