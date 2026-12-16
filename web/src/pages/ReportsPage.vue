<script setup lang="ts">
import { computed, onMounted, ref, watch } from 'vue'
import { useRouter } from 'vue-router'
import { Button, Select, TextInput } from '../ui'
import {
  ApiError,
  createDoc,
  listDocTypes,
  listDocs,
  previewQuery,
  runReport,
  type Doc,
  type DocType,
  type ReportRun,
} from '../api'
import { ensureLoaded } from '../store'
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
</template>
