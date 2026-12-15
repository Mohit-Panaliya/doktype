# Frappe compatibility map

What a Frappe DocType brings with it, how doktype covers it today, and which gap
task closes it. Status: ✅ done · 🟡 partial · ❌ missing.

Task IDs refer to the project plan (the working task list).

## Desk UI (Frappe's own frontend)

| Frappe feature | doktype today | Gap |
| --- | --- | --- |
| Desk bundle + assets | ✅ vendored frappe/frappe (pinned SHA), built with Frappe esbuild; `/desk` serves `desk.html`, `/assets/*` the built tree | — |
| v16 boot payload | ✅ `workspaces.pages` (Home shell), `module_sidebars`, `canonical_shell`, `entity_module`, `module_app`, `home_shell`, `docs` metas, `page_info`, permission lists | generated workspace is single "Home"; real Workspace DocTypes pending |
| Session/cookies expected by `request.js` | ✅ `sid`, `csrf_token`, `user_id` (percent-encoded), cleared on logout | — |
| Desk method surface | ✅ `getdoctype`, `getdoc`, `get_docinfo`, `get_desktop_page`, `search_link`, boot translations/session defaults/user permissions/recent tasks, `savedocs`/`submit`/`cancel` | further `frappe.*` calls surfaced by UI testing |
| REST v2 used by `db.js` | ✅ `document/<dt>` GET/QUERY/POST, `document/<dt>/<name>` GET/PATCH/PUT/DELETE (trailing-slash aliases), `doctype/<dt>/count`, `doctype/<dt>/meta`; mirrored under `/admin/api/v2` | — |
| Upgrade path | 🟡 bundles rebuilt from `desk/FRAPPE_SHA` | build scripted in vendoring notes, not yet a `make` target |

## DocType engine

