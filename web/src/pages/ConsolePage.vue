<script setup lang="ts">
import { computed, onMounted, ref, watch } from 'vue'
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
const mode = ref<'method' | 'script' | 'sql' | 'erd'>('method')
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

/* ---- SQL console (read-only doktype.db.query) ---- */
const sqlText = ref('SELECT "name", "status" FROM "tabToDo" LIMIT 20')
interface SqlResult {
  columns: string[]
  rows: unknown[][]
  row_count: number
  truncated: boolean
}
const sqlResult = ref<SqlResult | null>(null)

function sqlCell(value: unknown): string {
  if (value === null || value === undefined) return '∅'
  if (typeof value === 'object') return JSON.stringify(value)
  return String(value)
}

/* ---- ERD (doktype.db.erd): neighborhood graph around the selected
   DocType — incoming Link sources on the left, the DocType centered,
   its Link targets right, child tables below. Clicking a node
   recenters the graph on it. ---- */
interface ErdField {
  fieldname: string
  fieldtype: string
  label: string
  options: string
}
interface ErdNode {
  name: string
  table: string
  module: string
  istable: boolean
  issingle: boolean
  is_virtual: boolean
  fields: ErdField[]
}
interface ErdEdge {
  from: string
  field: string
  to: string
  kind: string
}
const erdNodes = ref<ErdNode[]>([])
const erdEdges = ref<ErdEdge[]>([])
const erdSelected = ref('ToDo')
const erdSearch = ref('')
const erdLoaded = ref(false)

const erdNodeByName = computed(() => {
  const map = new Map<string, ErdNode>()
  for (const n of erdNodes.value) map.set(n.name, n)
  return map
})
const erdCenter = computed(() => erdNodeByName.value.get(erdSelected.value))
const erdOutgoing = computed(() =>
  erdEdges.value.filter((e) => e.from === erdSelected.value),
)
const erdIncoming = computed(() =>
  erdEdges.value.filter((e) => e.to === erdSelected.value && e.from !== erdSelected.value),
)
const erdFilteredNodes = computed(() => {
  const q = erdSearch.value.trim().toLowerCase()
  return q
    ? erdNodes.value.filter((n) => n.name.toLowerCase().includes(q))
    : erdNodes.value
})
interface PlacedNode {
  node: ErdNode
  x: number
  y: number
  center: boolean
}
const erdPlaced = computed<PlacedNode[]>(() => {
  const center = erdCenter.value
  if (!center) return []
  const placed: PlacedNode[] = [{ node: center, x: 500, y: 270, center: true }]
  const spread = (names: string[], x: number) => {
    names.forEach((name, i) => {
      const node = erdNodeByName.value.get(name)
      if (!node || name === center.name) return
      const step = 64
      placed.push({ node, x, y: 270 + (i - (names.length - 1) / 2) * step, center: false })
    })
  }
  spread(
    [...new Set(erdOutgoing.value.filter((e) => e.kind === 'link').map((e) => e.to))],
    810,
  )
  spread(
    [...new Set(erdIncoming.value.map((e) => e.from))],
    190,
  )
  const children = [...new Set(erdOutgoing.value.filter((e) => e.kind === 'table').map((e) => e.to))]
  children.forEach((name, i) => {
    const node = erdNodeByName.value.get(name)
    if (!node || name === center.name) return
    const step = 200
    placed.push({
      node,
      x: 500 + (i - (children.length - 1) / 2) * step,
      y: 470,
      center: false,
    })
  })
  return placed
})
const erdLines = computed(() => {
  const pos = new Map<string, PlacedNode>()
  for (const p of erdPlaced.value) pos.set(p.node.name, p)
  const lines: { x1: number; y1: number; x2: number; y2: number; label: string; kind: string }[] = []
  for (const e of [...erdOutgoing.value, ...erdIncoming.value]) {
    const a = pos.get(e.from)
    const b = pos.get(e.to)
    if (!a || !b || e.from === e.to) continue
    lines.push({ x1: a.x, y1: a.y, x2: b.x, y2: b.y, label: e.field, kind: e.kind })
  }
  return lines
})

async function loadErd() {
  try {
    const result = (await callMethod('doktype.db.erd', {})) as {
      doctypes: ErdNode[]
      edges: ErdEdge[]
    }
    erdNodes.value = result.doctypes ?? []
    erdEdges.value = result.edges ?? []
    erdLoaded.value = true
    if (!erdNodeByName.value.has(erdSelected.value)) {
      erdSelected.value = erdNodes.value[0]?.name ?? ''
    }
    setOutput(
      `${erdNodes.value.length} DocTypes · ${erdEdges.value.length} relationships`,
    )
  } catch (e) {
    setOutput(e instanceof ApiError ? e.message : 'ERD load failed', true)
  }
}

