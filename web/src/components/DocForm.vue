<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, reactive, ref, watch } from 'vue'
import { useRouter } from 'vue-router'
import { Button, Dialog } from '../ui'
import { paths } from '../router'
import ChildTable, { type ChildRow } from './ChildTable.vue'
import DocFieldInput from './DocFieldInput.vue'
import PageHeader from './PageHeader.vue'
import StatusPill from './StatusPill.vue'
import { ApiError, addComment, addTag, applyWorkflow, assignTo, callMethod, cancelDoc, createDoc, deleteDoc, downloadPdf, getCount, getDoc, getDocInfo, getWorkflowTransitions, listDocs, listVersions, removeAssignment, removeTag, runQueueJob, runScheduledJob, sendEmail, submitDoc, subscribeEvents, updateDoc, validateLinkAndFetch, type Doc, type DocAssignment, type DocComment, type DocField, type DocInfo, type DocType, type RealtimeEvent, type Version, type WorkflowInfo } from '../api'
import { planLayout, type FieldColumn } from '../layout'
import { ensureLoaded, getCached, flag } from '../store'
import { deepClone, docstatusLabel, evalCondition, evalDepends, formatDateTime, isLayoutField, isTableField, toText } from '../utils'
import { toast } from '../toast'
import { __ } from '../i18n'
import { eventResult, fnEvents, loadClientScripts, scriptTick, triggerEvent, type FrmShim } from '../clientscripts'

const props = defineProps<{
  doctype: string
  name?: string
  isNew?: boolean
}>()

const router = useRouter()

const loading = ref(true)
const saving = ref(false)
const busy = ref<'submit' | 'cancel' | 'delete' | 'workflow' | 'duplicate' | 'scheduler' | 'queue' | 'mail' | null>(null)
const runningAction = ref('')
const namePromptOpen = ref(false)
const pendingName = ref('')
let namePromptResolve: ((v: string | null) => void) | null = null
const loadError = ref<string | null>(null)
const docType = ref<DocType | null>(null)
const doc = ref<Doc>({})
const isExisting = ref(false)
const tab = ref<'details' | 'versions' | 'comments'>('details')
const versions = ref<Version[]>([])
const versionsLoading = ref(false)
const versionsLoaded = ref(false)
const docInfo = ref<DocInfo | null>(null)
const workflow = ref<WorkflowInfo | null>(null)
const commentsLoading = ref(false)
const commentsLoaded = ref(false)
const commentText = ref('')
const commentPosting = ref(false)
const tagInput = ref('')
const tagBusy = ref(false)
const assigneeInput = ref('')
const assignBusy = ref(false)
const loadedSnapshot = ref('')
const fieldErrors = reactive<Record<string, string>>({})
const collapsedSections = reactive<Record<string, boolean>>({})

/* ---------------- metadata ---------------- */

const submittable = computed(() => flag(docType.value?.is_submittable))
const docstatus = computed<number>(() => Number(doc.value.docstatus ?? 0))
const isReadOnlyDoc = computed(() => docstatus.value === 1)

/// `track_seen` stamps readers into `_seen` (JSON array of emails, or a
/// real array on newer reads). Frappe shows the seen-by avatars in the
/// form header; initials circles with the email as tooltip do that here.
const seenBy = computed<string[]>(() => {
  const raw = doc.value._seen
  let list: unknown = raw
  if (typeof raw === 'string') {
    try {
      list = JSON.parse(raw)
    } catch {
      list = raw.split(',').map((s) => s.trim())
    }
  }
  if (!Array.isArray(list)) return []
  return [...new Set(list.filter((v): v is string => typeof v === 'string' && v.trim() !== ''))]
})

function seenInitials(email: string): string {
  const local = email.split('@')[0] ?? email
  const parts = local.split(/[._-]+/).filter(Boolean)
  if (parts.length >= 2) return (parts[0][0] + parts[1][0]).toUpperCase()
  return local.slice(0, 2).toUpperCase()
}

/* Client Scripts (Frappe script manager): custom buttons + save flags that
   scripts can set through the frm shim. */
const customButtons = ref<{ label: string; action: () => void }[]>([])
const scriptFlags = reactive({ disableSave: false })

function frmShim(): FrmShim {
  const fieldByName = (fieldname: string) =>
    (docType.value?.fields ?? []).find((f) => f.fieldname === fieldname)
  const setField = (fieldname: string, value: unknown) => {
    const f = fieldByName(fieldname)
    if (f) setValue(f, value)
  }
  return {
    doctype: props.doctype,
    get docname() {
      return props.name ?? ''
    },
    get doc() {
      return doc.value as Record<string, unknown>
    },
    get meta() {
      return docType.value
    },
    set_value: setField,
    get_field: (fieldname: string) => ({
      set_value: (v: unknown) => setField(fieldname, v),
      get_value: () => (fieldByName(fieldname) ? doc.value[fieldname] : undefined),
    }),
    add_custom_button: (label: string, action: () => void) => {
      customButtons.value = [
        ...customButtons.value.filter((b) => b.label !== label),
        { label, action },
      ]
    },
    remove_custom_button: (label: string) => {
      customButtons.value = customButtons.value.filter((b) => b.label !== label)
    },
    disable_save: () => {
      scriptFlags.disableSave = true
    },
    enable_save: () => {
      scriptFlags.disableSave = false
    },
    refresh_field: () => undefined,
    msgprint: (m: unknown) => {
      toast.info(
        typeof m === 'string' ? m : String((m as { message?: unknown })?.message ?? JSON.stringify(m)),
      )
    },
    call: async (opts: { method?: string; args?: Record<string, unknown>; callback?: (r: { message?: unknown }) => void }) => {
      const out = await callMethod(String(opts.method ?? ''), opts.args ?? {})
      opts.callback?.({ message: out })
      return { message: out }
    },
  } as FrmShim
}

async function makeAutoRepeat() {
  if (!props.name) return
  try {
    await callMethod('frappe.automation.doctype.auto_repeat.auto_repeat.make_auto_repeat', {
      doctype: props.doctype,
      docname: props.name,
      frequency: 'Daily',
    })
    toast.success('Auto Repeat created (Daily) — edit it under DocTypes → Auto Repeat')
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Could not create Auto Repeat')
  }
}

async function fireClientEvent(event: string) {
  await triggerEvent(props.doctype, event, frmShim())
}

const dataFields = computed(() => (docType.value?.fields ?? []).filter((f) => !isLayoutField(f)))

const titleValue = computed(() => {
  const tf = docType.value?.title_field
  if (tf && doc.value[tf] !== undefined && doc.value[tf] !== null && doc.value[tf] !== '') return toText(doc.value[tf])
  return ''
})

const displayName = computed(() => {
  if (isExisting.value && props.name) return props.name
  if (props.name) return String(props.name)
  return `New ${props.doctype}`
})

const attachTarget = computed(() => props.name || (typeof doc.value.name === 'string' ? doc.value.name : ''))

const printing = ref(false)
const printFormats = ref<Doc[]>([])
const selectedFormat = ref('')
const previewOpen = ref(false)
const previewLoading = ref(false)
const previewUrl = ref('')

function releasePreviewUrl() {
  if (previewUrl.value) {
    URL.revokeObjectURL(previewUrl.value)
    previewUrl.value = ''
  }
}

onUnmounted(releasePreviewUrl)
onUnmounted(() => clearTourHighlight())

async function loadPrintFormats() {
  printFormats.value = []
  selectedFormat.value = ''
  try {
    printFormats.value = await listDocs('Print Format', {
      filters: [
        ['doc_type', '=', props.doctype],
        ['disabled', '=', 0],
      ],
      fields: ['*'],
      limit_page_length: 100,
    })
  } catch {
    printFormats.value = []
  }
}

async function previewPdf() {
  if (!isExisting.value || !props.name) return
  previewLoading.value = true
  try {
    const fmt = printFormats.value.find((f) => String(f.name) === selectedFormat.value)
    if (fmt && String(fmt.print_format_type ?? 'Typst') === 'Jinja') {
      // HTML/Jinja formats render server-side for preview + browser print;
      // the PDF engine stays Typst (no browser engine in a single binary).
      const out = await callMethod('doktype.print.render_html', {
        doctype: props.doctype,
        name: props.name,
        print_format: selectedFormat.value,
      })
      const html = typeof out === 'string' ? out : String((out as { html?: string })?.html ?? '')
      releasePreviewUrl()
      previewUrl.value = URL.createObjectURL(new Blob([html], { type: 'text/html' }))
      previewOpen.value = true
      return
    }
    const blob = await downloadPdf(props.doctype, props.name, selectedFormat.value || undefined)
    releasePreviewUrl()
    previewUrl.value = URL.createObjectURL(blob)
    previewOpen.value = true
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'PDF generation failed')
  } finally {
    previewLoading.value = false
  }
}

