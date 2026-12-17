<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { useRouter } from 'vue-router'
import { Button, Dialog } from '../ui'
import { paths } from '../router'
import DocFieldInput from './DocFieldInput.vue'
import { ApiError, createDoc, type Doc, type DocField, type DocType } from '../api'
import { ensureLoaded, flag } from '../store'
import { isLayoutField, isTableField } from '../utils'
import { toast } from '../toast'

/**
 * Frappe QuickEntryForm (form/quick_entry.js), shared by the list Add
 * button and Link-field create-from-link. Eligibility: the DocType opts
 * in via `quick_entry`; dialog fields are
 * `(reqd || allow_in_quick_entry) && !read_only && !is_virtual`
 * (layout/table fields excluded; a mandatory child Table or an empty
 * field set is ineligible). Prompt autoname prepends a `__newname`
 * field, sent as the doc name. Ineligible opens emit `ineligible` so
 * the caller can fall back to the full form.
 */
const props = withDefaults(
  defineProps<{
    open: boolean
    doctype: string
    /** 'route' navigates in-tab (list context); 'tab' opens a new tab
     *  (inside a form, where navigating away would lose entered data). */
    fullPageMode?: 'route' | 'tab'
  }>(),
  { fullPageMode: 'route' },
)

const emit = defineEmits<{
  (e: 'update:open', v: boolean): void
  (e: 'created', doc: Doc): void
  (e: 'ineligible'): void
}>()

const router = useRouter()
const meta = ref<DocType | null>(null)
const saving = ref(false)
const doc = ref<Record<string, unknown>>({})

const fields = computed<DocField[] | null>(() => {
  const m = meta.value
  if (!m || !flag(m.quick_entry)) return null
  if ((m.fields ?? []).some((f) => f.fieldtype === 'Table' && flag(f.reqd))) return null
  const list = (m.fields ?? []).filter(
    (f) =>
      (flag(f.reqd) || flag(f.allow_in_quick_entry)) &&
      !flag(f.read_only) &&
      !flag(f.is_virtual) &&
      f.fieldtype !== 'Tab Break' &&
      !isLayoutField(f) &&
      !isTableField(f),
  )
  if (!list.length) return null
  const out = [...list]
  if (String(m.autoname ?? '').toLowerCase() === 'prompt') {
    out.unshift({ fieldname: '__newname', fieldtype: 'Data', label: `${m.name} Name`, reqd: 1 })
  }
  return out
})

watch(
  () => props.open,
  async (open) => {
    if (!open) return
    meta.value = await ensureLoaded(props.doctype).catch(() => null)
    if (!fields.value) {
      emit('update:open', false)
      emit('ineligible')
      return
    }
    const initial: Record<string, unknown> = {}
    for (const f of fields.value) {
      if (f.default !== undefined && f.default !== null && typeof f.default !== 'object') {
        initial[f.fieldname] = f.default
      }
    }
    doc.value = initial
  },
)

async function save() {
  const list = fields.value
  if (!list || saving.value) return
  saving.value = true
  try {
    const payload: Record<string, unknown> = {}
    for (const f of list) {
      if (f.fieldname === '__newname') continue
      const v = doc.value[f.fieldname]
      if (v !== undefined && v !== null && v !== '') payload[f.fieldname] = v
    }
    const newName = doc.value.__newname
    if (typeof newName === 'string' && newName.trim()) payload.name = newName.trim()
    const created = await createDoc(props.doctype, payload)
    emit('created', created)
    emit('update:open', false)
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Could not save')
  } finally {
    saving.value = false
  }
}

function fullPage() {
  emit('update:open', false)
  const href = router.resolve(paths.docNew(props.doctype)).href
  if (props.fullPageMode === 'tab') {
    window.open(href, '_blank')
  } else {
    void router.push(href)
  }
}
</script>

<template>
  <Dialog
    :open="open"
    :title="`New ${doctype}`"
    size="md"
    @update:open="(v: boolean) => emit('update:open', v)"
  >
    <div class="space-y-3">
      <div v-for="f in fields ?? []" :key="f.fieldname">
        <label class="mb-1 block text-[12px] font-medium text-ink-gray-7">
          <span class="truncate">{{ f.label || f.fieldname }}</span>
          <span v-if="flag(f.reqd)" class="text-ink-red-7"> *</span>
        </label>
        <DocFieldInput
          :field="f"
          :model-value="doc[f.fieldname]"
          :doctype="doctype"
          @update:model-value="(v: unknown) => (doc[f.fieldname] = v)"
        />
      </div>
    </div>
    <template #actions>
      <Button variant="subtle" label="Edit in full page" @click="fullPage" />
      <span class="flex-1" />
      <Button variant="subtle" label="Cancel" @click="emit('update:open', false)" />
      <Button label="Save" :loading="saving" @click="save" />
    </template>
  </Dialog>
</template>
