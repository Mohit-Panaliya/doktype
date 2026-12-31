<script setup lang="ts">
import { computed, onMounted, ref, watch } from 'vue'
import { __ } from '../i18n'
import { useRouter } from 'vue-router'
import { Button, Dialog, Select, TextInput } from '../ui'
import {
  ApiError,
  callMethod,
  createDoc,
  getDoc,
  getUserSettings,
  listDocTypes,
  listDocs,
  previewQuery,
  runReport,
  saveUserSettings,
  type Doc,
  type DocType,
  type ReportRun,
} from '../api'
import { ensureLoaded } from '../store'
import { INPUT_CLASS } from '../components/styles'
import { isLayoutField, isTableField } from '../utils'
import { toast } from '../toast'
import { paths } from '../router'

const router = useRouter()
const reports = ref<Doc[]>([])
const loading = ref(true)
const running = ref(false)
const selected = ref('')
const run = ref<ReportRun | null>(null)
const error = ref('')

const current = computed(() => reports.value.find((r) => r.name === selected.value))
const columns = computed(() => run.value?.columns ?? [])

async function loadReports() {
  loading.value = true
  error.value = ''
  try {
    reports.value = await listDocs('Report', {
      limit_page_length: 100,
      order_by: 'modified desc',
      filters: [['disabled', '=', 0]],
    })
    if (reports.value.length && !selected.value) {
      const first = reports.value[0]?.name
      if (first) await runSelected(first)
    }
  } catch (e) {
    error.value = e instanceof ApiError ? e.message : 'Could not load reports'
  } finally {
    loading.value = false
  }
}

async function runSelected(name: string) {
  selected.value = name
  running.value = true
  error.value = ''
  try {
    run.value = await runReport(name)
    void loadReportChartChoice(name)
  } catch (e) {
    run.value = null
    error.value = e instanceof ApiError ? e.message : 'Report failed'
  } finally {
    running.value = false
  }
}

/* ---------------- Report Builder (visual query builder, v1) ---------------- */

const builderOpen = ref(false)
const allDocTypes = ref<DocType[]>([])
const builderDoctype = ref('')
const builderMeta = ref<DocType | null>(null)
const builderFields = ref<string[]>([])
const builderFilters = ref<{ field: string; op: string; value: string }[]>([])
const previewing = ref(false)
const previewRun = ref<ReportRun | null>(null)
const previewError = ref('')

const builderFieldOptions = computed(() =>
  (builderMeta.value?.fields ?? [])
    .filter((f) => !isLayoutField(f) && !isTableField(f) && f.fieldname !== 'name')
    .map((f) => ({ label: f.label || f.fieldname, value: f.fieldname })),
)
const builderFilterFieldOptions = computed(() =>
  (builderMeta.value?.fields ?? [])
    .filter((f) => !isLayoutField(f) && !isTableField(f))
    .map((f) => ({ label: f.label || f.fieldname, value: f.fieldname })),
)
const builderOpOptions = ['=', '!=', '>', '<', '>=', '<=', 'like'].map((op) => ({
  label: op,
  value: op,
}))
const builderDoctypeOptions = computed(() =>
  allDocTypes.value
    .filter((d) => !d.istable)
    .map((d) => ({ label: d.name, value: d.name })),
)

function sqlLiteral(op: string, raw: string): string {
  if (op === 'like') return `'${`%${raw}%`.replace(/'/g, "''")}'`
  if (/^-?\d+(\.\d+)?$/.test(raw.trim())) return raw.trim()
  return `'${raw.replace(/'/g, "''")}'`
}

const builderQuery = computed(() => {
  const dt = builderDoctype.value
  if (!dt) return ''
  const cols = builderFields.value.length ? builderFields.value : ['name']
  const colSql = cols.map((f) => `"${f.replace(/"/g, '""')}"`).join(', ')
  let q = `SELECT ${colSql} FROM "tab${dt.replace(/"/g, '""')}"`
  const wheres = builderFilters.value
    .filter((f) => f.field && f.value !== '')
    .map((f) => `"${f.field.replace(/"/g, '""')}" ${f.op === 'like' ? 'LIKE' : f.op} ${sqlLiteral(f.op, f.value)}`)
  if (wheres.length) q += ` WHERE ${wheres.join(' AND ')}`
  q += ' ORDER BY "modified" DESC LIMIT 2000'
  return q
})

function toggleBuilderField(value: string, ev: Event) {
  const checked = (ev.target as HTMLInputElement).checked
  builderFields.value = checked
    ? [...builderFields.value, value]
    : builderFields.value.filter((x) => x !== value)
}

