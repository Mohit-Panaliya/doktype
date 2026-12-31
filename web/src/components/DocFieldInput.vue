<script setup lang="ts">
import { computed, onUnmounted, ref } from 'vue'
import { __ } from '../i18n'
import { useRouter } from 'vue-router'
import { paths } from '../router'
import QuickEntryDialog from './QuickEntryDialog.vue'
import type { Doc } from '../api'
import { INPUT_CLASS, MONO_INPUT_CLASS, TEXTAREA_CLASS } from './styles'
import { fetchFileBlob, searchLink, uploadFile, type DocField, type LinkSearchResult } from '../api'
import { toast } from '../toast'
import {
  formatNumber,
  fromDatetimeLocal,
  normalizeTimeInput,
  parseNumberInput,
  toDateInput,
  toDatetimeLocal,
  toText,
} from '../utils'

const props = defineProps<{
  field: DocField
  modelValue: unknown
  disabled?: boolean
  error?: string | null
  doctype?: string
  docname?: string
}>()
const emit = defineEmits<{ (e: 'update:modelValue', v: unknown): void }>()

const router = useRouter()
const linkCreateOpen = ref(false)

const linkTarget = computed(() => (props.field.options || '').trim())
const linkCreateEnabled = computed(
  () =>
    type.value === 'Link' &&
    !!linkTarget.value &&
    !props.disabled &&
    props.field.read_only !== 1 &&
    props.field.read_only !== true,
)

function openLinkCreate() {
  if (!linkCreateEnabled.value) return
  linkOpen.value = false
  linkCreateOpen.value = true
}

function onLinkCreated(doc: Doc) {
  if (doc.name) emit('update:modelValue', doc.name)
}

function openLinkFullForm() {
  window.open(router.resolve(paths.docNew(linkTarget.value)).href, '_blank')
}

const type = computed(() => props.field.fieldtype)

const selectOptions = computed(() => {
  const raw = String(props.field.options || '')
  const parts = raw.includes('\n') ? raw.split('\n') : raw.split(',')
  return parts.map((s) => s.trim()).filter((s) => s !== '')
})

const dateValue = computed(() => toDateInput(props.modelValue))
const datetimeValue = computed(() => toDatetimeLocal(props.modelValue))
const timeValue = computed(() => normalizeTimeInput(props.modelValue))
const textValue = computed(() => toText(props.modelValue))
const numberValue = computed(() => {
  const v = props.modelValue
  if (v === null || v === undefined || v === '') return ''
  // Editable inputs keep the raw value so formatting never fights the cursor;
  // read-only views get the declared display precision.
  if (props.disabled || props.field.read_only === 1 || props.field.read_only === true) {
    return formatNumber(v, type.value, props.field.precision)
  }
  if (typeof v === 'number') return Number.isFinite(v) ? String(v) : ''
  return String(v)
})
const isChecked = computed(() => {
  const v = props.modelValue
  return v === 1 || v === true || v === '1'
})
const colorValue = computed(() => {
  const v = toText(props.modelValue)
  return /^#[0-9a-fA-F]{6}$/.test(v) ? v : '#2490ef'
})
const geoValue = computed(() => {
  const v = props.modelValue
  if (v && typeof v === 'object') {
    const o = v as Record<string, unknown>
    return { lat: o.lat ?? o.latitude ?? '', lng: o.lng ?? o.longitude ?? '' }
  }
  return { lat: '', lng: '' }
})

const isNumeric = computed(() => ['Int', 'Float', 'Currency', 'Percent', 'Rating', 'Duration'].includes(type.value))
const isLongText = computed(() =>
  ['Text', 'Small Text', 'Long Text', 'Text Editor', 'Markdown Editor', 'HTML Editor', 'Code', 'JSON'].includes(type.value),
)
const isPassword = computed(() => type.value === 'Password')

function onInput(ev: Event) {
  emit('update:modelValue', (ev.target as HTMLInputElement).value === '' ? null : (ev.target as HTMLInputElement).value)
}

const linkResults = ref<LinkSearchResult[]>([])
const linkOpen = ref(false)
let linkTimer: ReturnType<typeof setTimeout> | undefined

// Result thumbnails: search_link returns the target doc's image_field
// file_url; resolve through authed blob fetch (private files need the
// header) and cache object URLs by source URL.
const linkImageUrls = ref<Map<string, string>>(new Map())
const linkImagePending = new Set<string>()

async function resolveLinkImages(results: LinkSearchResult[]) {
  for (const r of results) {
    const image = r.image
    if (!image || linkImageUrls.value.has(image) || linkImagePending.has(image)) continue
    linkImagePending.add(image)
    try {
      const blob = await fetchFileBlob(image)
      linkImageUrls.value.set(image, URL.createObjectURL(blob))
    } catch {
      // thumbnail optional — the label stands alone
    } finally {
      linkImagePending.delete(image)
    }
  }
}