function closePreview(open: boolean) {
  previewOpen.value = open
  if (!open) releasePreviewUrl()
}

/* ---------------- Form Tour (Frappe FormTour semantics, v1) ---------------- */

interface TourStep {
  title?: string
  description?: string
  fieldname?: string
  label?: string
}

const tourDoc = ref<Doc | null>(null)
const tourOpen = ref(false)
const tourIndex = ref(0)
let tourHighlighted: HTMLElement | null = null

const tourSteps = computed<TourStep[]>(() => {
  const tour = tourDoc.value
  if (!tour) return []
  const steps: TourStep[] = []
  if (flag(tour.include_name_field)) {
    steps.push({
      title: 'Name',
      description: `Enter a name for this ${props.doctype}`,
      fieldname: 'name',
    })
  }
  const rows = Array.isArray(tour.steps) ? (tour.steps as TourStep[]) : []
  for (const s of rows) steps.push(s)
  return steps
})

async function loadTour() {
  tourDoc.value = null
  try {
    const tours = await listDocs('Form Tour', {
      filters: [['reference_doctype', '=', props.doctype]],
      limit_page_length: 1,
    })
    const first = tours[0]
    if (first?.name) tourDoc.value = await getDoc('Form Tour', String(first.name))
  } catch {
    tourDoc.value = null
  }
}

function clearTourHighlight() {
  tourHighlighted?.classList.remove('tour-highlight')
  tourHighlighted = null
}

function applyTourStep() {
  clearTourHighlight()
  const step = tourSteps.value[tourIndex.value]
  if (!step?.fieldname || step.fieldname === 'name') return
  const el = document.querySelector<HTMLElement>(
    `[data-fieldname="${CSS.escape(step.fieldname)}"]`,
  )
  if (!el) return
  el.scrollIntoView({ behavior: 'smooth', block: 'center' })
  el.classList.add('tour-highlight')
  tourHighlighted = el
}

function startTour() {
  if (!tourSteps.value.length) return
  tourIndex.value = 0
  tourOpen.value = true
  void nextTick(applyTourStep)
}

function tourNext() {
  if (tourIndex.value < tourSteps.value.length - 1) {
    tourIndex.value++
    void nextTick(applyTourStep)
  }
}

function tourBack() {
  if (tourIndex.value > 0) {
    tourIndex.value--
    void nextTick(applyTourStep)
  }
}

async function endTour(withSave: boolean) {
  tourOpen.value = false
  clearTourHighlight()
  if (withSave && flag(tourDoc.value?.save_on_complete)) await save()
}

async function printPdf() {
  if (!isExisting.value || !props.name) return
  printing.value = true
  try {
    const blob = await downloadPdf(props.doctype, props.name, selectedFormat.value || undefined)
    const url = URL.createObjectURL(blob)
    const link = document.createElement('a')
    link.href = url
    link.download = `${props.doctype}-${props.name}.pdf`
    document.body.appendChild(link)
    link.click()
    link.remove()
    URL.revokeObjectURL(url)
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'PDF generation failed')
  } finally {
    printing.value = false
  }
}

/* ---------------- layout ---------------- */

interface RenderedColumn {
  key: string
  fields: DocField[]
  span: number
}
interface RenderedSection {
  key: string
  label: string
  collapsible: boolean
  collapsibleDependsOn?: string
  columns: RenderedColumn[]
}
interface RenderedTab {
  key: string
  label: string
  sections: RenderedSection[]
}

/// Shared depends_on evaluation: `fn:<event>` reads the event handler's
/// last return value (re-triggered on change below), everything else runs
/// through the same safe expression evaluator as before.
function dependsValue(expr: string): boolean | null {
  // Read the tick so depends_on re-renders when handler results change.
  void scriptTick.value
  const e = expr.trim()
  if (e.startsWith('fn:')) return eventResult(props.doctype, e.slice(3).trim())
  return evalCondition(e, doc.value as Record<string, unknown>)
}

function visible(f: DocField): boolean {
  if (flag(f.hidden)) return false
  if (isLayoutField(f)) return true
  const dep = String(f.depends_on || '').trim()
  if (dep) {
    // A field whose depends_on is false is hidden; unsupported
    // expressions keep it visible (Frappe fallback parity).
    if ((dependsValue(dep) ?? true) === false) return false
  }
  return true
}

function columnSpan(col: FieldColumn): number {
  // A child table spans the full width; so does a column holding one.
  if (col.fields.some((f) => isTableField(f))) return 12
  if (col.fields.length === 0) return 12
  const w = col.width
  if (w === 1) return 12
  if (w === 3) return 4
  return 6
}

const layout = computed<RenderedTab[]>(() => {
  const dtFields = docType.value?.fields ?? []
  // Filter hidden fields upfront so sections without visible fields collapse away.
  const kept = dtFields.filter((f) => isLayoutField(f) || visible(f))
  const tabs = planLayout(kept)

  return tabs.map((t) => ({
    key: t.key,
    label: t.label,
    sections: t.sections
      .map((s) => {
        const cols: RenderedColumn[] = s.columns
          .map((c, i) => {
            const flds = c.fields.filter((f) => visible(f) || isLayoutField(f))
            return { key: `${s.key}-c${i}`, fields: flds, span: flds.length === 0 ? 0 : columnSpan(c) }
          })
          .filter((c) => c.fields.length > 0)
        return { key: s.key, label: s.label, collapsible: s.collapsible, collapsibleDependsOn: s.collapsibleDependsOn, columns: cols }
      })
      .filter((s) => s.columns.length > 0),
  }))
})

const hasTabs = computed(() => (layout.value.length > 1) || (layout.value.length === 1 && !!layout.value[0].label))
const activeLayoutTab = computed(() => layout.value[0] ?? { key: 'x', label: '', sections: [] })
const activeDocTab = ref(0)
watch(layout, () => {
  if (activeDocTab.value >= layout.value.length) activeDocTab.value = 0
})

const collapseInitDone = new Set<string>()
watch(layout, (tabs) => {
  for (const t of tabs) {
    for (const s of t.sections) {
      if (s.collapsibleDependsOn && !collapseInitDone.has(s.key)) {
        collapseInitDone.add(s.key)
        collapsedSections[s.key] =
          evalCondition(s.collapsibleDependsOn, doc.value as Record<string, unknown>) === false
      }
    }
  }
})

/* ---------------- field state helpers ---------------- */

function isReqd(f: DocField): boolean {
  if (flag(f.reqd)) return true
  const m = String(f.mandatory_depends_on || '').trim()
  // Frappe evaluates mandatory_depends_on client-side only; unsupported
  // expressions do not make the field mandatory.
  if (m) return dependsValue(m) === true
  return false
}

function isReadOnly(f: DocField): boolean {
  if (flag(f.read_only)) return true
  const r = String(f.read_only_depends_on || '').trim()
  if (r && dependsValue(r) === true) return true
  if (isReadOnlyDoc.value) return !flag(f.allow_on_submit)
  return false
}

function isTable(f: DocField): boolean {
  return isTableField(f)
}

function tableRows(f: DocField): ChildRow[] {
  const v = doc.value[f.fieldname]
  return Array.isArray(v) ? (v as ChildRow[]) : []
}

function setTableRows(f: DocField, rows: ChildRow[]) {
  doc.value = { ...doc.value, [f.fieldname]: rows }
}

function childMeta(name: string | undefined) {
  if (!name) return undefined
  return getCached(name)
}

function setValue(f: DocField, v: unknown) {
  const prev = doc.value[f.fieldname]
  doc.value = { ...doc.value, [f.fieldname]: v }
  if (fieldErrors[f.fieldname]) delete fieldErrors[f.fieldname]
  void maybeConfirmFetch(f, prev, v)
  if (JSON.stringify(prev) !== JSON.stringify(v)) {
    void fireClientEvent(f.fieldname)
    // Frappe re-evaluates depends_on after every change; fn: expressions
    // read event results, so re-run those events (e.g. fn:gate).
    for (const event of fnEvents(docType.value?.fields ?? [])) {
      void fireClientEvent(event)
    }
  }
}

/* Frappe Desk fetch prompt: when a Link change would alter fetched
   values, confirm before applying them (cancel reverts the link). */
