<script setup lang="ts">
import { useRouter } from 'vue-router'
import { __ } from '../i18n'
import { Button } from '../ui'

const router = useRouter()
</script>

<template>
  <div class="flex flex-col items-center justify-center px-6 py-24 text-center">
    <p class="font-mono text-[44px] font-bold leading-none text-ink-gray-3">404</p>
    <p class="mt-3 text-base font-medium text-ink-gray-9">{{ __('Page not found') }}</p>
    <p class="mt-1 max-w-sm text-sm text-ink-gray-5">{{ __("The page you are looking for doesn't exist or has moved.") }}</p>
    <div class="mt-4 flex gap-2">
      <Button theme="gray" variant="outline" size="sm" icon-left="lucide-chevron-left" :label="__('Go Back')" @click="router.back()" />
      <Button theme="gray" variant="solid" size="sm" icon-left="lucide-house" :label="__('DocTypes')" @click="router.push('/doctypes')" />
    </div>
  </div>
</template>