watch(builderDoctype, async (name) => {
  previewRun.value = null
  builderFilters.value = []
  if (!name) {
    builderMeta.value = null
    builderFields.value = []
    return
  }
  try {
    builderMeta.value = await ensureLoaded(name)
    // No auto-preselect: the watcher must never clobber user ticks when
    // meta resolves late. Empty selection falls back to `name` in SQL.
    builderFields.value = []
  } catch {
    builderMeta.value = null
  }
})

async function openBuilder() {
  builderOpen.value = !builderOpen.value
  if (builderOpen.value && !allDocTypes.value.length) {
    try {
      allDocTypes.value = await listDocTypes()
    } catch {
      allDocTypes.value = []
    }
  }
}

async function runPreview() {
  if (!builderDoctype.value || previewing.value) return
  previewing.value = true
  previewError.value = ''
  try {
    previewRun.value = await previewQuery(builderQuery.value, builderDoctype.value)
  } catch (e) {
    previewRun.value = null
    previewError.value = e instanceof ApiError ? e.message : 'Preview failed'
  } finally {
    previewing.value = false
  }
}

async function saveBuiltReport() {
  if (!builderDoctype.value) return
  const name = window.prompt('Report name')
  if (name === null || !name.trim()) return
  try {
    await createDoc('Report', {
      report_name: name.trim(),
      ref_doctype: builderDoctype.value,
      report_type: 'Query Report',
      query: builderQuery.value,
    } as Doc)
    toast.success(`Report ${name.trim()} saved`)
    builderOpen.value = false
    await loadReports()
    await runSelected(name.trim())
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Could not save report')
  }
}

/* ---------------- Custom Report customizer ---------------- */

interface CustLookup {
  doctype: string
  field: string
  fieldtype?: string
  linkField: string
  insertAfter: string
  label: string
  raw?: Record<string, unknown>
}

const customizeOpen = ref(false)
const customizeSaving = ref(false)
const custReference = ref('')
const custName = ref('')
const custIsEdit = ref(false)
const custBaseRun = ref<ReportRun | null>(null)
const custSelected = ref<string[]>([])
const custLookups = ref<CustLookup[]>([])
const custSavedColumns = ref<Record<string, unknown>[]>([])
const custFiltersText = ref('{}')
const custNewLookup = ref<CustLookup>({
  doctype: '',
  field: '',
  linkField: '',
  insertAfter: '',
  label: '',
})
const custLookupMeta = ref<DocType | null>(null)

const custBaseColumnOptions = computed(() =>
  (custBaseRun.value?.columns ?? []).map((c) => ({
    label: c.label || c.fieldname,
    value: c.fieldname,
  })),
)

const custLookupFieldOptions = computed(() =>
  (custLookupMeta.value?.fields ?? [])
    .filter((f) => !isLayoutField(f) && !isTableField(f) && f.fieldname !== 'name')
    .map((f) => ({ label: f.label || f.fieldname, value: f.fieldname })),
)

const custInsertAfterOptions = computed(() => [
  { label: 'At end', value: '' },
  ...custBaseColumnOptions.value,
])

watch(
  () => custNewLookup.value.doctype,
  async (name) => {
    custNewLookup.value.field = ''
    custLookupMeta.value = name ? await ensureLoaded(name).catch(() => null) : null
  },
)

function scrubId(s: string): string {
  return s
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '_')
    .replace(/^_+|_+$/g, '')
}

