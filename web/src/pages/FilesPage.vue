<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from 'vue'
import { __ } from '../i18n'
import { Button, Checkbox, Dialog, TextInput } from '../ui'
import {
  ApiError,
  deleteFile,
  fetchFileBlob,
  listDocs,
  updateDoc,
  uploadFile,
  type Doc,
} from '../api'
import { toast } from '../toast'

const files = ref<Doc[]>([])
const loading = ref(true)
const error = ref('')
const selectedFolder = ref('Home')
const query = ref('')
const uploadPrivate = ref(false)
const uploading = ref(false)
const dragOver = ref(false)
const fileInput = ref<HTMLInputElement | null>(null)

const thumbUrls = ref<Map<string, string>>(new Map())
const thumbPending = new Set<string>()

function folderOf(f: Doc): string {
  const v = f.folder
  return typeof v === 'string' && v.trim() ? v : 'Home'
}

interface FolderEntry {
  path: string
  label: string
  depth: number
  count: number
}

const folders = computed<FolderEntry[]>(() => {
  const counts = new Map<string, number>()
  const all = new Set<string>(['Home'])
  for (const f of files.value) {
    const folder = folderOf(f)
    counts.set(folder, (counts.get(folder) ?? 0) + 1)
    const parts = folder.split('/')
    for (let i = 1; i <= parts.length; i++) all.add(parts.slice(0, i).join('/'))
  }
  return [...all]
    .sort((a, b) => {
      if (a === 'Home') return -1
      if (b === 'Home') return 1
      return a.localeCompare(b)
    })
    .map((path) => ({
      path,
      label: path.split('/').pop() ?? path,
      depth: path.split('/').length - 1,
      count: counts.get(path) ?? 0,
    }))
})

const visibleFiles = computed(() => {
  const q = query.value.trim().toLowerCase()
  return files.value.filter((f) => {
    if (folderOf(f) !== selectedFolder.value) return false
    if (!q) return true
    return String(f.file_name ?? '').toLowerCase().includes(q)
  })
})

function humanSize(value: Doc[string]): string {
  const n = typeof value === 'number' ? value : Number(value ?? 0)
  if (!Number.isFinite(n) || n <= 0) return '0 B'
  const units = ['B', 'KB', 'MB', 'GB']
  let i = 0
  let size = n
  while (size >= 1024 && i < units.length - 1) {
    size /= 1024
    i++
  }
  return `${size >= 10 || i === 0 ? Math.round(size) : size.toFixed(1)} ${units[i]}`
}

function revokeThumbs() {
  for (const url of thumbUrls.value.values()) URL.revokeObjectURL(url)
  thumbUrls.value = new Map()
  thumbPending.clear()
}

async function resolveThumbs() {
  for (const f of visibleFiles.value) {
    const url = typeof f.thumbnail_url === 'string' ? f.thumbnail_url : ''
    const key = String(f.name ?? '')
    if (!url || !key || thumbUrls.value.has(key) || thumbPending.has(key)) continue
    thumbPending.add(key)
    try {
      const blob = await fetchFileBlob(url)
      thumbUrls.value.set(key, URL.createObjectURL(blob))
    } catch {
      // thumbnail optional — the type icon stands in
    } finally {
      thumbPending.delete(key)
    }
  }
}

watch(visibleFiles, () => void resolveThumbs())
onUnmounted(revokeThumbs)

async function load() {
  loading.value = true
  error.value = ''
  try {
    files.value = await listDocs('File', { limit_page_length: 500, order_by: 'modified desc' })
    if (!folders.value.some((f) => f.path === selectedFolder.value)) selectedFolder.value = 'Home'
  } catch (e) {
    error.value = e instanceof ApiError ? e.message : 'Could not load files'
  } finally {
    loading.value = false
  }
}

