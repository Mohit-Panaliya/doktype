import { clearToken, getToken, setUser } from './auth'

/* ------------------------------------------------------------------ */
/* Types                                                               */
/* ------------------------------------------------------------------ */

export type Flag = 0 | 1 | boolean | string | null | undefined

export interface DocField {
  fieldname: string
  fieldtype: string
  label?: string
  options?: string
  reqd?: Flag
  unique?: Flag
  default?: unknown
  permlevel?: number
  in_list_view?: Flag
  read_only?: Flag
  hidden?: Flag
  depends_on?: string
  mandatory_depends_on?: string
  allow_bulk_edit?: Flag
  allow_in_quick_entry?: Flag
  is_virtual?: Flag
  in_filter?: Flag
  bold?: Flag
  read_only_depends_on?: string
  fetch_from?: string
  fetch_if_empty?: Flag
  link_filters?: unknown
  mask?: Flag
  description?: string
  placeholder?: string
  columns?: Flag
  allow_on_submit?: Flag
  non_negative?: Flag
  in_standard_filter?: Flag
  precision?: string | number
}

export interface DocPerm {
  role: string
  permlevel?: number
  read?: Flag
  write?: Flag
  create?: Flag
  delete?: Flag
  submit?: Flag
  cancel?: Flag
  amend?: Flag
  if_owner?: Flag
  share?: Flag
  report?: Flag
  export?: Flag
  print?: Flag
  email?: Flag
}

export interface DocType {
  name: string
  module?: string
  label?: string
  description?: string
  istable?: Flag
  issingle?: Flag
  is_submittable?: Flag
  autoname?: string
  naming_series?: string
  title_field?: string
  search_fields?: string
  sort_field?: string
  sort_order?: string
  allow_rename?: Flag
  track_changes?: Flag
  quick_entry?: Flag
  custom?: Flag
  fields: DocField[]
  permissions?: DocPerm[]
  [key: string]: unknown
}

export interface Doc {
  name?: string
  owner?: string
  creation?: string
  modified?: string
  modified_by?: string
  docstatus?: number
  idx?: number
  doctype?: string
  amended_from?: string
  [key: string]: unknown
}

export interface Version {
  name: string
  owner?: string
  creation?: string
  data?: string | Record<string, unknown> | null
}

export interface EditionFeatures {
  dev?: boolean
  scripts?: boolean
  pdf?: boolean
  realtime?: boolean
}

export interface UserResponse {
  pid: string
  name: string
  email: string
  roles?: string[]
  edition?: 'full' | 'lite' | 'web'
  features?: EditionFeatures
}

export interface LoginResponse {
  token: string
  pid: string
  name: string
  is_verified?: boolean
}

/* ------------------------------------------------------------------ */
/* Errors                                                              */
/* ------------------------------------------------------------------ */

export class ApiError extends Error {
  status: number
  constructor(message: string, status: number) {
    super(message)
    this.name = 'ApiError'
    this.status = status
  }
}

/**
 * Pull a human message out of the many shapes a Loco/Frappe backend may emit:
 *   { error: { message } } | { message } | { error: "text" } | { errors: [...] } | plain text
 */
export function extractError(body: unknown, status: number): string {
  const fallback = `Request failed (HTTP ${status})`
  if (body == null) return status === 0 ? 'Network error: could not reach the server' : fallback

  if (typeof body === 'string') {
    const text = body.trim()
    if (!text) return fallback
    // Loco plain-text errors sometimes look like `{"message":"..."}`; try JSON.
    if (text.startsWith('{') || text.startsWith('[')) {
      try {
        return extractError(JSON.parse(text), status)
      } catch {
        return text
      }
    }
    return text
  }

  if (typeof body !== 'object') return String(body) || fallback
  const obj = body as Record<string, unknown>

  // Frappe-shaped engine errors: `error` is the generic HTTP label
  // ("Bad Request") and the real message lives in `_server_messages` /
  // `description` — prefer those so toasts (and prompt detection) see it.
  if (typeof obj._server_messages === 'string') {
    try {
      const parsed = JSON.parse(obj._server_messages) as unknown[]
      for (const item of parsed) {
        const inner = typeof item === 'string' ? JSON.parse(item) : item
        const m = (inner as Record<string, unknown>)?.message
        if (typeof m === 'string' && m.trim()) return m
      }
    } catch {
      /* fall through to the generic shapes below */
    }
  }
  if (typeof obj.description === 'string' && obj.description.trim()) return obj.description.trim()

  const err = obj.error ?? obj.errors
  if (typeof err === 'string' && err.trim()) return err.trim()
  if (Array.isArray(err) && err.length) {
    const first = err[0]
    if (typeof first === 'string') return first
    if (first && typeof first === 'object') {
      const f = first as Record<string, unknown>
      const m = f.message ?? f.msg ?? f.error ?? f.detail
      if (typeof m === 'string' && m) return m
    }
  }
  if (err && typeof err === 'object') {
    const e = err as Record<string, unknown>
    for (const key of ['message', 'msg', 'error', 'reason', 'detail', 'description']) {
      if (typeof e[key] === 'string' && (e[key] as string).trim()) return e[key] as string
    }
  }

  const candidates = ['message', 'msg', 'description', 'detail', 'error_message', 'reason']
  for (const key of candidates) {
    const v = obj[key]
    if (typeof v === 'string' && v.trim()) return v.trim()
  }

  if (typeof obj.title === 'string' && obj.title.trim()) return obj.title.trim()
  return fallback
}