let fetchPromptBusy = false
async function maybeConfirmFetch(f: DocField, prev: unknown, v: unknown) {
  if (fetchPromptBusy || f.fieldtype !== 'Link' || !v) return
  const dt = docType.value
  if (!dt) return
  const dependents = (dt.fields ?? []).filter(
    (x) => x.fetch_from && x.fetch_from.startsWith(`${f.fieldname}.`),
  )
  if (!dependents.length) return
  fetchPromptBusy = true
  try {
    const fetched = await validateLinkAndFetch(
      f.options ?? '',
      String(v),
      dependents.map((x) => ({
        fieldname: x.fieldname,
        source_fieldname: (x.fetch_from ?? '').split('.')[1] ?? '',
      })),
    )
    const changes = dependents.filter(
      (x) => String(fetched[x.fieldname] ?? '') !== String(doc.value[x.fieldname] ?? ''),
    )
    if (!changes.length) return
    const lines = changes
      .map((x) => `${x.label || x.fieldname}: ${toText(doc.value[x.fieldname]) || '-'} -> ${toText(fetched[x.fieldname]) || '-'}`)
      .join('\n')
    if (window.confirm(`This link fetches new values:\n\n${lines}\n\nApply them?`)) {
      const next = { ...doc.value }
      for (const x of changes) next[x.fieldname] = fetched[x.fieldname] ?? null
      doc.value = next
    } else {
      doc.value = { ...doc.value, [f.fieldname]: prev ?? null }
    }
  } catch {
    /* Server-side fetch_from on save still applies the values. */
  } finally {
    fetchPromptBusy = false
  }
}

function fieldValue(f: DocField): unknown {
  const v = doc.value[f.fieldname]
  return v === undefined ? (f.fieldtype === 'Check' ? 0 : null) : v
}

/* ---------------- loading ---------------- */

function seedDefaults(dt: DocType): Doc {
  const seed: Doc = { doctype: dt.name, docstatus: 0 }
  for (const f of dt.fields ?? []) {
    if (isLayoutField(f)) continue
    if (isTableField(f)) {
      seed[f.fieldname] = []
      continue
    }
    if (f.default !== undefined && f.default !== null && f.default !== '') {
      seed[f.fieldname] = f.default
    }
  }
  return seed
}

async function load() {
  loading.value = true
  loadError.value = null
  try {
    const dt = await ensureLoaded(props.doctype)
    docType.value = dt
    void loadPrintFormats()
    void loadTour()

    if (props.isNew || !props.name) {
      isExisting.value = false
      doc.value = seedDefaults(dt)
      // Warm child table metadata
      for (const f of dt.fields ?? []) {
        if (isTableField(f) && f.options) ensureLoaded(String(f.options)).catch(() => undefined)
      }
    } else {
      const d = await getDoc(props.doctype, props.name)
      doc.value = { ...d, docstatus: Number(d.docstatus ?? 0) }
      isExisting.value = true
      for (const f of dt.fields ?? []) {
        if (isTableField(f) && f.options) ensureLoaded(String(f.options)).catch(() => undefined)
        // Ensure child arrays exist so the grid renders.
        if (isTableField(f) && !Array.isArray(doc.value[f.fieldname])) doc.value[f.fieldname] = []
      }
    }
    loadedSnapshot.value = JSON.stringify(doc.value)
    await loadWorkflow()
    // Client Scripts: evaluate once, then setup + refresh (Frappe runs
    // setup at script-manager init and refresh on every form render).
    await loadClientScripts(props.doctype)
    customButtons.value = []
    scriptFlags.disableSave = false
    await fireClientEvent('setup')
    await fireClientEvent('refresh')
    // Populate fn: depends_on results before the first change.
    for (const event of fnEvents(dt.fields ?? [])) {
      await fireClientEvent(event)
    }
  } catch (e) {
    loadError.value = e instanceof ApiError ? e.message : 'Failed to load record'
    toast.error(loadError.value)
  } finally {
    loading.value = false
  }
}

async function loadWorkflow() {
  try {
    workflow.value = await getWorkflowTransitions(
      props.doctype,
      isExisting.value ? props.name : undefined,
    )
  } catch {
    workflow.value = null
  }
}

async function doWorkflow(action: string) {
  if (!props.name || busy.value) return
  busy.value = 'workflow'
  try {
    const fresh = await applyWorkflow(props.doctype, props.name, action)
    doc.value = { ...fresh, docstatus: Number(fresh.docstatus ?? 0) }
    loadedSnapshot.value = JSON.stringify(doc.value)
    versionsLoaded.value = false
    commentsLoaded.value = false
    toast.success(`${action}: ${props.name}`)
    await loadWorkflow()
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Workflow action failed')
  } finally {
    busy.value = null
  }
}

async function duplicate() {
  if (busy.value) return
  if (docType.value?.allow_copy === 0 || docType.value?.allow_copy === false) {
    toast.error('Duplication is not allowed for this DocType')
    return
  }
  busy.value = 'duplicate'
  try {
    const skip = new Set([
      'name', 'doctype', 'creation', 'modified', 'owner', 'modified_by',
      'docstatus', 'amended_from', 'idx',
    ])
    const payload: Doc = {}
    for (const [key, value] of Object.entries(doc.value)) {
      if (!skip.has(key)) payload[key] = value
    }
    payload.doctype = props.doctype
    const created = await createDoc(props.doctype, payload)
    toast.success(`Duplicated as ${created.name}`)
    if (created.name) router.push(paths.docForm(props.doctype, created.name))
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Duplicate failed')
  } finally {
    busy.value = null
  }
}

async function runScheduler() {
  if (busy.value || !doc.value.name) return
  busy.value = 'scheduler'
  try {
    const result = await runScheduledJob(doc.value.name)
    if (result.status === 'Success') toast.success(`Job ran: ${result.details}`)
    else toast.error(`Job failed: ${result.details}`)
    await load()
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Scheduled job failed')
  } finally {
    busy.value = null
  }
}

async function runQueue() {
  if (busy.value || !doc.value.name) return
  busy.value = 'queue'
  try {
    const result = await runQueueJob(doc.value.name)
    if (result.status === 'finished') toast.success('Job finished')
    else if (result.status === 'failed') toast.error(`Job failed: ${result.error ?? 'unknown error'}`)
    else toast.info(`Retry ${result.retry_count} scheduled at ${result.next_run}`)
    await load()
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Queue job failed')
  } finally {
    busy.value = null
  }
}

async function sendMail() {
  if (busy.value || !doc.value.name) return
  busy.value = 'mail'
  try {
    const result = await sendEmail(doc.value.name)
    toast.success(`Email ${result.status.toLowerCase()}`)
    await load()
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Email send failed')
  } finally {
    busy.value = null
  }
}

async function loadVersions(force = false) {
  if (!isExisting.value || !props.name) return
  if (versionsLoaded.value && !force) return
  versionsLoading.value = true
  try {
    versions.value = await listVersions(props.doctype, props.name)
    versionsLoaded.value = true
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Failed to load versions')
  } finally {
    versionsLoading.value = false
  }
}

async function loadComments(force = false) {
  if (!isExisting.value || !props.name) return
  if (commentsLoaded.value && !force) return
  commentsLoading.value = true
  try {
    docInfo.value = await getDocInfo(props.doctype, props.name)
    commentsLoaded.value = true
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Failed to load activity')
  } finally {
    commentsLoading.value = false
  }
}

async function postComment() {
  const content = commentText.value.trim()
  if (!content || !props.name || commentPosting.value) return
  commentPosting.value = true
  try {
    await addComment(props.doctype, props.name, content)
    commentText.value = ''
    await loadComments(true)
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Failed to post comment')
  } finally {
    commentPosting.value = false
  }
}

const tags = computed(() => docInfo.value?.tags ?? [])
const assignments = computed(() => docInfo.value?.assignments ?? [])

async function addDocTag() {
  const tag = tagInput.value.trim()
  if (!tag || !props.name || tagBusy.value) return
  tagBusy.value = true
  try {
    await addTag(props.doctype, props.name, tag)
    tagInput.value = ''
    await loadComments(true)
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Failed to add tag')
  } finally {
    tagBusy.value = false
  }
}

async function removeDocTag(tag: string) {
  if (!props.name || tagBusy.value) return
  tagBusy.value = true
  try {
    await removeTag(props.doctype, props.name, tag)
    await loadComments(true)
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Failed to remove tag')
  } finally {
    tagBusy.value = false
  }
}

async function submitAssignment() {
  const email = assigneeInput.value.trim()
  if (!email || !props.name || assignBusy.value) return
  assignBusy.value = true
  try {
    await assignTo(props.doctype, props.name, [email])
    assigneeInput.value = ''
    await loadComments(true)
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Failed to assign')
  } finally {
    assignBusy.value = false
  }
}

