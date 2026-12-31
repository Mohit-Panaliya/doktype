<script setup lang="ts">
import { __ } from '../i18n'
import { Button, Checkbox } from '../ui'
import { INPUT_CLASS } from './styles'
import type { DocPerm } from '../api'
import { ROLES } from '../utils'

const props = defineProps<{
  modelValue: DocPerm[]
}>()
const emit = defineEmits<{ (e: 'update:modelValue', perms: DocPerm[]): void }>()

const FLAGS: { key: keyof DocPerm; label: string }[] = [
  { key: 'read', label: 'Read' },
  { key: 'write', label: 'Write' },
  { key: 'create', label: 'Create' },
  { key: 'delete', label: 'Delete' },
  { key: 'submit', label: 'Submit' },
  { key: 'cancel', label: 'Cancel' },
  { key: 'amend', label: 'Amend' },
]

function isOn(v: unknown) {
  return v === 1 || v === true || v === '1'
}

function update(idx: number, patch: Partial<DocPerm>) {
  const next = props.modelValue.map((p, i) => (i === idx ? { ...p, ...patch } : p))
  emit('update:modelValue', next)
}

function toggle(idx: number, key: keyof DocPerm) {
  update(idx, { [key]: isOn(props.modelValue[idx][key]) ? 0 : 1 } as Partial<DocPerm>)
}

function setIfOwner(idx: number, v: boolean) {
  update(idx, { if_owner: v ? 1 : 0 })
}

function addRole() {
  const used = new Set(props.modelValue.map((p) => p.role))
  const role = ROLES.find((r) => !used.has(r)) || ''
  emit('update:modelValue', [
    ...props.modelValue,
    {
      role,
      permlevel: 0,
      read: 1,
      write: 0,
      create: 0,
      delete: 0,
      submit: 0,
      cancel: 0,
      amend: 0,
      if_owner: 0,
    },
  ])
}

function removeRole(idx: number) {
  emit(
    'update:modelValue',
    props.modelValue.filter((_, i) => i !== idx),
  )
}

const permlevels = Array.from({ length: 10 }, (_, i) => String(i))
</script>

<template>
  <div>
    <div v-if="modelValue.length === 0" class="mb-4 flex items-start gap-2.5 rounded-6 border border-outline-blue-2 bg-surface-blue-1 px-3.5 py-3">
      <span class="mt-0.5 text-ink-blue-7"><span class="lucide-info size-4" /></span>
      <div class="text-sm leading-relaxed text-ink-gray-7">
        <p class="font-medium text-ink-gray-9">{{ __('No role permissions defined') }}</p>
        <p>{{ __('Administrator bypasses permissions. Add a role with') }} <span class="rounded-4 bg-surface-base px-1 font-mono text-xs">{{ __('All') }}</span> {{ __('for everyone.') }}</p>
      </div>
    </div>

    <div class="overflow-x-auto rounded-8 border border-outline-gray-1 bg-surface-base">
      <table class="w-full border-collapse text-sm">
        <thead>
          <tr class="border-b border-outline-gray-1 bg-surface-gray-1 text-xs text-ink-gray-5">
            <th class="w-[200px] px-3 py-2 text-left font-medium">{{ __('Role') }}</th>
            <th v-for="f in FLAGS" :key="f.key" class="px-2 py-2 text-center font-medium">{{ f.label }}</th>
            <th class="px-2 py-2 text-center font-medium">{{ __('If Owner') }}</th>
            <th class="px-2 py-2 text-center font-medium">{{ __('Permlevel') }}</th>
            <th class="w-9 px-2 py-2"></th>
          </tr>
        </thead>
        <tbody>
          <tr v-for="(p, idx) in modelValue" :key="idx" class="border-b border-outline-gray-1 last:border-0 hover:bg-surface-gray-1">
            <td class="px-3 py-1.5">
              <input
                v-model="p.role"
                list="doktype-roles"
                :class="[INPUT_CLASS, 'h-7 text-xs']"
                placeholder="Role name"
                @change="update(idx, { role: ($event.target as HTMLInputElement).value })"
              />
            </td>
            <td v-for="f in FLAGS" :key="f.key" class="px-2 py-1.5">
              <div class="flex justify-center">
                <Checkbox
                  :model-value="isOn(p[f.key])"
                  :aria-label="f.label"
                  @update:model-value="toggle(idx, f.key)"
                />
              </div>
            </td>
            <td class="px-2 py-1.5">
              <div class="flex justify-center">
                <Checkbox
                  :model-value="isOn(p.if_owner)"
                  aria-label="If Owner"
                  @update:model-value="(v: boolean | 0 | 1 | undefined) => setIfOwner(idx, v === true || v === 1)"
                />
              </div>
            </td>
            <td class="px-2 py-1.5 text-center">
              <select
                :value="String(p.permlevel ?? 0)"
                class="h-7 w-[60px] rounded-4 border border-outline-gray-2 bg-surface-base px-1 text-center text-xs text-ink-gray-8 outline-none focus:border-outline-gray-4"
                @change="update(idx, { permlevel: Number(($event.target as HTMLSelectElement).value) })"
              >
                <option v-for="l in permlevels" :key="l" :value="l">{{ l }}</option>
              </select>
            </td>
            <td class="px-2 py-1.5 text-center">
              <button
                type="button"
                class="rounded-4 p-1 text-ink-gray-4 hover:bg-surface-red-1 hover:text-ink-red-7"
                title="Remove role"
                @click="removeRole(idx)"
              >
                <span class="lucide-trash-2 size-3.5" />
              </button>
            </td>
          </tr>
        </tbody>
      </table>
      <div v-if="modelValue.length === 0" class="px-3 py-4 text-center text-sm text-ink-gray-5">
        No roles yet — add one below.
      </div>
    </div>

    <datalist id="doktype-roles">
      <option v-for="r in ROLES" :key="r" :value="r" />
    </datalist>

    <div class="mt-3">
      <Button theme="gray" variant="subtle" size="sm" icon-left="lucide-plus" label="Add Role" @click="addRole" />
    </div>
  </div>
</template>
