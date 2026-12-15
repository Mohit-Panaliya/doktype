import { reactive } from 'vue'

export interface EditionFeatures {
  dev?: boolean
  scripts?: boolean
  pdf?: boolean
  realtime?: boolean
}

export interface CurrentUser {
  pid: string
  name: string
  email: string
  roles: string[]
  edition?: 'full' | 'lite' | 'web'
  features?: EditionFeatures
}

const TOKEN_KEY = 'doktype_token'

export function getToken(): string | null {
  try {
    return window.localStorage.getItem(TOKEN_KEY)
  } catch {
    return null
  }
}

export function setToken(token: string) {
  try {
    window.localStorage.setItem(TOKEN_KEY, token)
  } catch {
    /* storage may be unavailable (private mode); token stays in memory */
  }
}

export function clearToken() {
  try {
    window.localStorage.removeItem(TOKEN_KEY)
  } catch {
    /* ignore */
  }
}

export function hasToken(): boolean {
  return !!getToken()
}

/** Reactive auth state shared across the app (no Pinia). */
export const auth = reactive<{ user: CurrentUser | null }>({
  user: null,
})

export function setUser(user: CurrentUser | null) {
  auth.user = user
}

export function userInitials(name?: string, email?: string): string {
  const src = (name || email || '').trim()
  if (!src) return '?'
  const parts = src.split(/[\s._@-]+/).filter(Boolean)
  if (parts.length === 0) return src.slice(0, 1).toUpperCase()
  if (parts.length === 1) return parts[0].slice(0, 2).toUpperCase()
  return (parts[0][0] + parts[1][0]).toUpperCase()
}