async function removeAssignee(assignment: DocAssignment) {
  const email = assignment.allocated_to
  if (!email || !props.name || assignBusy.value) return
  assignBusy.value = true
  try {
    await removeAssignment(props.doctype, props.name, [email])
    await loadComments(true)
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Failed to remove assignment')
  } finally {
    assignBusy.value = false
  }
}

interface ActivityItem {
  key: string
  kind: 'comment' | 'version'
  author: string
  creation?: string
  body?: string
  summary?: VersionSummary
}

const activity = computed<ActivityItem[]>(() => {
  const info = docInfo.value
  if (!info) return []
  const items: ActivityItem[] = []
  for (const c of info.comments as DocComment[]) {
    items.push({
      key: `c:${c.name ?? c.creation ?? items.length}`,
      kind: 'comment',
      author: c.comment_by || c.owner || c.comment_email || 'Unknown',
      creation: c.creation,
      body: c.content ?? '',
    })
  }
  for (const v of info.versions) {
    items.push({
      key: `v:${v.name}`,
      kind: 'version',
      author: v.owner || 'Unknown',
      creation: v.creation,
      summary: versionSummary(v),
    })
  }
  items.sort((a, b) => String(b.creation || '').localeCompare(String(a.creation || '')))
  return items
})

watch(tab, (t) => {
  if (t === 'versions') loadVersions()
  if (t === 'comments') loadComments()
})

/* ---------------- payload ---------------- */

/** Only send editable data fields (plus identity fields) — never layout or read-only system fields. */
function buildPayload(): Doc {
  const dt = docType.value
  const out: Doc = { doctype: props.doctype }
  if (!dt) return out

  if (isExisting.value && props.name) out.name = props.name

  for (const f of dt.fields ?? []) {
    if (isLayoutField(f)) continue
    if (['HTML', 'Heading', 'Button'].includes(f.fieldtype)) continue
    if (f.fieldtype === 'Fold') continue
    // Read-only fields belonging to a submitted doc are server-managed.
    if (isReadOnlyDoc.value && isReadOnly(f) && !flag(f.allow_on_submit)) continue
    if (flag(f.read_only)) continue

    const v = doc.value[f.fieldname]

    if (isTableField(f)) {
      const rows = Array.isArray(v) ? (v as ChildRow[]) : []
      out[f.fieldname] = rows.map((r, idx) => {
        const row: ChildRow = { ...r, doctype: String(f.options || r.doctype || '') }
        // strip UI-only keys, keep stored fields
        delete row.__ui
        if (row.docstatus === undefined) row.docstatus = 0
        row.idx = idx + 1
        return row
      })
      continue
    }

    if (f.fieldtype === 'Check') {
      out[f.fieldname] = v === 1 || v === true || v === '1' ? 1 : 0
      continue
    }

    if (v === undefined) {
      out[f.fieldname] = null
      continue
    }
    out[f.fieldname] = v
  }
  return out
}

function validate(): boolean {
  for (const k of Object.keys(fieldErrors)) delete fieldErrors[k]
  let ok = true
  for (const f of dataFields.value) {
    if (!visible(f) || isReadOnly(f) || isTable(f)) continue
    if (!isReqd(f)) continue
    const v = doc.value[f.fieldname]
    const empty = v === null || v === undefined || v === '' || (Array.isArray(v) && v.length === 0)
    if (empty) {
      fieldErrors[f.fieldname] = 'This field is required.'
      ok = false
    }
  }
  if (!ok) toast.warning('Please fill the required fields')
  return ok
}

async function refreshAfter(action: () => Promise<Doc>) {
  const fresh = await action()
  if (fresh && typeof fresh === 'object' && (fresh as Doc).name) {
    doc.value = { ...(fresh as Doc), docstatus: Number((fresh as Doc).docstatus ?? 0) }
  } else if (props.name) {
    const d = await getDoc(props.doctype, props.name)
    doc.value = { ...d, docstatus: Number(d.docstatus ?? 0) }
  }
  loadedSnapshot.value = JSON.stringify(doc.value)
  versionsLoaded.value = false
  commentsLoaded.value = false
  await loadWorkflow()
  await fireClientEvent('refresh')
}

/* ---- DocType Actions + connections (Frappe meta.actions/links) ---- */

interface DocTypeActionRow {
  label?: string
  group?: string
  action_type?: string
  action?: string
  hidden?: number | boolean
}

interface DocTypeLinkRow {
  link_doctype?: string
  link_fieldname?: string
  group?: string
  hidden?: number | boolean
  is_child_table?: number | boolean
  table_fieldname?: string
}

const dtActions = computed<DocTypeActionRow[]>(() => {
  const raw = docType.value?.actions
  return Array.isArray(raw)
    ? (raw as DocTypeActionRow[]).filter((a) => a?.label && a?.action && !a.hidden)
    : []
})

const dtLinks = computed<DocTypeLinkRow[]>(() => {
  const raw = docType.value?.links
  return Array.isArray(raw)
    ? (raw as DocTypeLinkRow[]).filter((l) => l?.link_doctype && !l.hidden)
    : []
})

async function executeAction(a: DocTypeActionRow) {
  const label = a.label || 'Action'
  if (a.action_type === 'Route') {
    const target = a.action || ''
    if (target.startsWith('List/')) router.push(paths.docList(target.slice(5)))
    else if (target.startsWith('Form/')) {
      const parts = target.split('/')
      const dtName = parts[1] || ''
      if (!dtName) return
      router.push(parts[2] ? paths.docForm(dtName, parts[2]) : paths.docNew(dtName))
    } else if (target.startsWith('/')) router.push(target)
    else toast.info(`Route not supported: ${target}`)
    return
  }
  runningAction.value = label
  try {
    // Frappe execute_action: Server Action xcall with {doc}; a returned
    // document is synced into the local form (unsaved), not reloaded.
    const result = await callMethod(a.action || '', { doc: buildPayload() })
    if (result && typeof result === 'object' && (result as Record<string, unknown>).doctype) {
      doc.value = { ...doc.value, ...(result as Record<string, unknown>) }
    }
    toast.success(`${label} Complete`)
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : `${label} failed`)
  } finally {
    runningAction.value = ''
  }
}

interface ConnectionEntry {
  label: string
  target: string
  count: number | null
}

const linkCounts = ref<ConnectionEntry[]>([])

async function loadLinkCounts() {
  linkCounts.value = []
  if (!props.name || !docType.value || !dtLinks.value.length) return
  const out: ConnectionEntry[] = []
  for (const l of dtLinks.value) {
    const target = l.link_doctype || ''
    const label = l.group || target
    try {
      let count: number | null = null
      if (l.is_child_table && l.table_fieldname) {
        count = await getCount(target, [
          ['parentfield', '=', l.table_fieldname],
          ['parent', '=', props.name],
        ])
      } else {
        let field = l.link_fieldname || ''
        if (!field) {
          const tm = await ensureLoaded(target).catch(() => null)
          field =
            tm?.fields?.find((f) => f.fieldtype === 'Link' && f.options === props.doctype)
              ?.fieldname || ''
        }
        if (field) count = await getCount(target, [[field, '=', props.name]])
      }
      out.push({ label, target, count })
    } catch {
      out.push({ label, target, count: null })
    }
  }
  linkCounts.value = out
}

watch([isExisting, docType], () => {
  void loadLinkCounts()
})

function promptForName(): Promise<string | null> {
  pendingName.value = ''
  namePromptOpen.value = true
  return new Promise((resolve) => {
    namePromptResolve = resolve
  })
}

function settleNamePrompt(v: string | null) {
  namePromptOpen.value = false
  const resolve = namePromptResolve
  namePromptResolve = null
  resolve?.(v)
}

function confirmNamePrompt() {
  const n = pendingName.value.trim()
  settleNamePrompt(n || null)
}

async function save() {
  if (isReadOnlyDoc.value) {
    toast.info('Submitted documents are read-only. Cancel it to make changes.')
    return
  }
  if (!validate()) return
  saving.value = true
  try {
    const payload = buildPayload()
    if (isExisting.value && props.name) {
      await refreshAfter(() => updateDoc(props.doctype, props.name!, payload))
      toast.success(`${props.name} saved`)
    } else {
      let created
      try {
        created = await createDoc(props.doctype, payload)
      } catch (e) {
        // `prompt` autoname: Frappe asks the user for the document name.
        if (e instanceof ApiError && e.message.includes('Please set the document name')) {
          const n = await promptForName()
          if (!n) throw e
          payload.name = n
          created = await createDoc(props.doctype, payload)
        } else {
          throw e
        }
      }
      const newName = created?.name
      toast.success(`${newName || props.doctype} created`)
      if (newName) {
        isExisting.value = true
        router.replace(paths.docForm(props.doctype, newName))
        // Ensure child metadata remains, then load the canonical doc.
        await load()
      } else {
        await load()
      }
    }
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Failed to save')
  } finally {
    saving.value = false
  }
}

