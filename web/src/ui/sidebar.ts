import { computed, inject, type ComputedRef, type InjectionKey } from 'vue'

export interface SidebarContext {
  collapsed: ComputedRef<boolean>
  toggle: () => void
}

export const sidebarKey: InjectionKey<SidebarContext> = Symbol('doktype-sidebar')

const fallback: SidebarContext = {
  collapsed: computed(() => false),
  toggle: () => {},
}

export function useSidebar(): SidebarContext {
  return inject(sidebarKey, fallback)
}
