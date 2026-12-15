<script setup lang="ts">
import { watch } from 'vue'
import { useRoute } from 'vue-router'
import { Toaster } from 'vue-sonner'

const route = useRoute()
watch(
  () => route.fullPath,
  () => {
    const base = 'doktype · Desk'
    document.title = route.name === 'login' ? `Sign in · ${base}` : base
  },
  { immediate: true },
)
</script>

<template>
  <RouterView />
  <Toaster position="bottom-right" />
</template>
