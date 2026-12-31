<script setup lang="ts">
import { computed, onMounted, reactive, ref } from 'vue'
import { __ } from '../i18n'
import PageHeader from '../components/PageHeader.vue'
import { INPUT_CLASS } from '../components/styles'
import { Button, Checkbox, TextInput } from '../ui'
import { ApiError, createDoc, getDoc, listDocs, updateDoc, type Doc } from '../api'
import { toast } from '../toast'

/**
 * Studio block editor: pick a Studio App + Page, compose blocks from a
 * Tailwind palette (or text/heading/html/component rows), drag to
 * reorder, and Save — the page renders server-side from the database
 * on every request, so a save is live at /studio/<route> instantly.
 * Unknown block keys (e.g. nested `children`) are preserved verbatim.
 * Layout stacks on mobile; drag-and-drop is desktop-first with
 * Up/Down buttons as the touch-friendly equivalent.
 */
interface EditBlock {
  raw: Record<string, unknown>
  type: string
  text: string
  component: string
  propsText: string
  doctype: string
  limit: string
  fieldsText: string
  listTitle: string
}

const apps = ref<Doc[]>([])
const pages = ref<Doc[]>([])
const selectedApp = ref('')
const selectedPage = ref('')
const loading = ref(false)
const saving = ref(false)
const savedRoute = ref('')
const saveNonce = ref(0)

const form = reactive({
  page_title: '',
  route: '',
  published: true,
  allow_guest: false,
})
const blocks = ref<EditBlock[]>([])
const newPage = reactive({ page_name: '', route: '' })

const canEdit = computed(() => !!selectedPage.value)
const previewUrl = computed(() => {
  const route = savedRoute.value.trim()
  return route ? `/studio/${route.replace(/^\/+/, '')}?v=${saveNonce.value}` : ''
})

function toEditBlock(raw: Record<string, unknown>): EditBlock {
  const typeValue = typeof raw.type === 'string' ? raw.type : ''
  let type = typeValue.toLowerCase()
  const isComponent =
    type !== 'data_list' &&
    (typeof raw.component === 'string' ||
      (typeValue !== '' && !['text', 'heading', 'html', 'paragraph', 'heading1', 'heading2', 'heading3'].includes(type)))
  if (isComponent) type = 'component'
  if (!type) type = 'text'
  const textKey = ['text', 'content', 'html', 'value'].find(
    (k) => typeof raw[k] === 'string' && (raw[k] as string) !== '',
  )
  return {
    raw,
    type,
    text: textKey ? String(raw[textKey]) : '',
    component:
      typeof raw.component === 'string' ? raw.component : type === 'component' ? typeValue : '',
    propsText: raw.props ? JSON.stringify(raw.props, null, 2) : '',
    doctype: typeof raw.doctype === 'string' ? raw.doctype : '',
    limit: raw.limit ? String(raw.limit) : '10',
    fieldsText: Array.isArray(raw.fields) ? (raw.fields as unknown[]).join(', ') : '',
    listTitle: typeof raw.list_title === 'string' ? raw.list_title : '',
  }
}

function toRawBlock(block: EditBlock): Record<string, unknown> {
  const out: Record<string, unknown> = { ...block.raw }
  delete out.type
  delete out.text
  delete out.content
  delete out.html
  delete out.value
  delete out.component
  delete out.props
  delete out.doctype
  delete out.limit
  delete out.fields
  delete out.list_title
  if (block.type === 'data_list') {
    out.type = 'data_list'
    out.doctype = block.doctype.trim()
    const parsedLimit = parseInt(block.limit, 10)
    out.limit = Number.isFinite(parsedLimit) ? parsedLimit : 10
    const fields = block.fieldsText.split(',').map((f) => f.trim()).filter(Boolean)
    if (fields.length) out.fields = fields
    if (block.listTitle.trim()) out.list_title = block.listTitle.trim()
  } else if (block.type === 'component') {
    out.component = block.component.trim()
    const propsText = block.propsText.trim()
    if (propsText) {
      const parsed = JSON.parse(propsText) as unknown
      if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) {
        out.props = parsed
      }
    }
  } else if (block.type === 'html') {
    out.type = 'html'
    out.html = block.text
  } else if (block.type === 'heading') {
    out.type = 'heading'
    out.text = block.text
  } else {
    out.type = 'text'
    out.text = block.text
  }
  return out
}

