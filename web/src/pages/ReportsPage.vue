<script setup lang="ts">
import { computed, onMounted, ref, watch } from 'vue'
import { useRouter } from 'vue-router'
import { Button, Dialog, Select, TextInput } from '../ui'
import {
  ApiError,
  callMethod,
  createDoc,
  getDoc,
  listDocTypes,
  listDocs,
  previewQuery,
  runReport,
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

onMounted(loadReports)
</script>

<template>
  <div class="flex h-[calc(100vh-3rem)] flex-col">
    <header class="flex h-12 shrink-0 items-center gap-2 border-b border-outline-gray-1 bg-surface-base px-4">
      <span class="lucide-table-2 size-4 text-ink-gray-5" />
      <h1 class="text-base font-medium text-ink-gray-9">Reports</h1>
      <span v-if="run" class="text-sm text-ink-gray-4">{{ run.result.length }} rows</span>
      <div class="ml-auto flex items-center gap-2">
        <Button theme="gray" variant="subtle" size="sm" icon-left="lucide-play" label="Run" :loading="running" @click="runSelected(selected)" />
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
        <Button theme="gray" variant="solid" size="sm" icon-left="lucide-plus" label="New Report" @click="openBuilder" />
      </div>
    </header>

    <div v-if="builderOpen" class="shrink-0 space-y-3 overflow-y-auto border-b border-outline-gray-1 bg-surface-base px-4 py-3" style="max-height: 46%">
      <div class="flex flex-wrap items-center gap-2">
        <span class="text-sm font-medium text-ink-gray-7">DocType</span>
        <div class="min-w-[180px]">
          <Select v-model="builderDoctype" size="sm" :options="builderDoctypeOptions" placeholder="Select a DocType" />
        </div>
        <Button theme="gray" variant="outline" size="sm" icon-left="lucide-play" label="Preview" :loading="previewing" :disabled="!builderDoctype" @click="runPreview" />
        <Button theme="gray" variant="solid" size="sm" label="Save Report" :disabled="!builderDoctype" @click="saveBuiltReport" />
        <Button theme="gray" variant="ghost" size="sm" label="Close" @click="builderOpen = false" />
      </div>

      <div v-if="builderDoctype" class="space-y-3">
        <div>
          <p class="mb-1.5 text-xs font-medium text-ink-gray-6">Columns</p>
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
            <p class="text-xs font-medium text-ink-gray-6">Filters</p>
            <Button
              theme="gray"
              variant="subtle"
              size="sm"
              label="Add filter"
              @click="builderFilters = [...builderFilters, { field: '', op: '=', value: '' }]"
            />
          </div>
          <div v-for="(bf, bi) in builderFilters" :key="bi" class="mb-1.5 flex flex-wrap items-center gap-2">
            <div class="min-w-[150px]">
              <Select v-model="bf.field" size="sm" :options="builderFilterFieldOptions" placeholder="Field" />
            </div>
            <div class="w-24">
              <Select v-model="bf.op" size="sm" :options="builderOpOptions" />
            </div>
            <div class="w-44">
              <TextInput v-model="bf.value" size="sm" variant="outline" placeholder="Value" />
            </div>
            <button type="button" class="text-ink-gray-5 hover:text-ink-red-7" title="Remove filter" @click="builderFilters = builderFilters.filter((_, i) => i !== bi)">×</button>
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
                <td :colspan="Math.max(previewRun.columns.length, 1)" class="px-3 py-4 text-center text-ink-gray-4">No rows</td>
              </tr>
            </tbody>
          </table>
        </div>
      </div>
    </div>

    <div class="flex min-h-0 flex-1">
      <aside class="w-56 shrink-0 overflow-y-auto border-r border-outline-gray-1 bg-surface-gray-1 py-2">
        <p class="px-3 pb-1 text-xs text-ink-gray-5">Query Reports</p>
        <p v-if="loading" class="px-3 py-2 text-sm text-ink-gray-4">Loading…</p>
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
                <td :colspan="Math.max(columns.length, 1)" class="px-3 py-6 text-center text-ink-gray-4">No rows</td>
              </tr>
            </tbody>
          </table>
        </div>
        <p v-else-if="!loading && !error && reports.length" class="text-sm text-ink-gray-4">Select a report.</p>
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
          <label class="mb-1 block text-[12px] font-medium text-ink-gray-7">Reference Report</label>
          <TextInput :model-value="custReference" size="sm" variant="outline" disabled />
        </div>
        <div>
          <label class="mb-1 block text-[12px] font-medium text-ink-gray-7">Custom Report Name *</label>
          <TextInput v-model="custName" size="sm" variant="outline" placeholder="Report name" />
        </div>
      </div>

      <div>
        <p class="mb-1.5 text-xs font-medium text-ink-gray-6">Columns</p>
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
        <p class="mt-1 text-[11px] text-ink-gray-4">Unchecked columns are hidden in the custom report.</p>
      </div>

      <div>
        <p class="mb-1.5 text-xs font-medium text-ink-gray-6">Lookup Columns</p>
        <div v-for="(lk, li) in custLookups" :key="li" class="mb-1 flex flex-wrap items-center gap-2 text-sm text-ink-gray-8">
          <span class="rounded-4 bg-surface-gray-2 px-2 py-0.5 text-xs">{{ lk.label }}</span>
          <span class="text-xs text-ink-gray-5">{{ lk.doctype }}.{{ lk.field }} via {{ lk.linkField }}</span>
          <button type="button" class="text-ink-gray-5 hover:text-ink-red-7" title="Remove lookup column" @click="custLookups = custLookups.filter((_, i) => i !== li)">×</button>
        </div>
        <p v-if="!custLookups.length" class="mb-1 text-xs text-ink-gray-4">No lookup columns yet.</p>
        <div class="mt-2 flex flex-wrap items-center gap-2">
          <div class="min-w-[150px]">
            <Select v-model="custNewLookup.doctype" size="sm" :options="builderDoctypeOptions" placeholder="Target DocType" />
          </div>
          <div class="min-w-[140px]">
            <Select v-model="custNewLookup.field" size="sm" :options="custLookupFieldOptions" placeholder="Field" />
          </div>
          <div class="min-w-[140px]">
            <Select v-model="custNewLookup.linkField" size="sm" :options="custBaseColumnOptions" placeholder="Via column" />
          </div>
          <div class="min-w-[130px]">
            <Select v-model="custNewLookup.insertAfter" size="sm" :options="custInsertAfterOptions" placeholder="Insert after" />
          </div>
          <div class="w-36">
            <TextInput v-model="custNewLookup.label" size="sm" variant="outline" placeholder="Label (optional)" />
          </div>
          <Button theme="gray" variant="outline" size="sm" label="Add lookup" @click="addLookup" />
        </div>
      </div>

      <div>
        <label class="mb-1 block text-[12px] font-medium text-ink-gray-7">Default Filters (JSON)</label>
        <textarea
          v-model="custFiltersText"
          :class="[INPUT_CLASS, 'h-20 font-mono text-xs']"
          spellcheck="false"
        />
      </div>
    </div>
    <template #actions>
      <Button variant="subtle" label="Cancel" @click="customizeOpen = false" />
      <Button label="Save Customization" :loading="customizeSaving" @click="saveCustomize" />
    </template>
  </Dialog>
</template>
