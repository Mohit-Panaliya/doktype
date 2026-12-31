<script setup lang="ts">
import { onMounted, ref } from 'vue'
import { __ } from '../i18n'
import { useRoute, useRouter } from 'vue-router'
import { Button, ErrorMessage, TextInput } from '../ui'
import { ApiError, fetchMe, login } from '../api'
import { hasToken, setToken, setUser } from '../auth'
import { toast } from '../toast'

const router = useRouter()
const route = useRoute()

const email = ref('')
const password = ref('')
const loading = ref(false)
const error = ref<string | null>(null)

onMounted(() => {
  // If a token is already present, skip the form.
  if (hasToken()) router.replace({ name: 'doctype-list' })
  else if (typeof window !== 'undefined' && window.localStorage.getItem('doktype_last_email')) {
    email.value = window.localStorage.getItem('doktype_last_email') || ''
  }
})

async function onSubmit() {
  error.value = null
  if (!email.value.trim() || !password.value) {
    error.value = 'Please enter your email and password.'
    return
  }
  loading.value = true
  try {
    const res = await login(email.value.trim(), password.value)
    setToken(res.token)
    try {
      window.localStorage.setItem('doktype_last_email', email.value.trim())
    } catch {
      /* ignore */
    }
    try {
      const me = await fetchMe()
      setUser({ pid: me.pid, name: me.name, email: me.email, roles: me.roles ?? [], edition: me.edition, features: me.features })
    } catch {
      setUser({ pid: res.pid, name: res.name, email: email.value.trim(), roles: [] })
    }
    toast.success(`Welcome back, ${res.name || email.value.trim()}`)
    const next = typeof route.query.next === 'string' ? route.query.next : '/doctypes'
    router.replace(next.startsWith('/') ? next : '/doctypes')
  } catch (e) {
    error.value = e instanceof ApiError ? e.message : e instanceof Error ? e.message : 'Login failed'
  } finally {
    loading.value = false
  }
}
</script>

<template>
  <div class="flex min-h-screen items-center justify-center bg-surface-gray-1 px-4 py-10">
    <div class="w-full max-w-[390px]">
      <div class="mb-6 flex flex-col items-center text-center">
        <span class="mb-3 flex h-11 w-11 items-center justify-center rounded-8 bg-surface-gray-9 text-xl font-bold text-white">
          r
        </span>
        <h1 class="text-2xl font-semibold tracking-tight text-ink-gray-9">doktype</h1>
        <p class="mt-0.5 text-sm text-ink-gray-5">{{ __('Frappe-compatible low-code on Rust') }}</p>
      </div>

      <form
        class="rounded-8 border border-outline-gray-1 bg-surface-base p-6 shadow-sm"
        @submit.prevent="onSubmit"
      >
        <div class="mb-4">
          <TextInput
            v-model="email"
            :label="__('Email')"
            type="email"
            size="md"
            variant="outline"
            autocomplete="username"
            placeholder="you@example.com"
          />
        </div>
        <div class="mb-4">
          <TextInput
            v-model="password"
            :label="__('Password')"
            type="password"
            size="md"
            variant="outline"
            autocomplete="current-password"
            placeholder="••••••••"
          />
        </div>

        <div v-if="error" class="mb-4 rounded-6 border border-outline-red-2 bg-surface-red-1 px-3 py-2" role="alert">
          <ErrorMessage :message="error" />
        </div>

        <Button
          type="submit"
          theme="gray"
          variant="solid"
          size="md"
          class="w-full"
          :loading="loading"
          :disabled="loading"
          :label="__('Sign in')"
        />

        <p v-if="loading" class="mt-2 text-center text-xs text-ink-gray-5">{{ __('Signing in…') }}</p>
      </form>

      <p class="mt-5 text-center text-xs text-ink-gray-5">
        doktype Desk · Frappe-compatible low-code platform on Rust
      </p>
    </div>
  </div>
</template>
