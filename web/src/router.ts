import { createRouter, createWebHistory, type RouteRecordRaw } from 'vue-router'
import { auth, hasToken } from './auth'

const routes: RouteRecordRaw[] = [
  {
    path: '/login',
    name: 'login',
    component: () => import('./pages/Login.vue'),
    meta: { public: true },
  },
  {
    path: '/webform/:name/new',
    name: 'webform-new',
    component: () => import('./pages/WebFormPage.vue'),
    meta: { public: true },
    props: true,
  },
  {
    path: '/webform/:name/list',
    name: 'webform-list',
    component: () => import('./pages/WebFormPage.vue'),
    meta: { public: true },
    props: true,
  },
  {
    path: '/webform/:name/:docname/edit',
    name: 'webform-edit',
    component: () => import('./pages/WebFormPage.vue'),
    meta: { public: true },
    props: true,
  },
  {
    path: '/webform/:name/:docname',
    name: 'webform-view',
    component: () => import('./pages/WebFormPage.vue'),
    meta: { public: true },
    props: true,
  },
  {
    path: '/webform/:name',
    name: 'webform-public',
    component: () => import('./pages/WebFormPage.vue'),
    meta: { public: true },
    props: true,
  },
  {
    path: '/',
    component: () => import('./pages/ShellLayout.vue'),
    children: [
      { path: '', redirect: '/doctypes' },
      {
        path: 'home',
        name: 'home',
        component: () => import('./pages/HomePage.vue'),
      },
      {
        path: 'doctypes',
        name: 'doctype-list',
        component: () => import('./pages/DoctypeListPage.vue'),
        meta: { exact: true },
      },
      {
        // Matches /doctypes/<seg> and /doctypes/<seg>/<seg>; the guard below
        // strictly resolves which page each URL maps to (Vue Router scores
        // siblings equally otherwise, so /doctypes/new could match :name).
        path: 'doctypes/:seg1/:seg2?',
        name: 'doctypes-dispatch',
        component: () => import('./pages/RouteDispatch.vue'),
        meta: { dispatch: true },
        props: (route) => ({ seg1: String(route.params.seg1 ?? ''), seg2: route.params.seg2 ? String(route.params.seg2) : undefined }),
      },
      {
        path: 'console',
        name: 'console',
        component: () => import('./pages/ConsolePage.vue'),
      },
      {
        path: 'customize',
        name: 'customize',
        component: () => import('./pages/CustomizePage.vue'),
      },
      {
        path: 'studio',
        name: 'studio',
        component: () => import('./pages/StudioEditorPage.vue'),
      },
      {
        path: 'flow',
        name: 'flow',
        component: () => import('./pages/FlowPage.vue'),
      },
      {
        path: 'inbox',
        name: 'inbox',
        component: () => import('./pages/InboxPage.vue'),
      },
      {
        path: 'files',
        name: 'files',
        component: () => import('./pages/FilesPage.vue'),
      },
      {
        path: 'reports',
        name: 'reports',
        component: () => import('./pages/ReportsPage.vue'),
      },
      {
        path: 'sites',
        name: 'sites',
        component: () => import('./pages/PlaceholderPage.vue'),
        props: { title: 'Sites', subtitle: 'Multi-site management is not available yet.' },
      },
      {
        path: 'dev',
        name: 'dev',
        component: () => import('./pages/DevProcessesPage.vue'),
      },
      {
        path: 'settings',
        name: 'settings',
        component: () => import('./pages/SettingsPage.vue'),
      },
      {
        path: ':pathMatch(.*)*',
        name: 'not-found',
        component: () => import('./pages/NotFoundPage.vue'),
      },
    ],
  },
]

/**
 * Canonical Desk paths. Named routes are intentionally not used for
 * DocType-scoped pages: one dispatcher route serves builder/list/form, and
 * these helpers keep every producer on the same URL shape.
 */
export const paths = {
  home: '/home',
  doctypeList: '/doctypes',
  builder: (name?: string) => (name ? `/doctypes/${encodeURIComponent(name)}` : '/doctypes/new'),
  docList: (doctype: string) => `/doctypes/${encodeURIComponent(doctype)}/list`,
  docNew: (doctype: string) => `/doctypes/${encodeURIComponent(doctype)}/new`,
  docForm: (doctype: string, name: string) =>
    `/doctypes/${encodeURIComponent(doctype)}/${encodeURIComponent(name)}`,
  reports: '/reports',
  customize: '/customize',
  studio: '/studio',
  flow: '/flow',
  files: '/files',
  inbox: '/inbox',
  console: '/console',
  settings: '/settings',
}

export const router = createRouter({
  history: createWebHistory(import.meta.env.BASE_URL),
  routes,
  scrollBehavior() {
    return { top: 0 }
  },
})

router.beforeEach((to) => {
  const isPublic = to.matched.some((r) => r.meta?.public)
  if (!isPublic && !hasToken()) {
    return { name: 'login', query: to.fullPath !== '/' ? { next: to.fullPath } : undefined }
  }
  if (to.name === 'login' && hasToken()) {
    return { name: 'doctype-list' }
  }
  if (to.name === 'dev' && auth.user && auth.user.features?.dev !== true) {
    return { name: 'doctype-list' }
  }
  return true
})
