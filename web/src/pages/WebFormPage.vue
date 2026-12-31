<script setup lang="ts">
import { __ } from '../i18n'
import { computed, onMounted, ref, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { extractError, type DocField } from '../api'
import { getToken } from '../auth'
import DocFieldInput from '../components/DocFieldInput.vue'
import PageHeader from '../components/PageHeader.vue'
import { evalCondition } from '../utils'

interface WebFormField {
  fieldname: string
  label?: string
  fieldtype?: string
  options?: string
  reqd?: number | boolean
  read_only?: number | boolean
  hidden?: number | boolean
  default?: unknown
  description?: string
  placeholder?: string
  depends_on?: string
  mandatory_depends_on?: string
  read_only_depends_on?: string
}

interface WebFormDef {
  name?: string
  title?: string
  doc_type?: string
  introduction_text?: string
  button_label?: string
  login_required?: boolean
  allow_edit?: boolean
  allow_multiple?: boolean
  anonymous?: boolean
  success_message?: string
  success_url?: string
  fields: WebFormField[]
}

const route = useRoute()
const router = useRouter()
const name = computed(() => String(route.params.name ?? ''))
const docname = computed(() => String(route.params.docname ?? ''))
// Frappe page modes: base redirects to list/new, <name> is view (or
// edit when allow_edit), <name>/edit is the edit form.
const mode = computed(() => {
  const path = route.path
  if (path.endsWith('/list')) return 'list'
  if (path.endsWith('/new')) return 'new'
  if (path.endsWith('/edit')) return 'edit'
  if (docname.value) return 'view'
  return 'base'
})

const loading = ref(true)
const loadError = ref<string | null>(null)
const form = ref<WebFormDef | null>(null)
const values = ref<Record<string, unknown>>({})
const submitting = ref(false)
const submitError = ref<string | null>(null)
const submittedName = ref<string | null>(null)
const docs = ref<Record<string, unknown>[]>([])

function authHeaders(): Record<string, string> {
  const token = getToken()
  return token ? { Authorization: `Bearer ${token}` } : {}
}

function toDocField(f: WebFormField): DocField {
  return {
    fieldname: f.fieldname,
    fieldtype: f.fieldtype || 'Data',
    label: f.label || f.fieldname,
    options: f.options,
    reqd: f.reqd ? 1 : 0,
    read_only: f.read_only ? 1 : 0,
    hidden: f.hidden ? 1 : 0,
    default: f.default,
    description: f.description,
    placeholder: f.placeholder,
    depends_on: f.depends_on,
    mandatory_depends_on: f.mandatory_depends_on,
    read_only_depends_on: f.read_only_depends_on,
  } as DocField
}

function visible(f: WebFormField): boolean {
  if (f.hidden === 1 || f.hidden === true) return false
  const dep = (f.depends_on || '').trim()
  if (dep) return (evalCondition(dep, values.value) ?? true) !== false
  return true
}

function isReadOnly(f: WebFormField): boolean {
  if (mode.value === 'view') return true
  if (f.read_only === 1 || f.read_only === true) return true
  const r = (f.read_only_depends_on || '').trim()
  return r ? evalCondition(r, values.value) === true : false
}

function isMandatory(f: WebFormField): boolean {
  if (f.reqd === 1 || f.reqd === true) return true
  const m = (f.mandatory_depends_on || '').trim()
  return m ? evalCondition(m, values.value) === true : false
}

async function fetchJson(path: string): Promise<Record<string, unknown>> {
  const res = await fetch(path, { headers: authHeaders() })
  const body = await res.json().catch(() => null)
  if (!res.ok) throw new Error(extractError(body, res.status))
  return (body ?? {}) as Record<string, unknown>
}

function rowTitle(row: Record<string, unknown>): string {
  const first = form.value?.fields?.find((f) => !f.hidden)
  const value = first ? row[first.fieldname] : undefined
  return value === null || value === undefined || value === '' ? String(row.name ?? '') : String(value)
}

async function load() {
  loading.value = true
  loadError.value = null
  // Client-side mode switches reuse this instance: clear the previous
  // mode's success/error state so the new mode renders.
  submittedName.value = null
  submitError.value = null
  docs.value = []
  try {
    const body = await fetchJson(`/api/webform/${encodeURIComponent(name.value)}`)
    form.value = body as unknown as WebFormDef
    const seed: Record<string, unknown> = {}
    for (const f of form.value.fields) {
      seed[f.fieldname] = f.default ?? (f.fieldtype === 'Check' ? 0 : null)
    }
    values.value = seed

    // View mode bounces to edit when the form allows editing
    // (Frappe: in_edit_mode redirect). Different route record, so the
    // component remounts there and loads the document.
    if (mode.value === 'view' && form.value.allow_edit) {
      await router.replace(`/webform/${name.value}/${docname.value}/edit`)
      return
    }
    if (mode.value === 'list') {
      const listBody = await fetchJson(`/api/webform/${encodeURIComponent(name.value)}/list`)
      docs.value = (listBody.data as Record<string, unknown>[]) ?? []
      return
    }
    if ((mode.value === 'view' || mode.value === 'edit') && docname.value) {
      const docBody = await fetchJson(
        `/api/webform/${encodeURIComponent(name.value)}/doc/${encodeURIComponent(docname.value)}`,
      )
      const data = (docBody.data ?? {}) as Record<string, unknown>
      const merged: Record<string, unknown> = { ...seed }
      for (const f of form.value.fields) {
        if (data[f.fieldname] !== undefined) merged[f.fieldname] = data[f.fieldname]
      }
      values.value = merged
      return
    }
    // Base route: signed-in users with an existing submission and no
    // multiple submissions go straight to their document (Frappe).
    if (mode.value === 'base' && form.value.login_required && !form.value.allow_multiple && getToken()) {
      const listBody = await fetchJson(`/api/webform/${encodeURIComponent(name.value)}/list`).catch(() => null)
      const rows = (listBody?.data as Record<string, unknown>[]) ?? []
      if (rows.length) {
        await router.replace(`/webform/${name.value}/${String(rows[0].name)}`)
        return
      }
    }
  } catch (e) {
    loadError.value = e instanceof Error ? e.message : 'Failed to load form'
  } finally {
    loading.value = false
  }
}

async function submit() {
  if (!form.value || submitting.value) return
  submitError.value = null
  // Client-side mandatory check (server enforces too).
  for (const f of form.value.fields) {
    if (!visible(f) || isReadOnly(f)) continue
    if (!isMandatory(f)) continue
    const v = values.value[f.fieldname]
    if (v === null || v === undefined || v === '') {
      submitError.value = `${f.label || f.fieldname} is required`
      return
    }
  }
  submitting.value = true
  try {
    const submitPath =
      mode.value === 'edit'
        ? `/api/webform/${encodeURIComponent(name.value)}/submit/${encodeURIComponent(docname.value)}`
        : `/api/webform/${encodeURIComponent(name.value)}/submit`
    const res = await fetch(submitPath, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json', ...authHeaders() },
      body: JSON.stringify({ values: values.value }),
    })
    const body = await res.json().catch(() => null)
    if (!res.ok) throw new Error(extractError(body, res.status))
    submittedName.value = String((body as { message?: { name?: string } })?.message?.name ?? '')
  } catch (e) {
    submitError.value = e instanceof Error ? e.message : 'Submission failed'
  } finally {
    submitting.value = false
  }
}

