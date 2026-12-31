<script setup lang="ts">
import { __ } from '../i18n'
import { computed, onMounted, reactive, ref, watch } from 'vue'
import { useRouter } from 'vue-router'
import { paths } from '../router'
import { Button } from '../ui'
import CheckBox from './CheckBox.vue'
import DocFieldEditor from './DocFieldEditor.vue'
import DocPermGrid from './DocPermGrid.vue'
import PageHeader from './PageHeader.vue'
import SelectInput from './SelectInput.vue'
import StatusPill from './StatusPill.vue'
import { INPUT_CLASS, TEXTAREA_CLASS } from './styles'
import { ApiError, deleteDocType, getDocType, saveDocType, type DocField, type DocPerm, type DocType } from '../api'
import { ensureLoaded, flag, putDocType, removeDocType } from '../store'
import { deepClone, formatDateTime, isLayoutField, isSnakeCase } from '../utils'
import { toast } from '../toast'

const props = defineProps<{
  name?: string
  isNew?: boolean
}>()

const router = useRouter()

type Tab = 'fields' | 'permissions' | 'settings'
const tab = ref<Tab>('fields')

const loading = ref(false)
const saving = ref(false)
const deleting = ref(false)
const loadError = ref<string | null>(null)
const isExisting = ref(false)
const originalName = ref<string | null>(null)
const modifiedAt = ref('')

function blankDocType(): DocType {
  return {
    name: '',
    module: 'Custom',
    istable: 0,
    issingle: 0,
    is_submittable: 0,
    autoname: '',
    naming_series: '',
    title_field: '',
    search_fields: '',
    sort_field: 'modified',
    sort_order: 'desc',
    allow_rename: 0,
    track_changes: 1,
    quick_entry: 0,
    custom: 1,
    description: '',
    fields: [],
    permissions: [],
  }
}

type BuilderDoc = DocType & { fields: DocField[]; permissions: DocPerm[] }

const dt = reactive<BuilderDoc>(blankDocType() as BuilderDoc)

function assign(d: DocType) {
  const fresh = blankDocType()
  Object.assign(dt, fresh, deepClone(d))
  dt.fields = Array.isArray(d.fields) ? d.fields.map((f) => ({ ...f })) : []
  dt.permissions = Array.isArray(d.permissions) ? d.permissions.map((p) => ({ ...p })) : []
  // Normalise flags to 0/1 so CheckBox binding & payloads are consistent.
  for (const k of ['istable', 'issingle', 'is_submittable', 'allow_rename', 'track_changes', 'quick_entry', 'custom'] as const) {
    ;(dt as Record<string, unknown>)[k] = flag((dt as Record<string, unknown>)[k]) ? 1 : 0
  }
}

async function load() {
  if (props.isNew || !props.name) {
    isExisting.value = false
    originalName.value = null
    modifiedAt.value = ''
    assign(blankDocType())
    return
  }
  loading.value = true
  loadError.value = null
  try {
    const d = await getDocType(props.name)
    assign(d)
    putDocType(d)
    isExisting.value = true
    originalName.value = d.name
    const m = (d as Record<string, unknown>).modified
    modifiedAt.value = typeof m === 'string' ? m : ''
  } catch (e) {
    loadError.value = e instanceof ApiError ? e.message : 'Failed to load DocType'
    toast.error(loadError.value)
  } finally {
    loading.value = false
  }
}

watch(() => [props.name, props.isNew], load, { immediate: false })
onMounted(load)

/* ---------------- Fields tab ---------------- */

const editorOpen = ref(false)
const editorMode = ref<'add' | 'edit'>('add')
const editorIndex = ref<number | null>(null)

const dataFields = computed(() => dt.fields.filter((f) => !isLayoutField(f)))
const titleFieldOptions = computed(() => [
  { value: '', label: '(none)' },
  ...dataFields.value.map((f) => ({ value: f.fieldname, label: `${f.label || f.fieldname} (${f.fieldname})` })),
])
const tableFieldOptions = computed(() => [
  { value: '', label: '(none)' },
  ...dataFields.value
    .filter((f) => f.fieldtype === 'Table' && f.options)
    .map((f) => ({ value: f.fieldname, label: `${f.label || f.fieldname} (${f.options})` })),
])