/* ------------------------------------------------------------------ */
/* Core request                                                        */
/* ------------------------------------------------------------------ */

let redirecting = false

function redirectToLogin() {
  if (redirecting) return
  redirecting = true
  clearToken()
  setUser(null)
  // Full reload keeps router state simple and guarantees a clean shell.
  const base = import.meta.env.BASE_URL || '/admin/'
  window.location.assign(`${base}login`.replace(/([^:]\/)\/+/g, '$1'))
}

interface RequestOptions {
  method?: string
  body?: unknown
  /** multipart payload; takes precedence over `body` */
  form?: FormData
  query?: Record<string, string | number | boolean | undefined | null>
  /** suppress the automatic redirect to /login on 401 */
  noRedirect?: boolean
}

function buildUrl(path: string, query?: RequestOptions['query']): string {
  const base = (import.meta.env.BASE_URL || '/admin/').replace(/\/$/, '')
  let url = `${base}${path.startsWith('/') ? '' : '/'}${path}`
  if (query) {
    const params = new URLSearchParams()
    for (const [k, v] of Object.entries(query)) {
      if (v === undefined || v === null || v === '') continue
      params.append(k, String(v))
    }
    const qs = params.toString()
    if (qs) url += (url.includes('?') ? '&' : '?') + qs
  }
  return url
}

async function request<T>(path: string, opts: RequestOptions = {}): Promise<T> {
  const headers: Record<string, string> = { Accept: 'application/json' }
  const token = getToken()
  if (token) headers['Authorization'] = `Bearer ${token}`
  let body: BodyInit | undefined
  if (opts.form) {
    body = opts.form
  } else if (opts.body !== undefined) {
    headers['Content-Type'] = 'application/json'
    body = JSON.stringify(opts.body)
  }

  let res: Response
  try {
    res = await fetch(buildUrl(path, opts.query), {
      method: opts.method || 'GET',
      headers,
      body,
    })
  } catch (e) {
    throw new ApiError(
      e instanceof Error ? `Network error: ${e.message}` : 'Network error',
      0,
    )
  }

  const rawText = await res.text()
  let parsed: unknown = null
  if (rawText) {
    try {
      parsed = JSON.parse(rawText)
    } catch {
      parsed = rawText
    }
  }

  if (res.status === 401) {
    if (!opts.noRedirect) redirectToLogin()
    throw new ApiError(extractError(parsed, 401) || 'Unauthorized', 401)
  }

  if (!res.ok) {
    throw new ApiError(extractError(parsed, res.status), res.status)
  }

  return parsed as T
}

/** Some endpoints may wrap payloads in {data: ...}; unwrap defensively. */
function unwrap<T>(payload: unknown): T {
  if (payload && typeof payload === 'object' && !Array.isArray(payload)) {
    const obj = payload as Record<string, unknown>
    if ('data' in obj && Object.keys(obj).length <= 2 && !('name' in obj)) {
      return obj.data as T
    }
  }
  return payload as T
}

/* ------------------------------------------------------------------ */
/* Auth                                                                */
/* ------------------------------------------------------------------ */