function parseBlocks(value: unknown): EditBlock[] {
  if (!value) return []
  let parsed: unknown = value
  if (typeof value === 'string') {
    try {
      parsed = JSON.parse(value)
    } catch {
      return [{ raw: {}, type: 'text', text: value, component: '', propsText: '', doctype: '', limit: '10', fieldsText: '', listTitle: '' }]
    }
  }
  const arr = Array.isArray(parsed)
    ? parsed
    : Array.isArray((parsed as Record<string, unknown>)?.blocks)
      ? ((parsed as Record<string, unknown>).blocks as unknown[])
      : []
  return arr
    .filter((b): b is Record<string, unknown> => !!b && typeof b === 'object')
    .map(toEditBlock)
}

/* ---------------- Tailwind block palette ---------------- */
interface PaletteBlock {
  key: string
  label: string
  description: string
  html: string
}
const palette: PaletteBlock[] = [
  {
    key: 'hero',
    label: 'Hero section',
    description: 'Headline, subtext and call-to-action buttons',
    html: `<section class="py-16 text-center">
  <h1 class="text-4xl font-extrabold tracking-tight text-slate-900 sm:text-5xl">Your headline here</h1>
  <p class="mx-auto mt-4 max-w-2xl text-lg text-slate-600">A short supporting sentence that says what you offer and why it matters.</p>
  <div class="mt-8 flex flex-wrap justify-center gap-3">
    <a href="#" class="rounded-lg bg-indigo-600 px-6 py-3 font-semibold text-white hover:bg-indigo-500">Get started</a>
    <a href="#" class="rounded-lg border border-slate-300 px-6 py-3 font-semibold text-slate-700 hover:bg-slate-50">Learn more</a>
  </div>
</section>`,
  },
  {
    key: 'features',
    label: 'Feature grid',
    description: 'Three cards side by side (stacked on mobile)',
    html: `<section class="grid gap-6 py-10 sm:grid-cols-3">
  <div class="rounded-2xl border border-slate-200 p-6"><h3 class="font-bold text-slate-900">Feature one</h3><p class="mt-2 text-sm text-slate-600">What it does and why your customer cares.</p></div>
  <div class="rounded-2xl border border-slate-200 p-6"><h3 class="font-bold text-slate-900">Feature two</h3><p class="mt-2 text-sm text-slate-600">What it does and why your customer cares.</p></div>
  <div class="rounded-2xl border border-slate-200 p-6"><h3 class="font-bold text-slate-900">Feature three</h3><p class="mt-2 text-sm text-slate-600">What it does and why your customer cares.</p></div>
</section>`,
  },
  {
    key: 'split',
    label: 'Text + image split',
    description: 'Two columns on desktop, stacked on mobile',
    html: `<section class="grid items-center gap-8 py-10 md:grid-cols-2">
  <div><h2 class="text-3xl font-bold text-slate-900">A section title</h2><p class="mt-3 text-slate-600">Explain the benefit in two or three sentences. Keep it concrete: numbers, outcomes, proof.</p></div>
  <div class="flex aspect-video items-center justify-center rounded-2xl bg-slate-100 text-sm text-slate-400">Image placeholder</div>
</section>`,
  },
  {
    key: 'cta',
    label: 'CTA banner',
    description: 'Full-width call-to-action band',
    html: `<section class="my-10 rounded-3xl bg-indigo-600 px-8 py-12 text-center text-white">
  <h2 class="text-3xl font-bold">Ready to start?</h2>
  <p class="mt-3 text-indigo-100">One sentence that removes the last objection.</p>
  <a href="#" class="mt-6 inline-block rounded-lg bg-white px-6 py-3 font-semibold text-indigo-700 hover:bg-indigo-50">Get started</a>
</section>`,
  },
  {
    key: 'pricing',
    label: 'Pricing cards',
    description: 'Two plans side by side',
    html: `<section class="grid gap-6 py-10 md:grid-cols-2">
  <div class="rounded-2xl border border-slate-200 p-8"><h3 class="font-bold">Starter</h3><p class="mt-3 text-3xl font-extrabold">₹0</p><p class="text-sm text-slate-500">forever free</p><a href="#" class="mt-6 block rounded-lg border border-slate-300 py-3 text-center font-semibold hover:bg-slate-50">Start free</a></div>
  <div class="rounded-2xl bg-slate-900 p-8 text-white"><h3 class="font-bold">Growth</h3><p class="mt-3 text-3xl font-extrabold">₹999</p><p class="text-sm text-slate-400">per month</p><a href="#" class="mt-6 block rounded-lg bg-indigo-600 py-3 text-center font-semibold hover:bg-indigo-500">Start trial</a></div>
</section>`,
  },
  {
    key: 'quote',
    label: 'Testimonial',
    description: 'Centered quote card',
    html: `<figure class="mx-auto max-w-2xl py-10 text-center">
  <blockquote class="text-2xl font-medium text-slate-800">“The quote your happiest customer would give you.”</blockquote>
  <figcaption class="mt-4 text-sm text-slate-500">— Name, Role, Company</figcaption>
</figure>`,
  },
]