| Frappe feature | doktype today | Gap |
| --- | --- | --- |
| DocType JSON (fields, options, child tables) | ✅ runtime registry | — |
| `tab<DocType>` tables, auto schema sync | ✅ initializer + ALTER sync | — |
| naming series (`.YYYY.`/`{token}`/`#` runs, hash, prompt) | ✅ `naming.rs` | — |
| Standard columns + child table columns | ✅ | — |
| `owner/creation/modified/modified_by/docstatus/idx` | ✅ | — |
| Submit / cancel / amend | ✅ | — |
| Rename doc (with series, `allow_rename` default) | ✅ | — |
| Duplicate name → `DuplicateEntryError` (409) | ✅ | — |
| Version history (tabVersion) | ✅ endpoint + Desk tab | — |
| Single DocTypes (tabSingles) | 🟡 save/get endpoints | Desk page for singles |
| Link field validation on save | ✅ existence enforced on create/update | — |
| `fetch_from` | 🟡 field parsed | apply on save/validate |
| `depends_on` / `mandatory_depends_on` | 🟡 parsed | Desk conditional rendering + server check |
| Defaults, `reqd`, `unique`, read-only | ✅ validated in engine | — |
| Numeric precision, currency formatting | ✅ Desk + list formatting | — |
| Permissions: role / permlevel / if_owner | ✅ enforced on list/get/create/update/delete; permlevel fields masked and write-restricted | — |
| User permissions (row-level) | ✅ `__doktype_user_permission`, list/get/create/update/delete filters, `frappe.add_user_permission`/`remove_user_permission`/`get_user_permissions` | — |
| Doc shares | ✅ `__doktype_doc_share`, `frappe.share.add`/`remove`/`get_users`, REST `/share` endpoints, read/write/share grants for user/role/everyone | — |
| Role profiles | 🟡 DocType + `User.role_profile` link stored | expanding profile into role rows |
| Comments / tags / assignments / feed | ✅ `Comment` DocType (author forced, read-checked), `frappe.desk.form.load.get_docinfo` merging comments + versions + assignments + tags, `assign_to.add/remove` (ToDo + Assignment comment), `add_tag/remove_tag` (Tag Link), Desk Activity tab with composer and tag/assignee chips | — |
| Attachments (File DocType) | ✅ `File` DocType, `upload_file` multipart, `frappe.delete_file`, Desk attach upload button, `attached_to_*` linking | — |
| Workflow states & actions | ✅ `frappe.model.workflow.get_transitions` + `apply_workflow`; role-gated transitions, auto submit/cancel, Desk action buttons + state badge | — |
| Duplicate / bulk edit | ✅ Desk Duplicate button; `frappe.client.bulk_update` with per-row errors; list bulk-edit toolbar | — |
| Scheduled jobs (cron) | ✅ `Scheduled Job Type` + `Scheduled Job Log`, background tick, Desk Run Now | — |
| Persistent queue | ✅ `RQ Job` with JSON args, retries/backoff, last-error; `doktype.queue.enqueue` / `run_job` | — |
| Email Queue | ✅ queue + retries + flush + file outbox + Desk Send Now; assignment and @mention notifications; templates pending | user templates |
| Hooks: `doc_events`, server scripts | ✅ Sandboxed JS `Server Script` hooks (mutate/veto docs) + whitelisted `script.*` methods; `frappe.db.*` shims | #28 |
| Client scripts / custom HTML | ❌ | #28 (later) |
| Print formats, letter head, PDF | ✅ Built-in Typst PDF (`frappe.utils.print_format.download_pdf`, Desk button) plus user `Print Format` doctype: Typst template with `doctype`/`name`/`fields`/`field_*` bindings, per-record format selector, disabled/doctype validation | #38 |
| Query reports / report builder | ✅ Query Reports (`Report` doctype + raw SELECT-only query, `frappe.desk.query_report.run`, Desk Reports page); visual report builder pending | #38 |
| Data import/export (CSV) | ✅ `frappe.desk.reportview.export_query` writes a filtered CSV to a private File; `data_import.import_file` creates records from CSV with hooks and per-row errors; Desk Export/Import buttons | #38 |
| Global search | ✅ `frappe.utils.global_search.search` (name/title/`in_global_search` fields, permission-filtered) + Desk palette records section | — |
| Saved filters | ✅ `List Filter` doctype (owner-scoped, `reference_doctype`/`user`/`filter_name`/`filters`), `frappe.desk.listview.get_saved_filters/save_filter/delete_filter`; Desk list filter builder with save/apply/delete chips | #39 |
| Translations / date-time formats | ❌ | later |
| Custom Fields / Property Setters | ❌ | later |
| Schema migrations (`bench migrate`) | ✅ online column adds + background type backfill with resume (`frappe.schema.migration_status`), no table rebuild | rename/drop columns |
| Multi-tenancy (sites) | ❌ intentional (single site per binary) | later, optional |

## Framework services (outside the DocType, but required by one)