export async function login(email: string, password: string): Promise<LoginResponse> {
  const res = await request<LoginResponse>('/api/auth/login', {
    method: 'POST',
    body: { email, password },
    noRedirect: true,
  })
  const data = unwrap<LoginResponse>(res)
  if (!data || !data.token) {
    throw new ApiError('Login response did not contain a token', 200)
  }
  return data
}

export async function fetchMe(): Promise<UserResponse> {
  const res = await request<unknown>('/api/auth/me', { noRedirect: true })
  const data = unwrap<UserResponse>(res)
  return { ...data, roles: Array.isArray(data?.roles) ? data.roles : ['Administrator', 'All'] }
}

export async function changePassword(oldPassword: string, newPassword: string): Promise<void> {
  await request('/api/auth/change-password', {
    method: 'POST',
    body: { old_password: oldPassword, new_password: newPassword },
    noRedirect: true,
  })
}

export async function logout(): Promise<void> {
  await request('/api/auth/logout', { method: 'POST', noRedirect: true })
}

export interface SessionInfo {
  sid: string
  created: string
  last_seen: string
  user_agent?: string | null
}

export async function listSessions(): Promise<{ data: SessionInfo[]; current: string | null }> {
  const res = await request<{ data: SessionInfo[]; current: string | null }>('/api/auth/sessions')
  return { data: Array.isArray(res?.data) ? res.data : [], current: res?.current ?? null }
}

export async function revokeSession(sid: string): Promise<void> {
  await request(`/api/auth/sessions/${encodeURIComponent(sid)}`, { method: 'DELETE' })
}

export async function fetchApiKeys(): Promise<{ api_key: string; api_secret: string }> {
  return request<{ api_key: string; api_secret: string }>('/api/auth/api-keys')
}

export interface LinkSearchResult {
  label: string
  value: string
  image?: string
}

export async function searchLink(
  doctype: string,
  txt: string,
  filters?: unknown,
): Promise<LinkSearchResult[]> {
  const res = await request<{ message?: LinkSearchResult[] }>(
    '/api/method/frappe.desk.search.search_link',
    {
      method: 'POST',
      body: { doctype, txt, page_length: 20, ...(filters !== undefined ? { filters } : {}) },
    },
  )
  return Array.isArray(res?.message) ? res.message : []
}

export async function callMethod(method: string, args: Record<string, unknown>): Promise<unknown> {
  const res = await request<{ message?: unknown }>(`/api/method/${method}`, {
    method: 'POST',
    body: args,
  })
  return res?.message
}

/// Frappe `frappe.model.utils.user_settings` (per-user, per-DocType JSON
/// blob): get returns a JSON string on the wire, save returns the object.
export async function getUserSettings(doctype: string): Promise<Record<string, unknown>> {
  const res = await callMethod('frappe.model.utils.user_settings.get', { doctype })
  if (typeof res === 'string') {
    try {
      const parsed = JSON.parse(res) as unknown
      return parsed && typeof parsed === 'object' ? (parsed as Record<string, unknown>) : {}
    } catch {
      return {}
    }
  }
  return res && typeof res === 'object' ? (res as Record<string, unknown>) : {}
}

export async function saveUserSettings(
  doctype: string,
  settings: Record<string, unknown>,
): Promise<Record<string, unknown>> {
  const res = await callMethod('frappe.model.utils.user_settings.save', {
    doctype,
    user_settings: settings,
  })
  return res && typeof res === 'object' ? (res as Record<string, unknown>) : settings
}

export async function getCount(doctype: string, filters: unknown): Promise<number> {
  const res = await request<{ message?: number }>('/api/method/frappe.client.get_count', {
    method: 'POST',
    body: { doctype, filters: JSON.stringify(filters) },
  })
  return typeof res?.message === 'number' ? res.message : 0
}

export async function validateLinkAndFetch(
  doctype: string,
  docname: string,
  fieldsToFetch: { fieldname: string; source_fieldname: string }[],
): Promise<Record<string, unknown>> {
  const res = await request<{ message?: Record<string, unknown> }>(
    '/api/method/frappe.client.validate_link_and_fetch',
    { method: 'POST', body: { doctype, docname, fields_to_fetch: fieldsToFetch } },
  )
  return res?.message ?? {}
}

export interface FeatureFlag {
  name: string
  label: string
  description: string
  enabled: boolean
  overridden?: boolean
  default_enabled: boolean
  edition: string
}

