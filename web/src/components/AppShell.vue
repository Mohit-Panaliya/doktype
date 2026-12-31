<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import {
  Badge,
  Dropdown,
  Sidebar,
  SidebarCollapseToggle,
  SidebarHeader,
  SidebarItem,
  SidebarSection,
  TextInput,
} from '../ui'
import { auth, clearToken, setUser, userInitials } from '../auth'
import { __ } from '../i18n'
import { setTranslations } from '../i18n'
import { clearStore, store } from '../store'
import { paths } from '../router'
import { listDocTypes, logout, globalSearch, ApiError, type GlobalSearchHit } from '../api'
import { toast } from '../toast'

const route = useRoute()
const router = useRouter()

const doctypeQuery = ref('')
const showSearchResults = ref(false)
const collapsed = ref(window.innerWidth < 1024)
const loadingMe = ref(false)

const initials = computed(() => userInitials(auth.user?.name, auth.user?.email))
const roles = computed(() => auth.user?.roles ?? [])
const primaryRole = computed(() => roles.value.find((r) => r !== 'All') || roles.value[0] || 'Guest')

let translationsLoaded = false
async function loadTranslations() {
  if (translationsLoaded) return
  translationsLoaded = true
  try {
    const { callMethod } = await import('../api')
    const out = (await callMethod('frappe.translate.get_translation_dict', {})) as {
      language?: string
      dict?: Record<string, string>
    }
    if (out?.dict) setTranslations(String(out.language ?? 'en'), out.dict)
  } catch {
    // translations are optional; English stays
  }
}

async function loadUser() {
  if (auth.user) return
  loadingMe.value = true
  try {
    // import here to avoid a circular import at module load
    const { fetchMe } = await import('../api')
    const me = await fetchMe()
    setUser({
      pid: me.pid,
      name: me.name,
      email: me.email,
      roles: me.roles ?? [],
      edition: me.edition,
      features: me.features,
    })
    if (route.name === 'dev' && me.features?.dev !== true) {
      router.replace({ name: 'doctype-list' })
    }

  } catch (e) {
    if (e instanceof ApiError && (e.status === 401 || e.status === 0)) {
      clearToken()
      router.replace({ name: 'login' })
    }
  } finally {
    loadingMe.value = false
  }
}

async function signOut() {
  try {
    await logout()
  } catch {
    /* the session may already be gone; local sign-out must still proceed */
  }
  clearToken()
  setUser(null)
  clearStore()
  toast.info('Signed out')
  router.replace({ name: 'login' })
}

const userMenu = computed(() => [
  {
    label: auth.user?.email || auth.user?.name || 'Signed in',
    icon: 'lucide-user',
    onClick: () => {},
  },
  {
    label: 'Sign out',
    icon: 'lucide-log-out',
    onClick: signOut,
  },
])

const isDoctypesActive = computed(() => route.path.startsWith('/doctypes'))
const isReportsActive = computed(() => route.path.startsWith('/reports'))
const isFilesActive = computed(() => route.path.startsWith('/files'))
const isUsersActive = computed(() => route.path.startsWith('/doctypes/User'))
const isInboxActive = computed(() => route.path.startsWith('/inbox'))
const isConsoleActive = computed(() => route.path.startsWith('/console'))
const isCustomizeActive = computed(() => route.path.startsWith('/customize'))
const isStudioActive = computed(() => route.path.startsWith('/studio'))
const isFlowActive = computed(() => route.path.startsWith('/flow'))
const canConsoleNav = computed(
  () =>
    !!auth.user &&
    (auth.user.roles?.includes('System Manager') || auth.user.email === 'Administrator'),
)
const isHomeActive = computed(() => route.path === '/home' || route.path === '/')

// Awesomebar shortcut (Frappe Desk): Ctrl/Cmd+K focuses global search.
function onGlobalKeydown(e: KeyboardEvent) {
  if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'k') {
    e.preventDefault()
    const el = document.querySelector<HTMLInputElement>('#doktype-global-search input')
    el?.focus()
    el?.select()
  }
}
onMounted(() => window.addEventListener('keydown', onGlobalKeydown))
onUnmounted(() => window.removeEventListener('keydown', onGlobalKeydown))
const isDevActive = computed(() => route.path.startsWith('/dev'))
const isSettingsActive = computed(() => route.path.startsWith('/settings'))
const devEnabled = computed(() => auth.user?.features?.dev === true)
const editionLabel = computed(() => auth.user?.edition ?? 'web')

/* Global search: filters the loaded doctype list client-side, jumps to list page. */
const searchResults = computed(() => {
  const q = doctypeQuery.value.trim().toLowerCase()
  if (!q) return []
  const all = store.doctypeList ?? []
  return all
    .filter((d) => flagTable(d.istable) === false)
    .filter((d) => d.name.toLowerCase().includes(q) || (d.module ?? '').toLowerCase().includes(q))
    .slice(0, 7)
})