watch(mode, (m) => {
  if (m === 'erd' && !erdLoaded.value) void loadErd()
})

async function runIntegrity() {
  try {
    const result = await callMethod('doktype.db.integrity', {})
    setOutput(result ?? null)
  } catch (e) {
    setOutput(e instanceof ApiError ? e.message : 'Integrity check failed', true)
  }
}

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
    } else if (mode.value === 'sql') {
      const sql = sqlText.value.trim()
      if (!sql) throw new Error('Enter a SQL query')
      sqlResult.value = (await callMethod('doktype.db.query', {
        sql,
        limit: 200,
      })) as SqlResult
      setOutput(
        `${sqlResult.value.row_count} row(s)${sqlResult.value.truncated ? ' (truncated at the limit)' : ''}`,
        false,
      )
    } else if (mode.value === 'erd') {
      await loadErd()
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
        <Button
          theme="gray"
          :variant="mode === 'sql' ? 'solid' : 'subtle'"
          size="sm"
          :label="__('SQL')"
          @click="mode = 'sql'"
        />
        <Button
          theme="gray"
          :variant="mode === 'erd' ? 'solid' : 'subtle'"
          size="sm"
          :label="__('ERD')"
          @click="mode = 'erd'"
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
      <template v-else-if="mode === 'script'">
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
      <template v-else-if="mode === 'sql'">
        <label class="block text-xs font-medium text-ink-gray-7">
          SQL — a single read-only SELECT / WITH / PRAGMA / EXPLAIN statement (row-capped)
        </label>
        <textarea
          v-model="sqlText"
          :class="[INPUT_CLASS, 'h-28 font-mono text-xs']"
          spellcheck="false"
          @keydown="onKeydown"
        />
        <div>
          <Button
            theme="gray"
            variant="subtle"
            size="sm"
            :label="__('Check link integrity')"
            @click="runIntegrity"
          />
        </div>
        <div
          v-if="sqlResult"
          class="max-h-96 overflow-auto rounded-6 border border-outline-gray-2"
        >
          <table class="w-full text-left text-xs">
            <thead class="bg-surface-gray-1">
              <tr>
                <th
                  v-for="col in sqlResult.columns"
                  :key="col"
                  class="whitespace-nowrap px-2 py-1.5 font-medium text-ink-gray-7"
                >
                  {{ col }}
                </th>
              </tr>
            </thead>
            <tbody>
              <tr v-for="(row, ri) in sqlResult.rows" :key="ri" class="border-t border-outline-gray-1">
                <td
                  v-for="(cell, ci) in row"
                  :key="ci"
                  class="whitespace-nowrap px-2 py-1 font-mono text-ink-gray-8"
                >
                  {{ sqlCell(cell) }}
                </td>
              </tr>
              <tr v-if="sqlResult.rows.length === 0">
                <td class="px-2 py-3 text-ink-gray-5">{{ __('No rows') }}</td>
              </tr>
            </tbody>
          </table>
        </div>
      </template>
      <template v-else-if="mode === 'erd'">
        <div class="flex gap-3">
          <div class="w-52 shrink-0 rounded-6 border border-outline-gray-2">
            <div class="border-b border-outline-gray-1 p-2">
              <TextInput v-model="erdSearch" size="sm" :placeholder="__('Search DocTypes')" />
            </div>
            <div class="max-h-[480px] overflow-y-auto p-1">
              <button
                v-for="n in erdFilteredNodes"
                :key="n.name"
                type="button"
                class="block w-full truncate rounded-4 px-2 py-1 text-left text-xs"
                :class="n.name === erdSelected ? 'bg-surface-gray-2 font-medium text-ink-gray-9' : 'text-ink-gray-7 hover:bg-surface-gray-1'"
                @click="erdSelected = n.name"
              >
                {{ n.name }}
              </button>
              <p v-if="erdFilteredNodes.length === 0" class="px-2 py-3 text-xs text-ink-gray-5">
                No DocTypes
              </p>
            </div>
          </div>
          <div class="min-w-0 flex-1">
            <div class="overflow-x-auto rounded-6 border border-outline-gray-2 bg-surface-gray-1">
              <div class="relative h-[560px] w-[1000px]">
                <svg class="absolute inset-0 h-full w-full" viewBox="0 0 1000 560">
                  <line
                    v-for="(line, li) in erdLines"
                    :key="li"
                    :x1="line.x1"
                    :y1="line.y1"
                    :x2="line.x2"
                    :y2="line.y2"
                    stroke="#c3cad4"
                    stroke-width="1.5"
                    :stroke-dasharray="line.kind === 'table' ? '5 4' : undefined"
                  />
                  <text
                    v-for="(line, li) in erdLines"
                    :key="`t${li}`"
                    :x="(line.x1 + line.x2) / 2"
                    :y="(line.y1 + line.y2) / 2 - 4"
                    text-anchor="middle"
                    font-size="11"
                    fill="#697586"
                  >
                    {{ line.label }}
                  </text>
                </svg>
                <button
                  v-for="p in erdPlaced"
                  :key="p.node.name"
                  type="button"
                  class="absolute w-44 -translate-x-1/2 -translate-y-1/2 rounded-6 border px-2 py-1.5 text-left shadow-sm"
                  :class="p.center ? 'border-outline-gray-3 bg-surface-gray-3' : 'border-outline-gray-2 bg-surface-base hover:border-outline-gray-3'"
                  :style="{ left: `${p.x}px`, top: `${p.y}px` }"
                  @click="erdSelected = p.node.name"
                >
                  <span class="block truncate text-xs font-medium text-ink-gray-9">{{ p.node.name }}</span>
                  <span class="block truncate font-mono text-[10px] text-ink-gray-5">{{ p.node.table }}</span>
                  <span class="block truncate text-[10px] text-ink-gray-5">
                    {{ p.node.module }}
                    <template v-if="p.node.istable"> {{ __('· child') }}</template>
                    <template v-if="p.node.issingle"> {{ __('· single') }}</template>
                    <template v-if="p.node.is_virtual"> {{ __('· virtual') }}</template>
                  </span>
                </button>
                <p
                  v-if="erdPlaced.length === 0"
                  class="absolute inset-x-0 top-1/2 -translate-y-1/2 text-center text-sm text-ink-gray-5"
                >
                  Loading schema…
                </p>
              </div>
            </div>
            <div v-if="erdCenter" class="mt-3 grid grid-cols-1 gap-3 lg:grid-cols-2">
              <div class="rounded-6 border border-outline-gray-2 p-3">
                <p class="mb-2 text-xs font-medium text-ink-gray-9">{{ erdCenter.name }} fields</p>
                <ul class="space-y-1 text-xs">
                  <li v-for="f in erdCenter.fields" :key="f.fieldname" class="flex gap-2">
                    <span class="font-mono text-ink-gray-8">{{ f.fieldname }}</span>
                    <span class="text-ink-gray-5">{{ f.fieldtype }}</span>
                    <span v-if="f.options" class="text-ink-gray-5">→ {{ f.options }}</span>
                  </li>
                </ul>
              </div>
              <div class="rounded-6 border border-outline-gray-2 p-3">
                <p class="mb-2 text-xs font-medium text-ink-gray-9">{{ __('Relationships') }}</p>
                <ul class="space-y-1 text-xs">
                  <li v-for="(e, ei) in erdOutgoing" :key="`o${ei}`">
                    <button type="button" class="text-ink-gray-7 hover:text-ink-gray-9" @click="erdSelected = e.to">
                      {{ erdCenter.name }}.{{ e.field }} → {{ e.to }} ({{ e.kind }})
                    </button>
                  </li>
                  <li v-for="(e, ei) in erdIncoming" :key="`i${ei}`">
                    <button type="button" class="text-ink-gray-7 hover:text-ink-gray-9" @click="erdSelected = e.from">
                      {{ e.from }}.{{ e.field }} → {{ erdCenter.name }} ({{ e.kind }})
                    </button>
                  </li>
                  <li v-if="erdOutgoing.length + erdIncoming.length === 0" class="text-ink-gray-5">
                    No relationships
                  </li>
                </ul>
              </div>
            </div>
          </div>
        </div>
      </template>

      <label class="block text-xs font-medium text-ink-gray-7">{{ __('Output') }}</label>
      <pre
        class="min-h-32 whitespace-pre-wrap rounded-6 border border-outline-gray-2 bg-surface-gray-1 p-3 font-mono text-xs"
        :class="outputIsError ? 'text-red-700' : 'text-ink-gray-8'"
      >{{ output || '—' }}</pre>
    </div>
  </div>
</template>