export async function fetchFeatureFlags(): Promise<{ data: FeatureFlag[] }> {
  const res = await request<{ data: FeatureFlag[] }>('/api/feature-flags')
  return { data: Array.isArray(res?.data) ? res.data : [] }
}

export async function updateFeatureFlag(name: string, enabled: boolean): Promise<FeatureFlag> {
  return request<FeatureFlag>(`/api/feature-flags/${encodeURIComponent(name)}`, {
    method: 'PUT',
    body: { enabled },
  })
}

/* ------------------------------------------------------------------ */
/* DocTypes                                                            */
/* ------------------------------------------------------------------ */

export async function listDocTypes(): Promise<DocType[]> {
  const res = await request<unknown>('/api/doctype')
  const data = unwrap<DocType[]>(res)
  return Array.isArray(data) ? data : []
}

export async function getDocType(name: string): Promise<DocType> {
  const res = await request<unknown>(`/api/doctype/${encodeURIComponent(name)}`)
  return normalizeDocType(unwrap<DocType>(res))
}

export function normalizeDocType(dt: DocType): DocType {
  return {
    ...dt,
    fields: Array.isArray(dt.fields) ? dt.fields : [],
    permissions: Array.isArray(dt.permissions) ? dt.permissions : [],
  }
}

export async function saveDocType(dt: DocType): Promise<void> {
  await request('/api/doctype', { method: 'POST', body: dt })
}

export async function deleteDocType(name: string): Promise<void> {
  await request(`/api/doctype/${encodeURIComponent(name)}`, { method: 'DELETE' })
}

/* ------------------------------------------------------------------ */
/* Documents                                                           */
/* ------------------------------------------------------------------ */

export interface ListResult<T> {
  data: T[]
}

export async function listDocs(
  doctype: string,
  opts: { limit_start?: number; limit_page_length?: number; order_by?: string; filters?: unknown; fields?: string[] } = {},
): Promise<Doc[]> {
  const query: RequestOptions['query'] = {
    limit_start: opts.limit_start ?? 0,
    limit_page_length: opts.limit_page_length ?? 20,
    order_by: opts.order_by ?? 'modified desc',
  }
  if (opts.filters !== undefined) {
    query.filters = typeof opts.filters === 'string' ? opts.filters : JSON.stringify(opts.filters)
  }
  if (opts.fields?.length) {
    query.fields = JSON.stringify(opts.fields)
  }
  const res = await request<unknown>(`/api/resource/${encodeURIComponent(doctype)}`, { query })
  const unwrapped = unwrap<unknown>(res)
  if (Array.isArray(unwrapped)) return unwrapped as Doc[]
  if (unwrapped && typeof unwrapped === 'object' && Array.isArray((unwrapped as ListResult<Doc>).data)) {
    return (unwrapped as ListResult<Doc>).data
  }
  return []
}

export interface SavedFilter {
  name: string
  reference_doctype?: string
  user?: string
  filter_name?: string
  filters: string
}

export async function getSavedFilters(doctype: string): Promise<SavedFilter[]> {
  const res = await request<{ message?: SavedFilter[] }>(
    '/api/method/frappe.desk.listview.get_saved_filters',
    { query: { doctype } },
  )
  return Array.isArray(res?.message) ? res.message : []
}

export async function saveFilter(
  doctype: string,
  filters: unknown,
  filterName?: string,
): Promise<SavedFilter> {
  const res = await request<{ message?: SavedFilter }>(
    '/api/method/frappe.desk.listview.save_filter',
    {
      method: 'POST',
      body: { doctype, filters: JSON.stringify(filters), filter_name: filterName ?? '' },
    },
  )
  if (!res?.message) throw new ApiError('Filter did not return a result', 200)
  return res.message
}

export async function deleteFilter(name: string): Promise<void> {
  await request('/api/method/frappe.desk.listview.delete_filter', {
    method: 'POST',
    body: { name },
  })
}

export async function getDoc(doctype: string, name: string): Promise<Doc> {
  const res = await request<unknown>(
    `/api/resource/${encodeURIComponent(doctype)}/${encodeURIComponent(name)}`,
  )
  return unwrap<Doc>(res)
}

export async function createDoc(doctype: string, body: Doc): Promise<Doc> {
  const res = await request<unknown>(`/api/resource/${encodeURIComponent(doctype)}`, {
    method: 'POST',
    body,
  })
  return unwrap<Doc>(res)
}

