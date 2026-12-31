<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import { __ } from '../i18n'
import { useRouter } from 'vue-router'
import { ApiError, getCount, getDoc, listDocs, type Doc } from '../api'
import { paths } from '../router'
import PageHeader from '../components/PageHeader.vue'
import { toast } from '../toast'

interface Shortcut {
  label?: string
  link_to?: string
  type?: string
  icon_name?: string
  icon?: string
  color?: string
}

const router = useRouter()
const loading = ref(true)
const error = ref<string | null>(null)
const workspaces = ref<Doc[]>([])
const selected = ref('')

const current = computed(
  () => workspaces.value.find((w) => String(w.name) === selected.value) ?? workspaces.value[0] ?? null,
)

const currentTitle = computed(() =>
  current.value ? String(current.value.title || current.value.label || current.value.name || 'Home') : 'Home',
)

function parseContent(w: Doc): Record<string, unknown> {
  const raw = w.content
  if (typeof raw === 'string') {
    try {
      const parsed = JSON.parse(raw)
      return parsed && typeof parsed === 'object' ? (parsed as Record<string, unknown>) : {}
    } catch {
      return {}
    }
  }
  if (raw && typeof raw === 'object') return raw as Record<string, unknown>
  return {}
}

const shortcuts = computed<Shortcut[]>(() => {
  if (!current.value) return []
  const fromContent = parseContent(current.value).shortcuts
  if (Array.isArray(fromContent) && fromContent.length) return fromContent as Shortcut[]
  const rows = current.value.shortcuts
  return Array.isArray(rows) ? (rows as unknown as Shortcut[]) : []
})

function openShortcut(s: Shortcut) {
  const target = (s.link_to || '').trim()
  if (!target) return
  if (s.type === 'Report' || target === 'Reports') {
    router.push('/reports')
    return
  }
  if (target === 'DocType') {
    router.push(paths.doctypeList)
    return
  }
  router.push(paths.docList(target))
}

interface NumberCardView {
  label: string
  value: string
  color?: string
}

interface ChartBar {
  label: string
  value: number
}

interface ChartView {
  title: string
  bars: ChartBar[]
  color?: string
}

const numberCards = ref<NumberCardView[]>([])
const charts = ref<ChartView[]>([])

function parseFilters(raw: unknown): unknown {
  if (typeof raw !== 'string' || !raw.trim()) return undefined
  try {
    return JSON.parse(raw)
  } catch {
    return undefined
  }
}

function num(v: unknown): number {
  const n = Number(v)
  return Number.isFinite(n) ? n : 0
}

function selectWorkspace(w: Doc) {
  selected.value = String(w.name)
  void loadWidgets()
}

async function loadWidgets() {
  const w = current.value
  if (!w) return
  const content = parseContent(w)

  const cardRefs = (Array.isArray(content.cards) ? (content.cards as Record<string, unknown>[]) : [])
    .map((c) => String(c.card_name || c.name || ''))
    .filter(Boolean)
  const cards: NumberCardView[] = []
  for (const refName of cardRefs) {
    try {
      const card = await getDoc('Number Card', refName)
      const dtName = String(card.document_type || '')
      if (!dtName) continue
      const fn = String(card.function || 'Count')
      const filters = parseFilters(card.filters_json)
      let value = '—'
      if (fn === 'Count') {
        value = String(await getCount(dtName, filters))
      } else {
        const rows = await listDocs(dtName, { filters, limit_page_length: 500 })
        const field = String(card.aggregate_function_based_on || '')
        const nums = rows.map((r) => num(r[field])).filter((n) => Number.isFinite(n))
        if (nums.length) {
          if (fn === 'Sum') value = String(nums.reduce((a, b) => a + b, 0))
          else if (fn === 'Average') value = String(Math.round((nums.reduce((a, b) => a + b, 0) / nums.length) * 100) / 100)
          else if (fn === 'Minimum') value = String(Math.min(...nums))
          else if (fn === 'Maximum') value = String(Math.max(...nums))
        }
      }
      cards.push({
        label: String(card.label || refName),
        value,
        color: typeof card.color === 'string' && card.color ? card.color : undefined,
      })
    } catch {
      cards.push({ label: refName, value: '—' })
    }
  }
  numberCards.value = cards

  const chartRefs = (Array.isArray(content.charts) ? (content.charts as Record<string, unknown>[]) : [])
    .map((c) => String(c.chart_name || c.name || ''))
    .filter(Boolean)
  const chartViews: ChartView[] = []
  for (const refName of chartRefs) {
    try {
      const chart = await getDoc('Dashboard Chart', refName)
      const dtName = String(chart.document_type || '')
      const groupField = String(chart.based_on || '')
      if (!dtName || !groupField) continue
      const rows = await listDocs(dtName, { filters: parseFilters(chart.filters_json), limit_page_length: 500 })
      const groups = new Map<string, number>()
      const mode = String(chart.group_by_type || chart.chart_type || 'Count')
      const valueField = String(chart.value_based_on || '')
      for (const r of rows) {
        const key = String(r[groupField] ?? '(none)')
        const add = mode === 'Sum' ? num(r[valueField]) : 1
        groups.set(key, (groups.get(key) ?? 0) + add)
      }
      const limit = Math.max(1, Number(chart.number_of_groups) || 10)
      const bars = [...groups.entries()]
        .map(([label, value]) => ({ label, value }))
        .sort((a, b) => b.value - a.value)
        .slice(0, limit)
      chartViews.push({
        title: String(chart.chart_name || refName),
        bars,
        color: typeof chart.color === 'string' && chart.color ? chart.color : undefined,
      })
    } catch {
      chartViews.push({ title: refName, bars: [] })
    }
  }
  charts.value = chartViews
}

