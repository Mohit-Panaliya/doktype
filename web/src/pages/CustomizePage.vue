<script setup lang="ts">
import { computed, onMounted, ref, watch } from 'vue'
import { __ } from '../i18n'
import { useRoute, useRouter } from 'vue-router'
import { Button, Dialog } from '../ui'
import CheckBox from '../components/CheckBox.vue'
import DocFieldEditor from '../components/DocFieldEditor.vue'
import PageHeader from '../components/PageHeader.vue'
import SelectInput from '../components/SelectInput.vue'
import StatusPill from '../components/StatusPill.vue'
import { INPUT_CLASS, TEXTAREA_CLASS } from '../components/styles'
import {
  ApiError,
  createDoc,
  deleteDoc,
  getDocType,
  listDocs,
  updateDoc,
  type Doc,
  type DocField,
  type DocType,
} from '../api'
import { paths } from '../router'
import { ensureLoaded, flag, putDocType } from '../store'
import { isLayoutField, isSnakeCase } from '../utils'
import { toast } from '../toast'

/**
 * Customize Form (Frappe custom/doctype/customize_form subset): overlays
 * over an existing DocType, written as first-class Custom Field /
 * Property Setter documents. Standard DocType JSON is never rewritten
 * here — the builder owns that. Edits take effect on the next meta load
 * (the registry reloads after every overlay write).
 */
const route = useRoute()
const router = useRouter()

const selectedName = ref(String(route.query.doctype ?? 'ToDo'))
const loading = ref(false)
const savingGroup = ref('')
const loadError = ref<string | null>(null)
const meta = ref<DocType | null>(null)
const customFields = ref<Doc[]>([])
const propertySetters = ref<Doc[]>([])
const filter = ref('')

const doctypeOptions = ref<{ value: string; label: string }[]>([])

async function loadDoctypeOptions() {
  try {
    const { listDocTypes } = await import('../api')
    const all = await listDocTypes()
    doctypeOptions.value = all
      .filter((d) => !flag(d.istable) && !flag(d.issingle))
      .map((d) => ({ value: d.name, label: d.name }))
      .sort((a, b) => a.value.localeCompare(b.value))
  } catch {
    doctypeOptions.value = []
  }
}

async function loadAll() {
  const name = selectedName.value
  if (!name) return
  loading.value = true
  loadError.value = null
  try {
    const [m, cf, ps] = await Promise.all([
      getDocType(name),
      listDocs('Custom Field', {
        filters: [['dt', '=', name]],
        limit_page_length: 500,
        order_by: 'idx asc',
      }),
      listDocs('Property Setter', {
        filters: [['doc_type', '=', name]],
        limit_page_length: 500,
        order_by: 'creation asc',
      }),
    ])
    meta.value = m
    customFields.value = cf
    propertySetters.value = ps
  } catch (e) {
    loadError.value = e instanceof ApiError ? e.message : 'Failed to load DocType customizations'
    meta.value = null
  } finally {
    loading.value = false
  }
}

watch(selectedName, () => {
  void loadAll()
})
onMounted(async () => {
  await loadDoctypeOptions()
  await loadAll()
})

const customByFieldname = computed(() => {
  const map = new Map<string, Doc>()
  for (const cf of customFields.value) {
    const fn = String(cf.fieldname ?? '')
    if (fn) map.set(fn, cf)
  }
  return map
})

const docSetters = computed(() =>
  propertySetters.value.filter((p) => String(p.doctype_or_field ?? 'DocType') === 'DocType'),
)
const fieldSetters = computed(() =>
  propertySetters.value.filter((p) => String(p.doctype_or_field ?? 'DocField') === 'DocField'),
)

function setterFor(doctypeOrField: 'DocType' | 'DocField', fieldName: string, property: string): Doc | undefined {
  return propertySetters.value.find(
    (p) =>
      String(p.doctype_or_field ?? 'DocType') === doctypeOrField &&
      String(p.field_name ?? '') === fieldName &&
      String(p.property ?? '') === property,
  )
}

function isCustomField(f: DocField): boolean {
  return customByFieldname.value.has(f.fieldname)
}

