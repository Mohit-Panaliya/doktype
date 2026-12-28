# Frappe deep audit — change checklist

How Frappe Framework (checked against a local **16.62.0** checkout,
`~/frappe/frappe-bench/apps/frappe`) actually behaves — engine, lifecycle,
permissions, naming, and Desk UI — against doktype today, as an actionable
checklist. **Scope: Frappe Framework core only.** ERPNext/HRMS/other apps
are out of scope until the ecosystem phase; bundles are the vehicle then.

Sources read for this audit: `frappe/model/document.py`,
`base_document.py`, `meta.py`, `naming.py`, `db_query.py`,
`rename_doc.py`, `delete_doc.py`, `frappe/permissions.py`,
`frappe/client.py`, `frappe/desk/form/load.py`, `desk/reportview.py`,
`desk/search.py`, `utils/background_jobs.py`, `utils/scheduler.py`,
`email/queue.py`, `hooks.py`, `custom/doctype/*`, `utils/nestedset.py`
(concept), and Desk JS under `public/js/frappe/` (`form/`, `list/`,
`views/`). Doktype counterparts are in `src/document_service.rs`,
`src/permissions.rs`, `src/naming.rs`, `src/scripts.rs`,
`src/controllers/`, and `web/src/`.

Priority: **P0** = parity/security/data-integrity blocker ·
**P1** = behaviour parity worth doing next · **P2** = polish/ecosystem.

## A. Meta loading, customization overlay, DocType sync

Frappe behavior: `Meta.load_from_db()` then `process()` merges **Custom
Fields** (`tabCustom Field`, `meta.py:add_custom_fields`) and **Property
Setters** over the JSON DocType, per installed app order; Custom DocPerms
similarly overlay permissions. Virtual doctypes resolve through controller
classes; tree doctypes use nested-set (`lft`/`rgt`).

