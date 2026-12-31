<script setup lang="ts">
import { onMounted, reactive, ref } from 'vue'
import { __ } from '../i18n'
import PageHeader from '../components/PageHeader.vue'
import { Button, TextInput } from '../ui'
import StatusPill from '../components/StatusPill.vue'
import {
  ApiError,
  callMethod,
  changePassword,
  fetchApiKeys,
  fetchFeatureFlags,
  listSessions,
  revokeSession,
  updateFeatureFlag,
  type FeatureFlag,
  type SessionInfo,
} from '../api'
import { auth } from '../auth'
import { toast } from '../toast'

const form = reactive({ oldPassword: '', newPassword: '', confirm: '' })
const saving = ref(false)

const sessions = ref<SessionInfo[]>([])
const currentSid = ref<string | null>(null)
const keys = ref<{ api_key: string; api_secret: string } | null>(null)
const keysLoading = ref(false)
const flags = ref<FeatureFlag[]>([])
const flagBusy = ref<string | null>(null)

interface WebsiteTemplate {
  name: string
  label: string
  description: string
}
const websiteTemplates = ref<WebsiteTemplate[]>([])
const templateBusy = ref(false)
const templateForm = reactive({ template: 'landing', route: 'home', title: '' })

async function loadWebsiteTemplates() {
  try {
    const result = await callMethod('doktype.website.templates', {})
    websiteTemplates.value = (result as WebsiteTemplate[]) ?? []
    if (websiteTemplates.value.length && !websiteTemplates.value.some((t) => t.name === templateForm.template)) {
      templateForm.template = websiteTemplates.value[0].name
    }
  } catch {
    /* admin-only; section stays hidden for other roles */
  }
}

async function applyWebsiteTemplate() {
  if (!templateForm.route.trim()) {
    toast.error('Route is required')
    return
  }
  templateBusy.value = true
  try {
    const created = (await callMethod('doktype.website.apply_template', {
      template: templateForm.template,
      route: templateForm.route.trim(),
      title: templateForm.title.trim() || undefined,
    })) as { url?: string }
    toast.success(created?.url ? `Live at ${created.url}` : 'Website template published')
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Could not apply template')
  } finally {
    templateBusy.value = false
  }
}

async function loadFlags() {
  try {
    flags.value = (await fetchFeatureFlags()).data
  } catch {
    /* admin-only; section stays hidden for other roles */
  }
}

async function toggleFlag(flag: FeatureFlag) {
  flagBusy.value = flag.name
  try {
    const updated = await updateFeatureFlag(flag.name, !flag.enabled)
    flags.value = flags.value.map((f) => (f.name === updated.name ? updated : f))
    toast.success(`${updated.label} ${updated.enabled ? 'enabled' : 'disabled'}`)
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Could not update feature flag')
  } finally {
    flagBusy.value = null
  }
}

async function savePassword() {
  if (form.newPassword.length < 8) {
    toast.error('New password must be at least 8 characters')
    return
  }
  if (form.newPassword !== form.confirm) {
    toast.error('New passwords do not match')
    return
  }
  saving.value = true
  try {
    await changePassword(form.oldPassword, form.newPassword)
    toast.success('Password updated')
    form.oldPassword = ''
    form.newPassword = ''
    form.confirm = ''
    await loadSessions()
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Could not update password')
  } finally {
    saving.value = false
  }
}

async function loadSessions() {
  try {
    const result = await listSessions()
    sessions.value = result.data
    currentSid.value = result.current
  } catch {
    /* sessions are informational; ignore failures */
  }
}

async function revoke(sid: string) {
  try {
    await revokeSession(sid)
    toast.success('Session revoked')
    await loadSessions()
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Could not revoke session')
  }
}

async function revealKeys() {
  keysLoading.value = true
  try {
    keys.value = await fetchApiKeys()
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Could not load API keys')
  } finally {
    keysLoading.value = false
  }
}

onMounted(loadSessions)
onMounted(loadFlags)
onMounted(loadWebsiteTemplates)
</script>