const visibleFields = computed(() => {
  const q = filter.value.trim().toLowerCase()
  const fields = meta.value?.fields ?? []
  if (!q) return fields
  return fields.filter(
    (f) =>
      f.fieldname.toLowerCase().includes(q) ||
      String(f.label ?? '').toLowerCase().includes(q) ||
      f.fieldtype.toLowerCase().includes(q),
  )
})

/* ---------------- Custom Field editor ---------------- */

const editorOpen = ref(false)
const editorMode = ref<'add' | 'edit'>('add')
const editingCustom = ref<Doc | null>(null)
const editorField = ref<DocField | null>(null)

const existingFieldnames = computed(() => {
  const set = new Set<string>()
  for (const f of meta.value?.fields ?? []) {
    if (editingCustom.value && String(editingCustom.value.fieldname) === f.fieldname) continue
    set.add(f.fieldname)
  }
  return Array.from(set)
})

function insertAfterOptions(anchorFieldname?: string) {
  const fields = meta.value?.fields ?? []
  return [
    { value: 'append', label: 'Append at end' },
    ...fields
      .filter((f) => f.fieldname !== anchorFieldname)
      .map((f) => ({ value: f.fieldname, label: `${f.label || f.fieldname} (${f.fieldname})` })),
  ]
}

function openAddCustom() {
  editorMode.value = 'add'
  editingCustom.value = null
  editorField.value = null
  editorOpen.value = true
}

function openEditCustom(cf: Doc) {
  editorMode.value = 'edit'
  editingCustom.value = cf
  editorField.value = {
    fieldname: String(cf.fieldname ?? ''),
    label: String(cf.label ?? ''),
    fieldtype: String(cf.fieldtype ?? 'Data'),
    options: String(cf.options ?? ''),
    default: (cf.default ?? '') as never,
    reqd: flag(cf.reqd) ? 1 : 0,
    unique: flag(cf.unique) ? 1 : 0,
    read_only: flag(cf.read_only) ? 1 : 0,
    hidden: flag(cf.hidden) ? 1 : 0,
    in_list_view: flag(cf.in_list_view) ? 1 : 0,
    in_standard_filter: flag(cf.in_standard_filter) ? 1 : 0,
    allow_on_submit: flag(cf.allow_on_submit) ? 1 : 0,
    non_negative: flag(cf.non_negative) ? 1 : 0,
    allow_in_quick_entry: flag(cf.allow_in_quick_entry) ? 1 : 0,
    fetch_if_empty: flag(cf.fetch_if_empty) ? 1 : 0,
    mask: flag(cf.mask) ? 1 : 0,
    permlevel: Number(cf.permlevel ?? 0),
    depends_on: String(cf.depends_on ?? ''),
    mandatory_depends_on: String(cf.mandatory_depends_on ?? ''),
    fetch_from: String(cf.fetch_from ?? ''),
    description: String(cf.description ?? ''),
    placeholder: String(cf.placeholder ?? ''),
    link_filters: typeof cf.link_filters === 'string' ? cf.link_filters : JSON.stringify(cf.link_filters ?? ''),
  }
  editorOpen.value = true
}

function fieldToCustomDoc(f: DocField): Doc {
  const doc: Doc = {
    dt: selectedName.value,
    fieldname: f.fieldname,
    label: f.label,
    fieldtype: f.fieldtype,
    insert_after: editorInsertAfter.value || 'append',
  }
  if (f.options) doc.options = f.options
  if (f.default !== undefined && f.default !== '') doc.default = f.default
  for (const k of [
    'reqd', 'unique', 'read_only', 'hidden', 'in_list_view', 'in_standard_filter',
    'allow_on_submit', 'non_negative', 'allow_in_quick_entry', 'fetch_if_empty', 'mask',
  ] as const) {
    doc[k] = flag(f[k]) ? 1 : 0
  }
  doc.permlevel = Number(f.permlevel ?? 0)
  for (const k of ['depends_on', 'mandatory_depends_on', 'fetch_from', 'description', 'placeholder'] as const) {
    if (f[k]) doc[k] = f[k]
  }
  if (f.link_filters) doc.link_filters = typeof f.link_filters === 'string' ? f.link_filters : JSON.stringify(f.link_filters)
  return doc
}

const editorInsertAfter = ref('append')

