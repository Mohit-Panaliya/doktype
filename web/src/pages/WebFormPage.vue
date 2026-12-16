<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import { useRoute } from 'vue-router'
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
  success_message?: string
  success_url?: string
  fields: WebFormField[]
}

const route = useRoute()
const name = computed(() => String(route.params.name ?? ''))

const loading = ref(true)
const loadError = ref<string | null>(null)
const form = ref<WebFormDef | null>(null)
const values = ref<Record<string, unknown>>({})
const submitting = ref(false)
const submitError = ref<string | null>(null)
const submittedName = ref<string | null>(null)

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
  if (f.read_only === 1 || f.read_only === true) return true
  const r = (f.read_only_depends_on || '').trim()
  return r ? evalCondition(r, values.value) === true : false
}

function isMandatory(f: WebFormField): boolean {
  if (f.reqd === 1 || f.reqd === true) return true
  const m = (f.mandatory_depends_on || '').trim()
  return m ? evalCondition(m, values.value) === true : false
}

async function load() {
  loading.value = true
  loadError.value = null
  try {
    const res = await fetch(`/api/webform/${encodeURIComponent(name.value)}`, {
      headers: authHeaders(),
    })
    const body = await res.json().catch(() => null)
    if (!res.ok) throw new Error(extractError(body, res.status))
    form.value = body as WebFormDef
    const seed: Record<string, unknown> = {}
    for (const f of form.value.fields) {
      seed[f.fieldname] = f.default ?? (f.fieldtype === 'Check' ? 0 : null)
    }
    values.value = seed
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
    const res = await fetch(`/api/webform/${encodeURIComponent(name.value)}/submit`, {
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
</script>

<template>
  <div class="min-h-screen bg-surface-gray-1">
    <div class="mx-auto w-full max-w-2xl px-6 py-10">
      <div v-if="loading" class="py-16 text-center text-sm text-ink-gray-5">Loading form…</div>

      <div v-else-if="loadError" class="rounded-8 border border-outline-gray-1 bg-surface-base px-6 py-12 text-center">
        <p class="text-sm font-semibold text-ink-gray-9">Form unavailable</p>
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
        </div>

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
            <div class="mt-5 flex justify-end">
              <button
                type="button"
                class="rounded-6 bg-ink-gray-9 px-4 py-2 text-sm font-medium text-white hover:bg-ink-gray-8 disabled:opacity-50"
                :disabled="submitting"
                @click="submit"
              >
                {{ submitting ? 'Submitting…' : form.button_label || 'Submit' }}
              </button>
            </div>
          </div>
        </template>
      </template>
    </div>
  </div>
</template>