function openAdd() {
  editorMode.value = 'add'
  editorIndex.value = null
  editorOpen.value = true
}

function openEdit(idx: number) {
  editorMode.value = 'edit'
  editorIndex.value = idx
  editorOpen.value = true
}

function onEditorSave(f: DocField) {
  if (editorMode.value === 'add') {
    dt.fields.push(f)
  } else if (editorIndex.value !== null) {
    dt.fields.splice(editorIndex.value, 1, f)
  }
  editorOpen.value = false
  editorIndex.value = null
}

const existingNames = computed(() => {
  const set = new Set<string>()
  dt.fields.forEach((f, i) => {
    if (editorMode.value === 'edit' && i === editorIndex.value) return
    set.add(f.fieldname)
  })
  return Array.from(set)
})

const editingField = computed<DocField | null>(() => {
  if (editorMode.value === 'edit' && editorIndex.value !== null) return dt.fields[editorIndex.value] ?? null
  return null
})

function move(idx: number, dir: -1 | 1) {
  const j = idx + dir
  if (j < 0 || j >= dt.fields.length) return
  const arr = dt.fields
  const tmp = arr[idx]
  arr[idx] = arr[j]
  arr[j] = tmp
}

function removeField(idx: number) {
  const f = dt.fields[idx]
  const label = f.label || f.fieldname
  if (!window.confirm(`Delete field “${label}”?`)) return
  dt.fields.splice(idx, 1)
}

function fieldTypeClass(t: string): string {
  if (isLayoutField({ fieldtype: t })) return 'bg-surface-gray-2 text-ink-gray-7'
  if (t === 'Table' || t === 'Table MultiSelect') return 'bg-surface-violet-1 text-ink-violet-7'
  if (['Select'].includes(t)) return 'bg-surface-amber-1 text-ink-amber-7'
  if (['Link', 'Dynamic Link'].includes(t)) return 'bg-surface-blue-1 text-ink-blue-7'
  return 'bg-surface-gray-2 text-ink-gray-7'
}

const layoutIcon = (t: string) => (t === 'Column Break' ? '⇅' : t === 'Tab Break' ? '▤' : '▬')

/* ---------------- Settings ---------------- */

const autonameOptions = [
  { value: '', label: '—' },
  { value: 'hash', label: 'Hash (random)' },
  { value: 'naming_series', label: 'By Naming Series field' },
  { value: 'field:fieldname', label: 'By field: field:fieldname' },
]
const sortOrderOptions = [
  { value: 'asc', label: 'Ascending' },
  { value: 'desc', label: 'Descending' },
]
const namingSeriesEnabled = computed(() => (dt.autoname || '') === 'naming_series')

/* ---------------- Save / delete ---------------- */

const nameError = ref<string | null>(null)

function validateForSave(): boolean {
  nameError.value = null
  const n = (dt.name || '').trim()
  if (!n) {
    nameError.value = 'DocType name is required.'
    tab.value = 'settings'
    return false
  }
  if (/\s/.test(n) && !/^[A-Za-z][A-Za-z0-9 ]*$/.test(n)) {
    nameError.value = 'DocType name must contain letters, digits and spaces only.'
    tab.value = 'settings'
    return false
  }
  if (isExisting.value && originalName.value && n !== originalName.value) {
    nameError.value = 'Renaming an existing DocType is not supported yet — delete and recreate instead.'
    tab.value = 'settings'
    return false
  }
  for (const f of dt.fields) {
    if (!f.fieldname || !isSnakeCase(f.fieldname)) {
      toast.error(`Invalid fieldname “${f.fieldname}”. Use snake_case.`)
      tab.value = 'fields'
      return false
    }
  }
  const seen = new Set<string>()
  for (const f of dt.fields) {
    if (seen.has(f.fieldname)) {
      toast.error(`Duplicate fieldname “${f.fieldname}”.`)
      tab.value = 'fields'
      return false
    }
    seen.add(f.fieldname)
  }
  return true
}