async function onEditorSave(f: DocField) {
  const doc = fieldToCustomDoc(f)
  const name = editingCustom.value ? String(editingCustom.value.name) : ''
  try {
    if (editorMode.value === 'add' || !name) {
      await createDoc('Custom Field', doc)
      toast.success(`Custom Field ${f.fieldname} added`)
    } else {
      await updateDoc('Custom Field', name, doc)
      toast.success(`Custom Field ${f.fieldname} updated`)
    }
    editorOpen.value = false
    await refreshMeta()
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Could not save Custom Field')
  }
}

async function removeCustom(cf: Doc) {
  const label = String(cf.label || cf.fieldname || cf.name)
  if (!window.confirm(`Delete custom field "${label}"? Its column stays in the table.`)) return
  try {
    await deleteDoc('Custom Field', String(cf.name))
    toast.success(`Custom Field ${label} deleted`)
    await refreshMeta()
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Could not delete Custom Field')
  }
}

async function moveCustom(cf: Doc, dir: -1 | 1) {
  // Reposition by swapping insert_after anchors with the neighbouring field
  // in the merged field list.
  const fields = (meta.value?.fields ?? []).map((f) => f.fieldname)
  const idx = fields.indexOf(String(cf.fieldname))
  const targetIdx = idx + dir
  if (idx < 0 || targetIdx < 0 || targetIdx >= fields.length) return
  // New anchor: the field before the target position after the move.
  const anchor = dir === -1 ? fields[targetIdx - 1] : fields[targetIdx]
  try {
    await updateDoc('Custom Field', String(cf.name), {
      insert_after: anchor ?? 'append',
    })
    await refreshMeta()
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Could not move field')
  }
}

/* Drag-and-drop field reordering: persists the full merged order as a
 * JSON `field_order` Property Setter (Frappe Customize Form semantics);
 * Meta.process applies it over standard + custom fields alike. */
const dragFieldname = ref<string | null>(null)
const dragOverFieldname = ref<string | null>(null)

function onFieldDragStart(fieldname: string, event: DragEvent) {
  dragFieldname.value = fieldname
  event.dataTransfer?.setData('text/plain', fieldname)
  if (event.dataTransfer) event.dataTransfer.effectAllowed = 'move'
}

function onFieldDragOver(fieldname: string, event: DragEvent) {
  event.preventDefault()
  dragOverFieldname.value = fieldname
}

function onFieldDragEnd() {
  dragFieldname.value = null
  dragOverFieldname.value = null
}

async function onFieldDrop(targetFieldname: string) {
  const dragged = dragFieldname.value
  dragOverFieldname.value = null
  if (!dragged || dragged === targetFieldname || !meta.value) return
  const order = (meta.value.fields ?? []).map((f) => f.fieldname)
  const from = order.indexOf(dragged)
  const to = order.indexOf(targetFieldname)
  if (from < 0 || to < 0) return
  order.splice(from, 1)
  order.splice(to, 0, dragged)
  dragFieldname.value = null
  await upsertSetter('DocType', '', 'field_order', 'JSON', JSON.stringify(order))
  toast.success('Field order saved')
}

async function refreshMeta() {
  try {
    const fresh = await getDocType(selectedName.value)
    meta.value = fresh
    putDocType(fresh)
    customFields.value = await listDocs('Custom Field', {
      filters: [['dt', '=', selectedName.value]],
      limit_page_length: 500,
      order_by: 'idx asc',
    })
    propertySetters.value = await listDocs('Property Setter', {
      filters: [['doc_type', '=', selectedName.value]],
      limit_page_length: 500,
      order_by: 'creation asc',
    })
  } catch {
    await loadAll()
  }
}

/* ---------------- Property Setters ---------------- */

