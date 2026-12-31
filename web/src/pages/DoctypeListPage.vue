<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import { __ } from '../i18n'
import { useRouter } from 'vue-router'
import { Badge, Button, TextInput } from '../ui'
import { paths } from '../router'
import PageHeader from '../components/PageHeader.vue'
import { ApiError, listDocTypes, type DocType } from '../api'
import { store } from '../store'
import { formatDateTime } from '../utils'
import { toast } from '../toast'

const router = useRouter()
const loading = ref(true)
const error = ref<string | null>(null)
const query = ref('')
const rows = ref<DocType[]>([])

function isTrue(v: unknown) {
  return v === 1 || v === true || v === '1'
}

function countDataFields(dt: DocType): number {
  return (dt.fields ?? []).filter(
    (f) =>
      !['Section Break', 'Column Break', 'Tab Break', 'HTML', 'Heading', 'Button', 'Fold'].includes(f.fieldtype),
  ).length
}

const filtered = computed(() => {
  const q = query.value.trim().toLowerCase()
  const base = q
    ? rows.value.filter(
        (d) =>
          d.name.toLowerCase().includes(q) ||
          (d.module ?? '').toLowerCase().includes(q) ||
          (d.description ?? '').toLowerCase().includes(q),
      )
    : rows.value
  return [...base].sort((a, b) => a.name.localeCompare(b.name))
})

const tableCount = computed(() => filtered.value.filter((d) => isTrue(d.istable)).length)
const modifiedOf = (dt: DocType): string => {
  const v = (dt as Record<string, unknown>).modified
  return typeof v === 'string' ? v : ''
}

async function load() {
  loading.value = true
  error.value = null
  try {
    const list = await listDocTypes()
    rows.value = list
    store.doctypeList = list
    for (const d of list) store.doctypes.set(d.name, d)
  } catch (e) {
    const msg = e instanceof ApiError ? e.message : 'Failed to load DocTypes'
    error.value = msg
    toast.error(msg)
  } finally {
    loading.value = false
  }
}

function open(dt: DocType) {
  router.push(paths.builder(dt.name))
}

onMounted(load)
</script>

<template>
  <div>
    <PageHeader :title="__('DocTypes')" :subtitle="`${rows.length} DocType${rows.length === 1 ? '' : 's'} · ${tableCount} child table${tableCount === 1 ? '' : 's'}`">
      <template #actions>
        <div class="w-56">
          <TextInput
            v-model="query"
            size="sm"
            variant="subtle"
            :placeholder="__('Search DocTypes…')"
          >
            <template #prefix>
              <span class="lucide-search size-4 text-ink-gray-5" />
            </template>
          </TextInput>
        </div>
        <Button
          theme="gray"
          variant="solid"
          size="sm"
          icon-left="lucide-plus"
          :label="__('New DocType')"
          @click="router.push(paths.builder())"
        />
      </template>
    </PageHeader>

    <div class="mx-auto w-full max-w-[1400px] px-6 py-5">
      <div class="overflow-hidden rounded-8 border border-outline-gray-1 bg-surface-base">
        <!-- Loading -->
        <div v-if="loading" class="space-y-0">
          <div v-for="i in 6" :key="i" class="flex items-center gap-4 border-b border-outline-gray-1 px-4 py-3 last:border-0">
            <div class="h-3 w-1/4 animate-pulse rounded-4 bg-surface-gray-3" />
            <div class="h-3 w-16 animate-pulse rounded-4 bg-surface-gray-3" />
            <div class="ml-auto h-3 w-24 animate-pulse rounded-4 bg-surface-gray-3" />
          </div>
        </div>

        <!-- Error -->
        <div v-else-if="error" class="flex flex-col items-center gap-3 px-6 py-14 text-center">
          <div class="flex h-10 w-10 items-center justify-center rounded-full bg-surface-red-1 text-ink-red-7">
            <span class="lucide-triangle-alert size-5" />
          </div>
          <p class="text-sm font-medium text-ink-gray-8">{{ __('Could not load DocTypes') }}</p>
          <p class="max-w-md text-sm text-ink-gray-5">{{ error }}</p>
          <Button theme="gray" variant="outline" size="sm" icon-left="lucide-refresh-cw" :label="__('Retry')" @click="load" />
        </div>

        <!-- Empty (no doctypes at all) -->
        <div v-else-if="rows.length === 0" class="flex flex-col items-center gap-3 px-6 py-16 text-center">
          <div class="flex h-12 w-12 items-center justify-center rounded-8 bg-surface-gray-2 text-ink-gray-6">
            <span class="lucide-layers size-6" />
          </div>
          <p class="text-base font-medium text-ink-gray-8">{{ __('No DocTypes yet') }}</p>
          <p class="max-w-sm text-sm text-ink-gray-5">
            DocTypes define the shape of your documents. Create your first one to get started.
          </p>
          <Button
            theme="gray"
            variant="solid"
            size="sm"
            icon-left="lucide-plus"
            :label="__('New DocType')"
            class="mt-1"
            @click="router.push(paths.builder())"
          />
        </div>

        <!-- Empty (filtered) -->
        <div v-else-if="filtered.length === 0" class="px-6 py-14 text-center text-sm text-ink-gray-5">
          No DocTypes match “{{ query }}”.
        </div>

        <!-- Table -->
        <table v-else class="w-full border-collapse text-sm">
          <thead>
            <tr class="border-b border-outline-gray-1 bg-surface-gray-1 text-left text-xs text-ink-gray-5">
              <th class="px-4 py-2 font-medium">{{ __('Name') }}</th>
              <th class="px-4 py-2 font-medium">{{ __('Module') }}</th>
              <th class="px-4 py-2 font-medium">{{ __('Table') }}</th>
              <th class="px-4 py-2 text-right font-medium">{{ __('Fields') }}</th>
              <th class="px-4 py-2 font-medium">{{ __('Modified') }}</th>
            </tr>
          </thead>
          <tbody>
            <tr
              v-for="dt in filtered"
              :key="dt.name"
              class="cursor-pointer border-b border-outline-gray-1 last:border-0 hover:bg-surface-gray-1"
              @click="open(dt)"
            >
              <td class="px-4 py-2.5">
                <div class="flex items-center gap-2">
                  <span class="lucide-file-text size-4 text-ink-gray-5" />
                  <span class="font-medium text-ink-gray-9">{{ dt.name }}</span>
                  <Badge v-if="isTrue(dt.is_submittable)" theme="violet" variant="subtle" size="sm" :label="__('Submittable')" />
                  <Badge v-if="isTrue(dt.issingle)" theme="amber" variant="subtle" size="sm" :label="__('Single')" />
                </div>
              </td>
              <td class="px-4 py-2.5 text-ink-gray-7">{{ dt.module || '—' }}</td>
              <td class="px-4 py-2.5">
                <Badge v-if="isTrue(dt.istable)" theme="blue" variant="subtle" size="sm" :label="__('Child')" />
                <span v-else class="text-ink-gray-5">—</span>
              </td>
              <td class="px-4 py-2.5 text-right tabular-nums text-ink-gray-7">{{ countDataFields(dt) }}</td>
              <td class="px-4 py-2.5 text-ink-gray-5">{{ formatDateTime(modifiedOf(dt)) || '—' }}</td>
            </tr>
          </tbody>
        </table>
      </div>

      <p class="mt-3 text-xs text-ink-gray-5">
        Tip: open a DocType to manage its fields, permissions and settings, then browse its records from the “Open Records” action.
      </p>
    </div>
  </div>
</template>
