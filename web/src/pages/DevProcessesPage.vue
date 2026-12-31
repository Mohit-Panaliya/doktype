<script setup lang="ts">
import { onBeforeUnmount, onMounted, ref } from 'vue'
import { __ } from '../i18n'
import PageHeader from '../components/PageHeader.vue'
import { Button, TextInput } from '../ui'
import StatusPill from '../components/StatusPill.vue'
import {
  ApiError,
  listProcesses,
  processLogs,
  removeProcess,
  startProcess,
  stopProcess,
  type ProcessInfo,
} from '../api'
import { toast } from '../toast'
import { formatDateTime } from '../utils'

const rows = ref<ProcessInfo[]>([])
const loading = ref(true)
const unavailable = ref<string | null>(null)
const busy = ref<Record<string, boolean>>({})
const selected = ref<string | null>(null)
const logLines = ref<string[]>([])
const loadingLogs = ref(false)

const form = ref({ name: '', command: '', cwd: '' })
const starting = ref(false)

let timer: number | undefined

async function load(quiet = false) {
  if (!quiet) loading.value = true
  try {
    rows.value = await listProcesses()
    unavailable.value = null
  } catch (e) {
    if (e instanceof ApiError && (e.status === 404 || e.status === 403)) {
      unavailable.value = e.message
      rows.value = []
    } else if (!quiet) {
      toast.error(e instanceof ApiError ? e.message : 'Failed to load processes')
    }
  } finally {
    loading.value = false
  }
  if (selected.value) await loadLogs(selected.value, true)
}

async function start() {
  if (!form.value.command.trim()) {
    toast.error('Command is required')
    return
  }
  starting.value = true
  try {
    const proc = await startProcess({
      command: form.value.command.trim(),
      cwd: form.value.cwd.trim() || undefined,
      name: form.value.name.trim() || undefined,
    })
    toast.success(`Started ${proc?.id ?? 'process'}`)
    form.value = { name: '', command: '', cwd: '' }
    await load(true)
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Failed to start process')
  } finally {
    starting.value = false
  }
}

async function stop(id: string) {
  busy.value[id] = true
  try {
    await stopProcess(id)
    toast.info(`Stopped ${id}`)
    await load(true)
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Failed to stop process')
  } finally {
    busy.value[id] = false
  }
}

async function remove(id: string) {
  busy.value[id] = true
  try {
    await removeProcess(id)
    if (selected.value === id) {
      selected.value = null
      logLines.value = []
    }
    await load(true)
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Failed to remove process')
  } finally {
    busy.value[id] = false
  }
}

async function loadLogs(id: string, quiet = false) {
  if (!quiet) loadingLogs.value = true
  try {
    logLines.value = await processLogs(id, 200)
  } catch {
    if (!quiet) logLines.value = []
  } finally {
    loadingLogs.value = false
  }
}

async function toggleLogs(id: string) {
  if (selected.value === id) {
    selected.value = null
    return
  }
  selected.value = id
  await loadLogs(id)
}

function kind(status: string): 'submitted' | 'warn' | 'neutral' {
  if (status === 'running') return 'submitted'
  if (status === 'exited') return 'warn'
  return 'neutral'
}

onMounted(async () => {
  await load()
  timer = window.setInterval(() => load(true), 3000)
})

onBeforeUnmount(() => window.clearInterval(timer))
</script>