| Frappe service | doktype today | Gap |
| --- | --- | --- |
| Auth: session (`sid`) + CSRF | ✅ `sid`/`csrf_token` cookies, `X-Frappe-CSRF-Token` on unsafe methods; sessions listed and revocable in Settings | — |
| Auth: API key/secret (`token k:s`) | ✅ `__doktype_api_key`, issued at login/boot | key rotation |
| Session list / revoke | ✅ `/api/auth/sessions` GET/DELETE + Desk Settings page | — |
| Desk UI (`/admin`) | ✅ doktype Desk rebuilt on Reka UI 2.12 headless primitives (Select, Dialog, DropdownMenu, Checkbox) + vue-sonner toasts; frappe-ui is kept only for its Espresso Tailwind token preset. Shell, DocType list/builder, record form + timeline, filters, Settings, Reports, Dev, Login verified in-browser (#58) | Desk users page, single-DocType page |
| Password policy, change, reset | ✅ min 8 chars, `/api/auth/change-password`, `frappe.core.doctype.user.user.change_password`/`update_password`, admin reset `/api/auth/users/{email}/password` | configurable policy |
| Users & roles management | ✅ `User` DocType mirrored to `tabUser`, create/disable/delete drives the login, roles from `Has Role` child table | Desk users page |
| Cache (`frappe.cache`, bootinfo) | ✅ TTL cache with per-user namespaces, tag invalidation, stats, `DOKTYPE_CACHE_ENTRIES` cap | bootinfo payload |
| Background jobs (RQ queues) | ✅ persistent `RQ Job` queue with retries/backoff (`doktype.queue.*`); Loco download worker | — |
| Scheduler (cron, Scheduled Job Type) | ✅ background cron tick with `Scheduled Job Type`/`Log`, Desk Run Now | — |
| Email queue & templates | ✅ `Email Queue` with retries, outbox files, flush; templates pending | user templates |
| Notifications (share/mention/assignment) | ✅ assignment and @mention emails + ToDo assignment rows | in-app notification docs |
| File storage & serving | ✅ `data/files` + `data/private/files`, `/files/*` public, `/private/files/*` owner/linked-doc gated | CDN/S3 backends |
| Realtime (socket.io → SSE) | ✅ `GET /api/events` (+ `/admin/api/events`) SSE stream, `doc_update` on create/update/delete/submit/cancel/amend/rename, permission-filtered per subscriber, Desk live form refresh | realtime notifications |
| Error log / Activity log / Access log | ✅ `Activity Log`, `Access Log`, `Error Log` DocTypes written by the engine (CRUD lifecycle, login/logout/failures, 5xx, `frappe.utils.log_error`), readable in the Desk | log retention policy |
| Rate limiting | ✅ `DOKTYPE_RATE_LIMIT` / `DOKTYPE_RATE_LIMIT_WINDOW` sliding window on `/api/*` and `/admin/api/*`, Frappe-shaped 429 + `Retry-After` | per-user tuning |
| Backup / restore | ✅ `db:backup` + `db:restore` (main file and MVCC sidecars, `force:1` overwrite guard) | scheduled backups |
| Bench CLI (migrate, console, set-config) | ✅ `start`, `task`, `db:console` (SQL arg or stdin), `db:backup`/`db:restore`/`db:checkpoint`/`db:vacuum`, `config:get`/`config:set`, `logs` | bench site/app management |
| Health & metrics | ✅ `/api/health`: version, pid, uptime, db status, pool/journal, request counters, supervised process counts (full) | — |
| Web forms / portal / website | 🟡 static web variant | later |
| Fixtures sync | 🟡 boot-time import | export side, #38 |

## Loco building blocks → Frappe equivalents

| Loco | Frappe / bench | doktype usage |
| --- | --- | --- |
| `boot` / `after_context` | site init | opens Turso, registers shared stores |
| `initializers` | `bench migrate` (DocTypes) | syncs DocType tables |
| `routes` / controllers | `frappe.app` routes | `/api/resource`, `/api/method`, `/api/auth`, Desk |
| `middlewares` | werkzeug middlewares / site filters | Frappe error envelope middleware |
| Auth (JWT) | sessions + CSRF + API keys | JWT plus sid/CSRF cookies and `token k:s` |
| `Task` registry | `bench` commands | `user:create`, `db:backup/checkpoint/vacuum` |
| `Queue` workers | RQ workers | persistent `RQ Job` queue + Loco download worker |
| Mailers | `frappe.sendmail` | `Email Queue` with file outbox; Loco SMTP mailer |
| `shared_store` | site cache / boot | Turso handle, registry, process manager |
| Config (env vars) | `common_site_config.json` | `DOKTYPE_*` envs documented in README |
| Migrations (SeaORM) | `bench migrate` (app schema) | auth/user tables; DocType DDL is runtime |
| Embedded `web/dist` | assets build + service worker-free desk | via `include_dir`, no runtime Node |

## What stays different by design

* **No rebuild for DocType changes.** Frappe needs `bench migrate` + asset build
  for some things; doktype syncs tables online.
* **One process, one file.** No MariaDB, Redis cache, Redis queue, socket.io or
  Node/esbuild at runtime — Turso + SSE + in-process workers replace them.
* **No Python runtime.** Server scripts run in embedded QuickJS (#28/#42).
* **The doktype Desk is Vue 3 + Vite + Tailwind 3** with headless Reka UI
  primitives, so it stays visually aligned with Frappe through the Espresso
  token preset while owning the component code; it is compiled at build time only.