const DOC_PROPERTIES: { name: string; label: string; type: 'Check' | 'Data' | 'Int' }[] = [
  { name: 'max_attachments', label: 'Max Attachments', type: 'Int' },
  { name: 'allow_import', label: 'Allow Import', type: 'Check' },
  { name: 'allow_copy', label: 'Allow Copy', type: 'Check' },
  { name: 'allow_rename', label: 'Allow Rename', type: 'Check' },
  { name: 'track_changes', label: 'Track Changes', type: 'Check' },
  { name: 'quick_entry', label: 'Quick Entry', type: 'Check' },
  { name: 'editable_grid', label: 'Editable Grid', type: 'Check' },
  { name: 'track_views', label: 'Track Views', type: 'Check' },
  { name: 'track_seen', label: 'Track Seen', type: 'Check' },
  { name: 'allow_auto_repeat', label: 'Allow Auto Repeat', type: 'Check' },
  { name: 'allow_bulk_edit', label: 'Allow Bulk Edit', type: 'Check' },
  { name: 'default_view', label: 'Default View', type: 'Data' },
  { name: 'default_print_format', label: 'Default Print Format', type: 'Data' },
  { name: 'title_field', label: 'Title Field', type: 'Data' },
  { name: 'search_fields', label: 'Search Fields', type: 'Data' },
  { name: 'sort_field', label: 'Sort Field', type: 'Data' },
  { name: 'sort_order', label: 'Sort Order', type: 'Data' },
  { name: 'email_append_to', label: 'Email Append To', type: 'Check' },
  { name: 'module', label: 'Module', type: 'Data' },
  { name: 'autoname', label: 'Autoname', type: 'Data' },
  { name: 'naming_series', label: 'Naming Series', type: 'Data' },
  { name: 'image_field', label: 'Image Field', type: 'Data' },
  { name: 'route', label: 'Website Route', type: 'Data' },
  { name: 'is_submittable', label: 'Is Submittable', type: 'Check' },
  { name: 'is_tree', label: 'Is Tree', type: 'Check' },
  { name: 'allow_guest_to_view', label: 'Allow Guest To View', type: 'Check' },
  { name: 'has_web_view', label: 'Has Web View', type: 'Check' },
  { name: 'in_create', label: 'In Create', type: 'Check' },
  { name: 'read_only_onload', label: 'Read Only Onload', type: 'Check' },
  { name: 'show_title_field_in_link', label: 'Show Title Field In Link', type: 'Check' },
  { name: 'show_name_in_global_search', label: 'Show Name In Global Search', type: 'Check' },
  { name: 'allow_events_in_timeline', label: 'Allow Events In Timeline', type: 'Check' },
]

async function upsertSetter(
  doctypeOrField: 'DocType' | 'DocField',
  fieldName: string,
  property: string,
  propertyType: string,
  rawValue: string,
) {
  const existing = setterFor(doctypeOrField, fieldName, property)
  savingGroup.value = `${doctypeOrField}:${fieldName}:${property}`
  try {
    const body: Doc = {
      doc_type: selectedName.value,
      doctype_or_field: doctypeOrField,
      field_name: fieldName,
      property,
      property_type: propertyType,
      value: rawValue,
    }
    if (existing?.name) {
      await updateDoc('Property Setter', String(existing.name), body)
    } else {
      await createDoc('Property Setter', body)
    }
    await refreshMeta()
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Could not save property')
  } finally {
    savingGroup.value = ''
  }
}

async function removeSetter(ps: Doc) {
  if (!window.confirm(`Remove the "${String(ps.property)}" override?`)) return
  try {
    await deleteDoc('Property Setter', String(ps.name))
    await refreshMeta()
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Could not remove property override')
  }
}

/* DocType-property inline editing state */
const docPropDraft = ref<Record<string, string>>({})
watch(meta, (m) => {
  const draft: Record<string, string> = {}
  for (const p of DOC_PROPERTIES) {
    const setter = setterFor('DocType', '', p.name)
    const current = m ? (m as Record<string, unknown>)[p.name] : undefined
    draft[p.name] = setter
      ? String(setter.value ?? '')
      : current === undefined || current === null
        ? ''
        : String(current)
  }
  docPropDraft.value = draft
})

async function saveDocProperty(p: { name: string; type: string }) {
  const raw = (docPropDraft.value[p.name] ?? '').trim()
  await upsertSetter('DocType', '', p.name, p.type, raw)
}

