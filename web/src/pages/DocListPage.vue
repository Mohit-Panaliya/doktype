<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { Button, Dialog, Select, TextInput } from '../ui'
import { paths } from '../router'
import PageHeader from '../components/PageHeader.vue'
import DocFieldInput from '../components/DocFieldInput.vue'
import StatusPill from '../components/StatusPill.vue'
import { ApiError, bulkUpdate, createDoc, deleteFilter, exportCsv, fetchFileBlob, getSavedFilters, getUserSettings, importCsv, listDocs, saveFilter, saveUserSettings, updateDoc, type Doc, type DocField, type DocType, type SavedFilter } from '../api'
import { ensureLoaded, flag } from '../store'
import { docstatusLabel, formatDateTime, formatNumber, isLayoutField, isTableField, NUMERIC_FIELD_TYPES, toText } from '../utils'
import { toast } from '../toast'

const props = defineProps<{ doctype: string }>()

const route = useRoute()
const router = useRouter()

const PAGE_SIZE = 20
const loading = ref(true)
const error = ref<string | null>(null)
const docType = ref<DocType | null>(null)
const rows = ref<Doc[]>([])
const query = ref('')
const page = ref(0)
const selected = ref<Record<string, boolean>>({})
const exporting = ref(false)
const importing = ref(false)
const importInput = ref<HTMLInputElement | null>(null)
const bulkField = ref('')
const bulkValue = ref('')
const bulkBusy = ref(false)
const filterField = ref('')
const filterValue = ref('')
const activeFilters = ref<string[][]>([])
const savedFilters = ref<SavedFilter[]>([])
const savingFilter = ref(false)
const viewMode = ref<'list' | 'kanban' | 'calendar' | 'gantt' | 'tree' | 'gallery' | 'map'>(
  route.query.view === 'kanban' ||
  route.query.view === 'calendar' ||
  route.query.view === 'gantt' ||
  route.query.view === 'tree' ||
  route.query.view === 'gallery' ||
  route.query.view === 'map'
    ? (route.query.view as 'kanban' | 'calendar' | 'gantt' | 'tree' | 'gallery' | 'map')
    : 'list',
)
const kanbanField = ref('')
const kanbanSettings = ref<Record<string, unknown>>({})
const kanbanSettingsLoadedFor = ref('')
let lastAppliedKanbanSetting: string | null = null
const dragName = ref<string | null>(null)
const dragOverCol = ref('')
const defaultViewApplied = ref(false)
const allowBulkEdit = computed(() => {
  const v = docType.value?.allow_bulk_edit
  return v !== 0 && v !== false
})
const calField = ref('')
const calCursor = ref(new Date())
const ganttCursor = ref(new Date())
const ganttStartField = ref('')
const ganttEndField = ref('')
const treeParentField = ref('')
const treeCollapsed = ref<Record<string, boolean>>({})
const groupField = ref('')
const groupRows = ref<Doc[]>([])
const galleryField = ref('')
const mapField = ref('')
const quickOpen = ref(false)
const quickSaving = ref(false)
const quickDoc = ref<Record<string, unknown>>({})
const galleryUrls = ref<Map<string, string>>(new Map())
const galleryPending = new Set<string>()

const doctypeParam = computed(() => props.doctype)

const titleField = computed(() => {
  const tf = docType.value?.title_field
  if (tf && docType.value?.fields?.some((f) => f.fieldname === tf)) return tf
  return 'name'
})

const headerLabel = computed(() => titleField.value === 'name' ? 'ID' : (labelFor(titleField.value) || titleField.value))

function labelFor(fieldname: string): string {
  const f = docType.value?.fields?.find((x) => x.fieldname === fieldname)
  return f?.label || ''
}

const listColumns = computed<DocField[]>(() => {
  const fields = (docType.value?.fields ?? []).filter(
    (f) => !isLayoutField(f) && !isTableField(f) && flag(f.in_list_view) && !flag(f.hidden) && f.fieldname !== 'name',
  )
  return fields.slice(0, 4)
})

const displayColumns = computed(() => {
  const cols: { fieldname: string; label: string }[] = [{ fieldname: 'name', label: 'ID' }]
  for (const f of listColumns.value) {
    if (f.fieldname === 'name') {
      cols[0] = { fieldname: 'name', label: f.label || 'Name' }
      continue
    }
    cols.push({ fieldname: f.fieldname, label: f.label || f.fieldname })
  }
  return cols
})

const kanbanFieldOptions = computed(() => {
  const opts = (docType.value?.fields ?? [])
    .filter((f) => f.fieldtype === 'Select')
    .map((f) => ({ label: f.label || f.fieldname, value: f.fieldname }))
  return [...opts, { label: 'Docstatus', value: '__docstatus' }]
})

const kanbanGroupField = computed(() => {
  const valid = kanbanFieldOptions.value.map((o) => o.value)
  if (kanbanField.value && valid.includes(kanbanField.value)) return kanbanField.value
  const selects = (docType.value?.fields ?? []).filter((f) => f.fieldtype === 'Select')
  const preferred = selects.find((f) => /status|state/i.test(f.fieldname)) ?? selects[0]
  return preferred?.fieldname ?? '__docstatus'
})

function kanbanValue(r: Doc): string {
  const gf = kanbanGroupField.value
  return gf === '__docstatus' ? String(Number(r.docstatus ?? 0)) : String(r[gf] ?? '')
}

const kanbanColumns = computed(() => {
  const gf = kanbanGroupField.value
  let defs: { value: string; label: string }[] = []
  if (gf === '__docstatus') {
    defs = [
      { value: '0', label: 'Draft' },
      { value: '1', label: 'Submitted' },
      { value: '2', label: 'Cancelled' },
    ]
  } else {
    const f = (docType.value?.fields ?? []).find((x) => x.fieldname === gf)
    defs = (f?.options ?? '').split('\n').map((s) => s.trim()).filter(Boolean)
      .map((s) => ({ value: s, label: s }))
  }
  const cols = defs.map((d) => ({ ...d, docs: rows.value.filter((r) => kanbanValue(r) === d.value) }))
  const known = new Set(defs.map((d) => d.value))
  const extra = rows.value.filter((r) => !known.has(kanbanValue(r)))
  if (extra.length) cols.push({ value: '', label: '(no value)', docs: extra })
  return cols
})

function cardLines(r: Doc): { label: string; value: string }[] {
  return listColumns.value
    .filter((f) => f.fieldname !== titleField.value && f.fieldname !== kanbanGroupField.value)
    .slice(0, 2)
    .map((f) => ({ label: f.label || f.fieldname, value: cellText(r, f.fieldname) }))
    .filter((l) => l.value && l.value !== '—')
}

function onCardDragStart(r: Doc) {
  dragName.value = r.name ? String(r.name) : null
}

async function onColumnDrop(colValue: string) {
  const gf = kanbanGroupField.value
  const name = dragName.value
  dragName.value = null
  dragOverCol.value = ''
  if (!name || gf === '__docstatus') return
  const row = rows.value.find((r) => String(r.name) === name)
  if (!row || String(row[gf] ?? '') === colValue) return
  try {
    await updateDoc(doctypeParam.value, name, { [gf]: colValue })
    toast.success(`${name} moved to ${colValue || '(no value)'}`)
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Could not move card')
  }
  await load()
}

watch(viewMode, () => {
  page.value = 0
  void load()
})

watch(kanbanField, (v) => {
  if (!v || v === lastAppliedKanbanSetting) {
    lastAppliedKanbanSetting = null
    return
  }
  const merged = { ...kanbanSettings.value, kanban_group_by: v }
  kanbanSettings.value = merged
  void saveUserSettings(doctypeParam.value, merged).catch((e) => {
    toast.error(e instanceof ApiError ? e.message : 'Could not save kanban settings')
  })
})

const groupFieldOptions = computed(() =>
  (docType.value?.fields ?? [])
    .filter((f) => f.fieldtype === 'Select')
    .map((f) => ({ label: f.label || f.fieldname, value: f.fieldname })),
)

const grouping = computed(
  () =>
    viewMode.value === 'list' &&
    groupField.value !== '' &&
    groupFieldOptions.value.some((o) => o.value === groupField.value),
)