onUnmounted(() => {
  for (const u of linkImageUrls.value.values()) URL.revokeObjectURL(u)
  linkImageUrls.value = new Map()
})

function parseLinkFilters(): unknown {
  const raw = props.field.link_filters
  if (typeof raw === 'string') {
    try {
      return JSON.parse(raw)
    } catch {
      return undefined
    }
  }
  return raw
}

async function runLinkSearch(text: string) {
  if (type.value !== 'Link') return
  const target = (props.field.options || '').trim()
  if (!target) return
  try {
    linkResults.value = await searchLink(target, text, parseLinkFilters())
    linkOpen.value = true
    void resolveLinkImages(linkResults.value)
  } catch {
    linkOpen.value = false
  }
}

function onLinkInput(ev: Event) {
  onInput(ev)
  if (type.value !== 'Link') return
  clearTimeout(linkTimer)
  const value = (ev.target as HTMLInputElement).value
  linkTimer = setTimeout(() => void runLinkSearch(value), 250)
}

function onLinkFocus(ev: Event) {
  if (type.value === 'Link') void runLinkSearch((ev.target as HTMLInputElement).value)
}

function pickLink(result: LinkSearchResult) {
  emit('update:modelValue', result.value)
  linkOpen.value = false
}

function onNumberInput(ev: Event) {
  const raw = (ev.target as HTMLInputElement).value
  emit('update:modelValue', parseNumberInput(raw, type.value === 'Int' || type.value === 'Rating'))
}

function onSelectChange(ev: Event) {
  const raw = (ev.target as HTMLSelectElement).value
  emit('update:modelValue', raw === '' ? null : raw)
}

function onCheckbox(ev: Event) {
  emit('update:modelValue', (ev.target as HTMLInputElement).checked ? 1 : 0)
}

function onColor(ev: Event) {
  emit('update:modelValue', (ev.target as HTMLInputElement).value)
}

function onDate(ev: Event) {
  const raw = (ev.target as HTMLInputElement).value
  emit('update:modelValue', raw || null)
}

function onDatetime(ev: Event) {
  const raw = (ev.target as HTMLInputElement).value
  emit('update:modelValue', fromDatetimeLocal(raw))
}

function onTime(ev: Event) {
  const raw = (ev.target as HTMLInputElement).value
  emit('update:modelValue', raw || null)
}

function onGeo(which: 'lat' | 'lng', ev: Event) {
  const raw = (ev.target as HTMLInputElement).value
  const num = raw === '' ? null : Number(raw)
  emit('update:modelValue', {
    ...geoValue.value,
    [which]: num === null || Number.isNaN(num) ? null : num,
  })
}

const uploading = ref(false)
const filePicker = ref<HTMLInputElement | null>(null)

async function onPickFile(ev: Event) {
  const input = ev.target as HTMLInputElement
  const file = input.files?.[0]
  input.value = ''
  if (!file) return
  uploading.value = true
  try {
    const uploaded = await uploadFile(file, {
      doctype: props.doctype,
      docname: props.docname || undefined,
      isPrivate: Boolean(props.docname),
    })
    emit('update:modelValue', uploaded.file_url)
  } catch (e) {
    toast.error(e instanceof Error ? e.message : 'Upload failed')
  } finally {
    uploading.value = false
  }
}
</script>