async function openCustomize() {
  const cur = current.value
  if (!cur?.name) return
  const isCustom = String(cur.report_type ?? '').toLowerCase() === 'custom report'
  custIsEdit.value = isCustom
  let reference = String(cur.name)
  let savedColumns: Record<string, unknown>[] = []
  let savedFilters: unknown = {}
  if (isCustom) {
    const full = await getDoc('Report', String(cur.name)).catch(() => null)
    reference = String(full?.reference_report || cur.reference_report || cur.name)
    try {
      const parsed = JSON.parse(String(full?.json || '{}')) as Record<string, unknown>
      savedColumns = Array.isArray(parsed.columns)
        ? (parsed.columns as Record<string, unknown>[])
        : []
      savedFilters = parsed.filters ?? {}
    } catch {
      savedColumns = []
      savedFilters = {}
    }
  }
  if (!allDocTypes.value.length) {
    allDocTypes.value = await listDocTypes().catch(() => [])
  }
  custReference.value = reference
  custName.value = isCustom ? String(cur.report_name || cur.name) : `${reference} Custom`
  custSavedColumns.value = savedColumns
  try {
    custBaseRun.value =
      selected.value === reference && run.value ? run.value : await runReport(reference)
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Could not run the reference report')
    return
  }
  const baseNames = (custBaseRun.value?.columns ?? []).map((c) => c.fieldname)
  const selection = savedColumns
    .filter(
      (c) =>
        typeof c?.fieldname === 'string' &&
        !c.doctype &&
        baseNames.includes(String(c.fieldname)),
    )
    .map((c) => String(c.fieldname))
  custSelected.value = selection.length ? selection : [...baseNames]
  custLookups.value = savedColumns
    .filter((c) => c?.doctype && c?.link_field)
    .map((c) => {
      const linkField =
        typeof c.link_field === 'string'
          ? c.link_field
          : String((c.link_field as Record<string, unknown>)?.fieldname ?? '')
      return {
        doctype: String(c.doctype),
        field: String(c.fieldname).split('-')[0],
        linkField,
        insertAfter: '',
        label: String(c.label ?? c.fieldname),
        raw: c,
      }
    })
  custFiltersText.value = JSON.stringify(
    savedFilters && typeof savedFilters === 'object' ? savedFilters : {},
    null,
    2,
  )
  custNewLookup.value = { doctype: '', field: '', linkField: '', insertAfter: '', label: '' }
  customizeOpen.value = true
}

function addLookup() {
  const lk = custNewLookup.value
  if (!lk.doctype || !lk.field || !lk.linkField) {
    toast.error('Pick a target DocType, field and link field')
    return
  }
  const metaField = custLookupMeta.value?.fields?.find((f) => f.fieldname === lk.field)
  custLookups.value = [
    ...custLookups.value,
    {
      ...lk,
      fieldtype: metaField?.fieldtype ?? 'Data',
      label: lk.label || metaField?.label || lk.field,
    },
  ]
  custNewLookup.value = { doctype: '', field: '', linkField: '', insertAfter: '', label: '' }
}

async function saveCustomize() {
  if (customizeSaving.value) return
  const name = custName.value.trim()
  if (!name) {
    toast.error('Enter a report name')
    return
  }
  let filters: unknown = {}
  try {
    filters = custFiltersText.value.trim() ? JSON.parse(custFiltersText.value) : {}
  } catch {
    toast.error('Filters must be valid JSON')
    return
  }
  if (!filters || typeof filters !== 'object' || Array.isArray(filters)) {
    toast.error('Filters must be a JSON object')
    return
  }
  const baseCols = custBaseRun.value?.columns ?? []
  const savedByFieldname = new Map<string, Record<string, unknown>>(
    custSavedColumns.value.map((c) => [String(c.fieldname ?? ''), c]),
  )
  const columns: Record<string, unknown>[] = []
  const finalNames: string[] = []
  for (const col of baseCols) {
    if (!custSelected.value.includes(col.fieldname)) continue
    columns.push(
      savedByFieldname.get(col.fieldname) ?? {
        fieldname: col.fieldname,
        label: col.label || col.fieldname,
        fieldtype: col.fieldtype || 'Data',
      },
    )
    finalNames.push(col.fieldname)
  }
  for (const lk of custLookups.value) {
    const entry: Record<string, unknown> = lk.raw ?? {}
    const fieldname = lk.raw
      ? String(lk.raw.fieldname)
      : finalNames.includes(lk.field) || baseCols.some((c) => c.fieldname === lk.field)
        ? `${lk.field}-${scrubId(lk.doctype)}`
        : lk.field
    if (!lk.raw) {
      entry.fieldname = fieldname
      entry.label = lk.label || lk.field
      entry.fieldtype = lk.fieldtype || 'Data'
      entry.link_field = { fieldname: lk.linkField }
      entry.doctype = lk.doctype
      entry.width = 100
    }
    let insertAt: number
    if (lk.raw) {
      const after = Number(lk.raw.insert_after_index ?? finalNames.length - 1)
      insertAt = Number.isFinite(after)
        ? Math.min(Math.max(Math.trunc(after) + 1, 0), finalNames.length)
        : finalNames.length
    } else if (lk.insertAfter && finalNames.includes(lk.insertAfter)) {
      insertAt = finalNames.indexOf(lk.insertAfter) + 1
    } else {
      insertAt = finalNames.length
    }
    if (!lk.raw) entry.insert_after_index = insertAt - 1
    columns.splice(insertAt, 0, entry)
    finalNames.splice(insertAt, 0, fieldname)
  }
  customizeSaving.value = true
  try {
    const result = await callMethod('frappe.desk.query_report.save_report', {
      reference_report: custReference.value,
      report_name: name,
      columns,
      filters,
    })
    const savedName = typeof result === 'string' && result ? result : name
    toast.success(`Custom Report ${savedName} saved`)
    customizeOpen.value = false
    await loadReports()
    await runSelected(savedName)
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Could not save customization')
  } finally {
    customizeSaving.value = false
  }
}