function addPaletteBlock(item: PaletteBlock) {
  blocks.value.push({
    raw: {}, type: 'html', text: item.html, component: '', propsText: '',
    doctype: '', limit: '10', fieldsText: '', listTitle: '',
  })
}

function addBlock(type = 'text') {
  blocks.value.push({
    raw: {}, type, text: '', component: '', propsText: '',
    doctype: '', limit: '10', fieldsText: '', listTitle: '',
  })
}

function addDataList() {
  blocks.value.push({
    raw: {}, type: 'data_list', text: '', component: '', propsText: '',
    doctype: 'ToDo', limit: '10', fieldsText: '', listTitle: '',
  })
}

function removeBlock(index: number) {
  blocks.value.splice(index, 1)
}

function moveBlock(index: number, delta: number) {
  const target = index + delta
  if (target < 0 || target >= blocks.value.length) return
  const [moved] = blocks.value.splice(index, 1)
  blocks.value.splice(target, 0, moved)
}

/* ---------------- Drag & drop reorder ---------------- */
const dragIndex = ref<number | null>(null)
const dropIndex = ref<number | null>(null)

function onDragStart(index: number, ev: DragEvent) {
  dragIndex.value = index
  dropIndex.value = index
  if (ev.dataTransfer) {
    ev.dataTransfer.effectAllowed = 'move'
    ev.dataTransfer.setData('text/plain', String(index))
  }
}

function onDragOver(index: number, ev: DragEvent) {
  if (dragIndex.value === null) return
  ev.preventDefault()
  const el = ev.currentTarget as HTMLElement
  const rect = el.getBoundingClientRect()
  const after = ev.clientY > rect.top + rect.height / 2
  dropIndex.value = after ? index + 1 : index
}

function onDrop(ev: DragEvent) {
  ev.preventDefault()
  const from = dragIndex.value
  let to = dropIndex.value
  if (from === null || to === null) return
  if (to > from) to -= 1
  if (to !== from && to >= 0 && to < blocks.value.length) {
    const [moved] = blocks.value.splice(from, 1)
    blocks.value.splice(to, 0, moved)
  }
  dragIndex.value = null
  dropIndex.value = null
}

function onDragEnd() {
  dragIndex.value = null
  dropIndex.value = null
}

/* ---------------- Data ---------------- */
async function loadApps() {
  try {
    apps.value = await listDocs('Studio App', {
      limit_page_length: 100,
      fields: ['name', 'app_name', 'app_title'],
    })
    if (apps.value.length && !selectedApp.value) {
      selectedApp.value = String(apps.value[0].name ?? '')
      await loadPages()
    }
  } catch {
    /* section stays empty */
  }
}

async function loadPages() {
  if (!selectedApp.value) {
    pages.value = []
    return
  }
  pages.value = await listDocs('Studio Page', {
    limit_page_length: 200,
    fields: ['name', 'page_name', 'page_title', 'route', 'published'],
    filters: [['studio_app', '=', selectedApp.value]],
  }).catch(() => [])
  if (pages.value.length && !pages.value.some((p) => p.name === selectedPage.value)) {
    await selectPage(String(pages.value[0].name ?? ''))
  }
}

async function selectPage(name: string) {
  if (!name) return
  selectedPage.value = name
  loading.value = true
  try {
    const page = await getDoc('Studio Page', name)
    form.page_title = String(page.page_title ?? page.page_name ?? '')
    form.route = String(page.route ?? '')
    form.published = Number(page.published ?? 1) !== 0
    form.allow_guest = Number(page.allow_guest ?? 0) !== 0
    blocks.value = parseBlocks(page.blocks ?? page.draft_blocks)
    savedRoute.value = form.route
    saveNonce.value += 1
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Could not load page')
  } finally {
    loading.value = false
  }
}