const groupCounts = computed(() => {
  if (!grouping.value) return []
  const f = (docType.value?.fields ?? []).find((x) => x.fieldname === groupField.value)
  const values = (f?.options ?? '')
    .split('\n')
    .map((s) => s.trim())
    .filter(Boolean)
  const counts = new Map<string, number>()
  for (const r of groupRows.value) {
    const v = String(r[groupField.value] ?? '')
    counts.set(v, (counts.get(v) ?? 0) + 1)
  }
  const out = values.map((v) => ({ value: v, label: v, count: counts.get(v) ?? 0 }))
  for (const [v, count] of counts) {
    if (!values.includes(v)) out.push({ value: v, label: v || '(empty)', count })
  }
  return out
})

const activeGroupValue = computed(() => {
  const hit = activeFilters.value.find((x) => x[0] === groupField.value)
  return hit ? String(hit[2] ?? '') : ''
})

function toggleGroupFilter(value: string) {
  const f = groupField.value
  const wasActive = activeGroupValue.value === value
  activeFilters.value = activeFilters.value.filter((x) => x[0] !== f)
  if (!wasActive) {
    activeFilters.value = [...activeFilters.value, [f, '=', value]]
  }
  page.value = 0
  void load()
}

watch(groupField, () => {
  page.value = 0
  void load()
})

function expandAllTree() {
  treeCollapsed.value = {}
}

function collapseAllTree() {
  const pf = treeParent.value
  if (!pf) return
  const next: Record<string, boolean> = {}
  for (const r of rows.value) {
    const parent = r[pf] ? String(r[pf]) : ''
    if (parent) next[parent] = true
  }
  treeCollapsed.value = next
}

const galleryFieldOptions = computed(() => {
  const fields = docType.value?.fields ?? []
  const named = fields.find((f) => f.fieldname === 'image')
  const images = fields.filter((f) => f.fieldtype === 'Image' || f.fieldtype === 'Attach Image')
  const attaches = fields.filter((f) => f.fieldtype === 'Attach')
  const seen = new Set<string>()
  return [...(named ? [named] : []), ...images, ...attaches]
    .filter((f) => !seen.has(f.fieldname) && seen.add(f.fieldname))
    .map((f) => ({ label: f.label || f.fieldname, value: f.fieldname }))
})

const galleryGroupField = computed(() => {
  const valid = galleryFieldOptions.value.map((o) => o.value)
  if (galleryField.value && valid.includes(galleryField.value)) return galleryField.value
  return valid[0] ?? ''
})

function galleryKey(r: Doc): string {
  return `${doctypeParam.value}:${String(r.name ?? '')}:${galleryGroupField.value}`
}

async function resolveGalleryImages() {
  if (viewMode.value !== 'gallery') return
  const gf = galleryGroupField.value
  if (!gf) return
  for (const r of rows.value) {
    const raw = r[gf]
    if (typeof raw !== 'string' || !raw) continue
    const key = galleryKey(r)
    if (galleryUrls.value.has(key) || galleryPending.has(key)) continue
    galleryPending.add(key)
    try {
      const blob = await fetchFileBlob(raw)
      galleryUrls.value.set(key, URL.createObjectURL(blob))
    } catch {
      // no readable image — the placeholder icon stands in
    } finally {
      galleryPending.delete(key)
    }
  }
}

function revokeGalleryUrls() {
  for (const u of galleryUrls.value.values()) URL.revokeObjectURL(u)
  galleryUrls.value = new Map()
  galleryPending.clear()
}

watch([rows, galleryGroupField, viewMode], () => void resolveGalleryImages())
onUnmounted(revokeGalleryUrls)

const mapFieldOptions = computed(() =>
  (docType.value?.fields ?? [])
    .filter((f) => f.fieldtype === 'Geolocation')
    .map((f) => ({ label: f.label || f.fieldname, value: f.fieldname })),
)

const mapGroupField = computed(() => {
  const valid = mapFieldOptions.value.map((o) => o.value)
  if (mapField.value && valid.includes(mapField.value)) return mapField.value
  return valid[0] ?? ''
})

interface MapPin {
  row: Doc
  lat: number
  lng: number
  left: number
  top: number
  label: string
}

/// Geolocation values arrive as {lat, lng} objects, JSON strings of them,
/// or GeoJSON points ({coordinates: [lng, lat]}); accept all three.
function parseGeo(value: unknown): { lat: number; lng: number } | null {
  let v: unknown = value
  if (typeof v === 'string') {
    try {
      v = JSON.parse(v)
    } catch {
      return null
    }
  }
  if (!v || typeof v !== 'object') return null
  const o = v as Record<string, unknown>
  let lat = Number(o.lat ?? o.latitude ?? '')
  let lng = Number(o.lng ?? o.lon ?? o.longitude ?? '')
  if ((!Number.isFinite(lat) || !Number.isFinite(lng)) && Array.isArray(o.coordinates)) {
    lng = Number(o.coordinates[0])
    lat = Number(o.coordinates[1])
  }
  if (!Number.isFinite(lat) || !Number.isFinite(lng)) return null
  if (lat < -90 || lat > 90 || lng < -180 || lng > 180) return null
  return { lat, lng }
}

const mapPins = computed<MapPin[]>(() => {
  const gf = mapGroupField.value
  if (!gf) return []
  const pins: MapPin[] = []
  for (const r of rows.value) {
    const geo = parseGeo(r[gf])
    if (!geo) continue
    pins.push({
      row: r,
      ...geo,
      left: ((geo.lng + 180) / 360) * 100,
      top: ((90 - geo.lat) / 180) * 100,
      label: cellText(r, titleField.value),
    })
  }
  return pins
})

const calFieldOptions = computed(() => {
  const dates = (docType.value?.fields ?? [])
    .filter((f) => f.fieldtype === 'Date' || f.fieldtype === 'Datetime')
    .map((f) => ({ label: f.label || f.fieldname, value: f.fieldname }))
  return [...dates, { label: 'Creation', value: 'creation' }]
})

const calGroupField = computed(() => {
  const valid = calFieldOptions.value.map((o) => o.value)
  if (calField.value && valid.includes(calField.value)) return calField.value
  const dates = (docType.value?.fields ?? []).filter(
    (f) => f.fieldtype === 'Date' || f.fieldtype === 'Datetime',
  )
  const preferred =
    dates.find((f) => /date|due|event|start|posting|schedule/i.test(f.fieldname)) ?? dates[0]
  return preferred?.fieldname ?? 'creation'
})