export async function updateDoc(doctype: string, name: string, body: Doc): Promise<Doc> {
  const res = await request<unknown>(
    `/api/resource/${encodeURIComponent(doctype)}/${encodeURIComponent(name)}`,
    { method: 'PUT', body },
  )
  return unwrap<Doc>(res)
}

export async function deleteDoc(doctype: string, name: string): Promise<void> {
  await request(
    `/api/resource/${encodeURIComponent(doctype)}/${encodeURIComponent(name)}`,
    { method: 'DELETE' },
  )
}

export async function submitDoc(doctype: string, name: string): Promise<Doc> {
  const res = await request<unknown>(
    `/api/resource/${encodeURIComponent(doctype)}/${encodeURIComponent(name)}/submit`,
    { method: 'POST', body: {} },
  )
  return unwrap<Doc>(res)
}

export async function cancelDoc(doctype: string, name: string): Promise<Doc> {
  const res = await request<unknown>(
    `/api/resource/${encodeURIComponent(doctype)}/${encodeURIComponent(name)}/cancel`,
    { method: 'POST', body: {} },
  )
  return unwrap<Doc>(res)
}

export async function listVersions(doctype: string, name: string): Promise<Version[]> {
  const res = await request<unknown>(
    `/api/resource/${encodeURIComponent(doctype)}/${encodeURIComponent(name)}/versions`,
  )
  const data = unwrap<Version[]>(res)
  return Array.isArray(data) ? data : []
}

export interface DocComment {
  name?: string
  owner?: string
  creation?: string
  comment_by?: string
  comment_email?: string
  comment_type?: string
  content?: string
}

export interface DocAssignment {
  name?: string
  allocated_to?: string
  description?: string
  status?: string
  priority?: string
  date?: string
  owner?: string
  creation?: string
}

export interface DocInfo {
  comments: DocComment[]
  versions: Version[]
  assignments: DocAssignment[]
  tags: string[]
}

export async function getDocInfo(doctype: string, name: string): Promise<DocInfo> {
  const res = await request<{ message?: DocInfo }>(
    '/api/method/frappe.desk.form.load.get_docinfo',
    { query: { doctype, name } },
  )
  const info = (res?.message ?? {}) as Partial<DocInfo>
  return {
    comments: Array.isArray(info.comments) ? info.comments : [],
    versions: Array.isArray(info.versions) ? info.versions : [],
    assignments: Array.isArray(info.assignments) ? info.assignments : [],
    tags: Array.isArray(info.tags) ? info.tags : [],
  }
}

export interface ReportColumn {
  label: string
  fieldname: string
  fieldtype?: string
}

export interface ReportRun {
  report_name: string
  columns: ReportColumn[]
  result: Doc[]
  chart?: Record<string, unknown> | null
  custom_filters?: Record<string, unknown>
}

export async function previewQuery(query: string, refDoctype: string): Promise<ReportRun> {
  const res = await request<{ message?: Partial<ReportRun> }>(
    '/api/method/doktype.report.preview_query',
    { method: 'POST', body: { query, ref_doctype: refDoctype } },
  )
  const data = res?.message ?? {}
  return {
    report_name: '',
    columns: Array.isArray(data.columns) ? data.columns : [],
    result: Array.isArray(data.result) ? data.result : [],
  }
}

export async function runReport(name: string): Promise<ReportRun> {
  const res = await request<{ message?: Partial<ReportRun> }>(
    '/api/method/frappe.desk.query_report.run',
    { method: 'POST', body: { report_name: name } },
  )
  const data = res?.message ?? {}
  return {
    report_name: data.report_name ?? name,
    columns: Array.isArray(data.columns) ? data.columns : [],
    result: Array.isArray(data.result) ? data.result : [],
  }
}

export async function assignTo(
  doctype: string,
  name: string,
  assignTo: string[],
  description?: string,
): Promise<string[]> {
  const res = await request<{ message?: string[] }>(
    '/api/method/frappe.desk.form.assign_to.add',
    { method: 'POST', body: { doctype, name, assign_to: assignTo, description } },
  )
  return Array.isArray(res?.message) ? res.message : []
}

export async function removeAssignment(
  doctype: string,
  name: string,
  assignTo: string[],
): Promise<string[]> {
  const res = await request<{ message?: string[] }>(
    '/api/method/frappe.desk.form.assign_to.remove',
    { method: 'POST', body: { doctype, name, assign_to: assignTo } },
  )
  return Array.isArray(res?.message) ? res.message : []
}