async function doSubmit() {
  if (!props.name) return
  const requiredOk = validate()
  if (!requiredOk) return
  busy.value = 'submit'
  try {
    // Persist latest edits first, then submit (matching Desk behaviour).
    const payload = buildPayload()
    await updateDoc(props.doctype, props.name, payload)
    await refreshAfter(() => submitDoc(props.doctype, props.name!))
    toast.success(`${props.name} submitted`)
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Failed to submit')
  } finally {
    busy.value = null
  }
}

async function doCancel() {
  if (!props.name) return
  if (!window.confirm(`Cancel ${props.name}? Cancelled documents can be amended later.`)) return
  busy.value = 'cancel'
  try {
    await refreshAfter(() => cancelDoc(props.doctype, props.name!))
    toast.success(`${props.name} cancelled`)
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Failed to cancel')
  } finally {
    busy.value = null
  }
}

async function doDelete() {
  if (!props.name) return
  if (!window.confirm(`Delete ${props.name}? This cannot be undone.`)) return
  busy.value = 'delete'
  try {
    await deleteDoc(props.doctype, props.name)
    toast.success(`${props.name} deleted`)
    router.push(paths.docList(props.doctype))
  } catch (e) {
    toast.error(e instanceof ApiError ? e.message : 'Failed to delete')
  } finally {
    busy.value = null
  }
}

/* ---------------- versions ---------------- */

interface VersionSummary {
  added: string[]
  changed: string[]
  removed: string[]
  raw: Record<string, unknown> | null
}

function parseVersionData(v: Version): VersionSummary {
  let raw: Record<string, unknown> | null = null
  if (typeof v.data === 'string') {
    try {
      const parsed = JSON.parse(v.data)
      raw = parsed && typeof parsed === 'object' ? (parsed as Record<string, unknown>) : null
    } catch {
      raw = null
    }
  } else if (v.data && typeof v.data === 'object') {
    raw = v.data as Record<string, unknown>
  }
  if (!raw) return { added: [], changed: [], removed: [], raw: null }

  const keys = (x: unknown): string[] => (Array.isArray(x) ? x.map((k) => String(k)) : x && typeof x === 'object' ? Object.keys(x) : [])
  const changed = keys(raw.changed)
  const added = keys(raw.added)
  const removed = keys(raw.removed)
  if (changed.length === 0 && added.length === 0 && removed.length === 0) {
    // Some backends store the full doc snapshot instead of a diff.
    const snapshotKeys = Object.keys(raw).filter((k) => !['name', 'doctype', 'modified', 'creation', 'owner', 'modified_by', 'idx', 'docstatus'].includes(k))
    return { added: [], changed: snapshotKeys.slice(0, 8), removed: [], raw }
  }
  return { added, changed, removed, raw }
}

function versionSummary(v: Version): VersionSummary {
  return parseVersionData(v)
}

const breadcrumbs = computed(() => [
  { label: 'DocTypes', to: '/doctypes' },
  { label: props.doctype, to: `/doctypes/${props.doctype}` },
  { label: isExisting.value ? String(props.name) : 'New' },
])

const statusKind = computed<'draft' | 'submitted' | 'cancelled'>(() =>
  docstatus.value === 1 ? 'submitted' : docstatus.value === 2 ? 'cancelled' : 'draft',
)

function openList() {
  router.push(paths.docList(props.doctype))
}

/** Static class maps — Tailwind cannot see dynamically concatenated class names. */
const COL_SPAN: Record<number, string> = {
  1: 'md:col-span-1',
  2: 'md:col-span-2',
  3: 'md:col-span-3',
  4: 'md:col-span-4',
  5: 'md:col-span-5',
  6: 'md:col-span-6',
  7: 'md:col-span-7',
  8: 'md:col-span-8',
  9: 'md:col-span-9',
  10: 'md:col-span-10',
  11: 'md:col-span-11',
  12: 'md:col-span-12',
}
function spanClass(span: number): string {
  return COL_SPAN[span] ?? 'md:col-span-6'
}

function htmlFieldSpan(span: number): string {
  return span >= 12 ? 'md:col-span-12' : spanClass(span)
}

function handleRealtime(event: RealtimeEvent) {
  if (event.event !== 'doc_update') return
  if (!isExisting.value || !props.name) return
  if ((event.doctype ?? '').toLowerCase() !== props.doctype.toLowerCase()) return
  if (event.name !== props.name) return
  if (!['update', 'submit', 'cancel'].includes(event.action ?? '')) return
  void softReload()
}

async function softReload() {
  if (loading.value || saving.value || busy.value || !props.name) return
  // Never clobber unsaved edits made in this form.
  if (JSON.stringify(doc.value) !== loadedSnapshot.value) return
  try {
    const fresh = await getDoc(props.doctype, props.name)
    doc.value = { ...fresh, docstatus: Number(fresh.docstatus ?? 0) }
    loadedSnapshot.value = JSON.stringify(doc.value)
  } catch {
    /* deleted or renamed elsewhere; leave the screen as-is */
  }
  versionsLoaded.value = false
  commentsLoaded.value = false
}

let unsubscribeEvents: (() => void) | null = null
onMounted(() => {
  unsubscribeEvents = subscribeEvents(handleRealtime)
})
onUnmounted(() => {
  unsubscribeEvents?.()
  unsubscribeEvents = null
})

/* Keyboard-first form work (TrailBase borrow): Ctrl/Cmd+S saves from
   anywhere in the form, matching Desk expectations; the browser's own
   save-page dialog is suppressed while a document form is mounted. */
function onFormKeydown(ev: KeyboardEvent) {
  if ((ev.ctrlKey || ev.metaKey) && ev.key.toLowerCase() === 's') {
    ev.preventDefault()
    void save()
  }
}
onMounted(() => window.addEventListener('keydown', onFormKeydown))
onUnmounted(() => window.removeEventListener('keydown', onFormKeydown))

onMounted(load)
watch(
  () => [props.doctype, props.name],
  () => {
    isExisting.value = false
    versionsLoaded.value = false
    versions.value = []
    commentsLoaded.value = false
    docInfo.value = null
    commentText.value = ''
    tagInput.value = ''
    assigneeInput.value = ''
    tab.value = 'details'
    load()
  },
)
</script>