function buildPayload(): DocType {
  const payload: DocType = { ...deepClone(dt) }
  payload.name = dt.name.trim()
  payload.fields = dt.fields.map((f, i) => ({ ...f, idx: i + 1 }))
  payload.permissions = (dt.permissions ?? []).map((p: DocPerm) => ({ ...p }))
  return payload
}

async function save() {
  if (!validateForSave()) return
  saving.value = true
  try {
    const payload = buildPayload()
    await saveDocType(payload)
    putDocType(payload)
    toast.success(`DocType ${payload.name} saved`)
    if (!isExisting.value) {
      isExisting.value = true
      originalName.value = payload.name
      router.replace(paths.builder(payload.name))
    } else {
      // Refresh modified timestamp without clobbering unsaved flags
      try {
        const fresh = await getDocType(payload.name)
        modifiedAt.value = typeof fresh.modified === 'string' ? fresh.modified : ''
      } catch {
        /* non-fatal */
      }
    }
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Failed to save DocType')
  } finally {
    saving.value = false
  }
}

async function removeDocTypeAction() {
  const n = originalName.value || dt.name.trim()
  if (!n) return
  if (!window.confirm(`Delete DocType “${n}”? This cannot be undone.`)) return
  deleting.value = true
  try {
    await deleteDocType(n)
    removeDocType(n)
    toast.success(`DocType ${n} deleted`)
    router.push({ name: 'doctype-list' })
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Failed to delete DocType')
  } finally {
    deleting.value = false
  }
}

function openRecords() {
  const n = originalName.value || dt.name.trim()
  if (!n) return
  router.push(paths.docList(n))
}

const breadcrumbs = computed(() => [
  { label: 'DocTypes', to: '/doctypes' },
  { label: props.isNew || !props.name ? 'New DocType' : (originalName.value || props.name) },
])

const moduleOptions = computed(() => {
  const mods = new Set(['Custom', 'Core', 'Administration', 'Setup', 'Sales', 'Accounts', 'Stock'])
  if (dt.module) mods.add(dt.module)
  return Array.from(mods).map((m) => ({ value: m, label: m }))
})

async function preloadChild(t: string) {
  if (!t) return
  try {
    await ensureLoaded(t)
  } catch {
    /* child doctype may not exist yet */
  }
}

// Keep child DocType metadata warm so the records form renders grids instantly.
watch(
  () => dt.fields.filter((f) => f.fieldtype === 'Table' && f.options).map((f) => String(f.options)),
  (children) => {
    const unique = Array.from(new Set(children))
    unique.forEach((c) => void preloadChild(c))
  },
  { immediate: true },
)
</script>