export async function addTag(doctype: string, name: string, tag: string): Promise<string[]> {
  const res = await request<{ message?: string[] }>('/api/method/frappe.client.add_tag', {
    method: 'POST',
    body: { tag, dt: doctype, dn: name },
  })
  return Array.isArray(res?.message) ? res.message : []
}

export async function removeTag(doctype: string, name: string, tag: string): Promise<string[]> {
  const res = await request<{ message?: string[] }>('/api/method/frappe.client.remove_tag', {
    method: 'POST',
    body: { tag, dt: doctype, dn: name },
  })
  return Array.isArray(res?.message) ? res.message : []
}

export interface GlobalSearchHit {
  doctype: string
  name: string
  title?: string
  content?: string
  modified?: string
}

export async function globalSearch(text: string, limit = 8): Promise<GlobalSearchHit[]> {
  const res = await request<{ message?: GlobalSearchHit[] }>(
    '/api/method/frappe.utils.global_search.search',
    { query: { text, limit: String(limit) } },
  )
  return Array.isArray(res?.message) ? res.message : []
}

export interface RealtimeEvent {
  event: string
  action?: string
  doctype?: string
  name?: string
  modified?: string
  data?: Doc
}

/** Streams server-sent doc_update events. Returns an unsubscribe function. */
export function subscribeEvents(onEvent: (event: RealtimeEvent) => void): () => void {
  const controller = new AbortController()
  const token = getToken()
  void (async () => {
    try {
      const res = await fetch(buildUrl('/api/events'), {
        headers: {
          Accept: 'text/event-stream',
          ...(token ? { Authorization: `Bearer ${token}` } : {}),
        },
        signal: controller.signal,
      })
      if (!res.ok || !res.body) return
      const reader = res.body.getReader()
      const decoder = new TextDecoder()
      let buffer = ''
      for (;;) {
        const { done, value } = await reader.read()
        if (done) break
        buffer += decoder.decode(value, { stream: true })
        let boundary = buffer.indexOf('\n\n')
        while (boundary >= 0) {
          const chunk = buffer.slice(0, boundary)
          buffer = buffer.slice(boundary + 2)
          const data = chunk
            .split('\n')
            .filter((line) => line.startsWith('data:'))
            .map((line) => line.slice(5).trim())
            .join('\n')
          if (data) {
            try {
              onEvent(JSON.parse(data) as RealtimeEvent)
            } catch {
              /* ignore malformed frames */
            }
          }
          boundary = buffer.indexOf('\n\n')
        }
      }
    } catch {
      /* aborted or the server went away */
    }
  })()
  return () => controller.abort()
}

export async function addComment(doctype: string, name: string, content: string): Promise<Doc> {
  return createDoc('Comment', {
    reference_doctype: doctype,
    reference_name: name,
    comment_type: 'Comment',
    content,
  })
}

/* ------------------------------------------------------------------ */
/* Files                                                               */
/* ------------------------------------------------------------------ */

export interface UploadedFile {
  name: string
  file_name: string
  file_url: string
  file_size?: number
  is_private?: Flag
  file_type?: string
  attached_to_doctype?: string
  attached_to_name?: string
  folder?: string
}

export async function uploadFile(
  file: File,
  opts: { doctype?: string; docname?: string; isPrivate?: boolean; folder?: string } = {},
): Promise<UploadedFile> {
  const form = new FormData()
  form.append('file', file, file.name)
  if (opts.doctype) form.append('doctype', opts.doctype)
  if (opts.docname) form.append('docname', opts.docname)
  if (opts.isPrivate) form.append('is_private', '1')
  if (opts.folder) form.append('folder', opts.folder)
  const res = await request<{ message: UploadedFile }>('/api/method/upload_file', {
    method: 'POST',
    form,
  })
  const data = unwrap<{ message: UploadedFile }>(res)
  if (!data?.message?.file_url) {
    throw new ApiError('Upload did not return a file_url', 200)
  }
  return data.message
}

export async function deleteFile(name: string): Promise<void> {
  await request('/api/method/frappe.delete_file', {
    method: 'POST',
    body: { file_name: name },
  })
}

/* ------------------------------------------------------------------ */
/* CSV export / import                                                 */
/* ------------------------------------------------------------------ */

export interface ExportResult {
  file_url: string
  file_name: string
  rows: number
}

