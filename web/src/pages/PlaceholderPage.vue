<script setup lang="ts">
import { useRouter } from 'vue-router'
import { __ } from '../i18n'
import { Button } from '../ui'
import PageHeader from '../components/PageHeader.vue'

defineProps<{ title: string; subtitle?: string }>()
const router = useRouter()
</script>

<template>
  <div>
    <PageHeader :title="title" :subtitle="subtitle" />
    <div class="mx-auto w-full max-w-[1400px] px-6 py-5">
      <div class="flex flex-col items-center gap-3 rounded-8 border border-dashed border-outline-gray-2 bg-surface-base px-6 py-16 text-center">
        <div class="flex h-11 w-11 items-center justify-center rounded-8 bg-surface-gray-2 text-ink-gray-5">
          <span class="lucide-server size-5" />
        </div>
        <p class="text-base font-medium text-ink-gray-9">{{ title }} is coming soon</p>
        <p class="max-w-sm text-sm text-ink-gray-5">{{ __('This area of doktype Desk is not built yet. Check back later.') }}</p>
        <Button theme="gray" variant="subtle" size="sm" :label="__('Go to DocTypes')" class="mt-1" @click="router.push('/doctypes')" />
      </div>
    </div>
  </div>
</template>