async function load() {
  loading.value = true
  error.value = null
  try {
    const docs = await listDocs('Workspace', { limit_page_length: 50 })
    workspaces.value = docs.filter((d) => d.is_hidden !== 1 && d.is_hidden !== true)
    const home = workspaces.value.find((w) => String(w.name) === 'Home')
    selected.value = String(home?.name ?? workspaces.value[0]?.name ?? '')
    await loadWidgets()
  } catch (e) {
    const msg = e instanceof ApiError ? e.message : 'Failed to load workspaces'
    error.value = msg
    toast.error(msg)
  } finally {
    loading.value = false
  }
}

onMounted(load)
</script>

<template>
  <div>
    <PageHeader :title="currentTitle" :subtitle="__('Workspace shortcuts')" />

    <div class="mx-auto w-full max-w-[1400px] px-6 py-5">
      <div v-if="loading" class="flex items-center gap-2 py-16 text-sm text-ink-gray-5">
        <svg class="animate-spin" width="14" height="14" viewBox="0 0 24 24" fill="none">
          <circle cx="12" cy="12" r="9" stroke="currentColor" stroke-width="3" opacity="0.25" />
          <path d="M21 12a9 9 0 0 0-9-9" stroke="currentColor" stroke-width="3" stroke-linecap="round" />
        </svg>
        Loading workspace…
      </div>

      <div v-else-if="error" class="py-16 text-center text-sm text-ink-red-7">{{ error }}</div>

      <template v-else>
        <div v-if="workspaces.length > 1" class="mb-4 flex flex-wrap gap-2">
          <button
            v-for="w in workspaces"
            :key="String(w.name)"
            type="button"
            :class="[
              'rounded-full border px-3 py-1 text-xs font-medium',
              String(w.name) === selected
                ? 'border-outline-gray-9 bg-ink-gray-9 text-white'
                : 'border-outline-gray-2 bg-surface-base text-ink-gray-8 hover:border-outline-gray-3',
            ]"
            @click="selectWorkspace(w)"
          >
            {{ w.title || w.label || w.name }}
          </button>
        </div>

        <div v-if="shortcuts.length" class="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-4">
          <button
            v-for="(s, i) in shortcuts"
            :key="(s.label || s.link_to || '') + i"
            type="button"
            class="flex items-center justify-between gap-2 rounded-8 border border-outline-gray-1 bg-surface-base px-4 py-3 text-left shadow-sm hover:border-outline-gray-3"
            @click="openShortcut(s)"
          >
            <span class="min-w-0">
              <span class="block truncate text-sm font-medium text-ink-gray-9">{{ s.label || s.link_to }}</span>
              <span class="block truncate text-xs text-ink-gray-5">{{ s.link_to }}</span>
            </span>
            <span class="lucide-arrow-right size-4 shrink-0 text-ink-gray-5" />
          </button>
        </div>

        <div
          v-else-if="!numberCards.length && !charts.length"
          class="rounded-8 border border-outline-gray-1 bg-surface-base px-6 py-14 text-center text-sm text-ink-gray-5"
        >
          This workspace has no shortcuts yet. Add some in its form.
        </div>

        <div v-if="numberCards.length" class="mt-5 grid grid-cols-2 gap-3 lg:grid-cols-4">
          <div
            v-for="c in numberCards"
            :key="c.label"
            class="rounded-8 border border-outline-gray-1 bg-surface-base px-4 py-3"
          >
            <div class="flex items-center gap-2 text-xs font-medium text-ink-gray-6">
              <span
                v-if="c.color"
                class="inline-block size-2 rounded-full"
                :style="{ backgroundColor: c.color }"
              />
              {{ c.label }}
            </div>
            <div class="mt-1 text-2xl font-semibold tabular-nums text-ink-gray-9">{{ c.value }}</div>
          </div>
        </div>

        <div v-if="charts.length" class="mt-5 grid grid-cols-1 gap-3 lg:grid-cols-2">
          <div
            v-for="ch in charts"
            :key="ch.title"
            class="rounded-8 border border-outline-gray-1 bg-surface-base px-4 py-3"
          >
            <h3 class="text-sm font-semibold text-ink-gray-8">{{ ch.title }}</h3>
            <div v-if="ch.bars.length" class="mt-3 space-y-1.5">
              <div v-for="b in ch.bars" :key="b.label" class="flex items-center gap-2 text-xs">
                <span class="w-28 shrink-0 truncate text-ink-gray-7">{{ b.label }}</span>
                <span class="relative h-4 flex-1 rounded-4 bg-surface-gray-2">
                  <span
                    class="absolute inset-y-0 left-0 rounded-4 bg-ink-gray-7"
                    :style="{
                      width: `${Math.max(2, (b.value / Math.max(...ch.bars.map((x) => x.value))) * 100)}%`,
                      backgroundColor: ch.color || undefined,
                    }"
                  />
                </span>
                <span class="w-10 shrink-0 text-right tabular-nums text-ink-gray-7">{{ b.value }}</span>
              </div>
            </div>
            <p v-else class="mt-2 text-xs text-ink-gray-5">{{ __('No data') }}</p>
          </div>
        </div>
      </template>
    </div>
  </div>
</template>