export interface ImportResult {
  doctype: string
  success: number
  failed: number
  errors: { row: number; error: string }[]
  ignored_columns: string[]
}

async function downloadAuthed(url: string): Promise<Blob> {
  const headers: Record<string, string> = {}
  const token = getToken()
  if (token) headers['Authorization'] = `Bearer ${token}`
  let res: Response
  try {
    res = await fetch(new URL(url, window.location.origin).toString(), { headers })
  } catch (e) {
    throw new ApiError(e instanceof Error ? `Network error: ${e.message}` : 'Network error', 0)
  }
  if (res.status === 401) {
    redirectToLogin()
    throw new ApiError('Unauthorized', 401)
  }
  if (!res.ok) {
    const text = await res.text()
    throw new ApiError(extractError(text, res.status), res.status)
  }
  return res.blob()
}

export async function exportCsv(
  doctype: string,
  opts: { fields?: string[]; filters?: unknown; order_by?: string } = {},
): Promise<{ blob: Blob; fileName: string; rows: number }> {
  const res = await request<{ message?: ExportResult }>(
    '/api/method/frappe.desk.reportview.export_query',
    {
      method: 'POST',
      body: {
        doctype,
        fields: JSON.stringify(opts.fields ?? ['name', 'modified']),
        filters: JSON.stringify(opts.filters ?? []),
        order_by: opts.order_by ?? 'modified desc',
        limit_page_length: 10000,
      },
    },
  )
  const info = res?.message
  if (!info?.file_url) throw new ApiError('Export did not return a file', 200)
  const blob = await downloadAuthed(info.file_url)
  return { blob, fileName: info.file_name || `${doctype}.csv`, rows: info.rows ?? 0 }
}

export async function importCsv(doctype: string, content: string): Promise<ImportResult> {
  const res = await request<{ message?: ImportResult }>(
    '/api/method/frappe.core.doctype.data_import.data_import.import_file',
    { method: 'POST', body: { doctype, content } },
  )
  const data = res?.message
  if (!data) throw new ApiError('Import did not return a summary', 200)
  return data
}

/* ------------------------------------------------------------------ */
/* Workflow + bulk edit                                                */
/* ------------------------------------------------------------------ */

export interface WorkflowTransition {
  action: string
  state: string
  next_state: string
  doc_status: number
  allowed: string
}

export interface WorkflowInfo {
  state: string
  state_field: string
  actions: WorkflowTransition[]
}

export async function getWorkflowTransitions(
  doctype: string,
  name?: string,
): Promise<WorkflowInfo | null> {
  const res = await request<{ message?: WorkflowInfo | [] }>(
    '/api/method/frappe.model.workflow.get_transitions',
    { query: { doctype, docname: name } },
  )
  const msg = res?.message
  if (!msg || Array.isArray(msg)) return null
  return msg as WorkflowInfo
}

export async function applyWorkflow(doctype: string, name: string, action: string): Promise<Doc> {
  const res = await request<{ message?: Doc }>(
    '/api/method/frappe.model.workflow.apply_workflow',
    { method: 'POST', body: { doctype, docname: name, action } },
  )
  if (!res?.message) throw new ApiError('Workflow did not return the document', 200)
  return res.message
}

export interface BulkUpdateResult {
  updated: number
  failed: number
  errors: { name: string; error: string }[]
}

export async function bulkUpdate(
  doctype: string,
  docnames: string[],
  fieldname: string,
  value: unknown,
): Promise<BulkUpdateResult> {
  const res = await request<{ message?: BulkUpdateResult }>(
    '/api/method/frappe.client.bulk_update',
    { method: 'POST', body: { doctype, docnames, fieldname, value } },
  )
  if (!res?.message) throw new ApiError('Bulk edit did not return a summary', 200)
  return res.message
}

export interface ScheduledJobRun {
  scheduled_job_type: string
  status: string
  details: string
  last_execution: string
  next_execution: string
}

export async function runScheduledJob(name: string): Promise<ScheduledJobRun> {
  const res = await request<{ message?: ScheduledJobRun }>(
    '/api/method/doktype.scheduler.run_job',
    { method: 'POST', body: { scheduled_job_type: name } },
  )
  if (!res?.message) throw new ApiError('Scheduled job did not return a result', 200)
  return res.message
}