function flagTable(v: unknown) {
  return v === 1 || v === true || v === '1'
}

const recordHits = ref<GlobalSearchHit[]>([])
const searchingRecords = ref(false)
let recordSeq = 0

let searchTimer: number | undefined
watch(doctypeQuery, async (q) => {
  showSearchResults.value = true
  window.clearTimeout(searchTimer)
  const text = q.trim()
  if (text.length < 2) {
    recordHits.value = []
    searchingRecords.value = false
    if (!text) return
  }
  searchTimer = window.setTimeout(async () => {
    if (!store.doctypeList) {
      try {
        store.doctypeList = await listDocTypes()
      } catch {
        /* ignore — results stay empty */
      }
    }
    if (text.length < 2) return
    const seq = ++recordSeq
    searchingRecords.value = true
    try {
      const hits = await globalSearch(text, 8)
      if (seq === recordSeq) recordHits.value = hits
    } catch {
      if (seq === recordSeq) recordHits.value = []
    } finally {
      if (seq === recordSeq) searchingRecords.value = false
    }
  }, 250)
})

function openResult(name: string) {
  showSearchResults.value = false
  doctypeQuery.value = ''
  recordHits.value = []
  router.push(paths.builder(name))
}

function openRecord(hit: GlobalSearchHit) {
  showSearchResults.value = false
  doctypeQuery.value = ''
  recordHits.value = []
  router.push(paths.docForm(hit.doctype, hit.name))
}

function onSearchBlur() {
  window.setTimeout(() => {
    showSearchResults.value = false
  }, 120)
}

function onSearchEnter() {
  const first = searchResults.value[0]
  if (first) {
    openResult(first.name)
    return
  }
  const hit = recordHits.value[0]
  if (hit) openRecord(hit)
}

onMounted(async () => {
  await loadUser()
  void loadTranslations()
  try {
    if (!store.doctypeList) store.doctypeList = await listDocTypes()
  } catch (e) {
    /* sidebar only needs the list for topbar search; failures are silent */
  }
})
</script>