function calKey(d: Date): string {
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`
}

function rowDateKey(r: Doc): string {
  const v = r[calGroupField.value]
  return v == null ? '' : String(v).slice(0, 10)
}

const calCells = computed(() => {
  const y = calCursor.value.getFullYear()
  const m = calCursor.value.getMonth()
  const first = new Date(y, m, 1)
  const offset = (first.getDay() + 6) % 7 // Monday-start weeks
  const start = new Date(y, m, 1 - offset)
  const today = calKey(new Date())
  return Array.from({ length: 42 }, (_, i) => {
    const d = new Date(start.getFullYear(), start.getMonth(), start.getDate() + i)
    const key = calKey(d)
    return {
      key,
      day: d.getDate(),
      inMonth: d.getMonth() === m,
      isToday: key === today,
      docs: rows.value.filter((r) => rowDateKey(r) === key),
    }
  })
})

const calTitle = computed(() =>
  calCursor.value.toLocaleDateString(undefined, { month: 'long', year: 'numeric' }),
)

function calNav(months: number) {
  const d = new Date(calCursor.value)
  d.setMonth(d.getMonth() + months)
  calCursor.value = d
}

function calGoToday() {
  calCursor.value = new Date()
}

watch([calCursor, calField], () => {
  if (viewMode.value === 'calendar') {
    page.value = 0
    void load()
  }
})

const ganttStart = computed(() => {
  const valid = calFieldOptions.value.map((o) => o.value)
  if (ganttStartField.value && valid.includes(ganttStartField.value)) return ganttStartField.value
  const dates = (docType.value?.fields ?? []).filter(
    (f) => f.fieldtype === 'Date' || f.fieldtype === 'Datetime',
  )
  const preferred =
    dates.find((f) => /start|from|begin/i.test(f.fieldname)) ??
    dates.find((f) => /date|due/i.test(f.fieldname)) ??
    dates[0]
  return preferred?.fieldname ?? 'creation'
})

const ganttEndOptions = computed(() => {
  const dates = (docType.value?.fields ?? [])
    .filter((f) => f.fieldtype === 'Date' || f.fieldtype === 'Datetime')
    .map((f) => ({ label: f.label || f.fieldname, value: f.fieldname }))
  return [...dates, { label: '(point)', value: '__none' }]
})

const ganttEnd = computed(() => {
  if (ganttEndField.value === '__none') return ''
  const valid = ganttEndOptions.value.map((o) => o.value)
  if (ganttEndField.value && valid.includes(ganttEndField.value) && ganttEndField.value !== ganttStart.value) {
    return ganttEndField.value
  }
  const dates = (docType.value?.fields ?? []).filter(
    (f) =>
      (f.fieldtype === 'Date' || f.fieldtype === 'Datetime') && f.fieldname !== ganttStart.value,
  )
  const preferred = dates.find((f) => /end|until/i.test(f.fieldname) || /(^|_)to($|_)/.test(f.fieldname))
  return preferred?.fieldname ?? ''
})

function parseDay(v: unknown): number | null {
  const s = v == null ? '' : String(v).slice(0, 10)
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(s)
  if (!m) return null
  return Date.UTC(Number(m[1]), Number(m[2]) - 1, Number(m[3]))
}

const ganttWindow = computed(() => {
  const y = ganttCursor.value.getFullYear()
  const m = ganttCursor.value.getMonth()
  const winStart = Date.UTC(y, m, 1)
  const winEnd = Date.UTC(y, m + 1, 0)
  const totalDays = Math.round((winEnd - winStart) / 86400000) + 1
  return { winStart, winEnd, totalDays }
})

const ganttTitle = computed(() =>
  ganttCursor.value.toLocaleDateString(undefined, { month: 'long', year: 'numeric' }),
)

const ganttBars = computed(() => {
  const { winStart, winEnd, totalDays } = ganttWindow.value
  const bars: { row: Doc; label: string; leftPct: number; widthPct: number; start: number }[] = []
  for (const row of rows.value) {
    const s = parseDay(row[ganttStart.value])
    if (s == null) continue
    let e = ganttEnd.value ? parseDay(row[ganttEnd.value]) : null
    if (e == null || e < s) e = s
    if (e < winStart || s > winEnd) continue
    const visStart = Math.max(s, winStart)
    const visEnd = Math.min(e, winEnd)
    bars.push({
      row,
      label: cellText(row, titleField.value),
      leftPct: ((visStart - winStart) / 86400000 / totalDays) * 100,
      widthPct: (((visEnd - visStart) / 86400000 + 1) / totalDays) * 100,
      start: s,
    })
  }
  bars.sort((a, b) => a.start - b.start || a.label.localeCompare(b.label))
  return bars
})

function ganttNav(months: number) {
  const d = new Date(ganttCursor.value)
  d.setMonth(d.getMonth() + months)
  ganttCursor.value = d
}

function ganttGoToday() {
  ganttCursor.value = new Date()
}

watch(ganttCursor, () => {
  if (viewMode.value === 'gantt') {
    page.value = 0
    void load()
  }
})

watch(ganttStartField, () => {
  if (viewMode.value === 'gantt') {
    page.value = 0
    void load()
  }
})

const treeParentOptions = computed(() => {
  const dtName = doctypeParam.value
  return (docType.value?.fields ?? [])
    .filter((f) => f.fieldtype === 'Link' && (f.options ?? '') === dtName)
    .map((f) => ({ label: f.label || f.fieldname, value: f.fieldname }))
})

const treeParent = computed(() => {
  const valid = treeParentOptions.value.map((o) => o.value)
  if (treeParentField.value && valid.includes(treeParentField.value)) return treeParentField.value
  const fields = (docType.value?.fields ?? []).filter(
    (f) => f.fieldtype === 'Link' && (f.options ?? '') === doctypeParam.value,
  )
  const preferred = fields.find((f) => /parent/i.test(f.fieldname)) ?? fields[0]
  return preferred?.fieldname ?? ''
})

interface TreeNode {
  row: Doc
  id: string
  depth: number
  hasChildren: boolean
  collapsed: boolean
}

const treeNodes = computed<TreeNode[]>(() => {
  const pf = treeParent.value
  if (!pf) return []
  const byId = new Map<string, Doc>()
  for (const r of rows.value) if (r.name) byId.set(String(r.name), r)
  const children = new Map<string, Doc[]>()
  const roots: Doc[] = []
  for (const r of rows.value) {
    const parent = r[pf] == null || r[pf] === '' ? '' : String(r[pf])
    if (!parent || parent === String(r.name) || !byId.has(parent)) {
      roots.push(r)
    } else {
      const list = children.get(parent) ?? []
      list.push(r)
      children.set(parent, list)
    }
  }
  const byLabel = (a: Doc, b: Doc) =>
    cellText(a, titleField.value).localeCompare(cellText(b, titleField.value))
  roots.sort(byLabel)
  for (const list of children.values()) list.sort(byLabel)
  const out: TreeNode[] = []
  const visited = new Set<string>()
  const walk = (row: Doc, depth: number, hidden = false) => {
    const id = String(row.name ?? '')
    if (!id || visited.has(id)) return
    visited.add(id)
    const kids = children.get(id) ?? []
    const collapsed = !!treeCollapsed.value[id]
    if (!hidden) out.push({ row, id, depth, hasChildren: kids.length > 0, collapsed })
    for (const kid of kids) walk(kid, depth + 1, hidden || collapsed)
  }
  for (const root of roots) walk(root, 0)
  // Cycle leftovers (parent loops): surface them flat at the end.
  for (const r of rows.value) {
    const id = String(r.name ?? '')
    if (id && !visited.has(id)) {
      visited.add(id)
      out.push({ row: r, id, depth: 0, hasChildren: false, collapsed: false })
    }
  }
  return out
})

function toggleTreeNode(id: string) {
  treeCollapsed.value = { ...treeCollapsed.value, [id]: !treeCollapsed.value[id] }
}

watch(treeParentOptions, () => {
  treeCollapsed.value = {}
})

void headerLabel

const hasDocstatusColumn = computed(() => displayColumns.value.some((c) => c.fieldname === 'docstatus'))

const startIndex = computed(() => page.value * PAGE_SIZE)
const rangeStart = computed(() => (rows.value.length ? startIndex.value + 1 : 0))
const rangeEnd = computed(() => startIndex.value + rows.value.length)
const hasNext = computed(() => rows.value.length === PAGE_SIZE)

const selectedNames = computed(() => Object.keys(selected.value).filter((k) => selected.value[k]))
const allSelectedOnPage = computed(() => rows.value.length > 0 && rows.value.every((r) => r.name && selected.value[r.name]))

function filtersFor(q: string): unknown {
  const out: unknown[] = []
  if (q) out.push([titleField.value, 'like', `%${q}%`])
  out.push(...activeFilters.value)
  return out.length ? out : undefined
}

const filterFields = computed(() =>
  (docType.value?.fields ?? [])
    .filter(
      (f) =>
        !isLayoutField(f) &&
        !isTableField(f) &&
        !flag(f.hidden) &&
        (flag(f.in_standard_filter) || flag(f.in_filter)),
    )
    .slice(0, 40),
)

const fieldOptions = (fields: DocField[]) => fields.map((f) => ({ label: f.label || f.fieldname, value: f.fieldname }))

const filterFieldOptions = computed(() => fieldOptions(filterFields.value))

function addFilter() {
  const field = filterField.value
  const value = filterValue.value.trim()
  if (!field || !value) return
  activeFilters.value = [...activeFilters.value, [field, '=', value]]
  filterValue.value = ''
  page.value = 0
  void load()
}

function removeFilter(index: number) {
  activeFilters.value = activeFilters.value.filter((_, i) => i !== index)
  page.value = 0
  void load()
}

async function loadSavedFilters() {
  try {
    savedFilters.value = await getSavedFilters(doctypeParam.value)
  } catch {
    savedFilters.value = []
  }
}

function savedLabel(sf: SavedFilter): string {
  if (sf.filter_name) return sf.filter_name
  try {
    const parsed = JSON.parse(sf.filters) as unknown
    return Array.isArray(parsed) ? `${parsed.length} filter${parsed.length === 1 ? '' : 's'}` : 'Saved filter'
  } catch {
    return 'Saved filter'
  }
}

function applySaved(sf: SavedFilter) {
  try {
    const parsed = JSON.parse(sf.filters) as unknown
    if (!Array.isArray(parsed)) return
    activeFilters.value = parsed.map((row) => (Array.isArray(row) ? row.map(String) : [String(row)]))
    page.value = 0
    void load()
  } catch {
    toast.error('Saved filter is corrupt')
  }
}

async function saveCurrentFilter() {
  if (!activeFilters.value.length || savingFilter.value) return
  const label = window.prompt('Filter name', activeFilters.value.map((f) => f.join(' ')).join(' & '))
  if (label === null) return
  savingFilter.value = true
  try {
    await saveFilter(doctypeParam.value, activeFilters.value, label.trim())
    await loadSavedFilters()
    toast.success('Filter saved')
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Could not save filter')
  } finally {
    savingFilter.value = false
  }
}

async function removeSaved(sf: SavedFilter) {
  try {
    await deleteFilter(sf.name)
    savedFilters.value = savedFilters.value.filter((row) => row.name !== sf.name)
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Could not delete filter')
  }
}

async function load() {
  const name = doctypeParam.value
  if (!name) return
  loading.value = true
  error.value = null
  try {
    if (!docType.value || docType.value.name !== name) {
      docType.value = await ensureLoaded(name)
    }
    if (!route.query.view && !defaultViewApplied.value && docType.value) {
      // Frappe default_view: open the DocType in its default list view.
      defaultViewApplied.value = true
      const dv = String(docType.value.default_view || '').toLowerCase()
      if (dv === 'kanban') viewMode.value = 'kanban'
      else if (dv === 'calendar') viewMode.value = 'calendar'
      else if (dv === 'gantt') viewMode.value = 'gantt'
      else if (dv === 'tree') viewMode.value = 'tree'
      else if (dv === 'gallery') viewMode.value = 'gallery'
      else if (dv === 'map') viewMode.value = 'map'
    }
    // Singles have exactly one document (named after the DocType): the
    // Desk opens its form directly, like Frappe (no list).
    if (docType.value && flag(docType.value.issingle)) {
      router.replace(paths.docForm(name, name))
      return
    }
    void loadSavedFilters()
    if (kanbanSettingsLoadedFor.value !== name) {
      kanbanSettingsLoadedFor.value = name
      try {
        const saved = await getUserSettings(name)
        kanbanSettings.value = saved
        const groupBy = saved.kanban_group_by
        if (
          typeof groupBy === 'string' &&
          groupBy &&
          kanbanFieldOptions.value.some((o) => o.value === groupBy)
        ) {
          lastAppliedKanbanSetting = groupBy
          kanbanField.value = groupBy
        }
      } catch {
        // settings are a convenience; the computed default still applies
      }
    }
    const wide = viewMode.value !== 'list'
    let listFilters = filtersFor(query.value.trim())
    let orderBy = 'modified desc'
    if (viewMode.value === 'gantt') {
      const gf = ganttStart.value
      const f = (docType.value?.fields ?? []).find((x) => x.fieldname === gf)
      const y = ganttCursor.value.getFullYear()
      const m = ganttCursor.value.getMonth()
      const winEndDate = new Date(y, m + 1, 0)
      const endBound =
        f?.fieldtype === 'Datetime' || gf === 'creation'
          ? `${calKey(winEndDate)} 23:59:59`
          : calKey(winEndDate)
      const base = Array.isArray(listFilters) ? listFilters : []
      listFilters = [...base, [gf, '<=', endBound]]
      orderBy = `${gf} desc`
    }
    if (viewMode.value === 'calendar') {
      const cells = calCells.value
      const gf = calGroupField.value
      const f = (docType.value?.fields ?? []).find((x) => x.fieldname === gf)
      const endBound =
        f?.fieldtype === 'Datetime' || gf === 'creation' ? `${cells[41].key} 23:59:59` : cells[41].key
      const base = Array.isArray(listFilters) ? listFilters : []
      listFilters = [...base, [gf, '>=', cells[0].key], [gf, '<=', endBound]]
    }
    const data = await listDocs(name, {
      limit_start: wide ? 0 : page.value * PAGE_SIZE,
      limit_page_length: wide ? 500 : PAGE_SIZE,
      order_by: orderBy,
      filters: listFilters,
      // Gallery/Map read fields that are usually not in_list_view (image /
      // geolocation), which the default list projection would omit.
      ...(viewMode.value === 'gallery' || viewMode.value === 'map' ? { fields: ['*'] } : {}),
    })
    rows.value = data
    selected.value = {}
    if (grouping.value) {
      try {
        groupRows.value = await listDocs(name, {
          limit_start: 0,
          limit_page_length: 500,
          order_by: 'modified desc',
          filters: filtersFor(query.value.trim()),
        })
      } catch {
        groupRows.value = []
      }
    } else {
      groupRows.value = []
    }
  } catch (e) {
    const msg = e instanceof ApiError ? e.message : 'Failed to load records'
    error.value = msg
    toast.error(msg)
    rows.value = []
  } finally {
    loading.value = false
  }
}

watch(doctypeParam, () => {
  kanbanSettingsLoadedFor.value = ''
  kanbanSettings.value = {}
  revokeGalleryUrls()
  docType.value = null
  page.value = 0
  query.value = ''
  activeFilters.value = []
  savedFilters.value = []
  filterField.value = ''
  filterValue.value = ''
  load()
})

let searchTimer: number | undefined
watch(query, () => {
  window.clearTimeout(searchTimer)
  searchTimer = window.setTimeout(() => {
    page.value = 0
    load()
  }, 300)
})

function openRow(d: Doc) {
  router.push(paths.docForm(doctypeParam.value, String(d.name)))
}

/// Frappe QuickEntryForm eligibility (form/quick_entry.js): the DocType
/// must opt in via `quick_entry`; dialog fields are
/// `(reqd || allow_in_quick_entry) && !read_only && !is_virtual`, Tab
/// Breaks excluded; a mandatory child Table or an empty field set falls
/// back to the full form. Prompt autoname prepends a `__newname` field.
const quickEntryFields = computed<DocField[] | null>(() => {
  const meta = docType.value
  if (!meta || !flag(meta.quick_entry)) return null
  if ((meta.fields ?? []).some((f) => f.fieldtype === 'Table' && flag(f.reqd))) return null
  const fields = (meta.fields ?? []).filter(
    (f) =>
      (flag(f.reqd) || flag(f.allow_in_quick_entry)) &&
      !flag(f.read_only) &&
      !flag(f.is_virtual) &&
      f.fieldtype !== 'Tab Break' &&
      !isLayoutField(f) &&
      !isTableField(f),
  )
  if (!fields.length) return null
  const out = [...fields]
  if (String(meta.autoname ?? '').toLowerCase() === 'prompt') {
    out.unshift({ fieldname: '__newname', fieldtype: 'Data', label: `${meta.name} Name`, reqd: 1 })
  }
  return out
})

function openQuickEntry(): boolean {
  const fields = quickEntryFields.value
  if (!fields) return false
  const doc: Record<string, unknown> = {}
  for (const f of fields) {
    if (f.default !== undefined && f.default !== null && typeof f.default !== 'object') {
      doc[f.fieldname] = f.default
    }
  }
  quickDoc.value = doc
  quickOpen.value = true
  return true
}

async function saveQuickEntry() {
  const fields = quickEntryFields.value
  if (!fields) return
  quickSaving.value = true
  try {
    const payload: Record<string, unknown> = {}
    for (const f of fields) {
      if (f.fieldname === '__newname') continue
      const v = quickDoc.value[f.fieldname]
      if (v !== undefined && v !== null && v !== '') payload[f.fieldname] = v
    }
    const newName = quickDoc.value.__newname
    if (typeof newName === 'string' && newName.trim()) payload.name = newName.trim()
    await createDoc(doctypeParam.value, payload)
    quickOpen.value = false
    toast.success(`${doctypeParam.value} saved`)
    void load()
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Could not save')
  } finally {
    quickSaving.value = false
  }
}

function editInFullPage() {
  quickOpen.value = false
  router.push(paths.docNew(doctypeParam.value))
}

function newDoc() {
  if (openQuickEntry()) return
  router.push(paths.docNew(doctypeParam.value))
}

function prevPage() {
  if (page.value === 0) return
  page.value--
  load()
}
function nextPage() {
  if (!hasNext.value) return
  page.value++
  load()
}

function toggleAll(ev: Event) {
  const on = (ev.target as HTMLInputElement).checked
  const next: Record<string, boolean> = {}
  if (on) for (const r of rows.value) if (r.name) next[r.name] = true
  selected.value = next
}

function toggleOne(name: string | undefined, ev: Event) {
  if (!name) return
  selected.value = { ...selected.value, [name]: (ev.target as HTMLInputElement).checked }
}

function cellText(row: Doc, fieldname: string): string {
  const v = row[fieldname]
  if (v === null || v === undefined || v === '') {
    // Fall back to the title field when showing the ID column.
    if (fieldname === 'name' && titleField.value !== 'name') return toText(row[titleField.value]) || '—'
    return '—'
  }
  if (typeof v === 'boolean') return v ? 'Yes' : 'No'
  if (Array.isArray(v)) return `[${v.length} rows]`
  if (typeof v === 'object') return toText(v)
  const field = docType.value?.fields?.find((x) => x.fieldname === fieldname)
  if (field && NUMERIC_FIELD_TYPES.has(field.fieldtype)) {
    const text = formatNumber(v, field.fieldtype, field.precision)
    if (text !== '') return text
  }
  return String(v)
}

const bulkFields = computed<DocField[]>(() =>
  (docType.value?.fields ?? []).filter(
    (f) =>
      !isLayoutField(f) &&
      !isTableField(f) &&
      !flag(f.hidden) &&
      !flag(f.read_only) &&
      f.allow_bulk_edit !== 0 &&
      f.allow_bulk_edit !== false &&
      f.fieldname !== 'name',
  ),
)

const bulkFieldOptions = computed(() => fieldOptions(bulkFields.value))

async function applyBulkEdit() {
  const names = selectedNames.value
  if (!names.length || !bulkField.value || bulkBusy.value) return
  bulkBusy.value = true
  try {
    const result = await bulkUpdate(doctypeParam.value, names, bulkField.value, bulkValue.value)
    if (result.failed > 0) {
      const first = result.errors[0]
      toast.error(
        `Updated ${result.updated}, ${result.failed} failed${first ? ` (${first.name}: ${first.error})` : ''}`,
      )
    } else {
      toast.success(`Updated ${result.updated} ${result.updated === 1 ? 'record' : 'records'}`)
    }
    bulkValue.value = ''
    await load()
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Bulk edit failed')
  } finally {
    bulkBusy.value = false
  }
}

function saveBlob(blob: Blob, fileName: string) {
  const url = URL.createObjectURL(blob)
  const a = document.createElement('a')
  a.href = url
  a.download = fileName
  document.body.appendChild(a)
  a.click()
  a.remove()
  URL.revokeObjectURL(url)
}

async function doExport() {
  if (exporting.value) return
  exporting.value = true
  try {
    const fields = new Set(displayColumns.value.map((c) => c.fieldname))
    fields.add('modified')
    fields.add('docstatus')
    const { blob, fileName, rows: count } = await exportCsv(doctypeParam.value, {
      fields: [...fields],
      filters: filtersFor(query.value.trim()),
    })
    saveBlob(blob, fileName)
    toast.success(`Exported ${count} ${count === 1 ? 'row' : 'rows'}`)
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Export failed')
  } finally {
    exporting.value = false
  }
}

function pickImportFile() {
  importInput.value?.click()
}

async function onImportFile(ev: Event) {
  const input = ev.target as HTMLInputElement
  const file = input.files?.[0]
  input.value = ''
  if (!file || importing.value) return
  importing.value = true
  try {
    const summary = await importCsv(doctypeParam.value, await file.text())
    if (summary.failed > 0) {
      const first = summary.errors[0]
      toast.error(
        `Imported ${summary.success}, ${summary.failed} failed${first ? ` (row ${first.row}: ${first.error})` : ''}`,
      )
    } else {
      toast.success(`Imported ${summary.success} ${summary.success === 1 ? 'row' : 'rows'}`)
    }
    if (summary.ignored_columns.length) {
      toast.info(`Ignored columns: ${summary.ignored_columns.join(', ')}`)
    }
    await load()
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Import failed')
  } finally {
    importing.value = false
  }
}

function isCheckColumn(fieldname: string): boolean {
  const f = docType.value?.fields?.find((x) => x.fieldname === fieldname)
  return f?.fieldtype === 'Check'
}

onMounted(load)
</script>

<template>
  <div>
    <PageHeader
      :title="doctypeParam"
      :breadcrumbs="[{ label: 'DocTypes', to: '/doctypes' }, { label: doctypeParam, to: `/doctypes/${doctypeParam}` }, { label: 'List' }]"
      :subtitle="docType?.description || (docType ? `Records stored in ${docType.name}` : 'Loading…')"
    >
      <template #badges>
        <StatusPill v-if="docType && flag(docType.is_submittable)" kind="indigo" :dot="false" label="Submittable" />
        <StatusPill v-if="docType && flag(docType.istable)" kind="blue" :dot="false" label="Child Table" />
      </template>
      <template #actions>
        <div class="w-56">
          <TextInput
            v-model="query"
            size="sm"
            variant="subtle"
            :placeholder="`Search by ${titleField === 'name' ? 'name' : labelFor(titleField) || titleField}…`"
          >
            <template #prefix>
              <span class="lucide-search size-4 text-ink-gray-5" />
            </template>
          </TextInput>
        </div>
        <Button theme="gray" :variant="viewMode === 'list' ? 'solid' : 'subtle'" size="sm" icon-left="lucide-list" label="List" @click="viewMode = 'list'" />
        <Button theme="gray" :variant="viewMode === 'kanban' ? 'solid' : 'subtle'" size="sm" icon-left="lucide-layout-grid" label="Kanban" @click="viewMode = 'kanban'" />
        <Button theme="gray" :variant="viewMode === 'calendar' ? 'solid' : 'subtle'" size="sm" icon-left="lucide-calendar" label="Calendar" @click="viewMode = 'calendar'" />
        <Button theme="gray" :variant="viewMode === 'gantt' ? 'solid' : 'subtle'" size="sm" icon-left="lucide-chart-gantt" label="Gantt" @click="viewMode = 'gantt'" />
        <Button theme="gray" :variant="viewMode === 'tree' ? 'solid' : 'subtle'" size="sm" icon-left="lucide-list-tree" label="Tree" @click="viewMode = 'tree'" />
        <Button theme="gray" :variant="viewMode === 'gallery' ? 'solid' : 'subtle'" size="sm" icon-left="lucide-image" label="Gallery" @click="viewMode = 'gallery'" />
        <Button theme="gray" :variant="viewMode === 'map' ? 'solid' : 'subtle'" size="sm" icon-left="lucide-map-pin" label="Map" @click="viewMode = 'map'" />
        <Button
          theme="gray"
          variant="subtle"
          size="sm"
          icon-left="lucide-arrow-down"
          :label="exporting ? 'Exporting…' : 'Export CSV'"
          :disabled="exporting || loading"
          @click="doExport"
        />
        <Button
          theme="gray"
          variant="subtle"
          size="sm"
          icon-left="lucide-arrow-up"
          :label="importing ? 'Importing…' : 'Import CSV'"
          :disabled="importing"
          @click="pickImportFile"
        />
        <input
          ref="importInput"
          type="file"
          accept=".csv,text/csv"
          class="hidden"
          @change="onImportFile"
        />
        <Button
          theme="gray"
          variant="subtle"
          size="sm"
          icon-left="lucide-sliders-horizontal"
          label="DocType"
          @click="router.push(paths.builder(doctypeParam))"
        />
        <Button
          v-if="!flag(docType?.in_create)"
          theme="gray"
          variant="solid"
          size="sm"
          icon-left="lucide-plus"
          :label="`Add ${doctypeParam}`"
          @click="newDoc"
        />
      </template>
    </PageHeader>

    <div class="mx-auto w-full max-w-[1400px] px-6 py-5">
      <div
        v-if="selectedNames.length && allowBulkEdit"
        class="mb-2 flex flex-wrap items-center gap-2 rounded-6 border border-outline-gray-2 bg-surface-gray-1 px-3 py-2"
      >
        <span class="text-sm font-medium text-ink-gray-8">
          {{ selectedNames.length }} selected · Bulk edit
        </span>
        <div class="min-w-[160px]">
          <Select v-model="bulkField" size="sm" :options="bulkFieldOptions" placeholder="Choose field…" />
        </div>
        <div class="w-48">
          <TextInput v-model="bulkValue" size="sm" variant="outline" placeholder="New value" @keydown.enter.prevent="applyBulkEdit" />
        </div>
        <Button theme="gray" variant="solid" size="sm" label="Apply" :disabled="!bulkField || bulkBusy" :loading="bulkBusy" @click="applyBulkEdit" />
        <Button theme="gray" variant="subtle" size="sm" label="Clear" @click="selected = {}" />
      </div>
      <div class="mb-2 flex flex-wrap items-center gap-2 rounded-6 border border-outline-gray-1 bg-surface-base px-3 py-2">
        <span class="text-sm font-medium text-ink-gray-5">Filters</span>
        <span class="mx-1 h-4 w-px bg-surface-gray-3"></span>
        <span class="text-sm font-medium text-ink-gray-5">Group by</span>
        <div class="min-w-[130px]">
          <Select v-model="groupField" size="sm" :options="groupFieldOptions" placeholder="None" />
        </div>
        <div class="min-w-[150px]">
          <Select v-model="filterField" size="sm" :options="filterFieldOptions" placeholder="Choose field…" />
        </div>
        <div class="w-44">
          <TextInput v-model="filterValue" size="sm" variant="outline" placeholder="Value" @keydown.enter.prevent="addFilter" />
        </div>
        <Button theme="gray" variant="subtle" size="sm" label="Add filter" :disabled="!filterField || !filterValue.trim()" @click="addFilter" />
        <span
          v-for="(f, i) in activeFilters"
          :key="'af' + i"
          class="inline-flex items-center gap-1 rounded-full border border-outline-gray-2 bg-surface-gray-2 px-2 py-0.5 text-xs text-ink-gray-8"
        >
          {{ labelFor(f[0]) || f[0] }} = {{ f[2] }}
          <button class="text-ink-gray-5 hover:text-ink-red-7" title="Remove filter" @click="removeFilter(i)">×</button>
        </span>
        <span class="mx-1 h-4 w-px bg-surface-gray-3"></span>
        <Button
          theme="gray"
          variant="solid"
          size="sm"
          label="Save filter"
          :disabled="!activeFilters.length || savingFilter"
          :loading="savingFilter"
          @click="saveCurrentFilter"
        />
        <span
          v-for="sf in savedFilters"
          :key="sf.name"
          class="inline-flex items-center gap-1 rounded-full border border-outline-blue-2 bg-surface-blue-1 px-2 py-0.5 text-xs text-ink-blue-7"
        >
          <button class="hover:underline" @click="applySaved(sf)">{{ savedLabel(sf) }}</button>
          <button class="text-ink-gray-5 hover:text-ink-red-7" title="Delete saved filter" @click="removeSaved(sf)">×</button>
        </span>
      </div>
      <div class="flex items-start gap-3">
        <div
          v-if="grouping"
          class="w-52 shrink-0 rounded-8 border border-outline-gray-1 bg-surface-base px-3 py-2"
        >
          <div class="text-[11px] font-semibold uppercase tracking-wide text-ink-gray-6">
            {{ labelFor(groupField) || groupField }}
          </div>
          <div class="mt-2 space-y-1">
            <button
              v-for="g in groupCounts"
              :key="g.value || '__empty'"
              type="button"
              :class="[
                'flex w-full items-center justify-between rounded-6 px-2 py-1 text-left text-sm hover:bg-surface-gray-1',
                activeGroupValue === g.value
                  ? 'bg-surface-gray-2 font-medium text-ink-gray-9'
                  : 'text-ink-gray-8',
              ]"
              @click="toggleGroupFilter(g.value)"
            >
              <span class="truncate">{{ g.label }}</span>
              <span class="rounded-full bg-surface-gray-2 px-1.5 py-0.5 text-[11px] tabular-nums text-ink-gray-7">
                {{ g.count }}
              </span>
            </button>
          </div>
        </div>
        <div class="min-w-0 flex-1 overflow-hidden rounded-8 border border-outline-gray-1 bg-surface-base">
        <!-- loading skeleton -->
        <div v-if="loading">
          <div v-for="i in 6" :key="i" class="flex items-center gap-4 border-b border-outline-gray-1 px-4 py-3 last:border-0">
            <div class="h-3 w-3 animate-pulse rounded-4 bg-surface-gray-3" />
            <div class="h-3 w-1/5 animate-pulse rounded-4 bg-surface-gray-3" />
            <div class="h-3 w-24 animate-pulse rounded-4 bg-surface-gray-3" />
            <div class="ml-auto h-3 w-28 animate-pulse rounded-4 bg-surface-gray-3" />
          </div>
        </div>

        <div v-else-if="error" class="flex flex-col items-center gap-3 px-6 py-14 text-center">
          <div class="flex h-10 w-10 items-center justify-center rounded-full bg-surface-red-1 text-ink-red-7">
            <span class="lucide-triangle-alert size-5" />
          </div>
          <p class="text-sm font-medium text-ink-gray-8">Could not load records</p>
          <p class="max-w-md text-sm text-ink-gray-5">{{ error }}</p>
          <Button theme="gray" variant="outline" size="sm" icon-left="lucide-refresh-cw" label="Retry" @click="load" />
        </div>

        <div v-else-if="rows.length === 0" class="flex flex-col items-center gap-3 px-6 py-16 text-center">
          <div class="flex h-12 w-12 items-center justify-center rounded-8 bg-surface-gray-2 text-ink-gray-6">
            <span class="lucide-file size-6" />
          </div>
          <p class="text-base font-medium text-ink-gray-8">{{ query ? 'No matching records' : `No ${doctypeParam} records yet` }}</p>
          <p class="max-w-sm text-sm text-ink-gray-5">
            {{ query ? `Nothing matches “${query}”. Try a different search term.` : 'Create your first record to see it listed here.' }}
          </p>
          <Button v-if="!query && !flag(docType?.in_create)" theme="gray" variant="solid" size="sm" icon-left="lucide-plus" :label="`Add ${doctypeParam}`" class="mt-1" @click="newDoc" />
        </div>

        <div v-else-if="viewMode === 'kanban'">
          <div class="flex flex-wrap items-center gap-2 border-b border-outline-gray-1 px-3 py-2">
            <span class="text-sm font-medium text-ink-gray-5">Group by</span>
            <div class="min-w-[180px]">
              <Select v-model="kanbanField" size="sm" :options="kanbanFieldOptions" :placeholder="kanbanGroupField === '__docstatus' ? 'Docstatus' : (labelFor(kanbanGroupField) || kanbanGroupField)" />
            </div>
            <span class="text-xs text-ink-gray-5">Drag cards to change {{ kanbanGroupField === '__docstatus' ? 'column' : (labelFor(kanbanGroupField) || kanbanGroupField) }} · click a card to open</span>
          </div>
          <div class="flex items-start gap-3 overflow-x-auto p-3">
            <div
              v-for="col in kanbanColumns"
              :key="col.value || '__none'"
              class="min-w-[230px] flex-1 rounded-8 border border-outline-gray-1 bg-surface-gray-1"
              :class="dragOverCol === col.value && col.value ? 'ring-2 ring-ink-gray-9' : ''"
              @dragover.prevent="dragOverCol = col.value"
              @dragleave="dragOverCol = ''"
              @drop.prevent="onColumnDrop(col.value)"
            >
              <div class="flex items-center justify-between px-3 py-2">
                <span class="text-xs font-semibold uppercase tracking-wide text-ink-gray-7">{{ col.label }}</span>
                <span class="rounded-full bg-surface-gray-2 px-1.5 py-0.5 text-[11px] font-medium tabular-nums text-ink-gray-7">{{ col.docs.length }}</span>
              </div>
              <div class="space-y-2 px-2 pb-2">
                <button
                  v-for="row in col.docs"
                  :key="row.name"
                  type="button"
                  class="block w-full rounded-6 border border-outline-gray-1 bg-surface-base px-3 py-2 text-left shadow-sm hover:border-outline-gray-3"
                  :draggable="kanbanGroupField !== '__docstatus'"
                  @dragstart="onCardDragStart(row)"
                  @click="openRow(row)"
                >
                  <span class="block truncate text-sm font-medium text-ink-gray-9">{{ cellText(row, titleField) }}</span>
                  <span v-for="(line, li) in cardLines(row)" :key="li" class="mt-0.5 block truncate text-xs text-ink-gray-6">{{ line.label }}: {{ line.value }}</span>
                  <span class="mt-1 block truncate text-[11px] text-ink-gray-5">{{ row.name }} · {{ formatDateTime(row.modified) }}</span>
                </button>
                <p v-if="col.docs.length === 0" class="px-1 py-2 text-center text-xs text-ink-gray-5">No records</p>
              </div>
            </div>
          </div>
        </div>

        <div v-else-if="viewMode === 'calendar'">
          <div class="flex flex-wrap items-center gap-2 border-b border-outline-gray-1 px-3 py-2">
            <Button theme="gray" variant="outline" size="sm" icon-left="lucide-chevron-left" label="Previous" @click="calNav(-1)" />
            <Button theme="gray" variant="subtle" size="sm" label="Today" @click="calGoToday" />
            <Button theme="gray" variant="outline" size="sm" icon-right="lucide-chevron-right" label="Next" @click="calNav(1)" />
            <span class="text-sm font-semibold text-ink-gray-8">{{ calTitle }}</span>
            <span class="mx-1 h-4 w-px bg-surface-gray-3"></span>
            <span class="text-sm font-medium text-ink-gray-5">Date field</span>
            <div class="min-w-[160px]">
              <Select v-model="calField" size="sm" :options="calFieldOptions" :placeholder="calGroupField === 'creation' ? 'Creation' : (labelFor(calGroupField) || calGroupField)" />
            </div>
          </div>
          <div class="grid grid-cols-7 border-b border-outline-gray-1 bg-surface-gray-1 text-center text-[11px] font-semibold uppercase tracking-wide text-ink-gray-6">
            <div v-for="d in ['Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat', 'Sun']" :key="d" class="py-1.5">{{ d }}</div>
          </div>
          <div class="grid grid-cols-7">
            <div
              v-for="cell in calCells"
              :key="cell.key"
              class="min-h-[92px] border-b border-r border-outline-gray-1 p-1.5 last:border-r-0"
              :class="cell.inMonth ? 'bg-surface-base' : 'bg-surface-gray-1'"
            >
              <div class="flex items-center justify-between">
                <span
                  class="inline-flex size-5 items-center justify-center rounded-full text-[11px] font-medium"
                  :class="cell.isToday ? 'bg-ink-gray-9 text-white' : cell.inMonth ? 'text-ink-gray-8' : 'text-ink-gray-4'"
                >{{ cell.day }}</span>
                <span v-if="cell.docs.length > 3" class="text-[10px] text-ink-gray-5">+{{ cell.docs.length - 3 }}</span>
              </div>
              <button
                v-for="row in cell.docs.slice(0, 3)"
                :key="row.name"
                type="button"
                class="mt-1 block w-full truncate rounded-4 bg-surface-gray-2 px-1.5 py-0.5 text-left text-[11px] font-medium text-ink-gray-8 hover:bg-surface-gray-3"
                @click="openRow(row)"
              >{{ cellText(row, titleField) }}</button>
            </div>
          </div>
        </div>

        <div v-else-if="viewMode === 'gantt'">
          <div class="flex flex-wrap items-center gap-2 border-b border-outline-gray-1 px-3 py-2">
            <Button theme="gray" variant="outline" size="sm" icon-left="lucide-chevron-left" label="Previous" @click="ganttNav(-1)" />
            <Button theme="gray" variant="subtle" size="sm" label="Today" @click="ganttGoToday" />
            <Button theme="gray" variant="outline" size="sm" icon-right="lucide-chevron-right" label="Next" @click="ganttNav(1)" />
            <span class="text-sm font-semibold text-ink-gray-8">{{ ganttTitle }}</span>
            <span class="mx-1 h-4 w-px bg-surface-gray-3"></span>
            <span class="text-sm font-medium text-ink-gray-5">Start</span>
            <div class="min-w-[140px]">
              <Select v-model="ganttStartField" size="sm" :options="calFieldOptions" :placeholder="ganttStart === 'creation' ? 'Creation' : (labelFor(ganttStart) || ganttStart)" />
            </div>
            <span class="text-sm font-medium text-ink-gray-5">End</span>
            <div class="min-w-[130px]">
              <Select v-model="ganttEndField" size="sm" :options="ganttEndOptions" :placeholder="ganttEnd ? (labelFor(ganttEnd) || ganttEnd) : '(point)'" />
            </div>
          </div>
          <div class="flex items-center gap-2 px-3 pt-2 text-[10px] tabular-nums text-ink-gray-5">
            <span class="w-40 shrink-0">&nbsp;</span>
            <span class="relative flex-1">
              <span
                v-for="d in ganttWindow.totalDays"
                :key="d"
                class="absolute -translate-x-1/2"
                :style="{ left: `${(((d - 1) + 0.5) / ganttWindow.totalDays) * 100}%` }"
              >{{ d }}</span>
              <span class="invisible">{{ ganttWindow.totalDays }}</span>
            </span>
          </div>
          <div class="px-3 pb-3 pt-1">
            <div
              v-for="bar in ganttBars"
              :key="String(bar.row.name)"
              class="flex items-center gap-2 py-0.5"
            >
              <button
                type="button"
                class="w-40 shrink-0 truncate text-left text-xs font-medium text-ink-gray-8 hover:underline"
                @click="openRow(bar.row)"
              >{{ bar.label }}</button>
              <div class="relative h-5 flex-1">
                <button
                  type="button"
                  class="absolute top-0 flex h-5 items-center truncate rounded-4 bg-ink-gray-7 px-1.5 text-[10px] font-medium text-white hover:bg-ink-gray-8"
                  :style="{ left: `${bar.leftPct}%`, width: `${Math.max(bar.widthPct, 1.5)}%` }"
                  :title="`${bar.label} · ${String(bar.row[ganttStart] ?? '').slice(0, 10)}${ganttEnd && bar.row[ganttEnd] ? ' → ' + String(bar.row[ganttEnd]).slice(0, 10) : ''}`"
                  @click="openRow(bar.row)"
                >{{ bar.label }}</button>
              </div>
            </div>
            <p v-if="ganttBars.length === 0" class="py-8 text-center text-sm text-ink-gray-5">
              No records with a {{ ganttStart === 'creation' ? 'creation date' : 'start date' }} in {{ ganttTitle }}.
            </p>
          </div>
        </div>

        <div v-else-if="viewMode === 'tree'">
          <div class="flex flex-wrap items-center gap-2 border-b border-outline-gray-1 px-3 py-2">
            <span class="text-sm font-medium text-ink-gray-5">Parent field</span>
            <div class="min-w-[170px]">
              <Select v-model="treeParentField" size="sm" :options="treeParentOptions" :placeholder="treeParent ? (labelFor(treeParent) || treeParent) : 'No self-link field'" />
            </div>
            <span class="text-xs text-ink-gray-5">Click a node to open it</span>
            <Button theme="gray" variant="subtle" size="sm" label="Expand all" @click="expandAllTree" />
            <Button theme="gray" variant="subtle" size="sm" label="Collapse all" @click="collapseAllTree" />
          </div>
          <p v-if="!treeParent" class="px-4 py-10 text-center text-sm text-ink-gray-5">
            This DocType has no self-link (parent) field, so it cannot be shown as a tree.
          </p>
          <div v-else class="py-1">
            <div
              v-for="node in treeNodes"
              :key="node.id"
              class="flex items-center gap-1 px-3 py-1 hover:bg-surface-gray-1"
              :style="{ paddingLeft: `${12 + node.depth * 22}px` }"
            >
              <button
                v-if="node.hasChildren"
                type="button"
                class="flex size-5 shrink-0 items-center justify-center rounded-4 text-ink-gray-6 hover:bg-surface-gray-2"
                :data-tree-toggle="node.id"
                :title="node.collapsed ? 'Expand' : 'Collapse'"
                @click.stop="toggleTreeNode(node.id)"
              >
                <span :class="node.collapsed ? 'lucide-chevron-right size-4' : 'lucide-chevron-down size-4'" />
              </button>
              <span v-else class="size-5 shrink-0" />
              <button
                type="button"
                class="min-w-0 truncate text-left text-sm text-ink-gray-9 hover:underline"
                @click="openRow(node.row)"
              >{{ cellText(node.row, titleField) }}</button>
              <span class="truncate text-[11px] text-ink-gray-5">{{ node.id }}</span>
              <StatusPill
                v-if="flag(docType?.is_submittable)"
                :kind="node.row.docstatus === 1 ? 'submitted' : node.row.docstatus === 2 ? 'cancelled' : 'draft'"
                :label="docstatusLabel(Number(node.row.docstatus ?? 0))"
              />
            </div>
          </div>
        </div>

        <div v-else-if="viewMode === 'gallery'">
          <div class="flex flex-wrap items-center gap-2 border-b border-outline-gray-1 px-3 py-2">
            <span class="text-sm font-medium text-ink-gray-5">Image field</span>
            <div class="min-w-[180px]">
              <Select v-model="galleryField" size="sm" :options="galleryFieldOptions" :placeholder="galleryGroupField ? (labelFor(galleryGroupField) || galleryGroupField) : 'No image field'" />
            </div>
            <span class="text-xs text-ink-gray-5">Click a card to open the document</span>
          </div>
          <p v-if="!galleryGroupField" class="px-4 py-10 text-center text-sm text-ink-gray-5">
            This DocType has no Image or Attach field, so it cannot be shown as a gallery.
          </p>
          <div v-else class="grid grid-cols-[repeat(auto-fill,minmax(210px,1fr))] gap-3 p-3">
            <button
              v-for="row in rows"
              :key="row.name"
              type="button"
              class="overflow-hidden rounded-8 border border-outline-gray-1 bg-surface-base text-left shadow-sm hover:border-outline-gray-3"
              @click="openRow(row)"
            >
              <span class="flex h-36 items-center justify-center bg-surface-gray-1">
                <img
                  v-if="galleryUrls.get(galleryKey(row))"
                  :src="galleryUrls.get(galleryKey(row))"
                  :alt="cellText(row, titleField)"
                  class="h-full w-full object-cover"
                />
                <span v-else class="lucide-image size-10 text-ink-gray-4" />
              </span>
              <span class="block px-3 py-2">
                <span class="block truncate text-sm font-medium text-ink-gray-9">{{ cellText(row, titleField) }}</span>
                <span v-for="(line, li) in cardLines(row)" :key="li" class="mt-0.5 block truncate text-xs text-ink-gray-6">{{ line.label }}: {{ line.value }}</span>
                <span class="mt-1 block truncate text-[11px] text-ink-gray-5">{{ row.name }} · {{ formatDateTime(row.modified) }}</span>
              </span>
            </button>
          </div>
        </div>

        <div v-else-if="viewMode === 'map'">
          <div class="flex flex-wrap items-center gap-2 border-b border-outline-gray-1 px-3 py-2">
            <span class="text-sm font-medium text-ink-gray-5">Location field</span>
            <div class="min-w-[180px]">
              <Select v-model="mapField" size="sm" :options="mapFieldOptions" :placeholder="mapGroupField ? (labelFor(mapGroupField) || mapGroupField) : 'No Geolocation field'" />
            </div>
            <span class="text-xs text-ink-gray-5">Schematic offline map — pins positioned by latitude/longitude · click a pin to open</span>
          </div>
          <p v-if="!mapGroupField" class="px-4 py-10 text-center text-sm text-ink-gray-5">
            This DocType has no Geolocation field, so it cannot be shown on a map.
          </p>
          <div v-else class="p-3">
            <p v-if="!mapPins.length" class="py-10 text-center text-sm text-ink-gray-5">
              No records with a valid location yet.
            </p>
            <div
              v-else
              class="relative w-full overflow-hidden rounded-8 border border-outline-gray-2 bg-surface-gray-1"
              style="aspect-ratio: 2 / 1; background-image: linear-gradient(to right, rgba(23, 23, 23, 0.07) 1px, transparent 1px), linear-gradient(to bottom, rgba(23, 23, 23, 0.07) 1px, transparent 1px); background-size: 10% 20%"
            >
              <div class="absolute inset-y-0 left-1/2 w-px bg-outline-gray-3" />
              <div class="absolute inset-x-0 top-1/2 h-px bg-outline-gray-3" />
              <button
                v-for="(pin, i) in mapPins"
                :key="i"
                type="button"
                class="absolute flex -translate-x-1/2 -translate-y-full text-red-600 hover:text-red-500"
                :style="{ left: `${pin.left}%`, top: `${pin.top}%` }"
                :title="`${pin.label} (${pin.lat}, ${pin.lng})`"
                @click="openRow(pin.row)"
              >
                <span class="lucide-map-pin size-5 drop-shadow" />
              </button>
              <span class="absolute left-2 top-1.5 text-[11px] text-ink-gray-5">90°N</span>
              <span class="absolute bottom-1.5 left-2 text-[11px] text-ink-gray-5">90°S</span>
              <span class="absolute right-2 top-1.5 text-[11px] text-ink-gray-5">180°E</span>
              <span class="absolute bottom-1.5 right-2 text-[11px] text-ink-gray-5">180°W</span>
            </div>
            <p class="mt-2 text-xs text-ink-gray-5">
              {{ mapPins.length }} located records · longitude −180°…180°, latitude 90°…−90°
            </p>
          </div>
        </div>

        <table v-else class="w-full border-collapse text-sm">
          <thead>
            <tr class="border-b border-outline-gray-1 bg-surface-gray-1 text-left text-xs text-ink-gray-5">
              <th class="w-9 px-3 py-2">
                <input
                  type="checkbox"
                  class="size-3.5 cursor-pointer rounded-3 accent-[#171717]"
                  :checked="allSelectedOnPage"
                  @change="toggleAll"
                />
              </th>
              <th v-for="c in displayColumns" :key="c.fieldname" class="px-3 py-2 font-medium">{{ c.label }}</th>
              <th class="px-3 py-2 font-medium">Modified</th>
              <th v-if="!hasDocstatusColumn" class="px-3 py-2 font-medium">Docstatus</th>
            </tr>
          </thead>
          <tbody>
            <tr
              v-for="row in rows"
              :key="row.name || Math.random()"
              class="cursor-pointer border-b border-outline-gray-1 last:border-0 hover:bg-surface-gray-1"
              @click="openRow(row)"
            >
              <td class="px-3 py-2.5" @click.stop>
                <input
                  type="checkbox"
                  class="size-3.5 cursor-pointer rounded-3 accent-[#171717]"
                  :checked="!!(row.name && selected[row.name])"
                  @change="toggleOne(row.name, $event)"
                />
              </td>
              <td
                v-for="(c, ci) in displayColumns"
                :key="c.fieldname"
                :class="['px-3 py-2.5', ci === 0 ? 'font-medium text-ink-gray-9' : 'text-ink-gray-7']"
              >
                <template v-if="isCheckColumn(c.fieldname) && row[c.fieldname] !== null">
                  <span v-if="row[c.fieldname] === 1 || row[c.fieldname] === true || row[c.fieldname] === '1'" class="text-ink-green-7">✓</span>
                  <span v-else class="text-ink-gray-5">—</span>
                </template>
                <template v-else>{{ cellText(row, c.fieldname) }}</template>
              </td>
              <td class="px-3 py-2.5 tabular-nums text-ink-gray-5">{{ formatDateTime(row.modified) || '—' }}</td>
              <td class="px-3 py-2.5">
                <StatusPill
                  :kind="row.docstatus === 1 ? 'submitted' : row.docstatus === 2 ? 'cancelled' : 'draft'"
                  :label="docstatusLabel(Number(row.docstatus ?? 0))"
                />
              </td>
            </tr>
          </tbody>
        </table>
      </div>

      </div>

      <div v-if="viewMode === 'list'" class="mt-3 flex flex-wrap items-center justify-between gap-2">
        <p class="text-xs text-ink-gray-5">
          <template v-if="rows.length">Showing <span class="font-medium tabular-nums text-ink-gray-7">{{ rangeStart }}–{{ rangeEnd }}</span></template>
          <template v-else>No records</template>
          <span v-if="selectedNames.length" class="ml-2 rounded-4 bg-surface-gray-2 px-1.5 py-0.5 text-xs font-medium text-ink-gray-7">{{ selectedNames.length }} selected</span>
        </p>
        <div class="flex items-center gap-2">
          <Button theme="gray" variant="outline" size="sm" icon-left="lucide-chevron-left" label="Previous" :disabled="page === 0 || loading" @click="prevPage" />
          <span class="rounded-4 border border-outline-gray-1 bg-surface-base px-2 py-1 text-xs tabular-nums text-ink-gray-7">Page {{ page + 1 }}</span>
          <Button theme="gray" variant="outline" size="sm" icon-right="lucide-chevron-right" label="Next" :disabled="!hasNext || loading" @click="nextPage" />
        </div>
      </div>
    </div>
  </div>

  <Dialog
    :open="quickOpen"
    :title="`New ${doctypeParam}`"
    size="md"
    @update:open="(v: boolean) => (quickOpen = v)"
  >
    <div class="space-y-3">
      <div v-for="f in quickEntryFields ?? []" :key="f.fieldname">
        <label class="mb-1 block text-[12px] font-medium text-ink-gray-7">
          <span class="truncate">{{ f.label || f.fieldname }}</span>
          <span v-if="flag(f.reqd)" class="text-ink-red-7"> *</span>
        </label>
        <DocFieldInput
          :field="f"
          :model-value="quickDoc[f.fieldname]"
          :doctype="doctypeParam"
          @update:model-value="(v: unknown) => (quickDoc[f.fieldname] = v)"
        />
      </div>
    </div>
    <template #actions>
      <Button variant="subtle" label="Edit in full page" @click="editInFullPage" />
      <span class="flex-1" />
      <Button variant="subtle" label="Cancel" @click="quickOpen = false" />
      <Button label="Save" :loading="quickSaving" @click="saveQuickEntry" />
    </template>
  </Dialog>
</template>