/* Field-level overrides (standard fields only): label + visibility */
const fieldOverrideDrafts = ref<Record<string, { label: string; hidden: boolean; readOnly: boolean; reqd: boolean; inList: boolean }>>({})
watch(meta, (m) => {
  const drafts: Record<string, { label: string; hidden: boolean; readOnly: boolean; reqd: boolean; inList: boolean }> = {}
  for (const f of m?.fields ?? []) {
    if (isCustomField(f)) continue
    const labelSetter = setterFor('DocField', f.fieldname, 'label')
    const hiddenSetter = setterFor('DocField', f.fieldname, 'hidden')
    const roSetter = setterFor('DocField', f.fieldname, 'read_only')
    const reqdSetter = setterFor('DocField', f.fieldname, 'reqd')
    const listSetter = setterFor('DocField', f.fieldname, 'in_list_view')
    drafts[f.fieldname] = {
      label: labelSetter ? String(labelSetter.value ?? '') : String(f.label ?? ''),
      hidden: hiddenSetter ? flag(hiddenSetter.value) : flag(f.hidden),
      readOnly: roSetter ? flag(roSetter.value) : flag(f.read_only),
      reqd: reqdSetter ? flag(reqdSetter.value) : flag(f.reqd),
      inList: listSetter ? flag(listSetter.value) : flag(f.in_list_view),
    }
  }
  fieldOverrideDrafts.value = drafts
})

async function saveFieldOverrides(f: DocField) {
  const d = fieldOverrideDrafts.value[f.fieldname]
  if (!d) return
  const jobs: Promise<unknown>[] = []
  if (d.label !== String(f.label ?? '')) {
    jobs.push(upsertSetter('DocField', f.fieldname, 'label', 'Data', d.label))
  }
  if (d.hidden !== flag(f.hidden)) jobs.push(upsertSetter('DocField', f.fieldname, 'hidden', 'Check', d.hidden ? '1' : '0'))
  if (d.readOnly !== flag(f.read_only)) jobs.push(upsertSetter('DocField', f.fieldname, 'read_only', 'Check', d.readOnly ? '1' : '0'))
  if (d.reqd !== flag(f.reqd)) jobs.push(upsertSetter('DocField', f.fieldname, 'reqd', 'Check', d.reqd ? '1' : '0'))
  if (d.inList !== flag(f.in_list_view)) jobs.push(upsertSetter('DocField', f.fieldname, 'in_list_view', 'Check', d.inList ? '1' : '0'))
  if (!jobs.length) {
    toast.info('No overrides to save')
    return
  }
  await Promise.all(jobs)
  toast.success(`Overrides saved for ${f.fieldname}`)
}

const breadcrumbs = computed(() => [
  { label: 'Customize Form', to: '/customize' },
  { label: selectedName.value || 'No DocType selected' },
])
</script>

