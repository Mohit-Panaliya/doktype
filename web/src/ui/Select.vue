<script setup lang="ts">
import { computed } from 'vue'
import {
  SelectContent,
  SelectIcon,
  SelectItem,
  SelectItemIndicator,
  SelectItemText,
  SelectPortal,
  SelectRoot,
  SelectTrigger,
  SelectValue,
  SelectViewport,
} from 'reka-ui'

const props = withDefaults(
  defineProps<{
    modelValue?: string | number | null
    options: { value: string | number; label?: string }[]
    placeholder?: string
    disabled?: boolean
    size?: 'sm' | 'md'
  }>(),
  { size: 'sm' },
)

const emit = defineEmits<{
  (e: 'update:modelValue', v: string): void
}>()

// Reka's SelectItem refuses an empty value, so an "empty" option round-trips
// through a sentinel.
const EMPTY = '__doktype_empty__'

const model = computed({
  get: () => {
    const value = props.modelValue
    if (value === null || value === undefined) return undefined
    if (value === '') return props.options.some((o) => o.value === '') ? EMPTY : undefined
    return String(value)
  },
  set: (value: string | undefined) => {
    emit('update:modelValue', value === undefined || value === EMPTY ? '' : value)
  },
})

const items = computed(() =>
  props.options.map((option) => ({
    label: option.label ?? String(option.value),
    value: option.value === '' ? EMPTY : String(option.value),
  })),
)
</script>

<template>
  <SelectRoot v-model="model" :disabled="disabled">
    <SelectTrigger
      class="flex w-full items-center justify-between gap-2 border border-outline-gray-2 bg-surface-base text-left text-ink-gray-8 transition-colors hover:border-outline-gray-3 focus:border-outline-gray-4 focus:outline-none disabled:cursor-not-allowed disabled:opacity-60"
      :class="size === 'md' ? 'h-8 rounded-5 px-2.5 text-sm' : 'h-7 rounded-4 px-2 text-sm'"
    >
      <SelectValue :placeholder="placeholder || 'Select…'" class="truncate" />
      <SelectIcon>
        <span class="lucide-chevron-down size-3.5 shrink-0 text-ink-gray-5" />
      </SelectIcon>
    </SelectTrigger>

    <SelectPortal>
      <SelectContent
        position="popper"
        :side-offset="4"
        class="z-50 max-h-64 min-w-[var(--reka-select-trigger-width)] overflow-hidden rounded-6 border border-outline-gray-1 bg-surface-base p-1 shadow-lg"
      >
        <SelectViewport class="overflow-y-auto">
          <SelectItem
            v-for="item in items"
            :key="item.value"
            :value="item.value"
            class="relative flex cursor-pointer select-none items-center rounded-4 py-1.5 pl-6 pr-2 text-sm text-ink-gray-8 outline-none data-[disabled]:pointer-events-none data-[disabled]:opacity-50 data-[highlighted]:bg-surface-gray-2"
          >
            <SelectItemIndicator class="absolute left-1.5 flex items-center">
              <span class="lucide-check size-3.5 text-ink-gray-7" />
            </SelectItemIndicator>
            <SelectItemText class="truncate">{{ item.label }}</SelectItemText>
          </SelectItem>
        </SelectViewport>
      </SelectContent>
    </SelectPortal>
  </SelectRoot>
</template>