/* ---------------- Report charts (script chart + Add Chart dialog) ---------------- */

interface ChartOpts {
  type: string
  x_field: string
  y_field: string
}

const NUMERIC_TYPES = new Set(['Int', 'Float', 'Currency', 'Percent'])
const CHART_TYPES = ['Bar', 'Line', 'Percentage', 'Pie', 'Donut']

const reportSettings = ref<Record<string, unknown>>({})
const userChart = ref<ChartOpts | null>(null)
const chartDialogOpen = ref(false)
const chartDraft = ref<ChartOpts>({ type: 'Bar', x_field: '', y_field: '' })

function isNumericColumn(c: { fieldname: string; fieldtype?: string }): boolean {
  if (c.fieldtype && NUMERIC_TYPES.has(c.fieldtype)) return true
  const rows = run.value?.result ?? []
  const vals = rows
    .map((r) => r[c.fieldname])
    .filter((v) => v !== null && v !== undefined && v !== '')
  return vals.length > 0 && vals.every((v) => Number.isFinite(Number(v)))
}

const numericColumns = computed(() =>
  (run.value?.columns ?? []).filter((c) => isNumericColumn(c)),
)
const categoryColumns = computed(() =>
  (run.value?.columns ?? []).filter((c) => !isNumericColumn(c)),
)

function chartOptsFromRun(chart: unknown): ChartOpts | null {
  if (!chart || typeof chart !== 'object') return null
  const c = chart as Record<string, unknown>
  const x = String(c.x_field ?? '')
  const yRaw = Array.isArray(c.y_fields) ? c.y_fields[0] : c.y_field
  const y =
    yRaw && typeof yRaw === 'object'
      ? String((yRaw as Record<string, unknown>).y_field ?? '')
      : String(yRaw ?? '')
  if (!x || !y) return null
  const type = String(c.chart_type ?? c.type ?? 'Bar')
  return { type: CHART_TYPES.includes(type) ? type : 'Bar', x_field: x, y_field: y }
}

const scriptChartOpts = computed(() => chartOptsFromRun(run.value?.chart))
const effectiveChart = computed<ChartOpts | null>(() => userChart.value ?? scriptChartOpts.value)

interface ChartSeries {
  labels: string[]
  values: number[]
  max: number
}

function buildChartSeries(source: ReportRun | null, opts: ChartOpts | null): ChartSeries | null {
  if (!source || !opts) return null
  const totals = new Map<string, number>()
  for (const row of source.result) {
    const key = String(row[opts.x_field] ?? '')
    const v = Number(row[opts.y_field] ?? 0)
    totals.set(key, (totals.get(key) ?? 0) + (Number.isFinite(v) ? v : 0))
  }
  const entries = [...totals.entries()].slice(0, 20)
  if (!entries.length) return null
  const values = entries.map((e) => e[1])
  return { labels: entries.map((e) => e[0]), values, max: Math.max(1, ...values) }
}

const chartSeries = computed(() => buildChartSeries(run.value, effectiveChart.value))
const chartPreviewSeries = computed(() => buildChartSeries(run.value, chartDraft.value))

function linePoints(series: ChartSeries): string {
  if (series.values.length < 2) return ''
  return series.values
    .map((v, i) => `${(i / (series.values.length - 1)) * 640},${150 - (v / series.max) * 140}`)
    .join(' ')
}

async function loadReportChartChoice(reportName: string) {
  userChart.value = null
  try {
    reportSettings.value = await getUserSettings('Report')
  } catch {
    reportSettings.value = {}
  }
  const saved = reportSettings.value[`chart:${reportName}`]
  if (saved && typeof saved === 'object') {
    const s = saved as Record<string, unknown>
    const opts: ChartOpts = {
      type: String(s.type ?? 'Bar'),
      x_field: String(s.x_field ?? ''),
      y_field: String(s.y_field ?? ''),
    }
    if (opts.x_field && opts.y_field) userChart.value = opts
  }
}

function openChartDialog() {
  const cur = effectiveChart.value
  chartDraft.value = cur
    ? { ...cur }
    : {
        type: 'Bar',
        x_field: categoryColumns.value[0]?.fieldname ?? '',
        y_field: numericColumns.value[0]?.fieldname ?? '',
      }
  chartDialogOpen.value = true
}