export interface QueueJobRun {
  job: string
  method: string
  status: string
  retry_count: number
  next_run: string
  result: unknown
  error: string | null
}

export async function runQueueJob(name: string): Promise<QueueJobRun> {
  const res = await request<{ message?: QueueJobRun }>(
    '/api/method/doktype.queue.run_job',
    { method: 'POST', body: { job: name } },
  )
  if (!res?.message) throw new ApiError('Queue job did not return a result', 200)
  return res.message
}

export interface EmailSendResult {
  name: string
  status: string
  retry_count: number
  error: string
  sent_at: string
}

export async function sendEmail(name: string): Promise<EmailSendResult> {
  const res = await request<{ message?: EmailSendResult }>(
    '/api/method/doktype.email.send',
    { method: 'POST', body: { name } },
  )
  if (!res?.message) throw new ApiError('Email did not return a result', 200)
  return res.message
}

/* ------------------------------------------------------------------ */
/* Print / PDF                                                         */
/* ------------------------------------------------------------------ */

export async function downloadPdf(
  doctype: string,
  name: string,
  printFormat?: string,
): Promise<Blob> {
  const headers: Record<string, string> = {}
  const token = getToken()
  if (token) headers['Authorization'] = `Bearer ${token}`
  let path = `/api/method/frappe.utils.print_format.download_pdf?doctype=${encodeURIComponent(
    doctype,
  )}&name=${encodeURIComponent(name)}`
  if (printFormat) path += `&print_format=${encodeURIComponent(printFormat)}`
  let res: Response
  try {
    res = await fetch(buildUrl(path), { headers })
  } catch (e) {
    throw new ApiError(e instanceof Error ? `Network error: ${e.message}` : 'Network error', 0)
  }
  if (res.status === 401) {
    redirectToLogin()
    throw new ApiError('Unauthorized', 401)
  }
  if (!res.ok) {
    const text = await res.text()
    throw new ApiError(extractError(text, res.status), res.status)
  }
  return res.blob()
}

/// Fetch any file_url (public /files/... or private /private/files/...)
/// as a blob with the auth header — <img src> alone cannot send it.
export async function fetchFileBlob(url: string): Promise<Blob> {
  const headers: Record<string, string> = {}
  const token = getToken()
  if (token) headers['Authorization'] = `Bearer ${token}`
  let res: Response
  try {
    // file_url values are server-root paths (/files/..., /private/files/...),
    // NOT /admin-prefixed — buildUrl would turn them into SPA fallbacks.
    res = await fetch(url, { headers })
  } catch (e) {
    throw new ApiError(e instanceof Error ? `Network error: ${e.message}` : 'Network error', 0)
  }
  if (res.status === 401) {
    redirectToLogin()
    throw new ApiError('Unauthorized', 401)
  }
  if (!res.ok) {
    const text = await res.text()
    throw new ApiError(extractError(text, res.status), res.status)
  }
  return res.blob()
}

/* ------------------------------------------------------------------ */
/* Dev processes (full variant)                                        */
/* ------------------------------------------------------------------ */

export interface ProcessInfo {
  id: string
  command: string
  cwd: string
  pid?: number
  status: string
  exit_code?: number | null
  started_at?: string
  log_lines?: number
}

export async function listProcesses(): Promise<ProcessInfo[]> {
  const res = await request<unknown>('/api/dev/processes')
  const data = unwrap<ProcessInfo[]>(res)
  return Array.isArray(data) ? data : []
}

export async function startProcess(body: {
  command: string
  cwd?: string
  name?: string
}): Promise<ProcessInfo | null> {
  const res = await request<unknown>('/api/dev/processes', { method: 'POST', body })
  return unwrap<ProcessInfo | null>(res)
}

export async function stopProcess(id: string): Promise<void> {
  await request(`/api/dev/processes/${encodeURIComponent(id)}/stop`, { method: 'POST', body: {} })
}

export async function removeProcess(id: string): Promise<void> {
  await request(`/api/dev/processes/${encodeURIComponent(id)}`, { method: 'DELETE' })
}

export async function processLogs(id: string, lines = 200): Promise<string[]> {
  const res = await request<unknown>(`/api/dev/processes/${encodeURIComponent(id)}/logs`, {
    query: { lines },
  })
  const data = unwrap<{ lines?: string[] } | string[]>(res)
  if (Array.isArray(data)) return data
  return Array.isArray(data?.lines) ? data.lines : []
}