<template>
  <div>
    <PageHeader
      :title="isExisting ? dt.name : 'New DocType'"
      :breadcrumbs="breadcrumbs"
      :subtitle="isExisting ? `${dt.module || 'No module'} · ${dataFields.length} field${dataFields.length === 1 ? '' : 's'}` : 'Define a new DocType and its fields'"
    >
      <template #badges>
        <StatusPill v-if="flag(dt.is_submittable)" kind="indigo" :dot="false" label="Submittable" />
        <StatusPill v-if="flag(dt.istable)" kind="blue" :dot="false" label="Child Table" />
        <StatusPill v-if="flag(dt.issingle)" kind="warn" :dot="false" label="Single" />
      </template>
      <template #actions>
        <span v-if="modifiedAt" class="mr-1 hidden text-[11.5px] text-ink-gray-4 sm:inline">
          Modified {{ formatDateTime(modifiedAt) }}
        </span>
        <Button v-if="isExisting" theme="gray" variant="subtle" size="sm" icon-left="lucide-table-2" label="Open Records" @click="openRecords" />
        <Button v-if="isExisting" theme="red" variant="subtle" size="sm" icon-left="lucide-trash-2" label="Delete" :loading="deleting" @click="removeDocTypeAction" />
        <Button theme="gray" variant="solid" size="sm" icon-left="lucide-check" label="Save" :loading="saving" @click="save" />
      </template>
      <template #tabs>
        <div class="flex gap-1">
          <button
            v-for="t in (['fields', 'permissions', 'settings'] as Tab[])"
            :key="t"
            :class="[
              '-mb-px border-b-2 px-3 py-2 text-[12.5px] font-medium capitalize transition-colors',
              tab === t ? 'border-outline-gray-4 text-ink-blue-7' : 'border-transparent text-ink-gray-5 hover:border-outline-gray-1 hover:text-ink-gray-9',
            ]"
            @click="tab = t"
          >
            {{ t.charAt(0).toUpperCase() + t.slice(1) }}
            <span v-if="t === 'fields'" class="ml-1 rounded bg-surface-gray-2 px-1 text-[10.5px] text-ink-gray-7">{{ dt.fields.length }}</span>
            <span v-else-if="t === 'permissions' && dt.permissions.length" class="ml-1 rounded bg-surface-gray-2 px-1 text-[10.5px] text-ink-gray-7">{{ dt.permissions.length }}</span>
          </button>
        </div>
      </template>
    </PageHeader>

    <div class="mx-auto w-full max-w-[1400px] px-6 py-5">
      <!-- Loading / error -->
      <div v-if="loading" class="flex items-center gap-2 py-16 text-[13px] text-ink-gray-5">
        <svg class="animate-spin" width="14" height="14" viewBox="0 0 24 24" fill="none">
          <circle cx="12" cy="12" r="9" stroke="currentColor" stroke-width="3" opacity="0.25" />
          <path d="M21 12a9 9 0 0 0-9-9" stroke="currentColor" stroke-width="3" stroke-linecap="round" />
        </svg>
        Loading DocType…
      </div>
      <div v-else-if="loadError" class="flex flex-col items-center gap-3 py-16 text-center">
        <div class="flex h-10 w-10 items-center justify-center rounded-full bg-surface-red-1 text-ink-red-7">
          <span class="lucide-triangle-alert size-5" />
        </div>
        <p class="text-[13px] font-medium text-ink-gray-9">{{ __('Could not load DocType') }}</p>
        <p class="max-w-md text-[12px] text-ink-gray-5">{{ loadError }}</p>
        <div class="flex gap-2">
          <Button theme="gray" variant="outline" size="sm" icon-left="lucide-refresh-cw" label="Retry" @click="load" />
          <Button theme="gray" variant="ghost" size="sm" label="Back to DocTypes" @click="router.push({ name: 'doctype-list' })" />
        </div>
      </div>

      <template v-else>
        <!-- ================= FIELDS ================= -->
        <section v-show="tab === 'fields'" class="layout-tab-panel">
          <div class="mb-3 flex items-center justify-between">
            <div>
              <h2 class="text-[13px] font-semibold text-ink-gray-9">{{ __('Fields') }}</h2>
              <p class="text-[11.5px] text-ink-gray-5">{{ dataFields.length }} data field{{ dataFields.length === 1 ? '' : 's' }} · {{ dt.fields.length - dataFields.length }} layout break{{ dt.fields.length - dataFields.length === 1 ? '' : 's' }}</p>
            </div>
            <Button theme="gray" variant="solid" size="sm" icon-left="lucide-plus" label="Add Field" @click="openAdd" />
          </div>

          <div class="overflow-hidden rounded-8 border border-outline-gray-1 bg-surface-base">
            <div v-if="dt.fields.length === 0" class="flex flex-col items-center gap-2 px-6 py-14 text-center">
              <div class="flex h-10 w-10 items-center justify-center rounded-8 bg-surface-blue-1 text-ink-blue-7">
                <span class="lucide-sliders-horizontal size-5" />
              </div>
              <p class="text-[13px] font-medium text-ink-gray-9">{{ __('No fields yet') }}</p>
              <p class="max-w-sm text-[12px] text-ink-gray-5">{{ __('Add fields to define what a record of this DocType stores.') }}</p>
              <Button theme="gray" variant="solid" size="sm" icon-left="lucide-plus" label="Add Field" class="mt-1" @click="openAdd" />
            </div>

            <table v-else class="w-full border-collapse text-[12.5px]">
              <thead>
                <tr class="border-b border-outline-gray-1 bg-surface-gray-1 text-[11px] font-semibold uppercase tracking-[0.3px] text-ink-gray-5">
                  <th class="w-16 px-2 py-2 text-left font-semibold">{{ __('Order') }}</th>
                  <th class="px-3 py-2 text-left font-semibold">{{ __('Fieldname') }}</th>
                  <th class="px-3 py-2 text-left font-semibold">{{ __('Label') }}</th>
                  <th class="px-3 py-2 text-left font-semibold">{{ __('Type') }}</th>
                  <th class="px-2 py-2 text-center font-semibold">{{ __('Reqd') }}</th>
                  <th class="px-2 py-2 text-center font-semibold">{{ __('In List') }}</th>
                  <th class="px-3 py-2 text-left font-semibold">{{ __('Options') }}</th>
                  <th class="w-20 px-2 py-2 text-right font-semibold"></th>
                </tr>
              </thead>
              <tbody>
                <template v-for="(f, idx) in dt.fields" :key="f.fieldname + ':' + idx">
                  <!-- Layout divider rows -->
                  <tr v-if="isLayoutField(f)" class="border-b border-outline-gray-1 bg-surface-gray-1">
                    <td class="px-2 py-1">
                      <div class="flex items-center gap-0.5">
                        <button class="rounded p-0.5 text-ink-gray-4 hover:bg-surface-gray-3 hover:text-ink-gray-9 disabled:opacity-30" :disabled="idx === 0" title="Move up" @click="move(idx, -1)">
                          <span class="lucide-arrow-up size-3" />
                        </button>
                        <button class="rounded p-0.5 text-ink-gray-4 hover:bg-surface-gray-3 hover:text-ink-gray-9 disabled:opacity-30" :disabled="idx === dt.fields.length - 1" title="Move down" @click="move(idx, 1)">
                          <span class="lucide-arrow-down size-3" />
                        </button>
                      </div>
                    </td>
                    <td colspan="5" class="px-3 py-1.5">
                      <div class="flex items-center gap-2 text-[11.5px] text-ink-gray-7">
                        <span class="text-ink-gray-4">{{ layoutIcon(f.fieldtype) }}</span>
                        <span class="rounded bg-surface-base px-1.5 py-0.5 font-medium ring-1 ring-outline-gray-2">{{ f.fieldtype }}</span>
                        <span class="font-medium">{{ f.label || f.fieldname }}</span>
                        <span class="font-mono text-[10.5px] text-ink-gray-4">{{ f.fieldname }}</span>
                      </div>
                    </td>
                    <td class="px-3 py-1.5 text-[11px] text-ink-gray-4">
                      <span v-if="f.fieldtype === 'Section Break' && f.options">{{ f.options }}</span>
                    </td>
                    <td class="px-2 py-1.5">
                      <div class="flex justify-end gap-0.5">
                        <button class="rounded p-1 text-ink-gray-4 hover:bg-surface-gray-3 hover:text-ink-blue-7" title="Edit" @click="openEdit(idx)">
                          <span class="lucide-pencil size-3" />
                        </button>
                        <button class="rounded p-1 text-ink-gray-4 hover:bg-surface-red-1 hover:text-ink-red-7" title="Delete" @click="removeField(idx)">
                          <span class="lucide-trash-2 size-3" />
                        </button>
                      </div>
                    </td>
                  </tr>

                  <!-- Data field rows -->
                  <tr v-else class="group border-b border-outline-gray-1 last:border-0 hover:bg-surface-gray-1">
                    <td class="px-2 py-1.5">
                      <div class="flex items-center gap-0.5">
                        <button class="rounded p-0.5 text-ink-gray-4 hover:bg-surface-gray-3 hover:text-ink-gray-9 disabled:opacity-30" :disabled="idx === 0" title="Move up" @click="move(idx, -1)">
                          <span class="lucide-arrow-up size-3" />
                        </button>
                        <button class="rounded p-0.5 text-ink-gray-4 hover:bg-surface-gray-3 hover:text-ink-gray-9 disabled:opacity-30" :disabled="idx === dt.fields.length - 1" title="Move down" @click="move(idx, 1)">
                          <span class="lucide-arrow-down size-3" />
                        </button>
                      </div>
                    </td>
                    <td class="px-3 py-1.5">
                      <span class="font-mono text-[11.5px] text-ink-gray-9">{{ f.fieldname }}</span>
                      <span v-if="flag(f.unique)" class="ml-1 rounded bg-surface-amber-1 px-1 text-[9.5px] font-semibold uppercase text-ink-amber-7">{{ __('unique') }}</span>
                    </td>
                    <td class="px-3 py-1.5 text-ink-gray-7">{{ f.label || '—' }}</td>
                    <td class="px-3 py-1.5">
                      <span :class="['rounded px-1.5 py-0.5 text-[11px] font-medium', fieldTypeClass(f.fieldtype)]">{{ f.fieldtype }}</span>
                    </td>
                    <td class="px-2 py-1.5 text-center">
                      <span v-if="flag(f.reqd)" class="text-ink-red-7">●</span>
                      <span v-else class="text-ink-gray-3">–</span>
                    </td>
                    <td class="px-2 py-1.5 text-center">
                      <span v-if="flag(f.in_list_view)" class="text-ink-green-7">✓</span>
                      <span v-else class="text-ink-gray-3">–</span>
                    </td>
                    <td class="max-w-[220px] truncate px-3 py-1.5 font-mono text-[11px] text-ink-gray-5" :title="f.options">
                      {{ f.options || '—' }}
                    </td>
                    <td class="px-2 py-1.5">
                      <div class="flex justify-end gap-0.5">
                        <button class="rounded p-1 text-ink-gray-4 hover:bg-surface-gray-3 hover:text-ink-blue-7" title="Edit" @click="openEdit(idx)">
                          <span class="lucide-pencil size-3" />
                        </button>
                        <button class="rounded p-1 text-ink-gray-4 hover:bg-surface-red-1 hover:text-ink-red-7" title="Delete" @click="removeField(idx)">
                          <span class="lucide-trash-2 size-3" />
                        </button>
                      </div>
                    </td>
                  </tr>
                </template>
              </tbody>
            </table>
          </div>
        </section>

        <!-- ================= PERMISSIONS ================= -->
        <section v-show="tab === 'permissions'" class="layout-tab-panel">
          <div class="mb-3">
            <h2 class="text-[13px] font-semibold text-ink-gray-9">{{ __('Permissions') }}</h2>
            <p class="text-[11.5px] text-ink-gray-5">{{ __('Control which roles can read, write, create and submit records of this DocType.') }}</p>
          </div>
          <DocPermGrid v-model="dt.permissions" />
        </section>

        <!-- ================= SETTINGS ================= -->
        <section v-show="tab === 'settings'" class="layout-tab-panel max-w-[760px]">
          <div class="rounded-8 border border-outline-gray-1 bg-surface-base">
            <div class="border-b border-outline-gray-1 px-4 py-2.5">
              <h2 class="text-[13px] font-semibold text-ink-gray-9">{{ __('General') }}</h2>
            </div>
            <div class="grid grid-cols-1 gap-x-6 gap-y-3.5 px-4 py-4 sm:grid-cols-2">
              <div class="sm:col-span-2">
                <label class="mb-1 block text-[12px] font-medium text-ink-gray-7">{{ __('DocType Name') }} <span class="text-ink-red-7">*</span></label>
                <input
                  v-model="dt.name"
                  :class="[INPUT_CLASS, nameError ? 'border-outline-red-3' : '', isExisting ? 'bg-surface-gray-2 text-ink-gray-5' : '']"
                  :disabled="isExisting"
                  placeholder="DocType name, e.g. Customer"
                />
                <p v-if="nameError" class="mt-1 text-[11px] text-ink-red-7">{{ nameError }}</p>
                <p v-else class="mt-1 text-[11px] text-ink-gray-4">{{ __('Written once — the DocType name is its primary key.') }}</p>
              </div>

              <div>
                <label class="mb-1 block text-[12px] font-medium text-ink-gray-7">{{ __('Module') }}</label>
                <SelectInput v-model="dt.module" :options="moduleOptions" empty-label="—" />
              </div>
              <div>
                <label class="mb-1 block text-[12px] font-medium text-ink-gray-7">{{ __('Sort Field') }}</label>
                <input v-model="dt.sort_field" :class="[INPUT_CLASS, 'font-mono text-[12px]']" placeholder="modified" />
              </div>

              <div>
                <label class="mb-1 block text-[12px] font-medium text-ink-gray-7">{{ __('Auto Naming') }}</label>
                <SelectInput v-model="dt.autoname" :options="autonameOptions" />
              </div>
              <div>
                <label class="mb-1 block text-[12px] font-medium text-ink-gray-7">{{ __('Naming Series') }}</label>
                <input
                  v-model="dt.naming_series"
                  :class="[INPUT_CLASS, 'font-mono text-[12px]', !namingSeriesEnabled ? 'opacity-60' : '']"
                  :disabled="!namingSeriesEnabled"
                  placeholder="SAL-ORD-.YYYY.-"
                />
              </div>

              <div>
                <label class="mb-1 block text-[12px] font-medium text-ink-gray-7">{{ __('Title Field') }}</label>
                <SelectInput v-model="dt.title_field" :options="titleFieldOptions" />
              </div>
              <div>
                <label class="mb-1 block text-[12px] font-medium text-ink-gray-7">{{ __('Search Fields') }}</label>
                <input v-model="dt.search_fields" :class="[INPUT_CLASS, 'font-mono text-[12px]']" placeholder="e.g. customer_name" />
              </div>

              <div>
                <label class="mb-1 block text-[12px] font-medium text-ink-gray-7">{{ __('Sort Order') }}</label>
                <SelectInput v-model="dt.sort_order" :options="sortOrderOptions" />
              </div>
              <div class="sm:col-span-2">
                <label class="mb-1 block text-[12px] font-medium text-ink-gray-7">{{ __('Description') }}</label>
                <textarea v-model="dt.description as string" :class="[TEXTAREA_CLASS, 'min-h-[56px]']" placeholder="Shown at the top of the record list" />
              </div>
            </div>

            <div class="border-t border-outline-gray-1 px-4 py-4">
              <h3 class="mb-3 text-[12px] font-semibold text-ink-gray-9">{{ __('Behaviour') }}</h3>
              <div class="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
                <CheckBox v-model="dt.allow_rename" label="Allow Rename" />
                <CheckBox v-model="dt.track_changes" label="Track Changes" />
                <CheckBox v-model="dt.quick_entry" label="Quick Entry" />
                <CheckBox v-model="dt.is_submittable" label="Is Submittable" />
                <CheckBox v-model="dt.istable" label="Is Child Table (istable)" />
                <CheckBox v-model="dt.issingle" label="Is Single (issingle)" />
              </div>
              <p class="mt-2.5 text-[11px] text-ink-gray-4">
                Submittable DocTypes go Draft → Submitted → Cancelled. Child tables are embedded inside a parent DocType via a Table field.
              </p>
            </div>
          </div>

          <div v-if="isExisting" class="mt-4 flex items-center justify-end gap-2">
            <Button theme="red" variant="subtle" size="sm" icon-left="lucide-trash-2" label="Delete DocType" :loading="deleting" @click="removeDocTypeAction" />
            <Button theme="gray" variant="solid" size="sm" label="Save" :loading="saving" @click="save" />
          </div>
        </section>
      </template>
    </div>

    <DocFieldEditor
      :open="editorOpen"
      :mode="editorMode"
      :field="editingField"
      :existing-fieldnames="existingNames"
      @close="editorOpen = false"
      @save="onEditorSave"
    />
  </div>
</template>