async function createPage() {
  const pageName = newPage.page_name.trim()
  const route = newPage.route.trim()
  if (!pageName || !route || !selectedApp.value) {
    toast.error('Page name and route are required')
    return
  }
  try {
    const created = await createDoc('Studio Page', {
      page_name: pageName,
      page_title: pageName,
      route,
      studio_app: selectedApp.value,
      blocks: JSON.stringify([
        { type: 'heading', text: pageName },
        { type: 'text', text: 'Start writing…' },
      ]),
      published: 1,
    })
    toast.success(`Page ${pageName} created — edit its blocks below`)
    newPage.page_name = ''
    newPage.route = ''
    await loadPages()
    await selectPage(String(created.name ?? pageName))
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Could not create page')
  }
}

async function save() {
  if (!selectedPage.value) return
  let rawBlocks: Record<string, unknown>[]
  try {
    rawBlocks = blocks.value.map(toRawBlock)
  } catch (e) {
    toast.error(`Invalid component props JSON: ${e instanceof Error ? e.message : e}`)
    return
  }
  saving.value = true
  try {
    await updateDoc('Studio Page', selectedPage.value, {
      page_title: form.page_title,
      route: form.route.trim(),
      published: form.published ? 1 : 0,
      allow_guest: form.allow_guest ? 1 : 0,
      blocks: JSON.stringify(rawBlocks),
    })
    savedRoute.value = form.route.trim()
    saveNonce.value += 1
    toast.success(`Live at /studio/${savedRoute.value} — no rebuild needed`)
    await loadPages()
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Save failed')
  } finally {
    saving.value = false
  }
}

onMounted(loadApps)
</script>

