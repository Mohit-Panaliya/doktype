<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import { useRouter } from 'vue-router'
import { ApiError, listDocs, type Doc } from '../api'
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

async function load() {
  loading.value = true
  error.value = null
  try {
    const docs = await listDocs('Workspace', { limit_page_length: 50 })
    workspaces.value = docs.filter((d) => d.is_hidden !== 1 && d.is_hidden !== true)
    const home = workspaces.value.find((w) => String(w.name) === 'Home')
    selected.value = String(home?.name ?? workspaces.value[0]?.name ?? '')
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
    <PageHeader :title="currentTitle" subtitle="Workspace shortcuts" />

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
            @click="selected = String(w.name)"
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
          v-else
          class="rounded-8 border border-outline-gray-1 bg-surface-base px-6 py-14 text-center text-sm text-ink-gray-5"
        >
          This workspace has no shortcuts yet. Add some in its form.
        </div>
      </template>
    </div>
  </div>
</template>