<template>
  <div>
    <PageHeader
      :title="__('Customize Form')"
      :breadcrumbs="breadcrumbs"
      :subtitle="__('Overlay custom fields and property overrides on any DocType — standard definitions stay untouched.')"
    >
      <template #actions>
        <div class="w-56">
          <SelectInput v-model="selectedName" :options="doctypeOptions" :placeholder="__('Select a DocType')" />
        </div>
        <Button theme="gray" variant="subtle" size="sm" icon-left="lucide-refresh-cw" :label="__('Reload')" :loading="loading" @click="loadAll" />
        <Button theme="gray" variant="solid" size="sm" icon-left="lucide-plus" :label="__('Add Custom Field')" @click="openAddCustom" />
      </template>
    </PageHeader>

    <div class="mx-auto w-full max-w-[1400px] space-y-5 px-6 py-5">
      <div v-if="loading" class="py-16 text-center text-[13px] text-ink-gray-5">{{ __('Loading customizations…') }}</div>
      <div v-else-if="loadError" class="rounded-8 border border-outline-red-2 bg-surface-red-1 px-4 py-3 text-[13px] text-ink-red-7">
        {{ loadError }}
      </div>

      <template v-else-if="meta">
        <!-- DocType properties -->
        <section class="rounded-8 border border-outline-gray-1 bg-surface-base">
          <div class="border-b border-outline-gray-1 px-4 py-2.5">
            <h2 class="text-[13px] font-semibold text-ink-gray-9">{{ __('DocType Properties') }}</h2>
            <p class="text-[11.5px] text-ink-gray-5">Stored as Property Setters ({{ docSetters.length }} active). Empty falls back to the standard value.</p>
          </div>
          <div class="grid grid-cols-1 gap-x-6 gap-y-3 px-4 py-4 sm:grid-cols-2 lg:grid-cols-3">
            <div v-for="p in DOC_PROPERTIES" :key="p.name" class="flex items-end gap-2">
              <div class="min-w-0 flex-1">
                <label :for="`doc-prop-${p.name}`" class="mb-1 block text-[12px] font-medium text-ink-gray-7">{{ p.label }} <span class="font-mono text-[10px] text-ink-gray-4">{{ p.name }}</span></label>
                <input :id="`doc-prop-${p.name}`" v-model="docPropDraft[p.name]" :class="INPUT_CLASS" :placeholder="p.name" />
              </div>
              <Button theme="gray" variant="outline" size="sm" :label="__('Set')" :loading="savingGroup === `DocType::${p.name}`" @click="saveDocProperty(p)" />
            </div>
          </div>
        </section>

        <!-- Fields -->
        <section class="rounded-8 border border-outline-gray-1 bg-surface-base">
          <div class="flex flex-wrap items-center justify-between gap-2 border-b border-outline-gray-1 px-4 py-2.5">
            <div>
              <h2 class="text-[13px] font-semibold text-ink-gray-9">{{ __('Fields') }}</h2>
              <p class="text-[11.5px] text-ink-gray-5">{{ meta.fields.length }} fields · {{ customFields.length }} custom · {{ fieldSetters.length }} field overrides · drag rows to reorder</p>
            </div>
            <input v-model="filter" :class="[INPUT_CLASS, 'w-56']" :placeholder="__('Filter fields…')" />
          </div>
          <table class="w-full border-collapse text-[12.5px]">
            <thead>
              <tr class="border-b border-outline-gray-1 bg-surface-gray-1 text-[11px] font-semibold uppercase tracking-[0.3px] text-ink-gray-5">
                <th class="w-8 px-3 py-2" aria-:label="__('Reorder')"></th>
                <th class="px-3 py-2 text-left font-semibold">{{ __('Fieldname') }}</th>
                <th class="px-3 py-2 text-left font-semibold">{{ __('Label') }}</th>
                <th class="px-3 py-2 text-left font-semibold">{{ __('Type') }}</th>
                <th class="px-3 py-2 text-left font-semibold">{{ __('Source') }}</th>
                <th class="px-3 py-2 text-left font-semibold">{{ __('Overrides') }}</th>
                <th class="w-40 px-3 py-2 text-right font-semibold"></th>
              </tr>
            </thead>
            <tbody>
              <tr v-if="!visibleFields.length">
                <td colspan="7" class="px-3 py-8 text-center text-ink-gray-5">{{ __('No fields match.') }}</td>
              </tr>
              <tr
                v-for="f in visibleFields"
                :key="f.fieldname"
                draggable="true"
                class="border-b border-outline-gray-1 last:border-0 align-top hover:bg-surface-gray-1"
                :class="dragOverFieldname === f.fieldname && dragFieldname !== f.fieldname ? 'bg-surface-blue-1' : ''"
                @dragstart="onFieldDragStart(f.fieldname, $event)"
                @dragover="onFieldDragOver(f.fieldname, $event)"
                @dragend="onFieldDragEnd"
                @drop.prevent="onFieldDrop(f.fieldname)"
              >
                <td class="px-3 py-2 text-ink-gray-4">
                  <span class="lucide-grip-vertical size-3.5 cursor-grab" :title="__('Drag to reorder')" />
                </td>
                <td class="px-3 py-2">
                  <span class="font-mono text-[11.5px] text-ink-gray-9">{{ f.fieldname }}</span>
                  <span v-if="isCustomField(f)" class="ml-1 rounded bg-surface-blue-1 px-1 text-[9.5px] font-semibold uppercase text-ink-blue-7">{{ __('custom') }}</span>
                </td>
                <td class="px-3 py-2">
                  <span v-if="isCustomField(f)" class="text-ink-gray-7">{{ f.label || '—' }}</span>
                  <input
                    v-else-if="fieldOverrideDrafts[f.fieldname]"
                    v-model="fieldOverrideDrafts[f.fieldname].label"
                    :class="[INPUT_CLASS, 'max-w-[180px]']"
                  />
                </td>
                <td class="px-3 py-2"><span class="rounded bg-surface-gray-2 px-1.5 py-0.5 text-[11px] font-medium text-ink-gray-7">{{ f.fieldtype }}</span></td>
                <td class="px-3 py-2 text-ink-gray-5">{{ isCustomField(f) ? 'Custom Field' : 'Standard' }}</td>
                <td class="px-3 py-2">
                  <template v-if="!isCustomField(f) && fieldOverrideDrafts[f.fieldname]">
                    <div class="flex flex-wrap items-center gap-x-3 gap-y-1">
                      <CheckBox v-model="fieldOverrideDrafts[f.fieldname].reqd" :label="__('Reqd')" />
                      <CheckBox v-model="fieldOverrideDrafts[f.fieldname].readOnly" :label="__('Read only')" />
                      <CheckBox v-model="fieldOverrideDrafts[f.fieldname].hidden" :label="__('Hidden')" />
                      <CheckBox v-model="fieldOverrideDrafts[f.fieldname].inList" :label="__('In list')" />
                    </div>
                  </template>
                  <span v-else class="text-ink-gray-4">—</span>
                </td>
                <td class="px-3 py-2">
                  <div class="flex justify-end gap-1">
                    <template v-if="isCustomField(f) && customByFieldname.get(f.fieldname)">
                      <button class="rounded p-1 text-ink-gray-4 hover:bg-surface-gray-3 hover:text-ink-gray-9" :title="__('Move up')" @click="moveCustom(customByFieldname.get(f.fieldname)!, -1)"><span class="lucide-arrow-up size-3.5" /></button>
                      <button class="rounded p-1 text-ink-gray-4 hover:bg-surface-gray-3 hover:text-ink-gray-9" :title="__('Move down')" @click="moveCustom(customByFieldname.get(f.fieldname)!, 1)"><span class="lucide-arrow-down size-3.5" /></button>
                      <button class="rounded p-1 text-ink-gray-4 hover:bg-surface-gray-3 hover:text-ink-blue-7" :title="__('Edit')" @click="openEditCustom(customByFieldname.get(f.fieldname)!)"><span class="lucide-pencil size-3.5" /></button>
                      <button class="rounded p-1 text-ink-gray-4 hover:bg-surface-red-1 hover:text-ink-red-7" :title="__('Delete')" @click="removeCustom(customByFieldname.get(f.fieldname)!)"><span class="lucide-trash-2 size-3.5" /></button>
                    </template>
                    <Button v-else-if="fieldOverrideDrafts[f.fieldname]" theme="gray" variant="outline" size="sm" :label="__('Save overrides')" @click="saveFieldOverrides(f)" />
                  </div>
                </td>
              </tr>
            </tbody>
          </table>
        </section>

        <!-- Active overrides list -->
        <section v-if="propertySetters.length" class="rounded-8 border border-outline-gray-1 bg-surface-base">
          <div class="border-b border-outline-gray-1 px-4 py-2.5">
            <h2 class="text-[13px] font-semibold text-ink-gray-9">Active Property Setters ({{ propertySetters.length }})</h2>
          </div>
          <table class="w-full border-collapse text-[12.5px]">
            <tbody>
              <tr v-for="ps in propertySetters" :key="String(ps.name)" class="border-b border-outline-gray-1 last:border-0">
                <td class="px-3 py-2 font-mono text-[11.5px]">{{ ps.doctype_or_field || 'DocType' }}<span v-if="ps.field_name"> · {{ ps.field_name }}</span></td>
                <td class="px-3 py-2">{{ ps.property }}</td>
                <td class="px-3 py-2 font-mono text-[11.5px] text-ink-gray-7">{{ ps.value }}</td>
                <td class="px-3 py-2 text-right">
                  <button class="rounded p-1 text-ink-gray-4 hover:bg-surface-red-1 hover:text-ink-red-7" :title="__('Remove override')" @click="removeSetter(ps)"><span class="lucide-trash-2 size-3.5" /></button>
                </td>
              </tr>
            </tbody>
          </table>
        </section>
      </template>
    </div>

    <DocFieldEditor
      :open="editorOpen"
      :mode="editorMode"
      :field="editorField"
      :existing-fieldnames="existingFieldnames"
      @close="editorOpen = false"
      @save="onEditorSave"
    />
  </div>
</template>
