<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import { __ } from '../i18n'
import { Button, TextInput } from '../ui'
import { INPUT_CLASS } from '../components/styles'
import { auth, setUser } from '../auth'
import { ApiError, callMethod, fetchMe } from '../api'
import { toast } from '../toast'

/**
 * System Console (Frappe executes Python here; doktype runs the same
 * sandboxed JS Server Scripts plus a whitelisted-method runner). The
 * page is shown only to System Managers / administrators, and the eval
 * endpoint re-checks server-side — the method runner relies on each
 * method's own permission gates.
 */
const mode = ref<'method' | 'script'>('method')
const methodName = ref('frappe.client.get_count')
const methodArgs = ref('{\n  "doctype": "ToDo"\n}')
const scriptCode = ref('function run() {\n  return { answer: 42 };\n}')
const running = ref(false)
const output = ref('')
const outputIsError = ref(false)

const canConsole = computed(
  () =>
    !!auth.user &&
    (auth.user.roles?.includes('System Manager') || auth.user.email === 'Administrator'),
)

function setOutput(value: unknown, isError = false) {
  output.value = typeof value === 'string' ? value : JSON.stringify(value, null, 2)
  outputIsError.value = isError
}

async function run() {
  if (running.value) return
  running.value = true
  try {
    if (mode.value === 'method') {
      const name = methodName.value.trim()
      if (!name) throw new Error('Enter a method name')
      let args: Record<string, unknown> = {}
      const raw = methodArgs.value.trim()
      if (raw) {
        const parsed = JSON.parse(raw) as unknown
        if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
          throw new Error('Args must be a JSON object')
        }
        args = parsed as Record<string, unknown>
      }
      const result = await callMethod(name, args)
      setOutput(result ?? null)
    } else {
      const result = await callMethod('doktype.console.eval', { code: scriptCode.value })
      setOutput(result ?? null)
    }
  } catch (e) {
    setOutput(e instanceof ApiError ? e.message : e instanceof Error ? e.message : 'Run failed', true)
  } finally {
    running.value = false
  }
}

onMounted(async () => {
  if (auth.user) return
  try {
    const me = await fetchMe()
    setUser({
      pid: me.pid,
      name: me.name,
      email: me.email,
      roles: me.roles ?? [],
      edition: me.edition,
      features: me.features,
    })
  } catch {
    // stays null -> the restricted notice renders
  }
})

function onKeydown(ev: KeyboardEvent) {
  if ((ev.ctrlKey || ev.metaKey) && ev.key === 'Enter') {
    ev.preventDefault()
    void run()
  }
}
</script>

<template>
  <div class="flex h-[calc(100vh-3rem)] flex-col">
    <header class="flex h-12 shrink-0 items-center gap-2 border-b border-outline-gray-1 bg-surface-base px-4">
      <span class="lucide-terminal size-4 text-ink-gray-5" />
      <h1 class="text-base font-medium text-ink-gray-9">{{ __('System Console') }}</h1>
      <div class="ml-auto flex items-center gap-2">
        <Button
          theme="gray"
          :variant="mode === 'method' ? 'solid' : 'subtle'"
          size="sm"
          :label="__('Method')"
          @click="mode = 'method'"
        />
        <Button
          theme="gray"
          :variant="mode === 'script' ? 'solid' : 'subtle'"
          size="sm"
          :label="__('Script')"
          @click="mode = 'script'"
        />
        <Button theme="gray" variant="solid" size="sm" icon-left="lucide-play" :label="__('Run')" :loading="running" @click="run" />
      </div>
    </header>

    <p v-if="!auth.user" class="px-4 py-10 text-center text-sm text-ink-gray-5">
      Loading session…
    </p>
    <p v-else-if="!canConsole" class="px-4 py-10 text-center text-sm text-ink-gray-5">
      System Console is restricted to System Managers.
    </p>

    <div v-else class="min-h-0 flex-1 space-y-3 overflow-y-auto p-4">
      <div class="rounded-6 border border-outline-yellow-2 bg-yellow-50 px-3 py-2 text-xs text-yellow-800">
        <span class="lucide-triangle-alert mr-1 inline size-3.5 align-[-2px]" />
        WARNING: code executed here runs with server privileges (scripts run in the
        sandboxed JS runtime with the `frappe.db` bridge; methods keep their own
        permission checks). Press Ctrl/Cmd+Enter to run.
      </div>

      <template v-if="mode === 'method'">
        <label class="block text-xs font-medium text-ink-gray-7">{{ __('Method') }}</label>
        <TextInput v-model="methodName" size="sm" placeholder="frappe.client.get_count" />
        <label class="block text-xs font-medium text-ink-gray-7">{{ __('Args (JSON object)') }}</label>
        <textarea
          v-model="methodArgs"
          :class="[INPUT_CLASS, 'h-28 font-mono text-xs']"
          spellcheck="false"
          @keydown="onKeydown"
        />
      </template>
      <template v-else>
        <label class="block text-xs font-medium text-ink-gray-7">
          Script — define `function run() { … }` (the `frappe.db` bridge is available)
        </label>
        <textarea
          v-model="scriptCode"
          :class="[INPUT_CLASS, 'h-44 font-mono text-xs']"
          spellcheck="false"
          @keydown="onKeydown"
        />
      </template>

      <label class="block text-xs font-medium text-ink-gray-7">{{ __('Output') }}</label>
      <pre
        class="min-h-32 whitespace-pre-wrap rounded-6 border border-outline-gray-2 bg-surface-gray-1 p-3 font-mono text-xs"
        :class="outputIsError ? 'text-red-700' : 'text-ink-gray-8'"
      >{{ output || '—' }}</pre>
    </div>
  </div>
</template>
