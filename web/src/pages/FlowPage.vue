<script setup lang="ts">
import { computed, nextTick, onMounted, ref, watch } from 'vue'
import { __ } from '../i18n'
import PageHeader from '../components/PageHeader.vue'
import { INPUT_CLASS } from '../components/styles'
import { Badge, Button, Checkbox } from '../ui'
import { ApiError, callMethod, getDoc, listDocs, updateDoc, type Doc } from '../api'
import { toast } from '../toast'

/**
 * Flow agent chat: pick an agent, open a session, chat with the model
 * loop (tools execute through the MCP dispatch). Sessions in Confirm
 * approval mode park tool calls — the banner below is where a human
 * approves or rejects them before anything executes.
 */
interface FlowMessage {
  role?: string
  content?: string
  tool_call_id?: string
  tool_calls?: unknown
  [key: string]: unknown
}

const agents = ref<Doc[]>([])
const sessions = ref<Doc[]>([])
const selectedAgent = ref('')
const selectedSession = ref('')
const requireApproval = ref(false)
const messages = ref<FlowMessage[]>([])
const draft = ref('')
const sending = ref(false)
const approving = ref(false)
const loading = ref(false)
const pendingTool = ref<{ name: string; arguments: unknown } | null>(null)
const transcriptBox = ref<HTMLElement | null>(null)

const agentOptions = computed(() =>
  agents.value.map((a) => ({
    name: String(a.name ?? ''),
    label: String(a.title ?? a.name ?? ''),
    enabled: Number(a.enabled ?? 1) !== 0,
  })),
)

async function scrollToBottom() {
  await nextTick()
  const el = transcriptBox.value
  if (el) el.scrollTop = el.scrollHeight
}

async function loadAgents() {
  try {
    agents.value = await listDocs('Flow Agent', {
      limit_page_length: 100,
      fields: ['name', 'title', 'enabled', 'public'],
      order_by: 'title asc',
    })
    if (agents.value.length && !selectedAgent.value) {
      selectedAgent.value = String(agents.value[0].name ?? '')
      await loadSessions()
    }
  } catch {
    /* empty state renders */
  }
}

async function loadSessions() {
  if (!selectedAgent.value) {
    sessions.value = []
    return
  }
  sessions.value = await listDocs('Flow Session', {
    limit_page_length: 50,
    fields: ['name', 'title', 'agent', 'approval_mode', 'creation'],
    filters: [['agent', '=', selectedAgent.value]],
    order_by: 'creation desc',
  }).catch(() => [])
  if (sessions.value.length && !sessions.value.some((s) => s.name === selectedSession.value)) {
    await selectSession(String(sessions.value[0].name ?? ''))
  }
}

async function selectSession(name: string) {
  if (!name) return
  selectedSession.value = name
  pendingTool.value = null
  loading.value = true
  try {
    const session = await getDoc('Flow Session', name)
    messages.value = Array.isArray(session.messages)
      ? (session.messages as FlowMessage[])
      : []
    requireApproval.value = String(session.approval_mode ?? '') === 'Confirm'
    await scrollToBottom()
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Could not load session')
  } finally {
    loading.value = false
  }
}

async function newChat() {
  if (!selectedAgent.value) return
  try {
    const created = (await callMethod('doktype.flow.new_session', {
      agent: selectedAgent.value,
      title: requireApproval.value ? 'Approval chat' : 'Chat',
    })) as Doc
    const name = String(created?.name ?? '')
    if (!name) throw new Error('session not created')
    if (requireApproval.value) {
      await updateDoc('Flow Session', name, { approval_mode: 'Confirm' })
    }
    await loadSessions()
    await selectSession(name)
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Could not start a chat')
  }
}

function applySessionPayload(payload: unknown) {
  const session = (payload as Record<string, unknown>)?.session as Record<string, unknown> | undefined
  if (session && Array.isArray(session.messages)) {
    messages.value = session.messages as FlowMessage[]
  }
}

async function send() {
  const text = draft.value.trim()
  if (!text || !selectedSession.value || sending.value) return
  sending.value = true
  draft.value = ''
  // Optimistic user row; the server transcript replaces it on return.
  messages.value = [...messages.value, { role: 'user', content: text }]
  await scrollToBottom()
  try {
    const result = (await callMethod('doktype.flow.chat', {
      session: selectedSession.value,
      message: text,
    })) as Record<string, unknown>
    applySessionPayload(result)
    if (result?.waiting_approval) {
      pendingTool.value = (result.pending_tool as { name: string; arguments: unknown }) ?? null
      toast.info('Tool call waiting for approval')
    } else {
      pendingTool.value = null
    }
    await scrollToBottom()
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Chat failed')
  } finally {
    sending.value = false
  }
}