async function upload(list: FileList | File[]) {
  const picked = [...list]
  if (!picked.length) return
  uploading.value = true
  try {
    for (const file of picked) {
      await uploadFile(file, { folder: selectedFolder.value, isPrivate: uploadPrivate.value })
    }
    toast.success(picked.length === 1 ? 'File uploaded' : `${picked.length} files uploaded`)
    revokeThumbs()
    await load()
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Upload failed')
  } finally {
    uploading.value = false
  }
}

function onInputFiles(event: Event) {
  const input = event.target as HTMLInputElement
  if (input.files) void upload(input.files)
  input.value = ''
}

function onDrop(event: DragEvent) {
  dragOver.value = false
  if (event.dataTransfer?.files) void upload(event.dataTransfer.files)
}

function saveBlob(blob: Blob, name: string) {
  const url = URL.createObjectURL(blob)
  const link = document.createElement('a')
  link.href = url
  link.download = name
  document.body.appendChild(link)
  link.click()
  link.remove()
  URL.revokeObjectURL(url)
}

async function download(file: Doc) {
  const url = typeof file.file_url === 'string' ? file.file_url : ''
  if (!url) return
  try {
    const blob = await fetchFileBlob(url)
    saveBlob(blob, String(file.file_name ?? 'download'))
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Download failed')
  }
}

/* ---------------- preview ---------------- */

const previewOpen = ref(false)
const previewTitle = ref('')
const previewUrl = ref('')
const previewKind = ref<'image' | 'pdf' | 'other'>('other')

function releasePreview() {
  if (previewUrl.value) {
    URL.revokeObjectURL(previewUrl.value)
    previewUrl.value = ''
  }
}

async function openPreview(file: Doc) {
  const url = typeof file.file_url === 'string' ? file.file_url : ''
  if (!url) return
  const type = String(file.file_type ?? '')
  const name = String(file.file_name ?? '')
  const lower = name.toLowerCase()
  if (type.startsWith('image/')) previewKind.value = 'image'
  else if (type.includes('pdf') || lower.endsWith('.pdf')) previewKind.value = 'pdf'
  else previewKind.value = 'other'
  try {
    const blob = await fetchFileBlob(url)
    if (previewKind.value === 'other') {
      saveBlob(blob, name || 'download')
      return
    }
    releasePreview()
    previewUrl.value = URL.createObjectURL(blob)
    previewTitle.value = name
    previewOpen.value = true
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Preview failed')
  }
}

function closePreview(open: boolean) {
  previewOpen.value = open
  if (!open) releasePreview()
}

/* ---------------- move / delete ---------------- */

const moveTarget = ref<Doc | null>(null)
const moveFolder = ref('')
const newFolderName = ref('')

function openMove(file: Doc) {
  moveTarget.value = file
  moveFolder.value = folderOf(file)
  newFolderName.value = ''
}

async function doMove() {
  const file = moveTarget.value
  if (!file) return
  const name = String(file.name ?? '')
  let target = moveFolder.value.trim().replace(/^\/+|\/+$/g, '')
  const fresh = newFolderName.value.trim().replace(/^\/+|\/+$/g, '')
  if (fresh) target = target && target !== '' ? `${target}/${fresh}` : fresh
  if (!target) target = 'Home'
  try {
    await updateDoc('File', name, { folder: target })
    toast.success(`Moved to ${target}`)
    moveTarget.value = null
    revokeThumbs()
    await load()
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Move failed')
  }
}

const deleteTarget = ref<Doc | null>(null)

async function doDelete() {
  const file = deleteTarget.value
  if (!file) return
  try {
    await deleteFile(String(file.name ?? ''))
    toast.success('File deleted')
    deleteTarget.value = null
    revokeThumbs()
    await load()
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Delete failed')
  }
}