onMounted(load)
watch(() => route.fullPath, load)
</script>

<template>
  <div class="min-h-screen bg-surface-gray-1">
    <div class="mx-auto w-full max-w-2xl px-6 py-10">
      <div v-if="loading" class="py-16 text-center text-sm text-ink-gray-5">{{ __('Loading form…') }}</div>

      <div v-else-if="loadError" class="rounded-8 border border-outline-gray-1 bg-surface-base px-6 py-12 text-center">
        <p class="text-sm font-semibold text-ink-gray-9">{{ __('Form unavailable') }}</p>
        <p class="mt-1 text-sm text-ink-gray-6">{{ loadError }}</p>
      </div>

      <template v-else-if="form">
        <div v-if="submittedName" class="rounded-8 border border-outline-gray-1 bg-surface-base px-6 py-12 text-center">
          <div class="mx-auto flex size-11 items-center justify-center rounded-full bg-surface-green-1 text-ink-green-7">
            <span class="lucide-check size-5" />
          </div>
          <p class="mt-3 text-base font-semibold text-ink-gray-9">
            {{ form.success_message || 'Submitted successfully' }}
          </p>
          <p class="mt-1 text-xs text-ink-gray-5">Reference: {{ submittedName }}</p>
          <button
            type="button"
            class="mt-4 rounded-6 bg-ink-gray-9 px-4 py-2 text-sm font-medium text-white hover:bg-ink-gray-8"
            @click="router.push(`/webform/${name}/list`)"
          >
            Back to list
          </button>
        </div>

        <template v-else-if="mode === 'list'">
          <PageHeader
            :title="form.title || form.name || 'Web Form'"
            :subtitle="form.introduction_text || undefined"
          />
          <div class="mt-5 rounded-8 border border-outline-gray-1 bg-surface-base px-5 py-4">
            <div class="mb-3 flex justify-end">
              <button
                type="button"
                class="rounded-6 bg-ink-gray-9 px-4 py-2 text-sm font-medium text-white hover:bg-ink-gray-8"
                @click="router.push(`/webform/${name}/new`)"
              >
                New
              </button>
            </div>
            <table class="w-full border-collapse text-sm">
              <tbody>
                <tr v-for="d in docs" :key="String(d.name)" class="border-b border-outline-gray-2 last:border-0">
                  <td class="py-2">
                    <button type="button" class="text-ink-gray-9 hover:underline" @click="router.push(`/webform/${name}/${String(d.name)}`)">
                      {{ rowTitle(d) }}
                    </button>
                  </td>
                  <td class="py-2 text-right text-xs text-ink-gray-5">{{ String(d.modified ?? '') }}</td>
                </tr>
              </tbody>
            </table>
            <p v-if="!docs.length" class="py-6 text-center text-sm text-ink-gray-5">{{ __('No documents yet.') }}</p>
          </div>
        </template>

        <template v-else>
          <PageHeader
            :title="form.title || form.name || 'Web Form'"
            :subtitle="form.introduction_text || undefined"
          />
          <div class="mt-5 rounded-8 border border-outline-gray-1 bg-surface-base px-5 py-4">
            <div class="space-y-4">
              <div v-for="f in form.fields" :key="f.fieldname" v-show="visible(f)">
                <label class="mb-1 block text-xs font-medium text-ink-gray-6">
                  {{ f.label || f.fieldname }}
                  <span v-if="isMandatory(f)" class="text-ink-red-7">*</span>
                </label>
                <DocFieldInput
                  :field="toDocField(f)"
                  :model-value="values[f.fieldname] ?? null"
                  :disabled="isReadOnly(f)"
                  @update:model-value="(v: unknown) => (values[f.fieldname] = v)"
                />
                <p v-if="f.description" class="mt-1 text-[11px] text-ink-gray-5">{{ f.description }}</p>
              </div>
            </div>
            <p v-if="submitError" class="mt-4 text-sm text-ink-red-7">{{ submitError }}</p>
            <div class="mt-4">
              <button type="button" class="text-sm text-ink-gray-6 underline" @click="router.push(`/webform/${name}/list`)">
                View all submissions
              </button>
            </div>
            <div v-if="mode !== 'view'" class="mt-5 flex justify-end">
              <button
                type="button"
                class="rounded-6 bg-ink-gray-9 px-4 py-2 text-sm font-medium text-white hover:bg-ink-gray-8 disabled:opacity-50"
                :disabled="submitting"
                @click="submit"
              >
                {{ submitting ? 'Submitting…' : mode === 'edit' ? 'Save' : form.button_label || 'Submit' }}
              </button>
            </div>
          </div>
        </template>
      </template>
    </div>
  </div>
</template>