<template>
  <div>
    <PageHeader :title="displayName" :breadcrumbs="breadcrumbs" :subtitle="titleValue && titleValue !== displayName ? titleValue : undefined">
      <template #badges>
        <StatusPill :kind="statusKind" :label="docstatusLabel(docstatus)" />
        <StatusPill v-if="workflow?.state" kind="blue" :dot="false" :label="`Workflow: ${workflow.state}`" />
        <span v-if="seenBy.length" class="flex items-center -space-x-1" :title="__('Seen by')">
          <span
            v-for="email in seenBy.slice(0, 5)"
            :key="email"
            class="flex size-5 items-center justify-center rounded-full border border-surface-base bg-surface-gray-4 text-[9px] font-semibold text-ink-gray-8"
            :title="email"
          >{{ seenInitials(email) }}</span>
          <span
            v-if="seenBy.length > 5"
            class="flex size-5 items-center justify-center rounded-full border border-surface-base bg-surface-gray-3 text-[9px] font-semibold text-ink-gray-7"
            :title="seenBy.slice(5).join(', ')"
          >+{{ seenBy.length - 5 }}</span>
        </span>
      </template>
      <template #actions>
        <Button theme="gray" variant="subtle" size="sm" icon-left="lucide-list" :label="__('View List')" @click="openList" />
        <select
          v-if="isExisting && printFormats.length"
          v-model="selectedFormat"
          class="h-7 min-w-[150px] rounded-4 border border-outline-gray-2 bg-surface-base px-2 text-sm text-ink-gray-8 outline-none focus:border-outline-gray-4"
          :title="__('Print format')"
        >
          <option value="">{{ __('Default format') }}</option>
          <option v-for="pf in printFormats" :key="String(pf.name)" :value="String(pf.name)">
            {{ pf.name }}
          </option>
        </select>
        <Button
          v-if="isExisting"
          theme="gray"
          variant="subtle"
          size="sm"
          icon-left="lucide-eye"
          :label="__('Preview')"
          :loading="previewLoading"
          @click="previewPdf"
        />
        <Button
          v-if="tourDoc && tourSteps.length"
          theme="gray"
          variant="subtle"
          size="sm"
          icon-left="lucide-compass"
          :label="__('Tour')"
          @click="startTour"
        />
        <Button
          v-if="isExisting"
          theme="gray"
          variant="subtle"
          size="sm"
          icon-left="lucide-file-text"
          :label="__('PDF')"
          :loading="printing"
          @click="printPdf"
        />
        <Button
          v-if="isExisting"
          theme="red"
          variant="subtle"
          size="sm"
          icon-left="lucide-trash-2"
          :label="__('Delete')"
          :disabled="docstatus === 1"
          :loading="busy === 'delete'"
          :title="docstatus === 1 ? 'Cannot delete a submitted document' : 'Delete'"
          @click="doDelete"
        />
        <Button
          v-for="wf in workflow?.actions ?? []"
          :key="wf.action"
          theme="gray"
          variant="solid"
          size="sm"
          icon-left="lucide-send"
          :label="wf.action"
          :loading="busy === 'workflow'"
          @click="doWorkflow(wf.action)"
        />
        <Button
          v-if="isExisting && docType?.allow_copy !== 0 && docType?.allow_copy !== false"
          theme="gray"
          variant="subtle"
          size="sm"
          icon-left="lucide-copy"
          :label="__('Duplicate')"
          :loading="busy === 'duplicate'"
          @click="duplicate"
        />
        <Button
          v-if="isExisting && flag(docType?.allow_auto_repeat)"
          theme="gray"
          variant="subtle"
          size="sm"
          icon-left="lucide-repeat"
          :label="__('Auto Repeat')"
          @click="makeAutoRepeat"
        />
        <Button
          v-for="b in customButtons"
          :key="b.label"
          theme="gray"
          variant="subtle"
          size="sm"
          icon-left="lucide-wand-2"
          :label="b.label"
          @click="b.action"
        />
        <Button
          v-if="isExisting && doctype === 'Scheduled Job Type'"
          theme="gray"
          variant="subtle"
          size="sm"
          icon-left="lucide-play"
          :label="__('Run Now')"
          :loading="busy === 'scheduler'"
          @click="runScheduler"
        />
        <Button
          v-if="isExisting && doctype === 'RQ Job'"
          theme="gray"
          variant="subtle"
          size="sm"
          icon-left="lucide-play"
          :label="__('Run Now')"
          :loading="busy === 'queue'"
          @click="runQueue"
        />
        <Button
          v-if="isExisting && doctype === 'Email Queue'"
          theme="gray"
          variant="subtle"
          size="sm"
          icon-left="lucide-send"
          :label="__('Send Now')"
          :loading="busy === 'mail'"
          @click="sendMail"
        />
        <Button
          v-if="submittable && isExisting && docstatus === 0"
          theme="gray"
          variant="solid"
          size="sm"
          icon-left="lucide-send"
          :label="__('Submit')"
          :loading="busy === 'submit'"
          @click="doSubmit"
        />
        <Button
          v-if="submittable && isExisting && docstatus === 1"
          theme="gray"
          variant="subtle"
          size="sm"
          icon-left="lucide-x"
          :label="__('Cancel Document')"
          :loading="busy === 'cancel'"
          @click="doCancel"
        />
        <Button
          theme="gray"
          variant="solid"
          size="sm"
          icon-left="lucide-check"
          :label="__('Save', 'form')"
          title="Ctrl+S"
          :loading="saving"
          :disabled="isReadOnlyDoc || scriptFlags.disableSave"
          @click="save"
        />
      </template>
      <template #tabs>
        <div class="flex gap-1">
          <button
            :class="[
              '-mb-px border-b-2 px-3 py-2 text-sm font-medium transition-colors',
              tab === 'details' ? 'border-outline-gray-4 text-ink-gray-9' : 'border-transparent text-ink-gray-5 hover:border-outline-gray-2 hover:text-ink-gray-8',
            ]"
            @click="tab = 'details'"
          >
            Details
          </button>
          <button
            v-if="isExisting"
            :class="[
              '-mb-px border-b-2 px-3 py-2 text-sm font-medium transition-colors',
              tab === 'versions' ? 'border-outline-gray-4 text-ink-gray-9' : 'border-transparent text-ink-gray-5 hover:border-outline-gray-2 hover:text-ink-gray-8',
            ]"
            @click="tab = 'versions'"
          >
            Versions
          </button>
          <button
            v-if="isExisting"
            :class="[
              '-mb-px border-b-2 px-3 py-2 text-sm font-medium transition-colors',
              tab === 'comments' ? 'border-outline-gray-4 text-ink-gray-9' : 'border-transparent text-ink-gray-5 hover:border-outline-gray-2 hover:text-ink-gray-8',
            ]"
            @click="tab = 'comments'"
          >
            Activity
          </button>
        </div>
      </template>
    </PageHeader>

    <div class="mx-auto w-full max-w-[1400px] px-6 py-5">
      <div v-if="loading" class="flex items-center gap-2 py-16 text-sm text-ink-gray-5">
        <svg class="animate-spin" width="14" height="14" viewBox="0 0 24 24" fill="none">
          <circle cx="12" cy="12" r="9" stroke="currentColor" stroke-width="3" opacity="0.25" />
          <path d="M21 12a9 9 0 0 0-9-9" stroke="currentColor" stroke-width="3" stroke-linecap="round" />
        </svg>
        Loading record…
      </div>

      <div v-else-if="loadError" class="flex flex-col items-center gap-3 py-16 text-center">
        <div class="flex h-10 w-10 items-center justify-center rounded-full bg-surface-red-1 text-ink-red-7">
          <span class="lucide-triangle-alert size-5" />
        </div>
        <p class="text-sm font-medium text-ink-gray-8">{{ __('Could not load record') }}</p>
        <p class="max-w-md text-sm text-ink-gray-5">{{ loadError }}</p>
        <div class="flex gap-2">
          <Button theme="gray" variant="outline" size="sm" icon-left="lucide-refresh-cw" :label="__('Retry')" @click="load" />
          <Button theme="gray" variant="ghost" size="sm" :label="__('Back to list')" @click="openList" />
        </div>
      </div>

      <!-- ============ DETAILS ============ -->
      <template v-else-if="tab === 'details'">
        <div v-if="isReadOnlyDoc" class="mb-4 flex items-start gap-2.5 rounded-6 border border-outline-amber-2 bg-surface-amber-1 px-3.5 py-2.5 text-sm text-ink-amber-7">
          <span class="mt-0.5"><span class="lucide-lock size-3.5" /></span>
          <span>{{ __('This document is') }} <b>{{ __('Submitted') }}</b> {{ __('and is read-only. Use “Cancel Document” to revert it.') }}</span>
        </div>

        <div v-if="dtActions.length" class="mb-4 flex flex-wrap items-center gap-2">
          <Button
            v-for="a in dtActions"
            :key="a.label"
            theme="gray"
            variant="outline"
            size="sm"
            :label="a.label"
            :loading="runningAction === a.label"
            :disabled="!!runningAction"
            @click="executeAction(a)"
          />
        </div>

        <!-- meta strip -->
        <div v-if="isExisting" class="mb-4 flex flex-wrap gap-x-6 gap-y-1 text-xs text-ink-gray-5">
          <span>{{ __('Owner') }} <span class="text-ink-gray-7">{{ doc.owner || '—' }}</span></span>
          <span>{{ __('Created') }} <span class="tabular-nums text-ink-gray-7">{{ formatDateTime(doc.creation) || '—' }}</span></span>
          <span>{{ __('Modified') }} <span class="tabular-nums text-ink-gray-7">{{ formatDateTime(doc.modified) || '—' }}</span></span>
          <span v-if="doc.amended_from">{{ __('Amended from') }} <span class="font-mono text-ink-gray-7">{{ doc.amended_from }}</span></span>
        </div>

        <div v-if="hasTabs" class="mb-3 flex flex-wrap gap-1 overflow-x-auto border-b border-outline-gray-1">
          <button
            v-for="(t, ti) in layout"
            :key="t.key"
            :class="[
              '-mb-px whitespace-nowrap border-b-2 px-3 py-1.5 text-sm font-medium transition-colors',
              activeDocTab === ti ? 'border-outline-gray-4 text-ink-gray-9' : 'border-transparent text-ink-gray-5 hover:text-ink-gray-8',
            ]"
            @click="activeDocTab = ti"
          >
            {{ t.label || 'Details' }}
          </button>
        </div>

        <div class="space-y-4">
          <div v-for="(t, ti) in layout" v-show="!hasTabs || activeDocTab === ti" :key="t.key" class="layout-tab-panel space-y-4">
            <section
              v-for="s in t.sections"
              :key="s.key"
              class="overflow-hidden rounded-8 border border-outline-gray-1 bg-surface-base"
            >
              <header
                v-if="s.label || s.collapsible"
                class="flex items-center justify-between border-b border-outline-gray-1 bg-surface-gray-1 px-4 py-2"
                :class="s.collapsible ? 'cursor-pointer select-none' : ''"
                @click="s.collapsible && (collapsedSections[s.key] = !collapsedSections[s.key])"
              >
                <h3 class="text-xs font-medium uppercase tracking-wide text-ink-gray-5">{{ s.label || 'Details' }}</h3>
                <button
                  v-if="s.collapsible"
                  class="rounded-4 p-0.5 text-ink-gray-5 hover:text-ink-gray-8"
                  :aria-expanded="!collapsedSections[s.key]"
                >
                  <span :class="collapsedSections[s.key] ? 'lucide-chevron-right' : 'lucide-chevron-down'" class="size-3.5" />
                </button>
              </header>

              <div
                v-show="!s.collapsible || !collapsedSections[s.key]"
                class="grid grid-cols-1 gap-x-8 gap-y-3.5 px-4 py-4 md:grid-cols-12"
              >
                <template v-for="col in s.columns" :key="col.key">
                  <template v-for="f in col.fields" :key="f.fieldname">
                    <!-- HTML / Heading -->
                    <div v-if="f.fieldtype === 'HTML'" :class="['min-w-0 text-sm text-ink-gray-7', htmlFieldSpan(col.span)]">
                      <div v-html="String(f.options || '')" />
                    </div>
                    <div v-else-if="f.fieldtype === 'Heading'" class="md:col-span-12 border-b border-outline-gray-1 pb-1 pt-1">
                      <span class="text-sm font-semibold text-ink-gray-9">{{ f.label }}</span>
                    </div>

                    <!-- Child table spans full width -->
                    <div v-else-if="isTable(f)" class="md:col-span-12">
                      <ChildTable
                        :field="f"
                        :model-value="tableRows(f)"
                        :child-meta="childMeta(String(f.options || ''))"
                        :disabled="isReadOnly(f)"
                        @update:model-value="(rows: ChildRow[]) => setTableRows(f, rows)"
                      />
                    </div>

                    <div v-else :data-fieldname="f.fieldname" :class="['min-w-0', spanClass(col.span === 12 ? 6 : col.span)]">
                      <label
                        :class="[
                          'mb-1 flex items-center gap-1 text-xs',
                          flag(f.bold) ? 'font-semibold text-ink-gray-8' : 'font-medium text-ink-gray-5',
                        ]"
                      >
                        <span class="truncate">{{ f.label || f.fieldname }}</span>
                        <span v-if="isReqd(f)" class="text-ink-red-7">*</span>
                        <span v-if="f.fieldtype === 'Link' && f.options" class="ml-auto shrink-0 text-xs font-normal text-ink-gray-4">→ {{ f.options }}</span>
                      </label>
                      <DocFieldInput
                        :field="f"
                        :model-value="fieldValue(f)"
                        :disabled="isReadOnly(f)"
                        :error="fieldErrors[f.fieldname]"
                        :doctype="props.doctype"
                        :docname="attachTarget"
                        @update:model-value="(v: unknown) => setValue(f, v)"
                      />
                      <p v-if="fieldErrors[f.fieldname]" class="mt-1 text-xs text-ink-red-7">{{ fieldErrors[f.fieldname] }}</p>
                      <p v-else-if="f.description" class="mt-1 text-xs text-ink-gray-4">{{ f.description }}</p>
                    </div>
                  </template>
                </template>
              </div>
            </section>
          </div>

          <div v-if="activeLayoutTab.sections.length === 0" class="rounded-8 border border-outline-gray-1 bg-surface-base px-6 py-12 text-center text-sm text-ink-gray-5">
            This DocType has no fields defined yet.
            <RouterLink :to="`/doctypes/${doctype}`" class="ml-1 text-ink-gray-9 underline hover:text-ink-gray-7">{{ __('Add fields in the builder') }}</RouterLink>.
          </div>
        </div>

        <div v-if="linkCounts.length" class="mt-5 rounded-8 border border-outline-gray-1 bg-surface-base px-4 py-3">
          <h3 class="text-sm font-semibold text-ink-gray-8">{{ __('Connections') }}</h3>
          <div class="mt-2 flex flex-wrap gap-2">
            <button
              v-for="c in linkCounts"
              :key="c.label + c.target"
              type="button"
              class="inline-flex items-center gap-1.5 rounded-full border border-outline-gray-2 bg-surface-gray-2 px-2.5 py-1 text-xs font-medium text-ink-gray-8 hover:border-outline-gray-3"
              @click="router.push(paths.docList(c.target))"
            >
              {{ c.label }}
              <span class="rounded-full bg-surface-base px-1.5 py-px text-[11px] tabular-nums text-ink-gray-7">{{ c.count ?? '—' }}</span>
            </button>
          </div>
        </div>

        <div class="mt-5 flex items-center justify-end gap-2">
          <Button theme="gray" variant="outline" size="sm" :label="__('Back to List')" @click="openList" />
          <Button theme="gray" variant="solid" size="sm" :label="__('Save', 'form')" :loading="saving" :disabled="isReadOnlyDoc || scriptFlags.disableSave" @click="save" />
        </div>
      </template>

      <!-- ============ ACTIVITY (comments + timeline) ============ -->
      <template v-else-if="tab === 'comments'">
        <div class="rounded-8 border border-outline-gray-1 bg-surface-base">
          <div class="space-y-3 border-b border-outline-gray-1 px-4 py-3">
            <div class="flex flex-wrap items-center gap-1.5">
              <span class="mr-1 text-xs font-medium text-ink-gray-5">{{ __('Tags') }}</span>
              <span
                v-for="tag in tags"
                :key="tag"
                class="inline-flex items-center gap-1 rounded-full bg-surface-blue-1 px-2 py-0.5 text-xs font-medium text-ink-blue-7"
              >
                {{ tag }}
                <button class="text-ink-blue-6 hover:text-ink-blue-8" type="button" :disabled="tagBusy" @click="removeDocTag(tag)">×</button>
              </span>
              <input
                v-model="tagInput"
                :placeholder="__('Add tag…')"
                class="w-28 rounded-4 border border-outline-gray-2 bg-surface-base px-2 py-1 text-xs text-ink-gray-8 outline-none focus:border-outline-gray-4"
                :disabled="tagBusy"
                @keydown.enter.prevent="addDocTag"
              />
            </div>
            <div class="flex flex-wrap items-center gap-1.5">
              <span class="mr-1 text-xs font-medium text-ink-gray-5">{{ __('Assigned to') }}</span>
              <span
                v-for="assignment in assignments"
                :key="assignment.name"
                class="inline-flex items-center gap-1 rounded-full bg-surface-gray-2 px-2 py-0.5 text-xs text-ink-gray-7"
              >
                {{ assignment.allocated_to }}
                <span class="text-[10px] uppercase text-ink-gray-4">{{ assignment.status }}</span>
                <button class="text-ink-gray-4 hover:text-ink-red-7" type="button" :disabled="assignBusy" @click="removeAssignee(assignment)">×</button>
              </span>
              <span v-if="!assignments.length" class="text-xs text-ink-gray-4">{{ __('Nobody yet') }}</span>
              <input
                v-model="assigneeInput"
                type="email"
                :placeholder="__('Assign to email…')"
                class="w-44 rounded-4 border border-outline-gray-2 bg-surface-base px-2 py-1 text-xs text-ink-gray-8 outline-none focus:border-outline-gray-4"
                :disabled="assignBusy"
                @keydown.enter.prevent="submitAssignment"
              />
            </div>
          </div>

          <div class="border-b border-outline-gray-1 px-4 py-3">
            <label class="mb-1.5 block text-xs font-medium text-ink-gray-5" for="comment-box">{{ __('Add a comment') }}</label>
            <textarea
              id="comment-box"
              v-model="commentText"
              rows="3"
              :placeholder="__('Write a comment…')"
              class="w-full resize-y rounded-6 border border-outline-gray-2 bg-surface-base px-3 py-2 text-sm text-ink-gray-9 outline-none focus:border-outline-gray-4 disabled:opacity-60"
              :disabled="commentPosting"
              @keydown.ctrl.enter="postComment"
            />
            <div class="mt-2 flex items-center justify-between">
              <span class="text-xs text-ink-gray-4">{{ __('Ctrl+Enter to post') }}</span>
              <Button theme="gray" variant="solid" size="sm" :label="__('Comment')" :loading="commentPosting" :disabled="!commentText.trim()" @click="postComment" />
            </div>
          </div>

          <div v-if="commentsLoading" class="flex items-center gap-2 px-4 py-10 text-sm text-ink-gray-5">
            <svg class="animate-spin" width="14" height="14" viewBox="0 0 24 24" fill="none">
              <circle cx="12" cy="12" r="9" stroke="currentColor" stroke-width="3" opacity="0.25" />
              <path d="M21 12a9 9 0 0 0-9-9" stroke="currentColor" stroke-width="3" stroke-linecap="round" />
            </svg>
            Loading activity…
          </div>
          <div v-else-if="activity.length === 0" class="flex flex-col items-center gap-2 px-6 py-14 text-center">
            <div class="flex h-10 w-10 items-center justify-center rounded-8 bg-surface-gray-2 text-ink-gray-6">
              <span class="lucide-message-square size-5" />
            </div>
            <p class="text-sm font-medium text-ink-gray-8">{{ __('No activity yet') }}</p>
            <p class="max-w-sm text-sm text-ink-gray-5">{{ __('Comments and field changes on this document will appear here.') }}</p>
          </div>
          <ol v-else class="divide-y divide-outline-gray-1">
            <li v-for="item in activity" :key="item.key" class="flex gap-3 px-4 py-3">
              <span class="mt-0.5 flex h-6 w-6 shrink-0 items-center justify-center rounded-full bg-surface-gray-2 text-[10px] font-semibold text-ink-gray-7">
                {{ item.author.slice(0, 1).toUpperCase() }}
              </span>
              <div class="min-w-0 flex-1">
                <div class="flex flex-wrap items-baseline gap-x-2">
                  <span class="text-sm font-medium text-ink-gray-9">{{ item.author }}</span>
                  <span v-if="item.kind === 'comment'" class="rounded-4 bg-surface-gray-2 px-1.5 py-0.5 text-[10px] font-medium uppercase tracking-wide text-ink-gray-5">{{ __('Comment') }}</span>
                  <span class="text-xs tabular-nums text-ink-gray-4">{{ formatDateTime(item.creation) }}</span>
                </div>
                <p v-if="item.kind === 'comment'" class="mt-1 whitespace-pre-wrap break-words text-sm text-ink-gray-7">{{ item.body }}</p>
                <div v-else class="mt-1 space-y-1 text-xs">
                  <p v-if="item.summary?.added.length" class="text-ink-green-7">{{ __('Added:') }} <span class="font-mono">{{ item.summary.added.join(', ') }}</span></p>
                  <p v-if="item.summary?.changed.length" class="text-ink-gray-7">{{ __('Changed:') }} <span class="font-mono">{{ item.summary.changed.join(', ') }}</span></p>
                  <p v-if="item.summary?.removed.length" class="text-ink-red-7">{{ __('Removed:') }} <span class="font-mono">{{ item.summary.removed.join(', ') }}</span></p>
                  <p v-if="!item.summary?.added.length && !item.summary?.changed.length && !item.summary?.removed.length" class="text-ink-gray-4">{{ __('Document updated.') }}</p>
                </div>
              </div>
            </li>
          </ol>
        </div>
      </template>

      <!-- ============ VERSIONS ============ -->
      <template v-else>
        <div v-if="versionsLoading" class="flex items-center gap-2 py-16 text-sm text-ink-gray-5">
          <svg class="animate-spin" width="14" height="14" viewBox="0 0 24 24" fill="none">
            <circle cx="12" cy="12" r="9" stroke="currentColor" stroke-width="3" opacity="0.25" />
            <path d="M21 12a9 9 0 0 0-9-9" stroke="currentColor" stroke-width="3" stroke-linecap="round" />
          </svg>
          Loading versions…
        </div>
        <div v-else-if="versions.length === 0" class="flex flex-col items-center gap-2 rounded-8 border border-outline-gray-1 bg-surface-base px-6 py-14 text-center">
          <div class="flex h-10 w-10 items-center justify-center rounded-8 bg-surface-gray-2 text-ink-gray-6">
            <span class="lucide-history size-5" />
          </div>
          <p class="text-sm font-medium text-ink-gray-8">{{ __('No versions recorded') }}</p>
          <p class="max-w-sm text-sm text-ink-gray-5">{{ __('Changes to this document will appear here once tracking is enabled.') }}</p>
        </div>
        <ol v-else class="relative space-y-0">
          <li v-for="(v, i) in versions" :key="v.name || i" class="relative flex gap-3 pb-5">
            <div class="relative flex flex-col items-center">
              <span class="mt-1 flex h-6 w-6 items-center justify-center rounded-full bg-surface-gray-2 text-[10px] font-semibold text-ink-gray-7">
                {{ (v.owner || '?').slice(0, 1).toUpperCase() }}
              </span>
              <span v-if="i < versions.length - 1" class="mt-1 w-px flex-1 bg-surface-gray-2" />
            </div>
            <div class="min-w-0 flex-1 rounded-8 border border-outline-gray-1 bg-surface-base px-3.5 py-2.5">
              <div class="flex flex-wrap items-baseline gap-x-2">
                <span class="text-sm font-medium text-ink-gray-9">{{ v.owner || 'Unknown' }}</span>
                <span class="text-xs tabular-nums text-ink-gray-4">{{ formatDateTime(v.creation) }}</span>
              </div>
              <div class="mt-1.5 space-y-1 text-xs">
                <p v-if="versionSummary(v).added.length" class="text-ink-green-7">{{ __('Added:') }} <span class="font-mono">{{ versionSummary(v).added.join(', ') }}</span></p>
                <p v-if="versionSummary(v).changed.length" class="text-ink-gray-7">{{ __('Changed:') }} <span class="font-mono">{{ versionSummary(v).changed.join(', ') }}</span></p>
                <p v-if="versionSummary(v).removed.length" class="text-ink-red-7">{{ __('Removed:') }} <span class="font-mono">{{ versionSummary(v).removed.join(', ') }}</span></p>
                <p v-if="!versionSummary(v).added.length && !versionSummary(v).changed.length && !versionSummary(v).removed.length" class="text-ink-gray-4">{{ __('No field changes recorded.') }}</p>
              </div>
            </div>
          </li>
        </ol>
      </template>
    </div>
  </div>

  <Dialog
    :open="namePromptOpen"
    :title="__('Please set the document name')"
    message="This DocType uses prompt naming — enter the name for the new document."
    size="sm"
    @update:open="(v: boolean) => { if (!v) settleNamePrompt(null) }"
  >
    <div class="space-y-3">
      <input
        v-model="pendingName"
        class="w-full rounded-4 border border-outline-gray-2 bg-surface-base px-3 py-2 text-sm text-ink-gray-9 focus:outline-none"
        :placeholder="__('Document name')"
        @keyup.enter="confirmNamePrompt"
      />
    </div>
    <template #actions>
      <Button variant="subtle" :label="__('Cancel')" @click="settleNamePrompt(null)" />
      <Button :label="__('Create')" @click="confirmNamePrompt" />
    </template>
  </Dialog>

  <Dialog
    :open="previewOpen"
    :title="`Print Preview — ${props.doctype} ${props.name ?? ''}`"
    message="Rendered with the selected print format. Use Download to save the PDF."
    size="xl"
    @update:open="closePreview"
  >
    <iframe
      v-if="previewUrl"
      :src="previewUrl"
      class="h-[68vh] w-full rounded-4 border border-outline-gray-1 bg-white"
      :title="__('Print preview')"
    />
    <template #actions>
      <Button variant="subtle" :label="__('Close')" @click="closePreview(false)" />
      <Button :label="__('Download PDF')" :loading="printing" @click="printPdf" />
    </template>
  </Dialog>

  <Dialog
    :open="tourOpen"
    :title="tourSteps[tourIndex]?.title || `Tour — ${props.doctype}`"
    :message="`Step ${tourIndex + 1} of ${tourSteps.length}`"
    size="sm"
    @update:open="(v: boolean) => { if (!v) void endTour(false) }"
  >
    <p
      class="whitespace-pre-line text-sm text-ink-gray-7"
      v-html="String(tourSteps[tourIndex]?.description || '')"
    />
    <template #actions>
      <Button variant="subtle" :label="__('End tour')" @click="endTour(false)" />
      <span class="flex-1" />
      <Button variant="subtle" :label="__('Previous')" :disabled="tourIndex === 0" @click="tourBack" />
      <Button v-if="tourIndex < tourSteps.length - 1" :label="__('Next')" @click="tourNext" />
      <Button v-else :label="__('Done')" @click="endTour(true)" />
    </template>
  </Dialog>
</template>