async function approve(approved: boolean) {
  if (!selectedSession.value || approving.value) return
  approving.value = true
  try {
    const result = (await callMethod('doktype.flow.approve', {
      session: selectedSession.value,
      approved,
    })) as Record<string, unknown>
    applySessionPayload(result)
    pendingTool.value = result?.waiting_approval
      ? ((result.pending_tool as { name: string; arguments: unknown }) ?? null)
      : null
    if (!result?.waiting_approval) {
      toast.success(approved ? 'Approved and executed' : 'Rejected — nothing was executed')
    }
    await scrollToBottom()
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Approval failed')
  } finally {
    approving.value = false
  }
}

function onComposerKeydown(ev: KeyboardEvent) {
  if ((ev.ctrlKey || ev.metaKey) && ev.key === 'Enter') {
    ev.preventDefault()
    void send()
  }
}

watch(selectedAgent, () => {
  selectedSession.value = ''
  messages.value = []
  pendingTool.value = null
  void loadSessions()
})

onMounted(loadAgents)
</script>

<template>
  <div class="flex min-h-0 flex-1 flex-col">
    <PageHeader
      :title="__('Flow')"
      :subtitle="__('Chat with Flow agents — tools run through the governed MCP dispatch')"
    />
    <div class="flex min-h-0 flex-1 flex-col lg:flex-row">
      <!-- Agents + sessions rail -->
      <aside class="w-full shrink-0 border-b border-outline-gray-1 bg-surface-base lg:w-64 lg:border-b-0 lg:border-r">
        <div class="border-b border-outline-gray-1 px-4 py-3">
          <p class="text-xs font-medium uppercase tracking-wide text-ink-gray-5">{{ __('Agents') }}</p>
          <ul class="mt-2 flex flex-wrap gap-1 lg:block lg:space-y-1">
            <li v-for="agent in agentOptions" :key="agent.name">
              <button
                type="button"
                class="block truncate rounded-4 px-2 py-1.5 text-left text-sm"
                :class="agent.name === selectedAgent ? 'bg-surface-gray-2 font-medium text-ink-gray-9' : 'text-ink-gray-7 hover:bg-surface-gray-1'"
                @click="selectedAgent = agent.name"
              >
                {{ agent.label }}
                <span v-if="!agent.enabled" class="text-xs text-ink-gray-4">({{ __('disabled') }})</span>
              </button>
            </li>
            <li v-if="agentOptions.length === 0" class="px-2 py-1 text-xs text-ink-gray-5">
              {{ __('No Flow Agents yet — create one from the Flow Agent list.') }}
            </li>
          </ul>
          <label class="mt-3 flex items-center gap-2 text-sm text-ink-gray-7">
            <Checkbox v-model="requireApproval" /> {{ __('Require approval for tool calls') }}
          </label>
          <Button
            theme="gray"
            variant="solid"
            size="sm"
            icon-left="lucide-plus"
            :label="__('New chat')"
            class="mt-2"
            @click="newChat"
          />
        </div>
        <div class="px-4 py-3 lg:max-h-[calc(100vh-16rem)] lg:overflow-y-auto">
          <p class="text-xs font-medium uppercase tracking-wide text-ink-gray-5">{{ __('Sessions') }}</p>
          <ul class="mt-2 flex flex-wrap gap-1 lg:block lg:space-y-1">
            <li v-for="session in sessions" :key="String(session.name)">
              <button
                type="button"
                class="block max-w-full truncate rounded-4 px-2 py-1.5 text-left text-sm"
                :class="String(session.name) === selectedSession ? 'bg-surface-gray-2 font-medium text-ink-gray-9' : 'text-ink-gray-7 hover:bg-surface-gray-1'"
                @click="selectSession(String(session.name))"
              >
                {{ session.title || session.name }}
                <span v-if="session.approval_mode === 'Confirm'" class="text-[11px] text-ink-gray-4">· {{ __('approval') }}</span>
              </button>
            </li>
            <li v-if="sessions.length === 0" class="px-2 py-1 text-xs text-ink-gray-5">{{ __('No sessions yet.') }}</li>
          </ul>
        </div>
      </aside>

      <!-- Chat column -->
      <div class="flex min-w-0 flex-1 flex-col">
        <div v-if="!selectedSession" class="flex flex-1 items-center justify-center p-8 text-center text-sm text-ink-gray-5">
          {{ __('Start a new chat to talk to the selected agent.') }}
        </div>
        <template v-else>
          <div ref="transcriptBox" class="min-h-0 flex-1 space-y-3 overflow-y-auto p-4 lg:p-5">
            <p v-if="loading" class="py-10 text-center text-sm text-ink-gray-5">{{ __('Loading session…') }}</p>
            <template v-else>
              <div
                v-for="(msg, index) in messages"
                :key="index"
                class="flex"
                :class="msg.role === 'user' ? 'justify-end' : 'justify-start'"
              >
                <div
                  v-if="msg.role === 'tool'"
                  class="max-w-[85%] rounded-8 border border-outline-gray-2 bg-surface-gray-1 px-3 py-2"
                >
                  <p class="mb-1 flex items-center gap-2 text-[11px] font-medium uppercase tracking-wide text-ink-gray-5">
                    <span class="lucide-wrench size-3.5" /> {{ __('Tool result') }}
                  </p>
                  <pre class="max-h-40 overflow-auto whitespace-pre-wrap font-mono text-xs text-ink-gray-8">{{ msg.content }}</pre>
                </div>
                <div
                  v-else
                  class="max-w-[85%] whitespace-pre-wrap rounded-8 px-3.5 py-2.5 text-sm"
                  :class="msg.role === 'user' ? 'bg-ink-gray-9 text-white' : 'border border-outline-gray-2 bg-surface-base text-ink-gray-8'"
                >
                  <p v-if="msg.role && msg.role !== 'user'" class="mb-1 text-[11px] font-medium uppercase tracking-wide text-ink-gray-4">
                    {{ msg.role }}
                  </p>
                  {{ msg.content }}
                  <span v-if="msg.tool_calls" class="mt-1 block text-[11px] text-ink-gray-4">
                    {{ __('tool call') }}: {{ (msg.tool_calls as Array<Record<string, unknown>>).map((c) => (c.function as Record<string, unknown>)?.name ?? '?').join(', ') }}
                  </span>
                </div>
              </div>
              <p v-if="messages.length === 0" class="py-10 text-center text-sm text-ink-gray-5">
                {{ __('No messages yet — say hello below.') }}
              </p>
            </template>
          </div>

          <!-- Approval banner -->
          <div v-if="pendingTool" class="mx-4 mb-3 rounded-8 border border-outline-yellow-2 bg-yellow-50 p-3 lg:mx-5">
            <p class="flex items-center gap-2 text-sm font-medium text-yellow-900">
              <span class="lucide-shield-alert size-4" /> {{ __('Approval required before this tool call runs') }}
            </p>
            <p class="mt-1 font-mono text-xs text-yellow-800">
              {{ pendingTool.name }}
              <span class="text-yellow-700">{{ JSON.stringify(pendingTool.arguments) }}</span>
            </p>
            <div class="mt-2 flex gap-2">
              <Button theme="green" variant="solid" size="sm" icon-left="lucide-check" :label="__('Approve & run')" :loading="approving" :disabled="approving" @click="approve(true)" />
              <Button theme="red" variant="subtle" size="sm" icon-left="lucide-x" :label="__('Reject')" :loading="approving" :disabled="approving" @click="approve(false)" />
            </div>
          </div>

          <div class="border-t border-outline-gray-1 p-4 lg:px-5">
            <div class="flex items-end gap-2">
              <textarea
                v-model="draft"
                :class="[INPUT_CLASS, 'h-20 flex-1 text-sm']"
                :placeholder="__('Message the agent… (Ctrl+Enter to send)')"
                spellcheck="false"
                @keydown="onComposerKeydown"
              />
              <Button
                theme="gray"
                variant="solid"
                size="sm"
                icon-left="lucide-send"
                :label="__('Send')"
                :loading="sending"
                :disabled="sending || !draft.trim()"
                @click="send"
              />
            </div>
            <p class="mt-1.5 flex items-center gap-2 text-[11px] text-ink-gray-4">
              <Badge v-if="requireApproval" theme="amber" :label="__('Confirm mode — tool calls need approval')" />
              <span>{{ __('Tools execute through the governed MCP dispatch with your permissions.') }}</span>
            </p>
          </div>
        </template>
      </div>
    </div>
  </div>
</template>