<template>
  <div>
    <PageHeader :title="__('Settings')" subtitle="Account, password, sessions and API access" />

    <div class="mx-auto w-full max-w-3xl space-y-4 px-6 py-5">
      <!-- Profile -->
      <section class="rounded-8 border border-outline-gray-1 bg-surface-base p-5">
        <div class="flex items-center gap-2">
          <span class="lucide-user size-4 text-ink-gray-5" />
          <h2 class="text-base font-medium text-ink-gray-9">{{ __('Profile') }}</h2>
        </div>
        <dl class="mt-3 grid grid-cols-[110px_1fr] gap-x-3 gap-y-2 text-sm">
          <dt class="text-ink-gray-5">{{ __('Name') }}</dt>
          <dd class="text-ink-gray-9">{{ auth.user?.name || '—' }}</dd>
          <dt class="text-ink-gray-5">{{ __('Email') }}</dt>
          <dd class="text-ink-gray-9">{{ auth.user?.email || '—' }}</dd>
          <dt class="text-ink-gray-5">{{ __('Roles') }}</dt>
          <dd class="flex flex-wrap gap-1">
            <StatusPill v-for="role in auth.user?.roles ?? []" :key="role" kind="blue" :dot="false" :label="role" />
            <span v-if="!(auth.user?.roles ?? []).length" class="text-ink-gray-4">—</span>
          </dd>
        </dl>
      </section>

      <!-- Password -->
      <section class="rounded-8 border border-outline-gray-1 bg-surface-base p-5">
        <div class="flex items-center gap-2">
          <span class="lucide-lock size-4 text-ink-gray-5" />
          <h2 class="text-base font-medium text-ink-gray-9">{{ __('Change password') }}</h2>
        </div>
        <form class="mt-3 grid gap-3 sm:grid-cols-3" @submit.prevent="savePassword">
          <TextInput
            v-model="form.oldPassword"
            :label="__('Current password')"
            type="password"
            size="sm"
            variant="outline"
            autocomplete="current-password"
          />
          <TextInput
            v-model="form.newPassword"
            :label="__('New password')"
            type="password"
            size="sm"
            variant="outline"
            autocomplete="new-password"
          />
          <TextInput
            v-model="form.confirm"
            :label="__('Confirm new password')"
            type="password"
            size="sm"
            variant="outline"
            autocomplete="new-password"
          />
          <div class="sm:col-span-3">
            <Button type="submit" theme="gray" variant="solid" size="sm" :label="__('Update password')" :loading="saving" :disabled="saving" />
            <p class="mt-1.5 text-xs text-ink-gray-4">{{ __('At least 8 characters. Other sessions are signed out.') }}</p>
          </div>
        </form>
      </section>

      <!-- Sessions -->
      <section class="rounded-8 border border-outline-gray-1 bg-surface-base">
        <div class="flex items-center justify-between border-b border-outline-gray-1 px-5 py-3">
          <div class="flex items-center gap-2">
            <span class="lucide-history size-4 text-ink-gray-5" />
            <h2 class="text-base font-medium text-ink-gray-9">{{ __('Sessions') }}</h2>
          </div>
          <Button theme="gray" variant="subtle" size="sm" icon-left="lucide-refresh-cw" :label="__('Refresh')" @click="loadSessions" />
        </div>
        <div v-if="!sessions.length" class="px-5 py-6 text-center text-sm text-ink-gray-5">
          No active sessions.
        </div>
        <ul v-else class="divide-y divide-outline-gray-1">
          <li v-for="s in sessions" :key="s.sid" class="flex items-center gap-3 px-5 py-2.5">
            <div class="min-w-0 flex-1">
              <p class="truncate text-sm text-ink-gray-9">{{ s.user_agent || 'Unknown client' }}</p>
              <p class="text-xs text-ink-gray-4">Started {{ s.created }}</p>
            </div>
            <StatusPill v-if="s.sid === currentSid" kind="indigo" :dot="false" :label="__('Current')" />
            <Button v-else theme="red" variant="subtle" size="sm" :label="__('Revoke')" @click="revoke(s.sid)" />
          </li>
        </ul>
      </section>

      <!-- API keys -->
      <section class="rounded-8 border border-outline-gray-1 bg-surface-base p-5">
        <div class="flex items-center gap-2">
          <span class="lucide-key-round size-4 text-ink-gray-5" />
          <h2 class="text-base font-medium text-ink-gray-9">{{ __('API access') }}</h2>
        </div>
        <p class="mt-1 text-sm text-ink-gray-5">
          Use <code class="rounded-4 bg-surface-gray-2 px-1 py-0.5 text-xs">Authorization: token &lt;key&gt;:&lt;secret&gt;</code> from scripts and integrations.
        </p>
        <div v-if="keys" class="mt-3 grid gap-2 sm:grid-cols-2">
          <label class="block">
            <span class="mb-1 block text-xs font-medium text-ink-gray-5">{{ __('API key') }}</span>
            <input :value="keys.api_key" readonly class="h-7 w-full rounded-4 border border-outline-gray-2 bg-surface-gray-1 px-2 font-mono text-xs text-ink-gray-7" />
          </label>
          <label class="block">
            <span class="mb-1 block text-xs font-medium text-ink-gray-5">{{ __('API secret') }}</span>
            <input :value="keys.api_secret" readonly class="h-7 w-full rounded-4 border border-outline-gray-2 bg-surface-gray-1 px-2 font-mono text-xs text-ink-gray-7" />
          </label>
        </div>
        <Button v-else theme="gray" variant="subtle" size="sm" class="mt-3" :disabled="keysLoading" :loading="keysLoading" :label="__('Show API keys')" @click="revealKeys" />
      </section>

      <!-- Feature flags -->
      <section v-if="flags.length" class="rounded-8 border border-outline-gray-1 bg-surface-base">
        <div class="border-b border-outline-gray-1 px-5 py-3">
          <div class="flex items-center gap-2">
            <span class="lucide-sliders-horizontal size-4 text-ink-gray-5" />
            <h2 class="text-base font-medium text-ink-gray-9">{{ __('Feature flags') }}</h2>
          </div>
          <p class="mt-1 text-xs text-ink-gray-5">
            Gradually enable Full-edition surfaces on this instance. Changes take
            effect immediately; the process supervisor is off by default in the
            lite edition.
          </p>
        </div>
        <ul class="divide-y divide-outline-gray-1">
          <li v-for="flag in flags" :key="flag.name" class="flex items-start justify-between gap-3 px-5 py-3">
            <div class="min-w-0">
              <p class="text-sm font-medium text-ink-gray-9">{{ flag.label }}</p>
              <p class="mt-0.5 text-xs text-ink-gray-5">{{ flag.description }}</p>
              <p class="mt-1 text-xs text-ink-gray-4">
                Default {{ flag.default_enabled ? 'on' : 'off' }} ({{ flag.edition }} edition)<span v-if="flag.overridden"> {{ __('· overridden') }}</span>
              </p>
            </div>
            <div class="flex shrink-0 items-center gap-2">
              <StatusPill :kind="flag.enabled ? 'submitted' : 'neutral'" :dot="false" :label="flag.enabled ? 'On' : 'Off'" />
              <Button theme="gray" variant="subtle" size="sm" :label="flag.enabled ? 'Disable' : 'Enable'" :loading="flagBusy === flag.name" :disabled="flagBusy === flag.name" @click="toggleFlag(flag)" />
            </div>
          </li>
        </ul>
      </section>

      <!-- Website templates (Tailwind starters, one-click publish) -->
      <section v-if="websiteTemplates.length" class="rounded-8 border border-outline-gray-1 bg-surface-base">
        <div class="border-b border-outline-gray-1 px-5 py-3">
          <div class="flex items-center gap-2">
            <span class="lucide-layout-template size-4 text-ink-gray-5" />
            <h2 class="text-base font-medium text-ink-gray-9">{{ __('Website templates') }}</h2>
          </div>
          <p class="mt-1 text-xs text-ink-gray-5">
            {{ __('Tailwind starter pages, published instantly at /webpages/<route>. Pick a template, set the route, and go live — edit the copy afterwards in the Web Page form.') }}
          </p>
        </div>
        <div class="space-y-4 px-5 py-4">
          <div class="grid grid-cols-1 gap-3 sm:grid-cols-3">
            <label class="block">
              <span class="mb-1 block text-xs font-medium text-ink-gray-7">{{ __('Template') }}</span>
              <select
                v-model="templateForm.template"
                class="h-8 w-full rounded-6 border border-outline-gray-2 bg-surface-base px-2 text-sm"
              >
                <option v-for="t in websiteTemplates" :key="t.name" :value="t.name">{{ t.label }}</option>
              </select>
            </label>
            <label class="block">
              <span class="mb-1 block text-xs font-medium text-ink-gray-7">{{ __('Route') }}</span>
              <TextInput v-model="templateForm.route" size="sm" placeholder="home" />
            </label>
            <label class="block">
              <span class="mb-1 block text-xs font-medium text-ink-gray-7">{{ __('Title') }}</span>
              <TextInput v-model="templateForm.title" size="sm" :placeholder="__('Template default')" />
            </label>
          </div>
          <p class="text-xs text-ink-gray-5">
            {{ websiteTemplates.find((t) => t.name === templateForm.template)?.description }}
          </p>
          <div class="flex items-center gap-3">
            <Button
              theme="gray"
              variant="solid"
              size="sm"
              icon-left="lucide-rocket"
              :label="__('Publish template page')"
              :loading="templateBusy"
              :disabled="templateBusy"
              @click="applyWebsiteTemplate"
            />
            <span class="font-mono text-xs text-ink-gray-5">/webpages/{{ templateForm.route || '…' }}</span>
          </div>
        </div>
      </section>
    </div>
  </div>
</template>