<template>
  <div>
    <PageHeader
      :title="__('Dev processes')"
      :subtitle="__('Start and stop long-running services from the Desk. Requires Administrator.')"
    >
      <template #actions>
        <Button theme="gray" variant="subtle" size="sm" icon-left="lucide-refresh-cw" :label="__('Refresh')" @click="load()" />
      </template>
    </PageHeader>

    <div class="mx-auto w-full max-w-[1400px] space-y-4 px-6 py-5">
      <div v-if="unavailable" class="rounded-8 border border-outline-gray-1 bg-surface-base px-6 py-10 text-center">
        <div class="mx-auto mb-3 flex h-10 w-10 items-center justify-center rounded-full bg-surface-red-1 text-ink-red-7">
          <span class="lucide-triangle-alert size-5" />
        </div>
        <p class="text-[13px] font-medium text-ink-gray-9">{{ __('Process control is not available') }}</p>
        <p class="mt-1 text-[12px] text-ink-gray-5">{{ unavailable }}</p>
        <p class="mt-2 text-[11.5px] text-ink-gray-4">{{ __('This needs the full build and an Administrator / System Manager session.') }}</p>
      </div>

      <template v-else>
        <!-- Start form -->
        <form
          class="flex flex-col gap-3 rounded-8 border border-outline-gray-1 bg-surface-base p-4  md:flex-row md:items-end"
          @submit.prevent="start"
        >
          <div class="md:w-40">
            <TextInput v-model="form.name" size="sm" variant="outline" :label="__('Name')" placeholder="proc name" />
          </div>
          <div class="flex-1">
            <TextInput v-model="form.command" size="sm" variant="outline" :label="__('Command')" placeholder="npm run dev" class="font-mono" />
          </div>
          <div class="flex-1">
            <TextInput v-model="form.cwd" size="sm" variant="outline" :label="__('Working dir')" placeholder="(server workdir)" class="font-mono" />
          </div>
          <Button type="submit" theme="gray" variant="solid" size="sm" icon-left="lucide-plus" :label="__('Start')" :disabled="starting" />
        </form>

        <!-- List -->
        <div class="overflow-hidden rounded-8 border border-outline-gray-1 bg-surface-base ">
          <div v-if="loading" class="px-4 py-10 text-center text-[12.5px] text-ink-gray-5">{{ __('Loading processes…') }}</div>
          <div v-else-if="rows.length === 0" class="flex flex-col items-center gap-2 px-6 py-12 text-center">
            <div class="flex h-10 w-10 items-center justify-center rounded-8 bg-surface-gray-2 text-ink-gray-7">
              <span class="lucide-server size-5" />
            </div>
            <p class="text-[13px] font-medium text-ink-gray-9">{{ __('No processes') }}</p>
            <p class="max-w-sm text-[12px] text-ink-gray-5">{{ __('Start a dev server, worker or build watcher above. Logs stream here.') }}</p>
          </div>
          <table v-else class="w-full border-collapse text-[12.5px]">
            <thead>
              <tr class="border-b border-outline-gray-1 bg-surface-gray-1 text-left text-[11px] font-semibold uppercase tracking-[0.3px] text-ink-gray-5">
                <th class="px-4 py-2 font-semibold">{{ __('Name') }}</th>
                <th class="px-4 py-2 font-semibold">{{ __('Command') }}</th>
                <th class="px-4 py-2 font-semibold">{{ __('Status') }}</th>
                <th class="px-4 py-2 font-semibold">{{ __('PID') }}</th>
                <th class="px-4 py-2 font-semibold">{{ __('Started') }}</th>
                <th class="px-4 py-2 text-right font-semibold">{{ __('Actions') }}</th>
              </tr>
            </thead>
            <tbody>
              <template v-for="p in rows" :key="p.id">
                <tr class="border-b border-outline-gray-1 last:border-0 hover:bg-surface-gray-1">
                  <td class="px-4 py-2.5 font-medium text-ink-gray-9">{{ p.id }}</td>
                  <td class="px-4 py-2.5 font-mono text-[11.5px] text-ink-gray-7">{{ p.command }}</td>
                  <td class="px-4 py-2.5">
                    <StatusPill :kind="kind(p.status)" :label="p.status" />
                  </td>
                  <td class="px-4 py-2.5 tabular-nums text-ink-gray-7">{{ p.pid ?? '—' }}</td>
                  <td class="px-4 py-2.5 text-ink-gray-5">{{ formatDateTime(p.started_at) || '—' }}</td>
                  <td class="px-4 py-2.5">
                    <div class="flex justify-end gap-1">
                      <Button theme="gray" variant="subtle" size="sm" icon-left="lucide-list" :label="__('Logs')" :disabled="busy[p.id]" @click="toggleLogs(p.id)" />
                      <Button
                        v-if="p.status === 'running'"
                        theme="gray"
                        variant="subtle"
                        size="sm"
                        icon-left="lucide-square"
                        :label="__('Stop')"
                        :disabled="busy[p.id]"
                        @click="stop(p.id)"
                      />
                      <Button
                        v-else
                        theme="red"
                        variant="subtle"
                        size="sm"
                        icon-left="lucide-trash-2"
                        :label="__('Remove')"
                        :disabled="busy[p.id]"
                        @click="remove(p.id)"
                      />
                    </div>
                  </td>
                </tr>
                <tr v-if="selected === p.id" class="border-b border-outline-gray-1 bg-gray-950">
                  <td colspan="6" class="p-0">
                    <div class="max-h-72 overflow-auto px-4 py-3">
                      <div class="mb-2 flex items-center justify-between">
                        <span class="font-mono text-[11px] text-white/50">{{ p.id }} · last 200 lines</span>
                        <button class="text-[11px] text-white/60 hover:text-white" @click="toggleLogs(p.id)">{{ __('close') }}</button>
                      </div>
                      <p v-if="loadingLogs" class="text-[11.5px] text-white/50">{{ __('Loading…') }}</p>
                      <pre v-else-if="logLines.length === 0" class="font-mono text-[11.5px] leading-5 text-white/50">{{ __('(no output yet)') }}</pre>
                      <pre v-else class="whitespace-pre-wrap break-all font-mono text-[11.5px] leading-5 text-white/85">{{ logLines.join('\n') }}</pre>
                    </div>
                  </td>
                </tr>
              </template>
            </tbody>
          </table>
        </div>
      </template>
    </div>
  </div>
</template>
