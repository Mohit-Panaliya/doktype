import type { DocField } from './api'
import { isTableField } from './utils'

export interface FieldColumn {
  /** fields assigned to this column, in order */
  fields: DocField[]
  /** width hint from a Column Break's `columns` value (1..3), else auto */
  width?: number
}

export interface FieldSection {
  key: string
  label: string
  collapsible: boolean
  /** true when Frappe marks the section collapsible via `collapsible` flag */
  collapsibleDependsOn?: string
  columns: FieldColumn[]
}

export interface FieldTab {
  key: string
  label: string
  sections: FieldSection[]
}

/**
 * Convert a flat DocType.fields array (with Tab Break / Section Break /
 * Column Break markers) into tabs → sections → columns.
 *
 * - No Tab Break → one tab (unnamed).
 * - No Section Break  an implicit section holding all fields.
 * - No Column Break → all fields go in column 1 (rendered 2-up by the form).
 */
function asRec(f: DocField): Record<string, unknown> {
  return f as unknown as Record<string, unknown>
}

export function planLayout(fields: DocField[]): FieldTab[] {
  const tabs: FieldTab[] = []
  let tab: FieldTab | null = null
  let section: FieldSection | null = null
  let column: FieldColumn | null = null
  let secSeq = 0

  const ensureTab = (): FieldTab => {
    if (!tab) {
      tab = { key: 'tab-default', label: '', sections: [] }
      tabs.push(tab)
    }
    return tab
  }
  const ensureSection = (): FieldSection => {
    const t = ensureTab()
    if (!section) {
      section = { key: `sec-${secSeq++}`, label: '', collapsible: false, columns: [] }
      t.sections.push(section)
    }
    return section
  }
  const ensureColumn = (): FieldColumn => {
    const s = ensureSection()
    if (!column) {
      column = { fields: [] }
      s.columns.push(column)
    }
    return column
  }

  for (const f of fields) {
    switch (f.fieldtype) {
      case 'Tab Break':
        tab = {
          key: `tab-${f.fieldname || secSeq++}`,
          label: f.label || (f.fieldname ? f.fieldname.replace(/_/g, ' ').replace(/\b\w/g, (c) => c.toUpperCase()) : 'Details'),
          sections: [],
        }
        tabs.push(tab)
        section = null
        column = null
        break
      case 'Section Break':
        ensureTab()
        section = {
          key: `sec-${f.fieldname || secSeq++}`,
          label: f.label || '',
          collapsible: asRec(f).collapsible === 1 || asRec(f).collapsible === true,
          collapsibleDependsOn:
            typeof asRec(f).collapsible_depends_on === 'string'
              ? (asRec(f).collapsible_depends_on as string)
              : undefined,
          columns: [],
        }
        tab!.sections.push(section)
        column = null
        break
      case 'Column Break': {
        const s = ensureSection()
        const w = Number(asRec(f).columns ?? 0)
        column = { fields: [], width: w > 0 && w < 4 ? w : undefined }
        s.columns.push(column)
        break
      }
      case 'Fold':
        // Fold is a marker; ignore it for rendering.
        break
      default: {
        const c = ensureColumn()
        c.fields.push(f)
        // Child tables always span the full row; a following data field should
        // not land inside the table's column in narrow layouts — the renderer
        // handles width, so nothing special is needed here.
        void isTableField(f)
      }
    }
  }

  const result = tabs.length ? tabs : []
  if (result.length === 0 && fields.length === 0) {
    return [{ key: 'tab-default', label: '', sections: [{ key: 'sec-empty', label: '', collapsible: false, columns: [{ fields: [] }] }] }]
  }
  return result
}