async function saveReportChart() {
  const name = selected.value
  if (!name || !chartDraft.value.x_field || !chartDraft.value.y_field) {
    toast.error('Pick an X field and a Y field')
    return
  }
  const merged = { ...reportSettings.value, [`chart:${name}`]: { ...chartDraft.value } }
  reportSettings.value = merged
  userChart.value = { ...chartDraft.value }
  chartDialogOpen.value = false
  try {
    await saveUserSettings('Report', merged)
    toast.success('Chart saved for this report')
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Could not save chart choice')
  }
}

async function clearReportChart() {
  const name = selected.value
  if (!name) return
  const merged = { ...reportSettings.value }
  delete merged[`chart:${name}`]
  reportSettings.value = merged
  userChart.value = null
  try {
    await saveUserSettings('Report', merged)
  } catch {
    // local clear stands even if persistence fails
  }
}

onMounted(loadReports)
</script>

<template>
  <div class="flex h-[calc(100vh-3rem)] flex-col">
    <header class="flex h-12 shrink-0 items-center gap-2 border-b border-outline-gray-1 bg-surface-base px-4">
      <span class="lucide-table-2 size-4 text-ink-gray-5" />
      <h1 class="text-base font-medium text-ink-gray-9">{{ __('Reports') }}</h1>
      <span v-if="run" class="text-sm text-ink-gray-4">{{ run.result.length }} rows</span>
      <div class="ml-auto flex items-center gap-2">
        <Button theme="gray" variant="subtle" size="sm" icon-left="lucide-play" :label="__('Run')" :loading="running" @click="runSelected(selected)" />
        <Button
          v-if="current"
          theme="gray"
          variant="subtle"
          size="sm"
          icon-left="lucide-sliders-horizontal"
          :label="String(current.report_type ?? '').toLowerCase() === 'custom report' ? 'Edit Customization' : 'Customize'"
          :disabled="running"
          @click="openCustomize"
        />
        <Button
          v-if="run && numericColumns.length && categoryColumns.length"
          theme="gray"
          variant="subtle"
          size="sm"
          icon-left="lucide-bar-chart-3"
          :label="__('Chart')"
          @click="openChartDialog"
        />
        <Button theme="gray" variant="solid" size="sm" icon-left="lucide-plus" :label="__('New Report')" @click="openBuilder" />
      </div>
    </header>

    <div v-if="builderOpen" class="shrink-0 space-y-3 overflow-y-auto border-b border-outline-gray-1 bg-surface-base px-4 py-3" style="max-height: 46%">
      <div class="flex flex-wrap items-center gap-2">
        <span class="text-sm font-medium text-ink-gray-7">{{ __('DocType') }}</span>
        <div class="min-w-[180px]">
          <Select v-model="builderDoctype" size="sm" :options="builderDoctypeOptions" :placeholder="__('Select a DocType')" />
        </div>
        <Button theme="gray" variant="outline" size="sm" icon-left="lucide-play" :label="__('Preview')" :loading="previewing" :disabled="!builderDoctype" @click="runPreview" />
        <Button theme="gray" variant="solid" size="sm" :label="__('Save Report')" :disabled="!builderDoctype" @click="saveBuiltReport" />
        <Button theme="gray" variant="ghost" size="sm" :label="__('Close')" @click="builderOpen = false" />
      </div>

      <div v-if="builderDoctype" class="space-y-3">
        <div>
          <p class="mb-1.5 text-xs font-medium text-ink-gray-6">{{ __('Columns') }}</p>
          <div class="flex flex-wrap gap-x-4 gap-y-1.5">
            <label
              v-for="f in builderFieldOptions"
              :key="f.value"
              class="flex cursor-pointer items-center gap-1.5 text-sm text-ink-gray-8"
            >
              <input
                type="checkbox"
                class="size-3.5 cursor-pointer rounded-3 accent-[#171717]"
                :checked="builderFields.includes(f.value)"
                @change="toggleBuilderField(f.value, $event)"
              />
              {{ f.label }}
            </label>
          </div>
        </div>

        <div>
          <div class="mb-1.5 flex items-center gap-2">
            <p class="text-xs font-medium text-ink-gray-6">{{ __('Filters') }}</p>
            <Button
              theme="gray"
              variant="subtle"
              size="sm"
              :label="__('Add filter')"
              @click="builderFilters = [...builderFilters, { field: '', op: '=', value: '' }]"
            />
          </div>
          <div v-for="(bf, bi) in builderFilters" :key="bi" class="mb-1.5 flex flex-wrap items-center gap-2">
            <div class="min-w-[150px]">
              <Select v-model="bf.field" size="sm" :options="builderFilterFieldOptions" :placeholder="__('Field')" />
            </div>
            <div class="w-24">
              <Select v-model="bf.op" size="sm" :options="builderOpOptions" />
            </div>
            <div class="w-44">
              <TextInput v-model="bf.value" size="sm" variant="outline" :placeholder="__('Value')" />
            </div>
            <button type="button" class="text-ink-gray-5 hover:text-ink-red-7" :title="__('Remove filter')" @click="builderFilters = builderFilters.filter((_, i) => i !== bi)">×</button>
          </div>
        </div>

        <pre class="overflow-x-auto rounded-6 bg-surface-gray-1 px-3 py-2 font-mono text-[11px] text-ink-gray-7">{{ builderQuery }}</pre>
        <p v-if="previewError" class="text-sm text-ink-red-7">{{ previewError }}</p>

        <div v-if="previewRun" class="overflow-auto rounded-8 border border-outline-gray-1">
          <table class="min-w-full border-collapse text-sm">
            <thead class="bg-surface-gray-1">
              <tr>
                <th
                  v-for="column in previewRun.columns"
                  :key="column.fieldname"
                  class="border-b border-outline-gray-1 px-3 py-1.5 text-left font-medium text-ink-gray-5"
                >
                  {{ column.label }}
                </th>
              </tr>
            </thead>
            <tbody>
              <tr v-for="(row, idx) in previewRun.result" :key="idx" class="even:bg-surface-gray-1">
                <td
                  v-for="column in previewRun.columns"
                  :key="column.fieldname"
                  class="border-b border-outline-gray-1 px-3 py-1.5 text-ink-gray-9"
                >
                  {{ row[column.fieldname] ?? '' }}
                </td>
              </tr>
              <tr v-if="!previewRun.result.length">
                <td :colspan="Math.max(previewRun.columns.length, 1)" class="px-3 py-4 text-center text-ink-gray-4">{{ __('No rows') }}</td>
              </tr>
            </tbody>
          </table>
        </div>
      </div>
    </div>

    <div class="flex min-h-0 flex-1">
      <aside class="w-56 shrink-0 overflow-y-auto border-r border-outline-gray-1 bg-surface-gray-1 py-2">
        <p class="px-3 pb-1 text-xs text-ink-gray-5">{{ __('Query Reports') }}</p>
        <p v-if="loading" class="px-3 py-2 text-sm text-ink-gray-4">{{ __('Loading…') }}</p>
        <p v-else-if="!reports.length" class="px-3 py-2 text-sm text-ink-gray-4">
          No reports yet. Create one to get started.
        </p>
        <button
          v-for="report in reports"
          :key="report.name"
          class="block w-full px-3 py-1.5 text-left text-sm transition-colors"
          :class="report.name === selected ? 'bg-surface-base font-medium text-ink-gray-9' : 'text-ink-gray-7 hover:bg-surface-gray-2 hover:text-ink-gray-9'"
          @click="report.name && runSelected(report.name)"
        >
          {{ report.name }}
        </button>
      </aside>

      <section class="min-w-0 flex-1 overflow-auto bg-surface-gray-1 p-4">
        <p v-if="error" class="mb-3 rounded-6 border border-outline-red-2 bg-surface-red-1 px-3 py-2 text-sm text-ink-red-7">{{ error }}</p>
        <p v-if="current && current.ref_doctype" class="mb-2 text-xs text-ink-gray-4">Source: {{ current.ref_doctype }}</p>

        <div
          v-if="effectiveChart && chartSeries"
          class="mb-3 rounded-8 border border-outline-gray-1 bg-surface-base p-3"
        >
          <div class="mb-2 flex flex-wrap items-center gap-2">
            <span class="lucide-bar-chart-3 size-4 text-ink-gray-5" />
            <span class="text-sm font-medium text-ink-gray-9">{{ effectiveChart.type }} chart</span>
            <span class="text-xs text-ink-gray-5">{{ effectiveChart.y_field }} by {{ effectiveChart.x_field }}</span>
            <span v-if="userChart" class="rounded-full bg-surface-gray-2 px-1.5 py-0.5 text-[11px] text-ink-gray-6">{{ __('saved') }}</span>
            <button
              v-if="userChart"
              type="button"
              class="ml-auto text-xs text-ink-gray-5 hover:text-ink-red-7"
              @click="clearReportChart"
            >
              Clear chart
            </button>
          </div>
          <svg
            v-if="effectiveChart.type === 'Line' && chartSeries.values.length > 1"
            viewBox="0 0 640 170"
            class="h-44 w-full"
            preserveAspectRatio="none"
          >
            <polyline :points="linePoints(chartSeries)" fill="none" stroke="#171717" stroke-width="2" />
            <circle
              v-for="(v, i) in chartSeries.values"
              :key="i"
              :cx="(i / (chartSeries.values.length - 1)) * 640"
              :cy="150 - (v / chartSeries.max) * 140"
              r="4"
              fill="#171717"
            />
          </svg>
          <div v-else class="flex h-44 items-end gap-2">
            <div
              v-for="(label, i) in chartSeries.labels"
              :key="i"
              class="flex min-w-0 flex-1 flex-col items-center justify-end gap-1"
            >
              <span class="text-[11px] tabular-nums text-ink-gray-6">{{ chartSeries.values[i] }}</span>
              <div
                class="w-full rounded-t-4 bg-ink-gray-9"
                :style="{ height: `${Math.max(2, (chartSeries.values[i] / chartSeries.max) * 120)}px` }"
              />
              <span class="w-full truncate text-center text-[10px] text-ink-gray-5" :title="label">{{ label }}</span>
            </div>
          </div>
        </div>

        <div v-if="run" class="overflow-auto rounded-8 border border-outline-gray-1 bg-surface-base">
          <table class="min-w-full border-collapse text-sm">
            <thead class="sticky top-0 bg-surface-gray-1">
              <tr>
                <th
                  v-for="column in columns"
                  :key="column.fieldname"
                  class="border-b border-outline-gray-1 px-3 py-1.5 text-left font-medium text-ink-gray-5"
                >
                  {{ column.label }}
                </th>
              </tr>
            </thead>
            <tbody>
              <tr v-for="(row, idx) in run.result" :key="idx" class="even:bg-surface-gray-1">
                <td
                  v-for="column in columns"
                  :key="column.fieldname"
                  class="border-b border-outline-gray-1 px-3 py-1.5 text-ink-gray-9"
                >
                  {{ row[column.fieldname] ?? '' }}
                </td>
              </tr>
              <tr v-if="!run.result.length">
                <td :colspan="Math.max(columns.length, 1)" class="px-3 py-6 text-center text-ink-gray-4">{{ __('No rows') }}</td>
              </tr>
            </tbody>
          </table>
        </div>
        <p v-else-if="!loading && !error && reports.length" class="text-sm text-ink-gray-4">{{ __('Select a report.') }}</p>
      </section>
    </div>
  </div>

  <Dialog
    :open="customizeOpen"
    :title="custIsEdit ? `Edit ${custName}` : `Customize ${custReference}`"
    size="xl"
    @update:open="(v: boolean) => (customizeOpen = v)"
  >
    <div class="space-y-4">
      <div class="grid grid-cols-2 gap-3">
        <div>
          <label class="mb-1 block text-[12px] font-medium text-ink-gray-7">{{ __('Reference Report') }}</label>
          <TextInput :model-value="custReference" size="sm" variant="outline" disabled />
        </div>
        <div>
          <label class="mb-1 block text-[12px] font-medium text-ink-gray-7">{{ __('Custom Report Name *') }}</label>
          <TextInput v-model="custName" size="sm" variant="outline" :placeholder="__('Report name')" />
        </div>
      </div>

      <div>
        <p class="mb-1.5 text-xs font-medium text-ink-gray-6">{{ __('Columns') }}</p>
        <div class="flex flex-wrap gap-x-4 gap-y-1.5">
          <label
            v-for="c in custBaseRun?.columns ?? []"
            :key="c.fieldname"
            class="flex cursor-pointer items-center gap-1.5 text-sm text-ink-gray-8"
          >
            <input
              type="checkbox"
              class="size-3.5 cursor-pointer rounded-3 accent-[#171717]"
              :checked="custSelected.includes(c.fieldname)"
              @change="(ev: Event) => { const on = (ev.target as HTMLInputElement).checked; custSelected = on ? [...custSelected, c.fieldname] : custSelected.filter((x) => x !== c.fieldname) }"
            />
            {{ c.label || c.fieldname }}
          </label>
        </div>
        <p class="mt-1 text-[11px] text-ink-gray-4">{{ __('Unchecked columns are hidden in the custom report.') }}</p>
      </div>

      <div>
        <p class="mb-1.5 text-xs font-medium text-ink-gray-6">{{ __('Lookup Columns') }}</p>
        <div v-for="(lk, li) in custLookups" :key="li" class="mb-1 flex flex-wrap items-center gap-2 text-sm text-ink-gray-8">
          <span class="rounded-4 bg-surface-gray-2 px-2 py-0.5 text-xs">{{ lk.label }}</span>
          <span class="text-xs text-ink-gray-5">{{ lk.doctype }}.{{ lk.field }} via {{ lk.linkField }}</span>
          <button type="button" class="text-ink-gray-5 hover:text-ink-red-7" :title="__('Remove lookup column')" @click="custLookups = custLookups.filter((_, i) => i !== li)">×</button>
        </div>
        <p v-if="!custLookups.length" class="mb-1 text-xs text-ink-gray-4">{{ __('No lookup columns yet.') }}</p>
        <div class="mt-2 flex flex-wrap items-center gap-2">
          <div class="min-w-[150px]">
            <Select v-model="custNewLookup.doctype" size="sm" :options="builderDoctypeOptions" :placeholder="__('Target DocType')" />
          </div>
          <div class="min-w-[140px]">
            <Select v-model="custNewLookup.field" size="sm" :options="custLookupFieldOptions" :placeholder="__('Field')" />
          </div>
          <div class="min-w-[140px]">
            <Select v-model="custNewLookup.linkField" size="sm" :options="custBaseColumnOptions" :placeholder="__('Via column')" />
          </div>
          <div class="min-w-[130px]">
            <Select v-model="custNewLookup.insertAfter" size="sm" :options="custInsertAfterOptions" :placeholder="__('Insert after')" />
          </div>
          <div class="w-36">
            <TextInput v-model="custNewLookup.label" size="sm" variant="outline" :placeholder="__('Label (optional)')" />
          </div>
          <Button theme="gray" variant="outline" size="sm" :label="__('Add lookup')" @click="addLookup" />
        </div>
      </div>

      <div>
        <label class="mb-1 block text-[12px] font-medium text-ink-gray-7">{{ __('Default Filters (JSON)') }}</label>
        <textarea
          v-model="custFiltersText"
          :class="[INPUT_CLASS, 'h-20 font-mono text-xs']"
          spellcheck="false"
        />
      </div>
    </div>
    <template #actions>
      <Button variant="subtle" :label="__('Cancel')" @click="customizeOpen = false" />
      <Button :label="__('Save Customization')" :loading="customizeSaving" @click="saveCustomize" />
    </template>
  </Dialog>

  <Dialog
    :open="chartDialogOpen"
    :title="__('Report Chart')"
    size="md"
    @update:open="(v: boolean) => (chartDialogOpen = v)"
  >
    <div class="space-y-3">
      <div class="grid grid-cols-3 gap-3">
        <div>
          <label class="mb-1 block text-[12px] font-medium text-ink-gray-7">{{ __('Type') }}</label>
          <Select
            v-model="chartDraft.type"
            size="sm"
            :options="CHART_TYPES.map((t) => ({ label: t, value: t }))"
          />
        </div>
        <div>
          <label class="mb-1 block text-[12px] font-medium text-ink-gray-7">{{ __('X Field') }}</label>
          <Select
            v-model="chartDraft.x_field"
            size="sm"
            :options="categoryColumns.map((c) => ({ label: c.label || c.fieldname, value: c.fieldname }))"
          />
        </div>
        <div>
          <label class="mb-1 block text-[12px] font-medium text-ink-gray-7">{{ __('Y Field') }}</label>
          <Select
            v-model="chartDraft.y_field"
            size="sm"
            :options="numericColumns.map((c) => ({ label: c.label || c.fieldname, value: c.fieldname }))"
          />
        </div>
      </div>
      <div v-if="chartPreviewSeries" class="rounded-6 border border-outline-gray-1 bg-surface-gray-1 p-3">
        <div class="flex h-36 items-end gap-2">
          <div
            v-for="(label, i) in chartPreviewSeries.labels"
            :key="i"
            class="flex min-w-0 flex-1 flex-col items-center justify-end gap-1"
          >
            <span class="text-[11px] tabular-nums text-ink-gray-6">{{ chartPreviewSeries.values[i] }}</span>
            <div
              class="w-full rounded-t-4 bg-ink-gray-9"
              :style="{ height: `${Math.max(2, (chartPreviewSeries.values[i] / chartPreviewSeries.max) * 100)}px` }"
            />
            <span class="w-full truncate text-center text-[10px] text-ink-gray-5" :title="label">{{ label }}</span>
          </div>
        </div>
      </div>
      <p class="text-[11px] text-ink-gray-4">
        The chart choice is saved per user for this report (values are summed per X category).
      </p>
    </div>
    <template #actions>
      <Button variant="subtle" :label="__('Cancel')" @click="chartDialogOpen = false" />
      <Button :label="__('Create Chart')" @click="saveReportChart" />
    </template>
  </Dialog>
</template>