function iconFor(file: Doc): string {
  const type = String(file.file_type ?? '')
  const name = String(file.file_name ?? '').toLowerCase()
  if (type.startsWith('image/') || /\.(png|jpe?g|gif|webp|svg)$/.test(name)) return 'lucide-image'
  if (type.includes('pdf') || name.endsWith('.pdf')) return 'lucide-file-text'
  if (type.includes('zip') || /\.(zip|tar|gz)$/.test(name)) return 'lucide-file-archive'
  return 'lucide-file'
}

onMounted(load)
</script>

<template>
  <div class="flex h-[calc(100vh-3rem)] flex-col">
    <header class="flex h-12 shrink-0 items-center gap-2 border-b border-outline-gray-1 bg-surface-base px-4">
      <span class="lucide-folder size-4 text-ink-gray-5" />
      <h1 class="text-base font-medium text-ink-gray-9">{{ __('Files') }}</h1>
      <span v-if="!loading" class="text-sm text-ink-gray-4">{{ files.length }} files</span>
      <div class="ml-auto flex items-center gap-3">
        <div class="w-48">
          <TextInput v-model="query" size="sm" :placeholder="__('Search files')" />
        </div>
        <label class="flex items-center gap-1.5 text-sm text-ink-gray-7">
          <Checkbox v-model="uploadPrivate" />
          Private uploads
        </label>
        <Button
          theme="gray"
          variant="solid"
          size="sm"
          icon-left="lucide-upload"
          :label="__('Upload')"
          :loading="uploading"
          @click="fileInput?.click()"
        />
        <input ref="fileInput" type="file" multiple class="hidden" @change="onInputFiles" />
      </div>
    </header>

    <div class="flex min-h-0 flex-1">
      <aside class="w-56 shrink-0 overflow-y-auto border-r border-outline-gray-1 bg-surface-gray-1 px-2 py-2">
        <button
          v-for="f in folders"
          :key="f.path"
          type="button"
          class="flex w-full items-center gap-1.5 rounded-4 px-2 py-1.5 text-left text-sm"
          :class="f.path === selectedFolder ? 'bg-surface-gray-3 text-ink-gray-9' : 'text-ink-gray-7 hover:bg-surface-gray-2'"
          :style="{ paddingLeft: `${0.5 + f.depth * 1.25}rem` }"
          @click="selectedFolder = f.path"
        >
          <span class="lucide-folder size-3.5 shrink-0 text-ink-gray-5" />
          <span class="min-w-0 flex-1 truncate">{{ f.label }}</span>
          <span v-if="f.count" class="text-xs text-ink-gray-4">{{ f.count }}</span>
        </button>
      </aside>

      <main
        class="min-w-0 flex-1 overflow-y-auto p-4"
        :class="dragOver ? 'bg-surface-gray-2' : ''"
        @dragover.prevent="dragOver = true"
        @dragleave="dragOver = false"
        @drop.prevent="onDrop"
      >
        <p v-if="error" class="text-sm text-red-600">{{ error }}</p>
        <p v-else-if="loading" class="text-sm text-ink-gray-5">{{ __('Loading files…') }}</p>
        <p v-else-if="!visibleFiles.length" class="py-10 text-center text-sm text-ink-gray-5">
          No files in {{ selectedFolder }}. Upload or drop files here.
        </p>
        <div v-else class="grid grid-cols-[repeat(auto-fill,minmax(180px,1fr))] gap-3">
          <div
            v-for="file in visibleFiles"
            :key="String(file.name)"
            class="flex flex-col overflow-hidden rounded-6 border border-outline-gray-1 bg-surface-base"
          >
            <div class="flex h-28 items-center justify-center bg-surface-gray-1">
              <img
                v-if="thumbUrls.get(String(file.name))"
                :src="thumbUrls.get(String(file.name))"
                :alt="String(file.file_name ?? '')"
                class="h-full w-full object-cover"
              />
              <span v-else :class="iconFor(file)" class="size-10 text-ink-gray-4" />
            </div>
            <div class="min-w-0 flex-1 px-2.5 py-2">
              <p class="truncate text-sm text-ink-gray-9" :title="String(file.file_name ?? '')">
                {{ file.file_name }}
              </p>
              <p class="truncate text-xs text-ink-gray-5">
                {{ humanSize(file.file_size) }}<span v-if="file.is_private"> {{ __('· private') }}</span>
              </p>
            </div>
            <div class="flex items-center gap-1 border-t border-outline-gray-1 px-2 py-1.5">
              <Button theme="gray" variant="subtle" size="sm" icon-left="lucide-eye" :label="__('Open')" @click="openPreview(file)" />
              <Button theme="gray" variant="subtle" size="sm" icon-left="lucide-download" :label="__('Save')" @click="download(file)" />
              <div class="ml-auto flex gap-1">
                <button
                  type="button"
                  class="flex size-6 items-center justify-center rounded-4 text-ink-gray-5 hover:bg-surface-gray-2 hover:text-ink-gray-8"
                  :title="__('Move to folder')"
                  @click="openMove(file)"
                >
                  <span class="lucide-folder-input size-3.5" />
                </button>
                <button
                  type="button"
                  class="flex size-6 items-center justify-center rounded-4 text-red-500 hover:bg-red-50"
                  :title="__('Delete')"
                  @click="deleteTarget = file"
                >
                  <span class="lucide-trash-2 size-3.5" />
                </button>
              </div>
            </div>
          </div>
        </div>
      </main>
    </div>

    <Dialog
      :open="previewOpen"
      :title="previewTitle"
      size="xl"
      @update:open="closePreview"
    >
      <img v-if="previewKind === 'image' && previewUrl" :src="previewUrl" :alt="previewTitle" class="max-h-[68vh] w-full object-contain" />
      <iframe
        v-else-if="previewKind === 'pdf' && previewUrl"
        :src="previewUrl"
        class="h-[68vh] w-full rounded-4 border border-outline-gray-1 bg-white"
        :title="__('File preview')"
      />
      <template #actions>
        <Button variant="subtle" :label="__('Close')" @click="closePreview(false)" />
      </template>
    </Dialog>

    <Dialog
      :open="moveTarget !== null"
      :title="__('Move to folder')"
      size="sm"
      @update:open="(v: boolean) => { if (!v) moveTarget = null }"
    >
      <div class="space-y-3">
        <div class="max-h-48 space-y-1 overflow-y-auto">
          <button
            v-for="f in folders"
            :key="f.path"
            type="button"
            class="flex w-full items-center gap-1.5 rounded-4 px-2 py-1.5 text-left text-sm"
            :class="f.path === moveFolder ? 'bg-surface-gray-3 text-ink-gray-9' : 'text-ink-gray-7 hover:bg-surface-gray-2'"
            :style="{ paddingLeft: `${0.5 + f.depth * 1.25}rem` }"
            @click="moveFolder = f.path"
          >
            <span class="lucide-folder size-3.5 shrink-0 text-ink-gray-5" />
            <span class="truncate">{{ f.path }}</span>
          </button>
        </div>
        <TextInput v-model="newFolderName" size="sm" :placeholder="__('Or new subfolder name')" />
      </div>
      <template #actions>
        <Button variant="subtle" :label="__('Cancel')" @click="moveTarget = null" />
        <Button :label="__('Move')" @click="doMove" />
      </template>
    </Dialog>

    <Dialog
      :open="deleteTarget !== null"
      :title="__('Delete file?')"
      :message="deleteTarget ? `Delete ${String(deleteTarget.file_name ?? '')}? This removes the stored file.` : undefined"
      size="sm"
      @update:open="(v: boolean) => { if (!v) deleteTarget = null }"
    >
      <template #actions>
        <Button variant="subtle" :label="__('Cancel')" @click="deleteTarget = null" />
        <Button theme="red" :label="__('Delete')" @click="doDelete" />
      </template>
    </Dialog>
  </div>
</template>