<template>
  <div class="flex min-h-screen bg-surface-gray-1">
    <!-- Sidebar -->
    <div class="sticky top-0 hidden h-screen shrink-0 md:block">
      <Sidebar v-model:collapsed="collapsed" width="15rem" collapsed-width="3rem">
        <SidebarHeader title="doktype" :subtitle="`${editionLabel} build`">
          <template #prefix>
            <span class="flex h-full w-full items-center justify-center bg-surface-gray-9 text-sm font-bold text-white">r</span>
          </template>
        </SidebarHeader>

        <div class="flex-1 overflow-y-auto px-2 py-2">
          <SidebarSection label="Workspaces">
            <SidebarItem :label="__('Home')" icon="lucide-home" :route="{ name: 'home' }" :active="isHomeActive" />
            <SidebarItem :label="__('DocTypes')" icon="lucide-layout-grid" :route="{ name: 'doctype-list' }" :active="isDoctypesActive" />
            <SidebarItem :label="__('Users')" icon="lucide-users" :route="{ path: '/doctypes/User/list' }" :active="isUsersActive" />
            <SidebarItem :label="__('Reports')" icon="lucide-table-2" :route="{ name: 'reports' }" :active="isReportsActive" />
            <SidebarItem :label="__('Customize')" icon="lucide-sliders-horizontal" :route="{ name: 'customize' }" :active="isCustomizeActive" />
            <SidebarItem v-if="canConsoleNav" :label="__('Studio')" icon="lucide-blocks" :route="{ name: 'studio' }" :active="isStudioActive" />
            <SidebarItem :label="__('Flow')" icon="lucide-bot" :route="{ name: 'flow' }" :active="isFlowActive" />
            <SidebarItem :label="__('Files')" icon="lucide-folder" :route="{ name: 'files' }" :active="isFilesActive" />
            <SidebarItem :label="__('Inbox')" icon="lucide-inbox" :route="{ name: 'inbox' }" :active="isInboxActive" />
            <SidebarItem
              v-if="canConsoleNav"
              :label="__('Console')"
              icon="lucide-terminal"
              :route="{ name: 'console' }"
              :active="isConsoleActive"
            />
            <SidebarItem label="Sites" icon="lucide-server" suffix="soon" class="pointer-events-none opacity-50" />
            <SidebarItem
              v-if="devEnabled"
              label="Dev"
              icon="lucide-sliders-horizontal"
              :route="{ name: 'dev' }"
              :active="isDevActive"
            />
            <SidebarItem v-else label="Dev" icon="lucide-sliders-horizontal" suffix="off" class="pointer-events-none opacity-50" />
            <SidebarItem :label="__('Settings')" icon="lucide-key-round" :route="{ name: 'settings' }" :active="isSettingsActive" />
          </SidebarSection>
        </div>

        <div class="border-t border-outline-gray-1 px-2 py-2">
          <SidebarCollapseToggle />
          <div class="mt-1 flex items-center gap-2 rounded-6 px-2 py-1.5">
            <span class="flex size-7 shrink-0 items-center justify-center rounded-full bg-surface-gray-9 text-xs font-semibold text-white">
              {{ initials }}
            </span>
            <div class="min-w-0 flex-1">
              <p class="truncate text-sm text-ink-gray-8" :title="auth.user?.email">
                {{ loadingMe ? 'Loading…' : auth.user?.email || auth.user?.name || 'Guest' }}
              </p>
              <p class="truncate text-xs text-ink-gray-5" :title="roles.join(', ')">
                {{ roles.length ? primaryRole : '—' }}
              </p>
            </div>
          </div>
        </div>
      </Sidebar>
    </div>

    <div class="flex min-w-0 flex-1 flex-col">
      <!-- Top bar -->
      <header class="sticky top-0 z-40 flex h-12 shrink-0 items-center gap-3 border-b border-outline-gray-1 bg-surface-base px-4">
        <div id="doktype-global-search" class="relative w-full max-w-[420px]">
          <TextInput
            v-model="doctypeQuery"
            variant="subtle"
            size="sm"
            :placeholder="__('Search DocTypes and records…')"
            @focus="showSearchResults = true"
            @blur="onSearchBlur"
            @keydown.enter="onSearchEnter"
          >
            <template #prefix>
              <span class="lucide-search size-4 text-ink-gray-5" />
            </template>
          </TextInput>

          <div
            v-if="showSearchResults && doctypeQuery.trim()"
            class="absolute left-0 top-9 z-50 max-h-[420px] w-full overflow-y-auto rounded-6 border border-outline-gray-1 bg-surface-base py-1 shadow-lg"
          >
            <div v-if="searchResults.length" class="px-3 pb-0.5 pt-1 text-xs text-ink-gray-5">{{ __('DocTypes') }}</div>
            <button
              v-for="r in searchResults"
              :key="r.name"
              class="flex w-full items-center gap-2 px-3 py-1.5 text-left text-sm hover:bg-surface-gray-2"
              @mousedown.prevent="openResult(r.name)"
            >
              <span class="lucide-file-text size-3.5 text-ink-gray-5" />
              <span class="text-ink-gray-9">{{ r.name }}</span>
              <span class="ml-auto text-xs text-ink-gray-5">{{ r.module }}</span>
            </button>

            <div v-if="recordHits.length" class="mt-0.5 border-t border-outline-gray-1 px-3 pb-0.5 pt-1.5 text-xs text-ink-gray-5">{{ __('Records') }}</div>
            <button
              v-for="hit in recordHits"
              :key="`${hit.doctype}:${hit.name}`"
              class="flex w-full items-center gap-2 px-3 py-1.5 text-left text-sm hover:bg-surface-gray-2"
              @mousedown.prevent="openRecord(hit)"
            >
              <span class="lucide-file size-3.5 text-ink-gray-5" />
              <span class="min-w-0 truncate text-ink-gray-9">{{ hit.title || hit.name }}</span>
              <span class="ml-auto shrink-0 text-xs text-ink-gray-5">{{ hit.doctype }}</span>
            </button>

            <div v-if="searchingRecords && !recordHits.length" class="px-3 py-2 text-sm text-ink-gray-5">{{ __('Searching records…') }}</div>
            <div v-else-if="searchResults.length === 0 && recordHits.length === 0 && doctypeQuery.trim().length >= 2" class="px-3 py-2 text-sm text-ink-gray-5">{{ __('No matches found') }}</div>
          </div>
        </div>

        <div class="ml-auto flex items-center gap-2">
          <Badge v-if="roles.length" theme="gray" variant="subtle" size="sm" :label="primaryRole" class="hidden sm:inline-flex" />
          <Dropdown :options="userMenu" match-trigger-width>
            <template #default="{ open }">
              <button
                class="flex h-8 items-center gap-1 rounded-6 px-1.5 transition-colors"
                :class="open ? 'bg-surface-gray-3' : 'hover:bg-surface-gray-2'"
                :title="auth.user?.email"
              >
                <span class="flex size-7 items-center justify-center rounded-full bg-surface-gray-9 text-xs font-semibold text-white">
                  {{ loadingMe ? '' : initials }}
                </span>
                <span class="lucide-chevron-down size-3.5 text-ink-gray-5" />
              </button>
            </template>
          </Dropdown>
        </div>
      </header>

      <!-- Main -->
      <main class="min-w-0 flex-1">
        <RouterView />
      </main>
    </div>
  </div>
</template>