<template>
  <div class="flex min-h-0 flex-1 flex-col">
    <PageHeader
      :title="__('Studio Editor')"
      :subtitle="__('Compose blocks, drag to reorder, Save — live instantly at /studio/<route>, no rebuild')"
    />
    <div class="flex min-h-0 flex-1 flex-col lg:flex-row">
      <!-- Apps + pages rail (stacks on mobile) -->
      <aside class="w-full shrink-0 border-b border-outline-gray-1 bg-surface-base lg:w-64 lg:border-b-0 lg:border-r">
        <div class="border-b border-outline-gray-1 px-4 py-3">
          <p class="text-xs font-medium uppercase tracking-wide text-ink-gray-5">{{ __('Studio Apps') }}</p>
          <ul class="mt-2 flex flex-wrap gap-1 lg:block lg:space-y-1">
            <li v-for="app in apps" :key="String(app.name)">
              <button
                type="button"
                class="block truncate rounded-4 px-2 py-1.5 text-left text-sm"
                :class="String(app.name) === selectedApp ? 'bg-surface-gray-2 font-medium text-ink-gray-9' : 'text-ink-gray-7 hover:bg-surface-gray-1'"
                @click="selectedApp = String(app.name); selectedPage = ''; loadPages()"
              >
                {{ app.app_title || app.app_name || app.name }}
              </button>
            </li>
            <li v-if="apps.length === 0" class="px-2 py-1 text-xs text-ink-gray-5">{{ __('No Studio Apps yet — create one from the Studio App list.') }}</li>
          </ul>
        </div>
        <div class="px-4 py-3 lg:max-h-[calc(100vh-14rem)] lg:overflow-y-auto">
          <p class="text-xs font-medium uppercase tracking-wide text-ink-gray-5">{{ __('Pages') }}</p>
          <ul class="mt-2 flex flex-wrap gap-1 lg:block lg:space-y-1">
            <li v-for="page in pages" :key="String(page.name)">
              <button
                type="button"
                class="block truncate rounded-4 px-2 py-1.5 text-left text-sm"
                :class="String(page.name) === selectedPage ? 'bg-surface-gray-2 font-medium text-ink-gray-9' : 'text-ink-gray-7 hover:bg-surface-gray-1'"
                @click="selectPage(String(page.name))"
              >
                {{ page.page_title || page.page_name }}
                <span class="block truncate font-mono text-[11px] text-ink-gray-5">/studio/{{ page.route }}</span>
              </button>
            </li>
            <li v-if="pages.length === 0 && selectedApp" class="px-2 py-1 text-xs text-ink-gray-5">{{ __('No pages in this app yet.') }}</li>
          </ul>
          <div v-if="selectedApp" class="mt-4 space-y-2 border-t border-outline-gray-1 pt-3">
            <TextInput v-model="newPage.page_name" size="sm" :placeholder="__('Page name')" />
            <TextInput v-model="newPage.route" size="sm" placeholder="route" />
            <Button theme="gray" variant="subtle" size="sm" icon-left="lucide-plus" :label="__('New page')" @click="createPage" />
          </div>
        </div>
      </aside>

      <!-- Editor column -->
      <div class="min-w-0 flex-1 overflow-y-auto p-4 lg:p-5">
        <p v-if="!selectedPage" class="py-16 text-center text-sm text-ink-gray-5">
          {{ __('Pick a page on the left, or create one — edits save straight to the database and render live, no rebuild.') }}
        </p>
        <template v-else>
          <div class="mb-4 grid grid-cols-2 items-end gap-3 xl:flex xl:flex-wrap">
            <label class="block xl:w-56">
              <span class="mb-1 block text-xs font-medium text-ink-gray-7">{{ __('Page title') }}</span>
              <TextInput v-model="form.page_title" size="sm" />
            </label>
            <label class="block xl:w-48">
              <span class="mb-1 block text-xs font-medium text-ink-gray-7">{{ __('Route') }}</span>
              <TextInput v-model="form.route" size="sm" placeholder="home" />
            </label>
            <label class="flex items-center gap-2 text-sm text-ink-gray-7 xl:pb-2">
              <Checkbox v-model="form.published" /> {{ __('Published') }}
            </label>
            <label class="flex items-center gap-2 text-sm text-ink-gray-7 xl:pb-2">
              <Checkbox v-model="form.allow_guest" /> {{ __('Allow guests') }}
            </label>
            <span class="hidden flex-1 xl:block" />
            <a
              v-if="previewUrl && savedRoute === form.route.trim()"
              :href="previewUrl"
              target="_blank"
              rel="noopener"
              class="inline-flex items-center gap-1.5 rounded-6 border border-outline-gray-2 px-3 py-1.5 text-sm font-medium text-ink-gray-8 hover:bg-surface-gray-1"
            >
              <span class="lucide-external-link size-4" /> {{ __('Open live page') }}
            </a>
            <Button
              theme="gray"
              variant="solid"
              size="sm"
              icon-left="lucide-check"
              :label="__('Save & publish')"
              :loading="saving"
              :disabled="!canEdit || saving || loading"
              @click="save"
            />
          </div>

          <div class="mb-3 rounded-6 border border-outline-yellow-2 bg-yellow-50 px-3 py-2 text-xs text-yellow-800">
            {{ __('Server-rendered from the database: after Save, the next visit to /studio/<route> (and the preview pane) shows your changes. No Rust rebuild, no restart.') }}
          </div>

          <!-- Block palette -->
          <div class="mb-4 rounded-8 border border-outline-gray-2 bg-surface-base p-3">
            <p class="mb-2 flex items-center gap-2 text-xs font-medium uppercase tracking-wide text-ink-gray-5">
              <span class="lucide-layout-template size-4" /> {{ __('Tailwind block palette — click to add') }}
            </p>
            <div class="flex flex-wrap gap-2">
              <button
                v-for="item in palette"
                :key="item.key"
                type="button"
                :title="item.description"
                class="rounded-6 border border-outline-gray-2 px-3 py-1.5 text-xs font-medium text-ink-gray-8 hover:border-outline-gray-3 hover:bg-surface-gray-1"
                @click="addPaletteBlock(item)"
              >
                + {{ item.label }}
              </button>
            </div>
            <div class="mt-2 flex flex-wrap gap-2">
              <Button theme="gray" variant="subtle" size="xs" icon-left="lucide-plus" :label="__('Text')" @click="addBlock('text')" />
              <Button theme="gray" variant="subtle" size="xs" icon-left="lucide-type" :label="__('Heading')" @click="addBlock('heading')" />
              <Button theme="gray" variant="subtle" size="xs" icon-left="lucide-code" :label="__('HTML')" @click="addBlock('html')" />
              <Button theme="gray" variant="subtle" size="xs" icon-left="lucide-component" :label="__('Component')" @click="addBlock('component')" />
              <Button theme="gray" variant="subtle" size="xs" icon-left="lucide-list" :label="__('Data list')" @click="addDataList" />
            </div>
          </div>

          <div v-if="loading" class="py-10 text-center text-sm text-ink-gray-5">{{ __('Loading page…') }}</div>
          <div v-else class="space-y-3">
            <div
              v-for="(block, index) in blocks"
              :key="index"
              class="rounded-8 border bg-surface-base p-3"
              :class="[
                dragIndex === index ? 'opacity-50' : '',
                dropIndex !== null && dragIndex !== null && dropIndex === index ? 'border-indigo-400' : 'border-outline-gray-2',
              ]"
              @dragover="onDragOver(index, $event)"
              @drop="onDrop($event)"
            >
              <div class="mb-2 flex flex-wrap items-center gap-2">
                <span
                  class="cursor-grab rounded-4 px-1 py-0.5 text-ink-gray-4 hover:bg-surface-gray-1 active:cursor-grabbing"
                  draggable="true"
                  title="Drag to reorder"
                  @dragstart="onDragStart(index, $event)"
                  @dragend="onDragEnd"
                >
                  <span class="lucide-grip-vertical size-4" />
                </span>
                <span class="font-mono text-xs text-ink-gray-4">#{{ index + 1 }}</span>
                <select
                  v-model="block.type"
                  class="h-7 rounded-5 border border-outline-gray-2 bg-surface-base px-2 text-xs"
                >
                  <option value="heading">{{ __('Heading') }}</option>
                  <option value="text">{{ __('Text') }}</option>
                  <option value="html">{{ __('HTML') }}</option>
                  <option value="component">{{ __('Component') }}</option>
                  <option value="data_list">{{ __('Data list') }}</option>
                </select>
                <span v-if="block.raw.children" class="text-[11px] text-ink-gray-4">
                  {{ __('nested blocks preserved') }}
                </span>
                <span class="flex-1" />
                <Button theme="gray" variant="subtle" size="xs" icon-left="lucide-arrow-up" :label="__('Up')" :disabled="index === 0" @click="moveBlock(index, -1)" />
                <Button theme="gray" variant="subtle" size="xs" icon-left="lucide-arrow-down" :label="__('Down')" :disabled="index === blocks.length - 1" @click="moveBlock(index, 1)" />
                <Button theme="red" variant="subtle" size="xs" icon-left="lucide-trash-2" :label="__('Delete')" @click="removeBlock(index)" />
              </div>
              <template v-if="block.type === 'data_list'">
                <div class="grid grid-cols-2 gap-2 sm:grid-cols-4">
                  <TextInput v-model="block.doctype" size="sm" :placeholder="__('DocType (e.g. ToDo)')" />
                  <TextInput v-model="block.limit" size="sm" :placeholder="__('Limit')" />
                  <TextInput v-model="block.fieldsText" size="sm" :placeholder="__('Fields (comma list)')" />
                  <TextInput v-model="block.listTitle" size="sm" :placeholder="__('Heading (optional)')" />
                </div>
              </template>
              <template v-else-if="block.type === 'component'">
                <TextInput v-model="block.component" size="sm" :placeholder="__('Component name')" />
                <textarea
                  v-model="block.propsText"
                  :class="[INPUT_CLASS, 'mt-2 h-20 font-mono text-xs']"
                  spellcheck="false"
                  :placeholder="__('Props JSON (optional)')"
                />
              </template>
              <textarea
                v-else
                v-model="block.text"
                :class="[INPUT_CLASS, block.type === 'html' ? 'h-28 font-mono text-xs' : 'h-20 text-sm']"
                spellcheck="false"
                :placeholder="block.type === 'heading' ? __('Heading text') : block.type === 'html' ? __('HTML (MiniJinja evaluated)') : __('Text (MiniJinja evaluated)')"
              />
            </div>
            <p v-if="blocks.length === 0" class="py-8 text-center text-sm text-ink-gray-5">
              {{ __('No blocks yet — add one from the palette above.') }}
            </p>
          </div>
        </template>
      </div>

      <!-- Live preview pane (desktop) -->
      <aside v-if="selectedPage" class="hidden w-[420px] shrink-0 flex-col border-l border-outline-gray-1 bg-surface-base xl:flex">
        <div class="flex items-center justify-between border-b border-outline-gray-1 px-4 py-2.5">
          <p class="text-xs font-medium uppercase tracking-wide text-ink-gray-5">{{ __('Live preview') }}</p>
          <span class="font-mono text-[11px] text-ink-gray-4">/studio/{{ savedRoute || '…' }}</span>
        </div>
        <iframe
          v-if="previewUrl && savedRoute === form.route.trim()"
          :key="saveNonce"
          :src="previewUrl"
          class="min-h-0 flex-1 bg-white"
          title="Studio live preview"
        />
        <p v-else class="flex-1 px-4 py-10 text-center text-sm text-ink-gray-5">
          {{ __('Save to load the live preview.') }}
        </p>
      </aside>
    </div>
  </div>
</template>
