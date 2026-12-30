# Frappe compatibility map

What a Frappe DocType brings with it, how doktype covers it today, and which gap
task closes it. Status: ✅ done · 🟡 partial · ❌ missing.

**Scope: Frappe Framework only** (`frappe/frappe`, verified against a local
v16.62.0 framework checkout). ERPNext, HRMS and other apps are deliberately
out of scope for now: doktype builds the *framework* first, and the
ecosystem — apps built on doktype, the way ERPNext is built on Frappe —
comes later (app bundles are the first step there). ERPNext-shaped names
among doktype's seeded demo DocTypes (Item, Customer, Sales Invoice, …)
are sample data for exercising the engine, not parity claims.

Task IDs refer to the project plan (the working task list).

Master all-tiers matrix (consolidated + Rust Anything cross-check): [parity-matrix.md](parity-matrix.md).

## Full edition vs Frappe bench — parity summary

The detailed tables below describe the **full** edition (the default build).
**lite** is identical except it drops the dev process supervisor and the
(not-yet-real) Loco download worker; **web** is a static host with no
DocType surface at all — see [Architecture → Editions](architecture.md#editions)
for the capability matrix per edition.

| Area | doktype full vs Frappe bench | Parity | Main remaining gaps |
| --- | --- | --- | --- |
| DocType engine & tables | Runtime registry, `tab&lt;DocType&gt;` sync, naming series, child tables, Singles save/get | ✅ Full | Desk page for Single DocTypes |
| Document lifecycle | submit/cancel/amend, rename, versions, duplicate/bulk edit | ✅ Full | — |
| Field behavior | reqd/unique/defaults, link existence, precision formatting | 🟡 Partial | `fetch_from` applied on save (+ Desk fetch-confirm prompt); `depends_on`/`mandatory_depends_on` Desk-evaluated only |
| Permissions & auth | roles, permlevel masking, `if_owner`, user permissions, doc shares, sid/CSRF sessions, API keys | ✅ Full | Role-profile expansion, key rotation, configurable password policy |
| Desk — vendored Frappe frontend (`/desk`) | Real pinned Frappe Desk over doktype backend: boot payload, REST v2, `db.js`/`form` methods | ✅ Full | Generated workspace is a single "Home"; more `frappe.*` surface as UI testing reaches it |
| Desk — native doktype Desk (`/admin`) | Vue/Reka shell, list (kanban/calendar/gantt/tree/gallery/map)/form/timeline, filters, settings, reports, dev page, Files page, Inbox, Quick Entry dialog, print preview, form tour, system console, Users entry (browser-verified) | 🟡 Partial | visual builders (form/workflow/print-format), list-view client scripts, custom controls |
| Files & attachments | `File` DocType, multipart upload, public/private serving with owner/link checks | ✅ Full | CDN/S3 backends |
| Comments, tags, assignments | Comment/feed merge, assign_to, Tag Link, Desk Activity tab | ✅ Full | — |
| Workflow | transitions + actions, role gating, auto submit/cancel, Desk buttons/badge | ✅ Full | — |
| Scheduler & job queues | cron `Scheduled Job Type`/`Log` + persistent `RQ Job` (retries/backoff), Desk Run Now | ✅ Full | Loco download worker is still a scaffold stub (real queue work runs in the scheduler tick, both editions) |
| Email | queue, retries, flush, file outbox + SMTP via Email Accounts, assignment/@mention notifications, templates | ✅ Full | Inbound mail-to-doc ingestion (Tier 3 row below) |
| Reports & print/PDF | Query Reports (SELECT-only), Typst PDF, user Print Format DocType | 🟡 Partial | Visual report builder |
| Data import/export | CSV export_query + import_file with hooks and per-row errors, Desk buttons | 🟡 Partial | Fixtures *export* side (#38) |
| Search & saved filters | permission-filtered global search, owner-scoped saved filters | ✅ Full | — |
| Realtime | SSE `doc_update` + `list_update` on every mutation, targeted `notification` events, progress/custom broadcasts, permission-filtered per subscriber | ✅ Full | In-sandbox `frappe.publish_realtime` via the db bridge |
| Cache | TTL cache, per-user namespaces, tag invalidation, size cap | ✅ Full | Bootinfo payload completeness |
| Ops: migrate, backup, CLI, health | online schema sync (no rebuild), `db:backup/restore/checkpoint/vacuum`, scheduled backups (`doktype.db.backup` job), console/config/logs tasks, `/api/health` | 🟡 Partial | Column rename/drop, no bench site management (single-site by design) |
| Apps & extensibility | Server Scripts (QuickJS hooks + `script.*` APIs), app bundles (export/import/watch), Client Scripts (Form/List), patches runner, MCP (all 13 Frappe tools, method tools System-Manager-gated) | 🟡 Partial | Bench app ecosystem; HTTP-bound builtins reachable only via REST (MCP call_method subset); Flow daemon/RAG, Studio visual editor, LDAP/Google sync depth |
| Translations | `Language`/`Translation` doctypes, `frappe.translate.*` methods, Desk `__()`, `.po` import/export (contexts + plurals) via `doktype.translate.import_po`/`export_po` | 🟡 Partial | Remaining UI string coverage |
| Multi-tenancy & scaling | single site per binary, by design | ❌ Missing (intentional) | One process owns the Turso file; sites/horizontal scaling are optional-later |
| Websites / portals / web forms | Web Forms engine (published gate, whitelisted fields, Frappe `/list|new|&lt;name&gt;|&lt;name&gt;/edit` subroutes), portal (`/me` account + `/portal/&lt;route&gt;` lists/details), bare web-view routes (incl. dynamic `&lt;field&gt;` templates), published Web Pages (incl. dynamic routes), Website Themes with SCSS-subset compilation | 🟡 Partial | Full Sass `@extend`/partials |

Counted across the exact + detailed tables below: **79 ✅ done · 25 🟡 partial · 8 ❌ missing** (112 tracked capabilities; the summary above is a rolled-up view of the same items). In short: the DocType/document/permissions core and
the Frappe *protocol* surface (both Desks, REST v1/v2, `/api/method`) are at
parity; the gaps are authoring conveniences (Singles/users pages, templates,
visual report builder), field-behaviour corners (`depends_on` conditional-mandatory),
and deliberately-out-of-scope platform pieces (multi-tenancy, bench tooling).

## Exact feature matrix — full edition

Item-by-item status for the full (default) edition. The summary above rolls
these up by area; the older detailed tables after this section track the
same ground from the task-plan side.

Property-by-property detail for every DocType/DocField/DocPerm property is
in the [DocType matrix](doctype-matrix.md); the tables here are the
feature-level roll-up.

### Field types

| Frappe field type | doktype full | Behavior |
| --- | --- | --- |
| Data, Text, Long Text | ✅ Full | Stored as string; `reqd`/`unique` enforced |
| Small Text, Text Editor, Markdown Editor, HTML Editor, Code | 🟡 Partial | Stored as text/HTML/markdown/code; rendering is Desk/client-side, no format validation beyond reqd/unique |
| Int | ✅ Full | Integer coercion + validation |
| Float, Currency, Percent, Rating, Duration | ✅ Full | Numeric coercion; currency/percent formatting in Desk |
| Check | ✅ Full | Boolean stored 0/1 |
| Date, Datetime, Time | ✅ Full | Formats normalized and validated on write |
| Select | ✅ Full | Enum validated against the field's options |
| Autocomplete | 🟡 Partial | Stored as string; Link-style existence is not enforced |
| Phone, Barcode, Icon | 🟡 Partial | Stored as string; no phone/barcode validation or icon picker |
| Attachment Gallery, Vue Component | 🟡 Partial | Gallery/custom-component rendering not implemented; values round-trip as stored |
| MultiSelect | 🟡 Partial | Stored as text; options are not enum-enforced like Select |
| JSON | ✅ Full | Structured JSON validated on write |
| Link | ✅ Full | Target existence enforced on create/update |
| Dynamic Link | ✅ Full | Target DocType resolved from the sibling field; existence enforced |
| Table | ✅ Full | Child documents saved/fetched through the parent |
| Table MultiSelect | 🟡 Partial | Handled by the Table path; multi-select link semantics are partial |
| Attach, Attach Image, Image, File | 🟡 Partial | Stored as file references; upload/serving via the File DocType flow, no field-native widget parity |
| Password | ✅ Full | AES-256-GCM encryption at rest when `DOKTYPE_PASSWORD_KEY` is set (`enc:v1:` stored form, decrypted on read, excluded from version history); plaintext storage when unset (set the key in production) |
| Color, Geolocation, Signature | 🟡 Partial | Stored as string/JSON values; no native picker/signature-pad parity in the Desk |
| Layout & display (Section Break, Column Break, Tab Break, Heading, Fold, HTML, Button, Read Only) | 🟡 Partial | Presentation-only types are skipped in storage and the API schema; value-carrying Read-Only fields are display-only |

### DocType properties

| Property group | doktype full | Notes |
| --- | --- | --- |
| Identity & naming (`name`, `module`, `autoname` hash/`field:`/`format:`/`naming_series:`/`autoincrement`/`UUID`/`prompt`, Document Naming Rule, `naming_series`, `title_field`, `search_fields`, `sort_field`/`sort_order`, `image_field`) | 🟡 Partial | All modes enforced (counter table, UUID v7 + validation, prompt error + Desk dialog, Naming Rule consult); only the `naming_rule` form-label JSON without an `autoname` pattern stays inert (preserved in `extra`) |
| Kinds (`istable` child tables, `issingle`/`tabSingles`, `is_submittable` docstatus lifecycle) | ✅ Full | Singles save/get work; Desk page for Singles is the gap |
| Tree/virtual DocTypes (`is_tree`, `is_virtual` at DocType level) | ✅ Full | `is_virtual` executed (no table; `virtual_get_list`/`virtual_get_doc` Server Script providers, engine-side masking, read-only writes); `is_tree` executed (nested-set `lft`/`rgt` rebuilt transactionally on create/move/delete + Desk tree view; field-level `is_virtual` *is* enforced: skipped in storage) |
| Lifecycle flags (`allow_rename`, `allow_copy`, `allow_import`, `track_changes`) | ✅ Full | Rename, duplicate, CSV-import gate and `tabVersion` history enforced |
| Display/behavior flags (`field_order`, `default_print_format`, `max_attachments`, `editable_grid`, `quick_entry`, `show_title_field_in_link`, `show_name_in_global_search`, `in_create`, `read_only_onload`, `allow_guest_to_view`, `allow_events_in_timeline`, `allow_auto_repeat`, `is_calendar_and_gantt`, `track_seen`, `track_views`) | 🟡 Partial | Parsed and persisted; per-flag Desk enforcement varies (`default_print_format` feeds the PDF path) |
| Field flags (`reqd`, `unique`, `read_only`, `hidden`, `permlevel`, `allow_on_submit`, `no_copy`, `set_only_once`, `in_list_view`, `in_standard_filter`, `in_global_search`, `precision`) | ✅ Full | Enforced in the engine, list views and search |
| `fetch_from` (+`fetch_if_empty`), `depends_on`, `mandatory_depends_on` | 🟡 Partial | `fetch_from` applied on save (overwrite/fill-if-empty) + `validate_link_and_fetch` + Desk fetch-confirm prompt; `depends_on`/`mandatory_depends_on` evaluated in the Desk only (no server conditional-mandatory check, mirroring Frappe's client-driven split) |
| Unknown/Frappe-extra properties (`extra` flattened map) | ✅ Full | Preserved and round-tripped on save/export |
| v16 presentation/routing props (`icon`, `color`, `timeline_field`, `subject_field`/`sender_field`, `web_view`/`route`, `default_view`, `hide_toolbar`, `beta`/`deprecated`, `documentation`) | 🟡 Partial | Preserved via `extra`; not rendered or enforced specially |
| Field-property long tail (`print_hide`, `width`, `read_only_depends_on`, `sticky`, `translatable`, `oldfieldname`/`oldfieldtype`) | 🟡 Partial | Typed + enforced: `link_filters`, `fetch_if_empty`, `mask`. Remaining tail preserved via field `extra`; enforcement varies (bulk edit ✅ via `bulk_update`) |

### Platform completeness

| Frappe platform feature | doktype full | Notes |
| --- | --- | --- |
| Webhooks | ✅ Full | `Webhook` doctype (prompt-named like Frappe): doc events, conditions, JSON/form bodies from Webhook Data rows or `doc.*` templates, custom headers, HMAC signature header, fire-and-forget delivery |
| Email templates | ✅ Full | `Email Template` seeded (subject/response/response_html/use_html); rendered by notifications and `doktype.email.render_template`; HTML part supported in queue/SMTP sends |
| Notification rules (Notification DocType) | ✅ Full | Event triggers (New/Save/Value Change/Submit/Cancel) with QuickJS conditions; Email + System Notification channels, Email Template rendering, recipient resolution (cc/bcc, document-field, by-role) |
| Query Reports | ✅ Full | SELECT-only raw queries + Desk Reports page |
| Visual report builder | ❌ Missing | — |
| Script Reports / Custom Reports / graph reports | ✅ Full | Script Reports ✅ (Server Script API methods returning {columns,result} or [columns,rows] + trailing chart/message tuple elements, filters passthrough, report-perm gated); Custom Reports ✅ (reference chain, column selection, lookup columns, `save_report`, `scripts/customreport.sh`, Desk builder dialog); graph/chart reports ✅ (script chart passthrough + Add Chart dialog with per-user persisted {type,X,Y}, Bar/Line/Percentage/Pie/Donut rendering) |
| Letter Head | ✅ Full | `Letter Head` doctype seeded; applied in `download_pdf` (format-pinned or `is_default`), HTML content converted to text, Typst markup supported, disabled skipped; header/footer images pending |
| Patches & bench app ecosystem (apps, marketplace) | 🟡 Partial | `patches.txt` runner + `Patch Log` shipped (INI/legacy formats, `execute:` snippets, `Patch` Server Scripts, boot + `patches:run` task, skip-failing/never-skip, multi-file aggregation via `./patches.d/`, snapshot rollback in task and boot; `scripts/patches.sh` 34/34). App bundles (export/import/watch) + online migration are the shipped equivalents for the rest |
| Multi-site | ❌ Missing (intentional) | One site per binary by design; see the summary above |
| Kanban board view | 🟡 Partial | Native Desk list page gains a Kanban view grouped by a Select field (or docstatus), drag cards to move (update via API), click to open; group field is auto-picked (status-like Select first), no per-DocType board config yet |
| Calendar & Gantt views | 🟡 Partial | Native Desk gains Calendar (month grid over a Date/Datetime field or Creation, server-side range filters) and Gantt (month-window bars over start/end date fields, clipped, click-through) views; vendored boot payload `calendars: []` unchanged |
| Dashboard Chart & Number Card | ✅ Shipped | Number Cards + Dashboard Charts seeded and rendered on Workspaces (group-by bars over the list API); see the parity matrix |
| Auto Repeat | ✅ Shipped | `Auto Repeat` doctype + scheduler tick copies the reference doc on schedule (frequency/repeat_on_day honoured, optional submit) |
| Assignment Rule (auto-assign on create) | ✅ Shipped | `Assignment Rule` + users child seeded; save hooks unassign→assign (round robin/load balancing/based-on-field) |
| Web Page / portal | 🟡 Partial | Published Web Pages (`/webpages/&lt;route&gt;` incl. dynamic routes, MiniJinja, blocks, date windows), portal (`/me` account section + profile/password/connected-apps, `/portal/&lt;route&gt;` lists/details with timeline), slideshows, context scripts; full Sass `@extend`/partials pending |
| Web Forms | ✅ Shipped | `Web Form`/`Web Form Field` seeded; public pages at `/webform/&lt;route&gt;` with Frappe subroutes (`/list`, `/new`, `/&lt;name&gt;`, `/&lt;name&gt;/edit`): published gate, whitelisted fields, read-only stripping, `login_required`, `allow_edit`/`allow_multiple`, ownership rules or `apply_document_permissions`; `scripts/webform.sh` 19 checks + browser smoke |

## Desk UI (Frappe's own frontend)

| Frappe feature | doktype today | Gap |
| --- | --- | --- |
| Desk bundle + assets | ✅ vendored frappe/frappe (pinned SHA), built with Frappe esbuild; `/desk` serves `desk.html`, `/assets/*` the built tree | — |
| v16 boot payload | ✅ `workspaces.pages` (Home shell), `module_sidebars`, `canonical_shell`, `entity_module`, `module_app`, `home_shell`, `docs` metas, `page_info`, permission lists | vendored-Desk boot workspace stays synthetic single "Home"; the native `/home` reads real Workspace docs (shipped) |
| Session/cookies expected by `request.js` | ✅ `sid`, `csrf_token`, `user_id` (percent-encoded), cleared on logout | — |
| Desk method surface | ✅ `getdoctype`, `getdoc`, `get_docinfo`, `get_desktop_page`, `search_link`, boot translations/session defaults/user permissions/recent tasks, `savedocs`/`submit`/`cancel` | further `frappe.*` calls surfaced by UI testing |
| REST v2 used by `db.js` | ✅ `document/&lt;dt&gt;` GET/QUERY/POST, `document/&lt;dt&gt;/&lt;name&gt;` GET/PATCH/PUT/DELETE (trailing-slash aliases), `doctype/&lt;dt&gt;/count`, `doctype/&lt;dt&gt;/meta`; mirrored under `/admin/api/v2` | — |
| Upgrade path | 🟡 bundles rebuilt from `desk/FRAPPE_SHA` | build scripted in vendoring notes, not yet a `make` target |

## DocType engine

| Frappe feature | doktype today | Gap |
| --- | --- | --- |
| DocType JSON (fields, options, child tables) | ✅ runtime registry | — |
| `tab&lt;DocType&gt;` tables, auto schema sync | ✅ initializer + ALTER sync | — |
| naming series + modes (`.YYYY.`/`{token}`/`#` runs, hash, `field:`, `naming_series:`, `autoincrement`, `UUID`, `prompt`, Document Naming Rule) | ✅ engine; prompt without a name errors with Frappe's message and the Desk answers with a name dialog | — |
| Standard columns + child table columns | ✅ | — |
| `owner/creation/modified/modified_by/docstatus/idx` | ✅ | — |
| Submit / cancel / amend | ✅ | — |
| Rename doc (with series, `allow_rename` default) | ✅ cascades to Link/Dynamic Link fields + loose refs (Comment/File/DocShare/User Permission) | — |
| Duplicate name → `DuplicateEntryError` (409) | ✅ | — |
| Optimistic locking (`modified` timestamp check, Frappe `check_if_latest`) | ✅ full-doc update with stale `modified` → 417 `TimestampMismatchError` (Frappe message verbatim); partial updates without `modified` pass (Frappe v2 PATCH semantics) | singles current-modified edge covered by unit tests; submit/cancel load fresh server-side |
| Version history (tabVersion) | ✅ endpoint + Desk tab | — |
| Delete guard (`LinkExistsError` 417 when linked; `?force=1` overrides) + reference cleanup (shares/comments/versions/files) + series revert | ✅ | — |
| Save flags (`ignore_permissions`/`ignore_links`/`ignore_mandatory`) | ✅ internal `SaveOptions` threaded through create/update/singles/children (`*_with_options` entry points for importers/installers; HTTP/MCP always run full checks) | — |
| Single DocTypes (tabSingles) | 🟡 save/get endpoints | Desk page for singles |
| Link field validation on save | ✅ existence enforced on create/update | — |
| `fetch_from` | ✅ applied on save (overwrite unless `fetch_if_empty`) + `validate_link_and_fetch` API + Desk fetch-confirm prompt on Link change | — |
| `depends_on` / `mandatory_depends_on` | 🟡 parsed | Desk conditional rendering + server check |
| Defaults, `reqd`, `unique`, read-only | ✅ validated in engine | — |
| Numeric precision, currency formatting | ✅ Desk + list formatting | — |
| Permissions: role / permlevel / if_owner | ✅ enforced on list/get/create/update/delete; permlevel fields masked and write-restricted; DocPerm `report`/`export`/`import`/`print`/`select` bits enforced at their endpoints (Frappe `can_export`/`can_import`/query_report semantics; `email` is a UI hint in Frappe too); `mask` enforced with Frappe `mask_field_value` patterns; `permission_query_conditions` script hook AND-ed into user-facing lists | — |
| User permissions (row-level) | ✅ `__doktype_user_permission`, list/get/create/update/delete filters, `frappe.add_user_permission`/`remove_user_permission`/`get_user_permissions` | — |
| Doc shares | ✅ `__doktype_doc_share`, `frappe.share.add`/`remove`/`get_users`, REST `/share` endpoints, read/write/share grants for user/role/everyone | — |
| Role profiles | 🟡 DocType + `User.role_profile` link stored | expanding profile into role rows |
| Comments / tags / assignments / feed | ✅ `Comment` DocType (author forced, read-checked), `frappe.desk.form.load.get_docinfo` merging comments + versions + assignments + tags, `assign_to.add/remove` (ToDo + Assignment comment), `add_tag/remove_tag` (Tag Link), Desk Activity tab with composer and tag/assignee chips | — |
| Attachments (File DocType) | ✅ `File` DocType, `upload_file` multipart, `frappe.delete_file`, Desk attach upload button, `attached_to_*` linking | — |
| Workflow states & actions | ✅ `frappe.model.workflow.get_transitions` + `apply_workflow`; role-gated transitions, auto submit/cancel, Desk action buttons + state badge | — |
| Duplicate / bulk edit | ✅ Desk Duplicate button; `frappe.client.bulk_update` with per-row errors; list bulk-edit toolbar | — |
| Scheduled jobs (cron) | ✅ `Scheduled Job Type` + `Scheduled Job Log`, background tick, Desk Run Now | — |
| Persistent queue | ✅ `RQ Job` with JSON args, retries/backoff, last-error; `doktype.queue.enqueue` / `run_job` | — |
| Email Queue | ✅ queue + retries + flush + file outbox + Desk Send Now; assignment and @mention notifications; user Email Templates rendered (`render_template`, accounts resolved at send time) | — |
| Hooks: `doc_events`, server scripts | ✅ Sandboxed JS `Server Script` hooks inside the document service (exact + `*` wildcard; mutate/veto docs) + `permission_query_conditions`/`link_query` script hooks + whitelisted `script.*` methods + `frappe.db.*`/`frappe.get_*`/`frappe.insert`/`publish_realtime` bridge (admin-context, depth-guarded) | — |
| Client scripts / custom HTML | 🟡 Partial | Client Scripts v1: `Client Script` doctype (dt/view/enabled/script), Desk script manager with `frappe.ui.form.on` handlers (object or fieldname form), `*` wildcard scripts, serial event triggering (setup/refresh/field changes), frm shim (set_value, get_field, add/remove_custom_button, disable/enable_save, call, msgprint); List-view scripts and custom HTML pending |
| Print formats, letter head, PDF | ✅ Built-in Typst PDF (`frappe.utils.print_format.download_pdf`, Desk button) plus user `Print Format` doctype: Typst template with `doctype`/`name`/`fields`/`field_*` bindings, per-record format selector, disabled/doctype validation, Letter Head application; Print Settings gate draft/cancelled prints with Frappe's messages. HTML/Jinja formats execute for preview + browser print (`doktype.print.render_html`, CSS + letterhead); server-side PDF stays Typst (a single binary has no browser engine; Frappe needs wkhtmltopdf/Chrome for HTML→PDF) | #38 |
| Query reports / report builder | ✅ Query Reports + Custom Reports + Script Reports; visual Report Builder v1 (DocType/columns/filters → live preview → save as Query Report) | #38 |
| Data import/export (CSV) | ✅ `frappe.desk.reportview.export_query` writes a filtered CSV to a private File; `data_import.import_file` creates records from CSV with hooks and per-row errors; Desk Export/Import buttons | #38 |
| Global search | ✅ `frappe.utils.global_search.search` (name/title/`in_global_search` fields, permission-filtered) + Desk palette records section | — |
| Saved filters | ✅ `List Filter` doctype (owner-scoped, `reference_doctype`/`user`/`filter_name`/`filters`), `frappe.desk.listview.get_saved_filters/save_filter/delete_filter`; Desk list filter builder with save/apply/delete chips | #39 |
| Translations / date-time formats | 🟡 Partial | `Language`/`Translation` doctypes, `frappe.translate.translate`/`get_translation_dict` (incl. `source:context` keys), per-user language, Desk `__()` helper; `.po` import/export shipped (contexts, plurals, multiline; `scripts/po.sh` 16/16); remaining UI strings + date-time formats pending |
| Custom Fields / Property Setters | ✅ `Custom Field` + `Property Setter` doctypes seeded; rows merge into every meta load (insert_after positioning, cast property setters, invalid merges fall back to standard with a warning); stored DocType JSON stays standard-only | Customize Form UI (Tier 4) |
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
| Users & roles management | ✅ `User` DocType mirrored to `tabUser`, create/disable/delete drives the login, roles from `Has Role` child table, Users nav entry in the Desk | — |
| Cache (`frappe.cache`, bootinfo) | ✅ TTL cache with per-user namespaces, tag invalidation, stats, `DOKTYPE_CACHE_ENTRIES` cap | bootinfo payload |
| Background jobs (RQ queues) | ✅ persistent `RQ Job` queue with retries/backoff (`doktype.queue.*`); Loco download worker | — |
| Scheduler (cron, Scheduled Job Type) | ✅ background cron tick with `Scheduled Job Type`/`Log`, Desk Run Now | — |
| Email queue & templates | ✅ `Email Queue` with retries, outbox files, flush; user Email Templates rendered at send time | — |
| Notifications (share/mention/assignment) | ✅ assignment and @mention emails + ToDo assignment rows | in-app notification docs |
| File storage & serving | ✅ `data/files` + `data/private/files`, `/files/*` public, `/private/files/*` owner/linked-doc gated | CDN/S3 backends |
| Realtime (socket.io → SSE) | ✅ `GET /api/events` (+ `/admin/api/events`) SSE stream, `doc_update` on create/update/delete/submit/cancel/amend/rename, permission-filtered per subscriber, Desk live form refresh | realtime notifications |
| Error log / Activity log / Access log | ✅ `Activity Log`, `Access Log`, `Error Log` DocTypes written by the engine (CRUD lifecycle, login/logout/failures, 5xx, `frappe.utils.log_error`), readable in the Desk; RQ Job/Scheduled Job Log retention capped on the scheduler tick | — |
| Rate limiting | ✅ `DOKTYPE_RATE_LIMIT` / `DOKTYPE_RATE_LIMIT_WINDOW` sliding window on `/api/*` and `/admin/api/*`, Frappe-shaped 429 + `Retry-After` | per-user tuning |
| Backup / restore | ✅ `db:backup` + `db:restore` (main file and MVCC sidecars, `force:1` overwrite guard) | scheduled backups |
| Bench CLI (migrate, console, set-config) | ✅ `start`, `task` (incl. `patches:run` with rollback, `app:export/import/watch`, db tasks), `db:console` (SQL arg or stdin), `db:backup`/`db:restore`/`db:checkpoint`/`db:vacuum`, scheduled backups via job, `config:get`/`config:set`, `logs` | bench site/app management (single-site by design) |
| Health & metrics | ✅ `/api/health`: version, pid, uptime, db status, pool/journal, request counters, supervised process counts (full) | — |
| Web forms / portal / website | 🟡 Web Forms + portal + website engines shipped (see parity matrix Tier 4) | full Sass, Web Page dynamic routes |
| Fixtures sync | ✅ bundle `fixtures` specs export/import both ways (identity-matched, fail/skip/overwrite) | — |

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