- [x] **P0 Custom Field / Property Setter overlay — ✅ shipped (engine)** — `Custom Field`/`Property Setter` doctypes seeded; rows merge at every registry load + reload on write (insert_after positioning, duplicate rejection with Frappe's message, cast property setters, invalid-merge fallback). Stored DocType JSON stays standard-only; tables gain custom columns. Remaining: Customize Form UI (Tier 4).
- [x] **P0 Virtual DocTypes — ✅ shipped** — `is_virtual` skips table sync; Server Script providers `virtual_get_list(args)`/`virtual_get_doc(name)` feed list/get (HTTP callers pass script ctx via `list_with_ctx`/`get_with_ctx`), engine applies read checks + masking; writes rejected read-only; provider-less lists are empty. Verified live.
- [x] **P1 Nested-set trees — ✅ shipped (engine)** — `lft`/`rgt` columns for `is_tree` doctypes; bounds rebuilt transactionally on create/update(parent move)/delete (full DFS rebuild, contiguous 1..2n invariants verified live); parent field via `nsmt_parent_field` or self-Link. Desk boot `nested_set_doctypes` payload still empty (vendored Desk tree protocol is a later surface).
- [x] **P1 Module classification — ✅ shipped (validation)** — `Module Def` doctype seeded (autoname `field:module_name`); records auto-seeded for built-in modules at boot; DocType saves reject unknown/empty modules; bundle installs auto-create their modules. Remaining: Desk sidebar grouping by module/`document_type` (presentation).
- [x] **P1 DocType Action/Link/State tables — ✅ shipped (actions/links; states preserved-only)** — Frappe: `actions` (custom buttons), `links` (connections), `states` (document states) are child tables with engine effects. Doktype: `DocType Action`/`DocType Link` seeded; actions execute from the Desk form and links render as connection counts ✅ shipped. `states` rows remain preserved-only.

## B. Document lifecycle & hooks

Frappe insert order (`document.py:676 insert`): `check_if_latest` →
`_validate_links` → `before_insert` → **set_new_name** → parent-in-children →
permlevel validation → `run_before_save_methods` (`validate` method +
`before_save` doc_events) → `_validate` → DB insert (parent+children) →
`after_insert` → amended-from handling + attachment copy →
`run_post_save_methods` (`on_update`, …). Save/submit/cancel mirror this
with `check_if_latest` on every write.

- [x] **P0 Move hooks into the engine — ✅ shipped** — Frappe hooks fire inside `Document` for *every* entry point. Doktype hooks fire only in REST controllers (`resource.rs`/`api_v2.rs`); MCP tools, bundle import, data import and scheduler jobs bypass DocType Event scripts entirely. *Done: hooks fire in `document_service` create/update/submit/cancel/delete for every entry point (REST/v2/MCP/imports/scheduler); controllers are thin.*
- [x] **P0 Naming timing — ✅ shipped** — Frappe names the doc *between* `before_insert` and `before_save` (scripts in `before_save` see the final name; child names set too). Doktype names inside the service, after both controller hooks. *Action: as part of the engine-hooks move, generate the name after `before_insert`.*
- [x] **P0 Optimistic locking — ✅ shipped** (supplied-only `modified` check in `update_in_tx`/`save_single_in_tx`, HTTP 417 with Frappe's message, unit tests + LOCK SMOKE; submit/cancel load fresh server-side like Frappe v2) — Frappe `check_if_latest` (`document.py:1355`) compares `modified` and throws `TimestampMismatchError` on stale saves/submits. Doktype: no check anywhere (last-write-wins). *Action: accept expected `modified` on update/submit/cancel; Desk form already round-trips doc JSON — enforce when present.*
- [x] **P0 Rename cascades — ✅ shipped** — Frappe `rename_doc` (`model/rename_doc.py:108`) updates **every Link field in every DocType**, dynamic links, shares, user permissions, comments and attachments (`update_link_field_values:418`). Doktype `rename_in_tx` updates only the row, child `parent` pointers and `tabVersion`. *Action: registry-wide cascade in `rename_in_tx`.*
- [x] **P0 Delete references — ✅ shipped** — Frappe `delete_doc` (`model/delete_doc.py:24`) handles references (`delete_references:561`, `delete_dynamic_links:542`, comments/versions/attachments cleanup). Doktype deletes row+children only — inbound links orphan silently; no link-count guard. *Action: link-count guard (refuse when referenced, `force` override) + cascade cleanup parity decision.*
- [x] **P1 Amend parity — ✅ shipped** — Frappe `validate_amended_from` + `copy_attachments_from_amended_from` on insert of an amended doc. Doktype amend exists; attachment copying unverified. *Action: copy File links on amend.*
- [x] **P1 Save flags — ✅ shipped** — internal `SaveOptions { ignore_permissions, ignore_links, ignore_mandatory }` threaded through create/update/singles/child tables (`create_with_options`/`update_with_options`); HTTP/MCP callers always use defaults (full checks). Bundle import keeps its two-phase flow on top.
- [x] **P1 Wildcard doc_events — ✅ shipped** — `hooks_for` merges exact-doctype then `"*"` scripts (`scripts.rs`); verified live in the hooks smoke (wildcard veto).

## C. Validation & field behavior

- [x] **P0 `fetch_from` overwrite mode — ✅ shipped** — Frappe fetches on validate for every `fetch_from` field when `fetch_if_empty=0`, overwrite included (`document.py` get_invalid_links → `set_fetch_from_value:3146`). Doktype applies fetch **only when the target is empty** (`document_service.rs` fetch loop) — i.e. always fetch-if-empty semantics. *Action: promote `fetch_if_empty` from `extra` to a typed field and honor both modes.*
- [x] **P1 Client fetch prompt — ✅ shipped (server method + Desk confirm)** — Frappe `frappe.client.validate_link_and_fetch` (`client.py:436`) returns fetched values; the form prompts when a fetched value would change. Doktype: endpoint absent, Desk link widget never prompts. *Action: implement the method + Desk prompt.*
- [x] **P1 Conditional mandatory/readonly — ✅ shipped (client-side, Frappe split mirrored)** — verified against Frappe v16 source: server `_get_missing_mandatory_fields` checks `reqd == 1` only, so doktype's server also enforces `reqd` only (deliberate parity, not a gap). Desk evaluates all three via a safe expression parser (`evalCondition`: doc/parent refs, comparisons, `&&`/`||`/`!`; `fn:`/function calls unsupported): visibility, save-blocking mandatory, and read-only rendering. Verified in-browser for both branches.
- [x] **P1 Link search filtering — ✅ shipped** — Frappe `search_link` (`desk/search.py:41`) applies `link_filters` (evaluated against the current doc), standard filters, and `get_query` hooks. Doktype `search_link` exists (`method.rs:387`) without `link_filters` enforcement. *Action: evaluate `link_filters` JSON in search + Desk link fields.*
- [x] **P1 `get_query` hook equivalent — ✅ shipped** — `link_query` Server Script hook on the target DocType returns extra filters merged into `search_link` (verified live).
- [x] **P2 Length/precision — ✅ shipped** — declared `length` enforced on save; Float/Currency/Percent rounded to `precision` (Currency default 2) in the validate loop.
- [x] **P2 Password encryption — ✅ shipped** — AES-256-GCM at rest (`enc:v1:`) when `DOKTYPE_PASSWORD_KEY` is set (hex key or passphrase-derived), decrypted on read, excluded from version diffs; plaintext when unset (documented footgun, Frappe-like config requirement).

## D. Permissions & security

Frappe: `has_permission` (`permissions.py:81`) layers role perms (incl.
permlevel), `if_owner`, user-permission match conditions
(`build_match_conditions`, `db_query.py:1048`), shares (shared-doc read
when role read is absent but `select` exists), domain restriction, and
app `permission_query_conditions` hooks (`db_query.py:1180`).

- [x] **P0 Enforce the remaining DocPerm bits — ✅ shipped:** Action variants + gates (export SM/bit + if_owner owner post-check, import SM/bit, report strict bit, print Read-or-Print via unchecked load, select-only shared lists). `email` intentionally ungated (no Frappe server gate exists). Verified by unit tests + PERMS SMOKE.
- [x] **P0 Select-only list access — ✅ shipped:** `select` (or any user permission) without `read` now yields shared-docs-only lists in `document_service::list`, mirroring `only_if_shared`; get already had the shared fallback. Verified in PERMS SMOKE.
- [x] **P1 Permission-query hooks — ✅ shipped** — `permission_query_conditions` Server Scripts (exact or `"*"`) return a SQL fragment AND-ed into user-facing lists incl. the count and select-only branch (`list_with_ctx`; internal callers pass no ctx). Scripts are trusted admin code, spliced verbatim. Verified live.
- [x] **P1 `mask` perm masking — ✅ shipped** — Frappe `DocPerm.mask` masks fields per role. Doktype: not typed; permlevel masking only.
- [ ] **P2 Login throttling** — Frappe auth lockout after repeated failures (`frappe/auth.py`). Doktype: generic rate-limit only.

## E. Database & query layer

- [x] **P1 `frappe.db.*` script parity — ✅ shipped** — native QuickJS bridge (`__doktype_bridge`) over block_in_place/block_on with poll-loop nesting and a recursion-depth guard: get_value/set_value/exists/count/get_list/get_all/sql (SELECT-only)/get_doc/insert/delete_doc/publish_realtime, admin context (scripts are trusted admin code). Verified live incl. nested insert→hook→count.
- [x] **P1 `get_all` semantics — ✅ shipped** — bridge `get_all` runs as Administrator (restrictions bypassed, matching internal-use semantics); never exposed over HTTP (script-sandbox only).
- [ ] **P2 Group-by/distinct list queries** — Frappe reportview validates group-by fields (`reportview.py:218 setup_group_by`). Doktype `ListOptions` is filter/order/page only.

## F. Naming

Frappe `set_new_name` (`naming.py`): `before_naming` hook → amended-name
suffix → autoincrement (DB sequence) → `UUID` (uuid7 + validation) →
issingle (name = doctype) → Naming Rule doctype (v16) → controller
`autoname()` method → `autoname` property (`field:`/`naming_series:`/
`prompt` client dialog/`format:` with `{.YYYY.}` tokens and `#` runs) →
hash fallback. Series counters live in `tabSeries` with revert-on-delete.

- [x] **P1 `autoincrement` + `UUID` modes — ✅ shipped** — doktype degrades both to series/hash-like names. *Action: counter-table autoincrement; uuid7 generation + name validation.*
- [x] **P1 `prompt` flow — ✅ shipped (API error contract + Desk dialog)** — Frappe raises a prompt the Desk answers with a dialog; the name is user-supplied. Doktype silently hashes. *Action: Desk prompt dialog + API contract.*
- [x] **P1 Naming Rule doctype (v16) — ✅ shipped** — `set_naming_from_document_naming_rule`: per-doctype Naming Rule rows drive naming without editing the DocType. Doktype: none. *Action: seed `Naming Rule` doctype, consult before `autoname`.*
- [x] **P2 Series revert — ✅ shipped** — Frappe `revert_series_if_last` on delete of the last numbered doc. Doktype: counters only move forward. *Action: revert when deleting the counter's current head.*

## G. Desk UI behavior

Frappe form lifecycle (`form.js`): `before_load` → `onload` (server
`run_onload` via `load.py:413`) → field triggers (`script_manager.trigger(fieldname)`
on change) → `validate`/`before_save` client scripts → save → refresh.
List view (`list/list_view.js`): filter area, saved filters, group-by
sidebar, stats; view factory switches list/kanban/calendar/gantt/tree.
Link widget: `search_link` + images + create-from-link (`can_fill_form`).

- [ ] **P0 Client scripts** — Frappe `Client Script` doctype + form `validate`/field triggers in the browser. Doktype: no client-script engine in either Desk (server scripts only). *Action: scoped JS engine for the native Desk (Frappe's script_manager semantics), or explicit wontfix.*
- [ ] **P1 Server `onload` hook** — Frappe `doc.run_onload()` enriches getdoc payloads. Doktype getdoc has no onload hook. *Action: `onload` DocType Event script called in getdoc paths.*
- [ ] **P1 Link widget parity** — search images (`desk/search.py:76 get_image_field`), create-from-link when permitted, `link_display_mode` (Search vs Select dropdown). Doktype: basic search only.
- [ ] **P1 Child-table grid** — Frappe grid: `editable_grid`, `row_format` Dynamic vs Compressed (child rows stored as JSON blob), quick-entry dialog (`form/quick_entry.js`), grid bulk operations. Doktype: basic child editor; row_format/grid_page_length are extra-preserved only.
- [ ] **P1 List views beyond list** — kanban ✅ shipped in the native Desk (grouped by a Select field or docstatus; drag-to-move via update API; `?view=kanban`). Calendar ✅ shipped too (month grid over a Date/Datetime field or Creation, server-side range filters, `?view=calendar`). Gantt ✅ shipped too (month-window bars over start/end date fields, `?view=gantt`). Remaining: tree view via `views/factory.js` (vendored boot payloads still stub them).
- [ ] **P1 Workspace/Home** — native Desk: `Workspace` doctype seeded + boot-seeded Home record + `/home` page rendering content shortcuts ✅ shipped (v1). Charts/number-cards rendering ✅ shipped (client-side aggregation over list/count APIs; Group By bars + Count/Sum/Average/Min/Max cards). Remaining: shortcut child-table rendering (content JSON used), timeseries charts, vendored Desk boot still synthetic single Home.
- [ ] **P2 Dashboard charts/number cards** — APIs exist in Frappe (`dashboard_chart`, `number_card` doctypes + dash page); ours stubs empty. *Action after Workspace.*
- [ ] **P2 Form tour / naming prompt / rename prompts** — small client behaviors (`prompt` naming §F, rename dialog, amended-doc banner).

## H. Jobs, scheduler, email, realtime

- [ ] **P1 Queue separation** — Frappe RQ queues `short/default/long` with worker scaling and job-log retention (`background_jobs.py:121 enqueue`, TTLs). Doktype: one tick executes due cron + RQ jobs sequentially — a long job delays the tick. *Action: separate long-job lane or worker pool.*
- [ ] **P1 App-hook schedules** — Frappe apps declare `scheduler_events` in `hooks.py`; doktype uses `Scheduled Job Type` rows (better in-UI story) but bundle manifests can't declare schedules yet. *Action: bundle `schedules` section creating Scheduled Job Types on import.*
- [x] **P1 Email accounts/templates — ✅ shipped (outgoing)** — Email Account doctype seeded with send-time resolution (explicit pin → sender match → default_outgoing → first enabled) over real SMTP (lettre; TLS/SSL/auth; Password-encrypted secrets); Email Template rendering incl. HTML part + `doktype.email.render_template`. Remaining: inbound mail ingestion (`email_append_to` mail-to-doc), incoming sync (IMAP).
- [x] **P1 Notification rules — ✅ shipped** — Notification doctype seeded; New/Save/Value Change/Submit/Cancel events with QuickJS conditions, Email + System Notification channels (Notification Log), recipient resolution (cc/bcc, document-field, by-role), Email Template rendering. Print/Slack/SMS channels and scheduled Days/Minutes events remain.
- [x] **P1 Realtime event types — ✅ shipped (server side)** — `list_update` alongside `doc_update`, per-user `notification` events (strict target-only filter), progress/custom broadcasts via `doktype.realtime.publish`. In-sandbox `frappe.publish_realtime` waits on the script bridge (Tier 3).
- [ ] **P2 Job retention** — Frappe caps failed-job logs (TTL/count); doktype logs grow unboundedly (no retention task yet).

## I. Files & attachments

- [x] **P1 Content-hash dedup + image handling — ✅ shipped** — SHA-256 dedup within privacy class (+ attachment scope), 300px `_small` PNG thumbnails with static serving, `make_attachments_public` honoured (Tier 1.5). Remaining: signed private-URL expiry tokens.
- [x] **P1 `max_attachments` enforcement — ✅ shipped** — File saves count existing attachments against the target DocType limit in `validate_and_coerce`.
- [ ] **P2 Private-file URL expiry tokens** — Frappe signs private file URLs; doktype gates by owner/link checks only.

## J. Reports & print

- [x] **P1 Report permission + types — ✅ shipped (builder v1)** — `report` bit enforced (Tier 1); Query Reports ✅; Script Reports ✅ (Server Script API methods, filters passthrough, tuple/object returns normalized); visual Report Builder ✅ v1 (DocType/columns/filters → live preview via `doktype.report.preview_query` → save as Query Report). Custom Reports ✅ shipped (reference chain, column selection, lookup columns, save_report); remaining: chart-type reports, Desk column-builder dialog.
- [x] **P1 Print draft/cancelled gate — ✅ shipped** — seeded `Print Settings` single; `download_pdf` refuses drafts/cancelled docs unless allowed, with Frappe's PermissionError messages (verified live).
- [x] **P1 Print pipeline decision — ✅ decided + Letter Head shipped** — Frappe v16 lists Typst as a first-class `pdf_generator`, so doktype keeps Typst as its only engine (single binary, no headless browser); HTML/Jinja print formats are preserved-not-executed (documented divergence). `Letter Head` doctype seeded and applied in `download_pdf` (format-pinned or `is_default`; HTML content converted to text, Typst markup supported, disabled skipped; header/footer images pending). Print Heading/Style doctypes remain preserved-only cosmetics.
- [ ] **P2 Print-format builder UI** — Frappe's visual builder pages (`printing/page/print_format_builder`) have no doktype analog; Desk Print Format editor is template-text only.

## K. Import/export, fixtures, migrations

- [ ] **P1 Fixtures export** — Frappe apps declare `fixtures` in `hooks.py` (records synced both ways). Doktype: boot import only (`users.yaml`); bundles carry no records. *Action: bundle `fixtures` section (records by DocType) export+import.*
- [ ] **P1 Data Import wizard parity** — Frappe template download (from DocFields, `in_import_template`), mapping, Insert/Update/Upsert modes, per-row error log DocType. Doktype `import_file` is a leaner single-shot path.
- [ ] **P2 Column rename/drop migrations** — rename ✅ shipped (`oldfieldname` executes at table sync, data preserved); column drop still not executed (orphan columns retained).
- [x] **P2 Patches** — Frappe `patches.txt` one-shot data patches tracked in `tabPatch Log`. Doktype: runner shipped (`Patch Log` seeded; INI/legacy parse identical incl. rerun-marker identity + `finally:`; `Patch` Server Scripts / `execute:` JS snippets; boot + `patches:run` task; skip-failing + never-skip; `scripts/patches.sh` 24/24). Remaining: per-app aggregation, per-patch rollback. *Action only if app ecosystem needs it.*

## L. Customization & app hooks (ecosystem interface)

Frappe's extension surface is `hooks.py` per app (`get_hooks`): `doc_events`
(incl. `"*"`), `scheduler_events`, `permission_query_conditions`,
`override_doctype_class`, `get_list_query`, `before_install`/`after_install`,
`on_login`/`on_session_creation`, `website_route_rules`, `page_renderer`.

- [x] **P0 Customization overlay — ✅ shipped (engine)** — see A. Custom DocPerm rows are ordinary DocPerm records on the DocType (already covered by the permission engine).
- [x] **P1 Wildcard + app-level doc_events — ✅ shipped** — `"*"` handlers merge after exact-doctype ones; app bundles carry Server Scripts (incl. the new query-hook events) as the app-hook vehicle instead of a `hooks.py` equivalent.
- [x] **P1 `permission_query_conditions` hook — ✅ shipped** — see E.
- [ ] **P1 Login/session hooks** — Frappe `on_login`/`on_session_creation`/`on_logout` app hooks (e.g. unseen-notes). Doktype: none (Server Script API methods can be called by auth flows only manually).
- [ ] **P2 Install/uninstall hooks** — bundle install/uninstall lifecycle (manifest scripts) vs Frappe `before_install`/`after_install` app hooks. *Action: bundle lifecycle scripts when ecosystem phase starts.*

## M. Sites, bench, i18n, website

- [ ] **P1 Translations & formats** — Frappe: `Translation` doctype + `_()` in server/JS, per-user language/timezone/number-format (`User` fields), date/time formatting everywhere. Doktype: ❌ (`translatable` flags extra-preserved). *Action: lang selection on User + translation table lookup for Desk strings.*
- [ ] **P2 Multi-site** — Frappe sites are directories under `sites/` with per-site config/DB (`bench new-site`). Doktype: one site per binary **by design** — revisit only if strategy changes.
- [ ] **P2 Website/portal engine** — Frappe `Web Page`, routes, `has_web_view`, published-field gating, website templates. Doktype: static web edition serves prebuilt sites; no portal engine. *Action only if portal becomes a product goal.*
- [ ] **P2 bench command parity** — Frappe bench: `migrate`, `execute` (python REPL), `console`, `backup` (scheduled), `new-site/install-app`, `doctor`. Doktype tasks cover: start, db:* maintenance, config get/set, logs, user:create, openapi:export, app:export/import/watch. Missing: REPL/eval, install-app lifecycle (= bundles, partial), scheduled backups.

## Suggested order — build in DocType-dependency order

Derived by back-tracking connections from DocType (see
[Frappe basics §4a](frappe-basics.md#4a-backtrack-everything-starts-at-doctype)):
99 fields in Frappe source link *to* DocType, and every surface below is a
consumer of Meta. Build roots before leaves; prefer registry-derived
surfaces (Tier 2) — they cost rendering work, not new storage models.

- **Tier 0 — done:** Meta storage/registry, table sync, document CRUD +
  lifecycle, core DocPerm bits, REST/desk APIs, basic Desk, and the
  generated surfaces (OpenAPI/TS, MCP, bundles) that prove the leverage.
- **Tier 1 — engine correctness (P0s first) — ✅ done (2026-12-15):** hooks into
  `document_service` (+ naming timing, wildcard), optimistic locking,
  rename cascades, delete link-guard, DocPerm bit gates
  (report/export/import/print/email/select) + select-only access,
  `fetch_from` overwrite mode + `validate_link_and_fetch`,
  `link_filters` enforcement, naming modes (autoincrement/UUID/prompt/
  Naming Rule doctype).
- **Tier 1.5 — DocType-engine identity (reprioritized 2026-12-15 by user decision: the engine is the heart; finish it before remaining Tier-2 surfaces):** Custom Field/Property Setter overlay ✅, virtual DocTypes ✅, nested-set maintenance ✅, length/precision/password-at-rest ✅, Module Def validation ✅, DocType Action execution ✅, conditional-field evaluation ✅ (client-side per Frappe), Singles Desk page ✅. **Tier 1.5 complete.** Tier 2 items kanban/calendar/gantt/tree views already shipped sit on this foundation.
- **Tier 2 — Meta-derived surfaces (best parity-per-effort):** kanban /
  calendar / gantt / tree list views, Workspace rendering, Dashboard
  Chart + Number Card ✅, DocType Action execution ✅, Web Form engine ✅ (v1 public forms),
  link-widget create-from-link + images. All read existing Meta + list
  APIs; none needs new storage.
- **Tier 3 — services depth:** notification rules + webhooks (on Tier-1
  engine hooks), email templates/accounts, print-pipeline decision
  (HTML vs Typst-only), report builder/script reports, file dedup/
  thumbnails, `frappe.db.*` script APIs completion,
  realtime event types beyond `doc_update`. (Permission-query + link-query
  hooks shipped in the Tier-1 remainder.)
- **Tier 4 — customization & ecosystem:** Customize Form UI, fixtures in
  bundles + bundle lifecycle (patches equivalent), client scripts,
  portal/website engine, translations, multi-site (only if strategy
  changes).
