<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import { __ } from '../i18n'
import { useRouter } from 'vue-router'
import { Button } from '../ui'
import { paths } from '../router'
import { auth, setUser } from '../auth'
import { ApiError, fetchMe, listDocs, updateDoc, type Doc } from '../api'
import { formatDateTime, toText } from '../utils'
import { toast } from '../toast'

const router = useRouter()
const loading = ref(true)
const error = ref('')
const todos = ref<Doc[]>([])

const openTodos = computed(() =>
  todos.value.filter((t) => String(t.status ?? 'Open') !== 'Cancelled'),
)

async function load() {
  loading.value = true
  error.value = ''
  try {
    if (!auth.user) {
      const me = await fetchMe()
      setUser({
        pid: me.pid,
        name: me.name,
        email: me.email,
        roles: me.roles ?? [],
        edition: me.edition,
        features: me.features,
      })
    }
    const email = auth.user?.email ?? ''
    if (!email) throw new Error('No signed-in user')
    const rows = await listDocs('ToDo', {
      limit_page_length: 200,
      order_by: 'date asc',
      filters: [
        ['allocated_to', '=', email],
        ['status', '!=', 'Closed'],
      ],
    })
    todos.value = rows
  } catch (e) {
    error.value = e instanceof ApiError ? e.message : 'Could not load your inbox'
  } finally {
    loading.value = false
  }
}

function openTodo(t: Doc) {
  const refType = toText(t.reference_type)
  const refName = toText(t.reference_name)
  if (refType && refName) router.push(paths.docForm(refType, refName))
  else router.push(paths.docForm('ToDo', String(t.name ?? '')))
}

async function complete(t: Doc) {
  try {
    await updateDoc('ToDo', String(t.name ?? ''), { status: 'Closed' })
    toast.success('Marked complete')
    await load()
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Could not complete')
  }
}

function priorityKind(p: unknown): 'red' | 'yellow' | 'gray' {
  const v = String(p ?? '')
  if (v === 'High') return 'red'
  if (v === 'Medium') return 'yellow'
  return 'gray'
}

onMounted(load)
</script>

<template>
  <div class="flex h-[calc(100vh-3rem)] flex-col">
    <header class="flex h-12 shrink-0 items-center gap-2 border-b border-outline-gray-1 bg-surface-base px-4">
      <span class="lucide-inbox size-4 text-ink-gray-5" />
      <h1 class="text-base font-medium text-ink-gray-9">{{ __('Inbox') }}</h1>
      <span v-if="!loading" class="text-sm text-ink-gray-4">{{ openTodos.length }} open</span>
      <span v-if="auth.user" class="text-sm text-ink-gray-4">· assigned to {{ auth.user.email }}</span>
      <div class="ml-auto">
        <Button theme="gray" variant="subtle" size="sm" icon-left="lucide-refresh-cw" :label="__('Refresh')" :loading="loading" @click="load" />
      </div>
    </header>

    <div class="min-h-0 flex-1 overflow-y-auto">
      <p v-if="error" class="px-4 py-10 text-center text-sm text-red-600">{{ error }}</p>
      <p v-else-if="loading" class="px-4 py-10 text-center text-sm text-ink-gray-5">{{ __('Loading your assignments…') }}</p>
      <p v-else-if="!openTodos.length" class="px-4 py-16 text-center">
        <span class="lucide-inbox mx-auto mb-3 size-10 text-ink-gray-4" />
        <span class="block text-base font-medium text-ink-gray-8">{{ __('Inbox zero') }}</span>
        <span class="mt-1 block text-sm text-ink-gray-5">{{ __('Nothing is assigned to you right now.') }}</span>
      </p>
      <table v-else class="w-full border-collapse text-sm">
        <thead>
          <tr class="border-b border-outline-gray-1 bg-surface-gray-1 text-left text-xs text-ink-gray-5">
            <th class="px-3 py-2 font-medium">{{ __('Assignment') }}</th>
            <th class="px-3 py-2 font-medium">{{ __('Document') }}</th>
            <th class="px-3 py-2 font-medium">{{ __('Priority') }}</th>
            <th class="px-3 py-2 font-medium">{{ __('Due') }}</th>
            <th class="px-3 py-2 font-medium">{{ __('Assigned by') }}</th>
            <th class="w-28 px-3 py-2" />
          </tr>
        </thead>
        <tbody>
          <tr
            v-for="t in openTodos"
            :key="String(t.name)"
            class="cursor-pointer border-b border-outline-gray-1 last:border-0 hover:bg-surface-gray-1"
            @click="openTodo(t)"
          >
            <td class="max-w-md px-3 py-2.5">
              <span class="block truncate font-medium text-ink-gray-9">{{ t.description }}</span>
              <span class="block truncate text-[11px] text-ink-gray-5">{{ t.name }} · {{ formatDateTime(t.modified) }}</span>
            </td>
            <td class="px-3 py-2.5 text-ink-gray-7">
              <span v-if="t.reference_type">{{ t.reference_type }} · {{ t.reference_name }}</span>
              <span v-else class="text-ink-gray-4">ToDo</span>
            </td>
            <td class="px-3 py-2.5">
              <span
                class="inline-flex rounded-full px-1.5 py-0.5 text-[11px] font-medium"
                :class="priorityKind(t.priority) === 'red' ? 'bg-red-100 text-red-700' : priorityKind(t.priority) === 'yellow' ? 'bg-yellow-100 text-yellow-800' : 'bg-surface-gray-2 text-ink-gray-6'"
              >{{ t.priority || 'Medium' }}</span>
            </td>
            <td class="px-3 py-2.5 tabular-nums text-ink-gray-7">{{ t.date || '—' }}</td>
            <td class="px-3 py-2.5 text-ink-gray-7">{{ t.owner || '—' }}</td>
            <td class="px-3 py-2.5" @click.stop>
              <Button theme="gray" variant="subtle" size="sm" icon-left="lucide-check" :label="__('Complete')" @click="complete(t)" />
            </td>
          </tr>
        </tbody>
      </table>
    </div>
  </div>
</template>