<template>
  <!-- Check -->
  <label
    v-if="type === 'Check'"
    class="flex h-7 cursor-pointer items-center gap-2 select-none"
    :class="disabled ? 'pointer-events-none opacity-60' : ''"
  >
    <span class="relative inline-flex h-4 w-4 items-center justify-center">
      <input
        type="checkbox"
        class="peer h-4 w-4 cursor-pointer appearance-none rounded-[4px] border border-outline-gray-2 bg-surface-base transition-colors checked:border-surface-gray-9 checked:bg-surface-gray-9 disabled:cursor-not-allowed"
        :checked="isChecked"
        :disabled="disabled"
        @change="onCheckbox"
      />
      <svg class="pointer-events-none absolute h-3 w-3 text-white opacity-0 peer-checked:opacity-100" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="3.5" stroke-linecap="round" stroke-linejoin="round">
        <path d="m4 12 5 5L20 6" />
      </svg>
    </span>
    <span class="text-[12.5px] text-ink-gray-7">{{ isChecked ? 'Yes' : 'No' }}</span>
  </label>

  <!-- Select -->
  <div v-else-if="type === 'Select'" class="relative">
    <select
      :class="[INPUT_CLASS, 'cursor-pointer appearance-none pr-7', error ? 'border-outline-red-3' : '']"
      :value="toText(modelValue)"
      :disabled="disabled"
      @change="onSelectChange"
    >
      <option value=""></option>
      <option v-if="selectOptions.length === 0" disabled value="__none">{{ __('No options defined') }}</option>
      <option v-for="o in selectOptions" :key="o" :value="o">{{ o }}</option>
    </select>
    <svg class="pointer-events-none absolute right-2 top-1/2 -translate-y-1/2 text-ink-gray-4" width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="m6 9 6 6 6-6" /></svg>
  </div>

  <!-- Long / code text -->
  <textarea
    v-else-if="isLongText"
    :class="[TEXTAREA_CLASS, ['Code', 'JSON'].includes(type) ? 'font-mono text-[12px] min-h-[96px]' : '', type === 'Small Text' ? 'min-h-[48px]' : '', type === 'Text Editor' || type === 'HTML Editor' || type === 'Markdown Editor' ? 'min-h-[140px]' : '', error ? 'border-outline-red-3' : '']"
    :value="textValue"
    :placeholder="field.placeholder"
    :disabled="disabled"
    :readonly="field.read_only === 1 || field.read_only === true"
    @input="onInput"
  />

  <!-- Numbers -->
  <input
    v-else-if="isNumeric"
    type="number"
    :class="[INPUT_CLASS, error ? 'border-outline-red-3' : '', type === 'Int' || type === 'Rating' ? 'text-right tabular-nums' : 'text-right tabular-nums']"
    :value="numberValue"
    :step="type === 'Int' || type === 'Rating' ? '1' : 'any'"
    :min="field.non_negative === 1 || field.non_negative === true ? '0' : undefined"
    :placeholder="field.placeholder"
    :disabled="disabled"
    :readonly="field.read_only === 1 || field.read_only === true"
    @input="onNumberInput"
  />

  <!-- Dates -->
  <input
    v-else-if="type === 'Date'"
    type="date"
    :class="[INPUT_CLASS, error ? 'border-outline-red-3' : '']"
    :value="dateValue"
    :disabled="disabled"
    :readonly="field.read_only === 1 || field.read_only === true"
    @input="onDate"
  />
  <input
    v-else-if="type === 'Datetime'"
    type="datetime-local"
    :class="[INPUT_CLASS, error ? 'border-outline-red-3' : '']"
    :value="datetimeValue"
    :disabled="disabled"
    :readonly="field.read_only === 1 || field.read_only === true"
    @input="onDatetime"
  />
  <input
    v-else-if="type === 'Time'"
    type="time"
    :class="[INPUT_CLASS, error ? 'border-outline-red-3' : '']"
    :value="timeValue"
    :disabled="disabled"
    :readonly="field.read_only === 1 || field.read_only === true"
    @input="onTime"
  />

  <!-- Color -->
  <div v-else-if="type === 'Color'" class="flex items-center gap-2">
    <input
      type="color"
      class="h-7 w-9 cursor-pointer rounded-6 border border-outline-gray-2 bg-surface-base p-0.5"
      :value="colorValue"
      :disabled="disabled"
      @input="onColor"
    />
    <input
      type="text"
      :class="[INPUT_CLASS, 'font-mono', error ? 'border-outline-red-3' : '']"
      :value="toText(modelValue)"
      :disabled="disabled"
      placeholder="#000000"
      @input="onInput"
    />
  </div>

  <!-- Attach / Image / Barcode / Phone / Geolocation / Rating -->
  <div v-else-if="type === 'Geolocation'" class="flex items-center gap-2">
    <input type="number" :class="[INPUT_CLASS, 'text-right']" :placeholder="__('Latitude')" :value="geoValue.lat" :disabled="disabled" @input="onGeo('lat', $event)" />
    <input type="number" :class="[INPUT_CLASS, 'text-right']" :placeholder="__('Longitude')" :value="geoValue.lng" :disabled="disabled" @input="onGeo('lng', $event)" />
  </div>
  <div v-else-if="type === 'Rating'" class="flex items-center gap-2">
    <input
      type="range"
      min="0"
      max="5"
      step="1"
      class="h-1.5 w-32 cursor-pointer accent-[#171717]"
      :value="numberValue === '' ? 0 : Number(numberValue)"
      :disabled="disabled"
      @input="onNumberInput"
    />
    <span class="w-8 text-[12px] tabular-nums text-ink-gray-7">{{ numberValue === '' ? '—' : numberValue }}<span class="text-ink-gray-4">/5</span></span>
  </div>
  <div v-else-if="type === 'Attach' || type === 'Attach Image' || type === 'Image'" class="flex items-center gap-2">
    <input
      type="text"
      :class="[INPUT_CLASS, 'font-mono text-[12px]', error ? 'border-outline-red-3' : '']"
      :value="textValue"
      :placeholder="field.placeholder || '/files/…'"
      :disabled="disabled"
      @input="onInput"
    />
    <a
      v-if="textValue"
      :href="textValue"
      target="_blank"
      rel="noopener noreferrer"
      class="shrink-0 text-ink-gray-4 hover:text-ink-gray-9"
      :title="__('Open file')"
    >
      <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8l-5-5z" /><path d="M14 3v5h5" /></svg>
    </a>
    <button
      type="button"
      class="shrink-0 rounded-6 border border-outline-gray-2 bg-surface-base px-2 py-1 text-[12px] text-ink-gray-7 transition-colors hover:border-outline-gray-4 hover:text-ink-gray-9 disabled:cursor-not-allowed disabled:opacity-60"
      :disabled="disabled || uploading"
      @click="filePicker?.click()"
    >
      {{ uploading ? 'Uploading…' : 'Upload' }}
    </button>
    <input ref="filePicker" type="file" class="hidden" :disabled="disabled || uploading" @change="onPickFile" />
  </div>

  <!-- Password / Barcode / Link / Data / unknown -->
  <div v-else class="relative">
    <input
      :type="isPassword ? 'password' : 'text'"
      :class="[
        type === 'Link' || type === 'Dynamic Link' || type === 'Code' || type === 'JSON' ? MONO_INPUT_CLASS : INPUT_CLASS,
        error ? 'border-outline-red-3' : '',
        type === 'Link' || type === 'Dynamic Link' ? 'pr-6' : '',
      ]"
      :value="textValue"
      :placeholder="field.placeholder || field.description"
      :disabled="disabled"
      :readonly="field.read_only === 1 || field.read_only === true"
      @input="onLinkInput"
      @focus="onLinkFocus"
      @focusout="linkOpen = false"
    />
    <button
      v-if="linkCreateEnabled"
      type="button"
      class="absolute right-1.5 top-1/2 flex size-5 -translate-y-1/2 items-center justify-center rounded-4 text-ink-gray-5 hover:bg-surface-gray-2 hover:text-ink-gray-9"
      :title="`Create new ${field.options || 'record'}`"
      @mousedown.prevent
      @click="openLinkCreate"
    >
      <span class="lucide-plus size-3.5" />
    </button>
    <span
      v-else-if="type === 'Link'"
      class="pointer-events-none absolute right-2 top-1/2 -translate-y-1/2 text-ink-gray-4"
      :title="`Links to ${field.options || 'another DocType'}`"
    >
      <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M10 14a5 5 0 0 0 7 0l2-2a5 5 0 0 0-7-7l-1 1" /><path d="M14 10a5 5 0 0 0-7 0l-2 2a5 5 0 0 0 7 7l1-1" /></svg>
    </span>
    <span
      v-else-if="type === 'Dynamic Link'"
      class="pointer-events-none absolute right-2 top-1/2 -translate-y-1/2 text-[10px] text-ink-gray-4"
      :title="`Target from ${field.options || 'a doctype field'}`"
    >
      dyn
    </span>
    <div
      v-if="type === 'Link' && linkOpen"
      class="absolute left-0 right-0 top-full z-20 mt-1 max-h-56 overflow-y-auto rounded-6 border border-outline-gray-2 bg-surface-base shadow-lg"
    >
      <button
        v-for="r in linkResults"
        :key="r.value"
        type="button"
        class="flex w-full items-center gap-2 px-3 py-1.5 text-left text-[13px] text-ink-gray-8 hover:bg-surface-gray-2"
        @mousedown.prevent="pickLink(r)"
      >
        <img
          v-if="r.image && linkImageUrls.get(r.image)"
          :src="linkImageUrls.get(r.image)"
          alt=""
          class="size-6 shrink-0 rounded-full object-cover"
        />
        <span v-else-if="r.image" class="lucide-image size-6 shrink-0 text-ink-gray-4" />
        <span class="min-w-0 flex-1 truncate">{{ r.label }}</span>
      </button>
      <button
        v-if="linkCreateEnabled"
        type="button"
        class="flex w-full items-center gap-1 border-t border-outline-gray-1 px-3 py-1.5 text-left text-[13px] text-ink-gray-6 hover:bg-surface-gray-2"
        @mousedown.prevent="openLinkCreate"
      >
        <span class="lucide-plus size-3.5" />
        Create new {{ field.options }}
      </button>
    </div>
  </div>

  <QuickEntryDialog
    v-if="type === 'Link'"
    :open="linkCreateOpen"
    :doctype="linkTarget"
    full-page-mode="tab"
    @update:open="(v: boolean) => (linkCreateOpen = v)"
    @created="onLinkCreated"
    @ineligible="openLinkFullForm"
  />
</template>
