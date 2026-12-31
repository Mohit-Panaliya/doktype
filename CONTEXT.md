# Parity matrix — all tiers, all features

The master map: every Frappe Framework capability, grouped by the tier that
owns it, with doktype's status and where to verify it. Built by consolidating
the [DocType matrix](doctype-matrix.md) (property-level), the
[compatibility map](frappe-compat.md) (feature roll-up), and the
[audit checklist](frappe-checklist.md), then cross-checked against an
independent source inventory from **Rust Anything** (see the last section).

Status: ✅ done · 🟡 partial · ❌ missing. Scope is **Frappe Framework core**
(verified against a fresh `frappe/frappe` version-16 clone, 16.66.0).
Apps that live in the framework repo but are products of their own
(Flow agent harness, Studio, integrations) are listed in Tier 4 for
completeness — covering them with rows is coverage, not a parity claim.

Counted from the tier tables below: **124 ✅ done · 8 🟡 partial · 3 ❌ missing** (135 tracked capabilities across Tiers 0–4, grouped rows covering several Frappe features each). Property-level counts live in the [DocType matrix](doctype-matrix.md).

## Tier 0 — Foundations

Meta storage, the document engine, and the protocol surface everything else
stands on. Detail: [DocType matrix](doctype-matrix.md).

| Feature | Status | Evidence / gap |
| --- | --- | --- |
| Meta registry + zero-recompile DocType changes | ✅ | `src/doctype.rs`, runtime registry in `src/initializers/doctype.rs` |
| `tab<DocType>` sync (online ALTER, no rebuild) | ✅ | `ensure_table` + `schema_migrations` backfill |
| Document CRUD + lifecycle (submit/cancel/amend/duplicate) | ✅ | `src/document_service.rs`; Desk form |
| Auth: JWT + `sid`/`csrf_token` sessions + API keys | ✅ | `src/authz.rs`, `src/controllers/auth.rs` |
| Role/permlevel permissions, shares, user permissions | ✅ | `src/permissions.rs`, `src/shares.rs`, `src/user_permissions.rs` |
| Naming series + counters | ✅ | `src/naming.rs` (see Tier 1 for modes) |
| Child tables + Singles storage | ✅ | parent/child rows, `tabSingles` |
| Files: upload + public/private serving | ✅ | `src/controllers/files.rs` incl. Tier-3 dedup/thumbnails below |
| Comments, tags, assignments, timeline | ✅ | `src/comments.rs`, Desk Activity tab |
| Global search + saved filters | ✅ | `src/search.rs`, `List Filter` doctype |
| Scheduler (cron) + persistent `RQ Job` queue | ✅ | `src/scheduler.rs`, workers |
| Cache (TTL, per-user namespaces, tag invalidation) | ✅ | `src/cache.rs` |
| Email queue + retries + file outbox | ✅ | `src/mail.rs` (templates/accounts are Tier 3) |
| Realtime SSE (`doc_update`) | ✅ | `src/realtime.rs` (more event types are Tier 3) |
| Workflow states/transitions/actions | ✅ | `src/workflow.rs`, Desk buttons |
| Version history (`tabVersion`) + Desk tab | ✅ | engine-written on every mutation |
| Audit/Activity/Access/Error logs | ✅ | `src/audit.rs` |
| Rate limiting (Frappe-shaped 429) | ✅ | `DOKTYPE_RATE_LIMIT` |
| Health endpoint + metrics | ✅ | `/api/health` |
| CLI tasks (`db:*`, config, `user:create`, logs) | ✅ | Loco tasks (bench parity gaps in Tier 4) |
| OpenAPI + generated TypeScript client | ✅ | `/api/openapi.json`, `/api/openapi.ts`, `openapi:export` |
| App bundles (export/import/watch) | ✅ | `src/app_bundle.rs`, `examples/todo-app` |
| MCP server (generic DocType tools) | ✅ | `POST /mcp` (see Tier 3 note on Frappe's own MCP module) |
| Vendored Frappe Desk (`/desk`, protocol reference) | 🟡 | boot payload, REST v2, `db.js` methods; synthetic single Home workspace; behind the `vendored-desk` Cargo feature (default on for dev/CI, excluded from release binaries — `/desk` then redirects to `/admin`) |
| Feature flags + CORS (runtime toggles) | ✅ | `Feature Flag` doctype, Settings UI |
| Web edition (minimum-RSS static host) | ✅ | `doktype-web`: Range, sidecars, ETag/304, COOP/COEP |
| Scaffold `cargo test` integration suite | ✅ | 23 lib + 25 integration green (`#[serial]` over the shared test DB, ~9 min; boot admin skipped under `Environment::Test`, login snapshots scrub `csrf_token`); CI gates are lib + shell harnesses |

## Tier 1 — Engine correctness

Lifecycle order, hooks, locking, cascades, naming — the semantics a document
operation must have regardless of surface. Detail: checklist §§B–F.

| Feature | Status | Evidence / gap |
| --- | --- | --- |
| DocType Event hooks inside `document_service` (all entry points) | ✅ | create/update/submit/cancel/delete, MCP + imports included |
| Wildcard (`"*"`) doc_events merge | ✅ | `hooks_for` in `src/scripts.rs` |
| Naming timing (before_save sees generated name) | ✅ | inside create tx, after naming |
| Optimistic locking (`check_if_latest`, supplied `modified` → 417) | ✅ | update/singles paths |
| Rename cascades (Link/Dynamic Link + loose refs) | ✅ | registry-wide in `rename_in_tx` |
| Delete link-guard (417) + `force` + reference cleanup + series revert | ✅ | REST/v2/method/MCP |
| Link write-time integrity + orphan audit | ✅ | Link/Dynamic Link targets validated on every save incl. child rows (missing target DocType now errors; `DocType`-meta links resolve against the registry, Singles via `tabSingles`, virtual skipped); Geolocation values range-validated at write ({lat,lng}, GeoJSON Point/Feature, `[lng,lat]`; lat ∈ [−90,90], lng ∈ [−180,180]). DB-level enforcement added 2026-12-30: per-field SQLite triggers (`BEFORE INSERT` / `BEFORE UPDATE OF`, `RAISE(ABORT)`) created in `ensure_table` paths (`ensure_fk_triggers`) so even raw SQL cannot dangle a Link — deletes stay app-guarded (417/`force` semantics), Dynamic/meta links stay write-time-only, and any trigger failure disables the mechanism process-wide instead of breaking boot (lib test `fk_triggers_block_dangling_raw_writes`). `doktype.db.integrity` still audits orphans left by forced deletes — `scripts/dbconsole.sh` |
| DocPerm bit gates (report/export/import/print/select) | ✅ | Frappe endpoint semantics per bit |
| Select-only → shared-docs-only lists | ✅ | `list_with_ctx` |
| `fetch_from` overwrite/fill-if-empty + `validate_link_and_fetch` | ✅ | validate loop + method |
| `link_filters` (typed JSON, search + Desk widget) | ✅ | `search_link` (static filters; `eval:` on Desk is Tier 2 leftover) |
| `search_link` title/search_fields matching + structured filters | ✅ | `src/controllers/method.rs` |
| Naming modes: autoincrement, UUID v7, prompt, Document Naming Rule | ✅ | `src/naming.rs` (Desk prompt dialog in Tier 2 batch) |
| Amend copies attachments | ✅ | File rows copied on amend |
| Masking (`DocPerm.mask`/`DocField.mask`, Frappe patterns) | ✅ | `masked_document` |

## Tier 1.5 — DocType-engine identity

Everything else with engine semantics: the customization overlay, virtual
and tree DocTypes, field constraints, and every remaining DocType/DocField
property that changes behavior (property-level truth: [DocType matrix](doctype-matrix.md),
currently 30 ✅/31 🟡 DocType and 33 ✅/23 🟡 DocField rows — the remaining
🟡 rows there are presentation/routing props and Tier-3/4 systems).

| Feature | Status | Evidence / gap |
| --- | --- | --- |
| Custom Field / Property Setter overlay (merge at meta load) | ✅ | `load_merged_defs` in `src/initializers/doctype.rs` |
| Virtual DocTypes (`virtual_get_list`/`get_doc` script providers) | ✅ | no table sync; read-only writes rejected |
| Nested-set trees (`lft`/`rgt` transactional rebuild) | ✅ | create/move/delete rebuilds |
| `length` enforcement + `precision` rounding | ✅ | validate loop |
| Password encryption at rest (AES-256-GCM, key-gated) | ✅ | `src/password_crypto.rs` (`DOKTYPE_PASSWORD_KEY`) |
| Module Def seeding + module validation | ✅ | strict on save; bundles auto-create |
| DocType Actions execution + Links connections | ✅ | Desk form buttons + counts panel |
| `custom` flag semantics (standard undeletable) | ✅ | controller delete gate |
| `field_order` application at meta load/save | ✅ | `apply_field_order` |
| Default list sort (`sort_field`/`sort_order`) | ✅ | `order_clause` fallback |
| `max_attachments` enforcement | ✅ | File save counting |
| `allow_import` / `allow_copy` gates | ✅ | Frappe messages (import server-side, copy Desk-side) |
| `print_hide` / `print_hide_if_no_value` in PDF | ✅ | `download_pdf` |
| `oldfieldname` column renames | ✅ | table sync (column drops match Frappe non-drop behavior) |
| `track_views` (View Log) + `track_seen` (`_seen` stamp/reset) | ✅ | HTTP loads in `get_with_ctx` |
| `ignore_user_permissions` field exemption | ✅ | restriction groups skip flagged fields |
| `read_only` preservation on update | ✅ | update/singles patch loops skip |
| `search_fields` (DocType) + search gates (`read_only`, `show_name_in_global_search`) | ✅ | `src/search.rs` |
| `default_print_format` fallback | ✅ | `download_pdf` |
| Conditional trio (`depends_on`/`mandatory_depends_on`/`read_only_depends_on`) | ✅ | Desk-evaluated (safe parser); server `reqd`-only is Frappe parity |
| `collapsible_depends_on` initial section state | ✅ | Desk layout watcher |
| Singles Desk page (list route → form) | ✅ | `DocListPage` redirect |
| `nsmt_parent_field` resolution | ✅ | `tree_parent_field()` |
| `default_view` + `allow_bulk_edit` Desk gates | ✅ | list page initial view / bulk bar |
| `fn:` / function-call depends_on expressions | ✅ | `fn:<event>` reads the client-script handler's return value (arrays by length, Frappe truthiness); events re-trigger on load and after each change so depends_on re-renders (browser-verified in client-script smoke) |
| `track_seen` avatar display in Desk | ✅ | `_seen` stamped on reads; form header shows seen-by initials avatars (email tooltip, +N overflow) |
| Document `states` rendering | ✅ | Workflow state pill + transition action buttons render the active state (states rows preserved in meta) |

## Tier 2 — Meta-derived surfaces

Renderers over existing Meta + list APIs — no new storage models.

| Feature | Status | Evidence / gap |
| --- | --- | --- |
| List view (filters, saved filters, bulk edit) | ✅ | `DocListPage` |
| Kanban view (group-by Select/docstatus, drag-to-move) | ✅ | `?view=kanban`; group-by persisted per user+DocType via `frappe.model.utils.user_settings` (`User Settings` doctype) |
| Calendar view (month grid, server range filters) | ✅ | `?view=calendar` |
| Gantt view (start/end bars, month window) | ✅ | `?view=gantt` |
| Tree view (self-link hierarchy, collapse) | ✅ | `?view=tree` incl. expand/collapse-all |
| Gallery view (image cards) | ✅ | `?view=gallery`; Image/Attach Image field picker, authed blob images |
| Map view (geolocation pins) | ✅ | `?view=map`; schematic offline equirectangular plot (no tiles in single-binary mode), click pin to open |
| Inbox page (my assignments) | ✅ | `/inbox` over ToDo `allocated_to` rows, Complete action |
| Workspace home (shortcuts) | ✅ | `/home`, boot-seeded Home workspace |
| Number Cards on workspace | ✅ | client aggregation (Count via `get_count`) |
| Dashboard Charts (group-by bars) | ✅ | top-N groups over list API |
| Web Form engine (public forms) | ✅ | `/api/webform/*` + `/admin/webform/<name>` (v1 subset) |
| Client Scripts engine | ✅ | `Client Script` doctype for Form and List views: `frappe.ui.form.on` handlers (`*` wildcard, serial events, frm shim with set_value/get_field/custom buttons/save flags/call, refresh after load/save, field events), `frappe.listview_settings` hooks (onload/refresh, add_fields projection, get_indicator pill), `fn:` depends_on; HTML fields render via v-html |
| Form Tour (guided field walks) | ✅ | `Form Tour`/`Form Tour Step` seeded; DocForm Tour button steps through fields with highlight + scroll, `include_name_field` name step, `save_on_complete` saves on Done |
| System Console (admin method/script runner) | ✅ | `/console` (System Manager-gated in UI + server): whitelisted-method runner and sandboxed JS eval (`doktype.console.eval`, `server_scripts` flag) with the `frappe.db` bridge; SQL tab (read-only single-statement `doktype.db.query`: SELECT/WITH wrapped with a row cap, PRAGMA/EXPLAIN raw, string-literal-aware keyword rejection) and ERD tab (`doktype.db.erd` neighborhood graph: Link targets right, reverse-link sources left, child tables below, click-to-recenter) shipped 2026-12-30 — `scripts/dbconsole.sh` (31 checks) + `scripts/ui/dbconsole-smoke.mjs` |
| DocType Action buttons (in Tier 1.5) | ✅ | form header actions |
| List group-by sidebar (counts per Select value, click-to-filter) | ✅ | filter-bar group picker; counts over a 500-row fetch |
| Awesomebar shortcut (Ctrl/Cmd+K) | ✅ | focuses global search (official Keyboard Shortcuts parity); Ctrl/Cmd+S saves the open document form (`DocForm` keydown, browser-verified in `scripts/ui/dbconsole-smoke.mjs`) |
| Link widget create-from-link | ✅ | Link control `+` button + dropdown footer open the shared Quick Entry dialog for the target DocType (ineligible targets open the full form in a new tab); created name lands in the field |
| Link widget images | ✅ | `search_link` image rendered as dropdown thumbnail (authed blob fetch + object-URL cache) |
| Quick Entry dialog (`quick_entry`/`allow_in_quick_entry`) | ✅ | list Add opens dialog with reqd + allow_in_quick_entry fields (prompt-autoname `__newname` prepended, mandatory-Table bail-out to full form); builder toggles both flags. Link-field create-from-link shipped (row above) |
| Child-grid advanced modes (`row_format`, compressed rows) | ✅ | Source-verified: Frappe v16's grid JS never consumes `row_format`/compressed either (meta-only properties); doktype matches (basic child editor + meta round-trip) |
| Users management page | ✅ | Users nav entry → generic User list/form (roles child table, enable/disable, password reset via User doc) |
| Form tour / naming-rename prompt polish | ✅ | Form Tour runner shipped (step dialog, field highlight, save-on-complete) + prompt-name dialog |

## Tier 3 — Services depth

| Feature | Status | Evidence / gap |
| --- | --- | --- |
| Notification rules (event triggers, condition, channels) | ✅ | New/Save/Value Change/Submit/Cancel with QuickJS conditions; Email + System Notification channels (Notification Log), recipient resolution incl. by-role/document-field, Email Template rendering |
| Webhooks (outbound on doc events) | ✅ | Webhook doctype seeded; JSON/form bodies, custom headers, HMAC signature, fire-and-forget delivery |
| Email templates | ✅ | Email Template doctype seeded; subject/response/response_html rendered (notifications + `doktype.email.render_template`), HTML part in queue sends |
| Email accounts (sender selection rules) | ✅ | Email Account doctype seeded; send-time resolution (explicit pin → sender match → default_outgoing → first enabled) with real SMTP (lettre, TLS/SSL/auth); file outbox fallback when no account qualifies |
| Mail-to-doc (`email_append_to`, subject/sender derivation) | ✅ | `email_append_to` + subject/sender/sender_name/recipient_account meta fields; `doktype.email.receive` creates the target doc (ignore_mandatory) and a linked Communication; 140-char subject cap; admin-gated; `scripts/mailtodoc.sh` 9/9. No IMAP pulling (mail handed in) and always creates (no subject matching) |
| Print pipeline: HTML print formats | 🟡 | HTML/Jinja formats now **execute** for preview + browser print: `print_format_type` Typst/Jinja, `html`/`css`, `doktype.print.render_html` (MiniJinja with doc context, CSS and letterhead), Desk preview renders them in the dialog; server-side HTML→PDF via optional Chrome sidecar since 2026-12-30 (full edition: `DOKTYPE_CHROME_BIN`/PATH/`chrome/` beside the binary → `--headless --print-to-pdf` in `src/pdf.rs`; absent sidecar keeps the clear refusal, Typst remains the built-in engine — `scripts/printchrome.sh`); embedding a browser stays rejected (size/single-binary) |
| Letter Head | ✅ | Seeded; applied in `download_pdf` (format-pinned or default), HTML→text conversion, Typst markup supported, disabled skipped (images pending) |
| Report Builder (visual) | ✅ | Desk builder: DocType + column picker + filter rows → live SQL preview (`doktype.report.preview_query`, SELECT-only + report-perm gates) → save as Query Report (chart-type reports pending) |
| Script Reports / Custom Reports / graph reports | ✅ | Script Reports ✅ (Server Script API methods; {columns,result} + tuple returns, filters passthrough, chart passthrough). Graph/chart ✅ (script chart + Add Chart dialog persisted per user via user_settings; Bar/Line/Percentage/Pie/Donut). Custom Reports ✅ (`report_type=Custom Report` + `reference_report` + compact `json` {columns,filters}; recursive chain resolution, saved column selection/hiding, lookup custom columns via link_field incl. legacy string form + chained resolution, `custom_filters` echoed; `frappe.desk.query_report.save_report` create-or-update; reference/json save validation + disabled gate; `scripts/customreport.sh` 21/21). Desk customize dialog shipped (ReportsPage: column selection, lookup-column editor, filters JSON, edit-existing support) |
| Report permission gating | ✅ | `report` bit enforced (Tier 1) |
| File content-hash dedup | ✅ | SHA-256 content hash (Frappe uses MD5); same hash+privacy (+attachment) reuses the stored blob in upload and generated-file paths |
| Image thumbnails | ✅ | 300px PNG `_small` renditions on image upload (image crate), served statically (public) or authenticated (private); `thumbnail_url` on File |
| Private-file URL expiry tokens | ✅ | Source-verified: Frappe v16 removed signed expiry tokens (`get_file_token` absent from the 16.66 clone) and serves private files through read-permission checks; doktype matches the core rule (owner/admin/attached-document) via session/Bearer auth |
| `frappe.db.*` script APIs (get_value/set_value/sql…) | ✅ | Native bridge (block_in_place + poll loop for nesting, depth-guarded, admin context): get_value/set_value/exists/count/get_list/get_all/get_doc/sql/insert/delete_doc/publish_realtime |
| `get_all` script semantics | ✅ | bridge `get_all`/`db.get_all` run as Administrator (permission restrictions bypassed, matching internal-use semantics) |
| Realtime beyond `doc_update` (notifications, progress) | ✅ | `list_update` alongside `doc_update`, per-user `notification` events (strictly targeted), broadcast `progress`/custom via `doktype.realtime.publish` (in-sandbox `frappe.publish_realtime` via the db bridge) |
| Queue separation (short/default/long lanes) | ✅ | `RQ Job.queue` (short/default/long); a process drains only `DOKTYPE_QUEUE_LANES` (default all), short before default before long within a poll; `doktype.queue.enqueue` takes `queue`; `scripts/queuelanes.sh` 8/8 |
| Job log retention (TTL/count caps) | ✅ | scheduler tick prunes finished RQ Jobs and Scheduled Job Logs by age + count (`DOKTYPE_JOB_RETENTION_DAYS`/`DOKTYPE_JOB_CAP`/`DOKTYPE_JOB_LOG_CAP`); queued work never pruned, `scripts/retention.sh` |
| Auto Repeat | ✅ | `Auto Repeat` doctype + scheduler tick copies the reference doc (draft, `auto_repeat` stamped, optional submit), advances by frequency (repeat_on_day honoured), completes past the end date; Desk Auto Repeat button via `make_auto_repeat`; `scripts/autorepeat.sh` 10/10 |
| Assignment Rules (auto-assign on create) | ✅ | `Assignment Rule` + users child seeded; on save: unassign → assign (round robin with persisted cursor / load balancing / based on field) → close/reopen; JS conditions via the QuickJS sandbox, ToDo target forbidden; `scripts/assignment.sh` 12/12 |

## Tier 4 — Customization & ecosystem

| Feature | Status | Evidence / gap |
| --- | --- | --- |
| Customize Form UI (visual meta editor) | ✅ | `/customize` page: DocType property setters (33 curated DocType properties), custom-field add/edit/delete/move, standard-field label/visibility overrides — all written as Custom Field/Property Setter overlays (standard JSON untouched); drag-and-drop row reordering persists the full merged order as a JSON `field_order` setter applied by Meta.process; browser-verified incl. drag reorder (`scripts/ui/customize-smoke.mjs`) |
| Client Scripts (browser form scripts) | ✅ | `Client Script` seeded; Desk `clientscripts.ts` evaluates Form scripts (`frappe.ui.form.on`, wildcard, frm shim) and List scripts (`frappe.listview_settings`) — see the Tier 2 Client Scripts engine row (this Tier 4 row previously lagged it) |
| Fixtures sync (app-declared records, both ways) | ✅ | bundle `fixtures` specs (`{doctype, filters, max}`) resolve to record sets on export and import identity-matched by name with fail/skip/overwrite (`ignore_permissions`+`ignore_mandatory`, missing DocTypes skipped, DocType/Page refused); directory bundles carry `fixtures/<doctype>.json`; `scripts/fixtures.sh` 8/8 |
| Patches (`patches.txt` runner + Patch Log) | ✅ | `Patch Log` seeded; `patches.txt` parser mirrors Frappe exactly (INI `[pre_model_sync]`/`[post_model_sync]` run pre-then-post, legacy flat list = pre, trailing `#rerun` comment is part of the logged identity, `finally:` runs last); bodies are `Patch` Server Scripts (`execute()`, dotted path = method_name) or `execute:` JS snippets on the `frappe.db` bridge; runs at boot (`DOKTYPE_PATCHES_FILE`/`./patches.txt`, `DOKTYPE_SKIP_PATCHES`, `DOKTYPE_PATCHES_SKIP_FAILING`) and via `patches:run` task; skip-failing logs `skipped=1`+traceback and retries next run, `DOKTYPE_NEVER_SKIP_PATCHES` always aborts; `scripts/patches.sh` 24/24. Multi-file aggregation via directory sources / `./patches.d/*.txt` at boot; Python bodies impossible in the Rust binary (JS Patch scripts are the platform divergence) and per-patch transaction rollback pending rollback is snapshot-based and opt-in in both paths (task `rollback:1`, boot `DOKTYPE_PATCHES_ROLLBACK=1` — DB files restored on failure, process exits after; bridge writes commit individually when rollback is off, unlike Frappe's per-patch transaction); rust-anything analyze of Frappe `patch_handler.py` (12 exports) mapped 1:1 in CONTEXT; `scripts/patches.sh` 34/34 |
| Portal/website engine (`has_web_view`, Web Page, routes) | ✅ | `has_web_view` + `route` meta; bare list/detail routes (guests only with `allow_guest_to_view`, else login + read permission); `Web Page`/`Web Page Block` seeded and rendered at `/webpages/<route>` (MiniJinja main section, date windows, blocks, page CSS); default `Website Theme` CSS injected site-wide; `scripts/website.sh` 28/28. Dynamic routes shipped (DocType `route` templates with `<field>` segments captured into list filters and verified on detail pages); Web Page `context_script` (sandbox-evaluated, merged into template context) + custom `javascript` shipped; slideshows shipped (`Website Slideshow`/`Item` seeded, `content_type=Slideshow` renders linked slides). Theme SCSS shipped as a subset compiler (`src/scss.rs`: variables/interpolation, nesting + `&`, media bubbling, color functions lighten/darken/mix/transparentize/opacify/rgba, `@mixin`/`@include`; full Sass `@extend`/control directives/local partials pending) and Web Page `dynamic_route` templates shipped (catch-all `/webpages/{*rest}` matching `<param>` routes into the template context); `scripts/website.sh` 35/35 |
| Website portal (`/me`, DocType pages) | ✅ | Server-rendered portal v1: `/me` lists `Portal Settings` menu items with counts, `/portal/<route>` lists readable documents (search on the primary display field + pager), `/portal/<route>/<name>` shows fields + timeline; role-gated menu items; anonymous visitors redirect to the Desk login. Account pages shipped: `/me` account section (avatar/full name/roles), `/me/profile` (own name/image/language edit, double-submit CSRF), `/me/password` (current-password verified rotation), `/me/apps` (OAuth connected apps from refresh-token tracking with per-app revoke); bare DocType routes (public Web Pages + themes, incl. dynamic `<field>` route templates) shipped in the website-engine row below; `scripts/portal.sh` account checks green. Tailwind template gallery shipped 2026-12-31: landing/pricing/contact/article starters (`doktype.website.templates`/`apply_template`, Settings → Website templates card) publish a live `/webpages/<route>` page in one click (Tailwind Play CDN, zero frontend build; self-host via theme CSS offline) — `scripts/templates.sh` 16/16 + `scripts/ui/templates-smoke.mjs` |
| Translations / i18n (`translatable`, per-user locale) | 🟡 | `Language` + `Translation` seeded; `frappe.translate.translate` / `.get_translation_dict` (user language on User); Desk `__()` loads the dict at boot (fixed: it was skipped when the login page had already set the user) and the sidebar, list view switcher and form actions use it (browser-verified). `.po` import/export shipped (`doktype.translate.import_po`/`.export_po`: msgctxt contexts, msgid_plural/msgstr[n] plurals, multiline strings; `scripts/po.sh` 16/16) and `get_translation_dict` carries `source:context` keys; Desk `__()` adopted across the shell/form/list/customize/files/reports/settings/console/dev surfaces (attributes + template text); residual is a long tail of minor template strings |
| Multi-site (per-site DB/config) | ❌ | intentional: one site per binary |
| Bench parity gaps (REPL/eval, install-app lifecycle, scheduled backups, site management) | ✅ | tasks cover db/config/logs/user/bundles/patches; System Console eval in the script sandbox; bundle import is the install-app lifecycle; scheduled backups shipped (`doktype.db.backup` Scheduled Job Type method into `$DOKTYPE_BACKUP_DIR`, encryption-aware; `scripts/scheduledbackup.sh`); site management is intentionally single-site-per-binary. Deployment is doktype-managed since 2026-12-30: `doktype-cli task deploy:stack domain:…` generates docker-compose (doktype + Caddy reverse proxy with automatic Let's Encrypt certificates) + systemd unit + README (templates also in `deploy/`), and `scripts/install.sh` is the one-command installer (release tarball + SHA-256/signature verification + optional systemd service + domain snippet) — see [Deployment](docs/deployment.md) §7 |
| Release engineering (Docker image, signed binaries, checksums) | 🟡 | musl-static + glibc release tarballs with sha256 sidecars ship from the release workflow; keyless cosign signing added 2026-12-30 (`.sig`/`.pem` blob signatures for tarballs + image signing via GitHub OIDC — activates on the next tag push, no maintainer-held keys; `scripts/install.sh` verifies when cosign is present); scaffold `cargo test` suite runs as its own CI job; multi-stage scratch `Dockerfile` ships (Node → musl Rust → static binary, GHCR on tags; verified by local container simulation) |
| Crate split (`doktype-core/engine/api`) | ❌ | monolith by current design |
| FDroid-style app ecosystem (marketplace, app installs) | ❌ | bundles are the v1 vehicle |
| Flow agent harness (`frappe/flow`, incl. `FLOW_*` env, session/provider services) | 🟡 | Harness subset shipped (`src/flow.rs`): Flow Provider/Model/Tool/Agent/Session/Message/Run/Trigger/Settings doctypes seeded; sessions with sequenced transcripts; OpenAI-compatible chat loop (`doktype.flow.new_session/chat/enabled`, `FLOW_*` env overrides) executing tool calls through the MCP dispatch scoped to the agent's Flow Tools; `scripts/flow.sh` against a fake model endpoint (incl. sub-agent delegation, guest tokens, and approval gating). Approval gating shipped 2026-12-31: sessions with `approval_mode = Confirm` park their Flow Run as Waiting with pending tool calls persisted (`doktype.flow.approve` executes or rejects them and resumes the loop; owner/System Manager-gated). Desk chat UI shipped 2026-12-31 (`/admin/flow`: agent picker, sessions, transcript, inline Approve/Reject for parked Confirm-mode calls, mobile-stacked — `scripts/ui/flow-smoke.mjs` against a fake model endpoint). Residual: no LiteLLM daemon/provider routing, no knowledge-base/RAG doctypes |
| Studio (`frappe/studio`, Studio App) | 🟡 | Schema + rendering subset shipped (`src/studio.rs`): Studio App/Page/Resource/Variable/Component/Input doctypes seeded; published pages render blocks JSON server-side at `/studio/<route>` (text/heading/html/component blocks, page variables, component inputs/props, MiniJinja); guest gating (`allow_guest`), publish toggle, `doktype.studio.app_boot/publish_page`; `scripts/studio.sh` 12/12. Residual: block editor shipped 2026-12-31 (`/admin/studio`: drag-and-drop reorder, Tailwind palette blocks, live preview pane, mobile-responsive; save renders live instantly with no build — server-side from DB rows, unlike Frappe Studio's export+vite-build pipeline; `data_list` blocks wire DocTypes as permission-checked data sources, borrowed from Frappe Studio's data-source wiring after checking frappe/studio upstream); remaining: file sync/build pipeline, realtime collaboration, reactive page-script runtime, AI assistant |
| Automation Engine (`frappe/automation_engine`) | 🟡 | Declarative flows shipped (`src/automation_engine.rs`): Automation Flow/Action/Run doctypes seeded; triggers Doc Created/Updated/Deleted/Submitted/Cancelled, Field Value Changed, Manual, Custom Event, Scheduled (cron), Date Based; steps SetFieldValue/CreateDocument/IncrementFieldValue/SendNotification/AssignToUser/CallWebhook/RunScript + Wait, If/Else branches, per-step conditions, MiniJinja `{{doc.*}}` params, output aliases, run_as resolution, stop_on_error, run/step logging; `doktype.automation.run_flow/emit/capabilities`; `scripts/automation.sh` 21/21. Durable trigger queue shipped 2026-12-31 (`Automation Trigger Queue`: on_event enqueues then drains immediately; scheduler tick drains crash leftovers; claim via CAS raw-SQL transition, retry ×3 then Failed with error, 7-day retention prune; Wait/WaitForEvent resume via scheduler/emit). Residual: no relationship-graph targeting, Field-Value-Changed `from_value` approximated on post-update docs |
| Frappe MCP module (`frappe/mcp`) parity depth | ✅ | All 13 Frappe tools implemented with Frappe argument/result shapes + annotations (`search_doctypes` excludes child tables, `get_doctype_schema` compact fields/permissions, `count_documents`, strict extra-forbidding validation, integer document-name coercion), method tools System-Manager-gated exactly like Frappe's registry, plus `server/discover` + `resources/list` and `ttlMs`/`cacheScope` on tools/list; doktype legacy tools (`list_doctypes`, `describe_doctype`, `doc`/`offset` spellings) kept as aliases; `scripts/mcp.sh` 40/40. Endpoint gate shipped (System Manager or `DOKTYPE_ADDITIONAL_MCP_ROLES`, Frappe transport 403 envelope; `allows_mcp` shared with OAuth's mcp scope); Skills extension shipped (`skill://` catalog from `$DOKTYPE_SKILLS_DIR` with frontmatter validation, canonical URIs, cursor pagination); `call_method` reaches ping/session helpers/`frappe.client.*`/`script.*` with argument schemas in `get_method_schema`; `scripts/mcp.sh` 61/61. Document methods include DocType Server Actions (dispatched with `{doc}`), strict initialize handshake + version-negotiated envelopes (latest-only discover, resultType/_meta, legacy ttl stripping) shipped. Residual: `call_method` cannot reach HTTP-handler-bound builtins (query reports etc. remain REST-only, refused loudly) |
| Integrations (Google, Razorpay, WhatsApp, …) | 🟡 | Foundation subset shipped (`src/integrations.rs`): Google Settings, LDAP Settings (+Group Mapping), Geolocation Settings singles seeded; `Integration Request` outbound log with secret masking; `doktype.integrations.fetch/geocode/capabilities` (Nominatim/Geoapify/HERE normalization); automation webhooks can route through the log; `scripts/integrations.sh` 16/16. Residual: LDAP bind/search auth now implemented at the method level (`doktype.integrations.ldap_authenticate`: DN-template or filter search + user bind via ldap3, RFC 4515/4514 escaping unit-tested, `scripts/ldap.sh` gating checks green + live bind SKIP-gated until a test directory is configured) but not yet wired into the login page; no Google Calendar/Contacts/Drive sync, no Razorpay/WhatsApp/payment providers (ecosystem phase) |
| Contacts/geo data doctypes (Contact, Address, Country, Currency) | ✅ | `Contact` (+ Contact Email/Phone child tables), `Address` (Country required), `Dynamic Link`, `Salutation`/`Gender`, `Country` and `Currency` seeded with an India/USA + INR/USD starter set; `scripts/contacts.sh` 8/8 |
| OAuth2 provider (`frappe/oauth.py`) | ✅ | `OAuth Client` seeded; `/oauth2/authorize` (code flow, registered-redirect validation), `/oauth2/token` (authorization_code single-use + client_credentials + refresh rotation), `/oauth2/revoke`, `/oauth2/userinfo`; access tokens are site session JWTs (work everywhere), refresh tokens hashed at rest; `scripts/oauth.sh` 33/33. PKCE (plain+S256), implicit grant, client role gating (`allowed_roles`, default System Manager), public clients (`token_endpoint_auth_method=None`), enriched userinfo and OIDC `id_token` issuance shipped (openid-scope JWT with iss/aud/auth_time/nonce, signed with the site secret; `/.well-known/openid-configuration` discovery — no JWKS by design since the secret is symmetric and unpublished) |
| Sentry wiring (`FRAPPE_SENTRY_DSN` etc.) | ✅ | with `DOKTYPE_SENTRY_DSN`/`FRAPPE_SENTRY_DSN`, engine DB errors (the 500 paths) POST Sentry store envelopes fire-and-forget (no SDK, rustls); unit-tested against a local sink |
| Backup encryption (`FRAPPE_BACKUP_ENCRYPTION_KEY`) | ✅ | with `DOKTYPE_BACKUP_ENCRYPTION_KEY` (or the Frappe env name) `db:backup` seals the snapshot (AES-256-GCM, header-marked) and `db:restore` decrypts it; wrong/missing key fails loudly; `scripts/backupenc.sh` |
| `restrict_to_domain` / Domains | ✅ | `Domain` seeded; `Module Def.restrict_to_domain` is a Link to it; with `DOKTYPE_DOMAIN` set, foreign-domain modules' DocTypes are hidden from `/api/doctype` and refused on save (unset = unrestricted, Frappe's single-site default); `scripts/backupenc.sh` |
## Cross-check: Rust Anything inventory vs this matrix

Method (2026-12-16): [Rust Anything](https://github.com/erkamyaman/rust-anything)
6.1.0 is installed as a dev-side tool (registered with OpenCode via
`rust-anything setup --agent opencode`; never a runtime dependency).
Two of its views were run over a fresh `frappe/frappe` version-16 clone
(16.66.0, 1,628 source files, 170,436 LOC) and compared against the tables
above. Repeatable via `scripts/rust-anything-audit.sh`.

### `analyze --whole-app` — 314 units by area, mapped to tiers

| Analyze unit group (count) | Tier here | Coverage verdict |
| --- | --- | --- |
| core (67) | Tiers 0–1.5 | covered — the engine/meta surface this matrix rates per-row |
| website (57) + www (5) | Tier 4 | portal/website engine — deliberate scope-out (static web edition) |
| desk (40) | Tier 2 + Tier 0 vendored | native surfaces shipped; vendored Desk is protocol reference |
| flow (25) | Tier 4 | new v16 agent harness (`FLOW_*` env, provider/session services) — not previously named in our tiers; now tracked |
| printing (19) | Tier 3 | decision recorded: Typst-only (HTML/Jinja formats preserved, not executed) |
| integrations (16) | Tier 4 | ecosystem scope-out until app phase |
| automation (15) | Tier 3 | Notification, Webhook, Assignment Rules and Auto Repeat shipped |
| email (12) | Tier 3 | Email Templates + Accounts shipped; inbound mail-to-doc pending |
| workflow (10) | Tier 0 | shipped |
| custom (9) | Tier 1.5 + Tier 4 | overlay engine shipped; Customize Form UI pending |
| patches (9) | Tier 4 | no patch runner (documented) |
| studio (8) | Tier 4 | scope-out (Desk builder is our low-code surface) |
| templates (7) | Tier 3 | email templates shipped; print templates are Typst-only |
| contacts (6) | Tier 4 | Contact/Address doctypes not seeded |
| geo (2) | Tier 4 | Country/Currency data doctypes not seeded |

Every analyze group maps to at least one tier row above — no unmapped
Frappe subsystem remains (the `flow` group was the one genuine find:
previously unnamed, now Tier 4). Analyze also reports 96 external
dependencies; the runtime-relevant ones (gunicorn→axum/loops, croniter,
pypika-style query building, Markdown/HTML processors) all have native
doktype equivalents in the shipped tiers.

### `obligations` — detector families vs matrix coverage

| Family (detected) | Completeness | What it means against this matrix |
| --- | --- | --- |
| export (11,583) | partial — 30 sites unenumerated | symbol-level Python surface; our rows are feature-level. No action beyond confirming scale |
| command (14) | partial — 323 sites unenumerated | detected commands are mostly the `flow` harness CLI; Frappe's real bench surface (`frappe/commands/`, ~60 commands) is tracked in Tier 4 bench-parity row |
| flag (312) | partial | bench/CLI flags; doktype equivalents are Loco tasks + `DOKTYPE_*` env (below) |
| route (53) | partial — 136 sites unenumerated | **blind spot:** all 53 are `flow/harness` FastAPI routes. Frappe's real HTTP surface is dynamic (`/api/method/<fn>`, `/api/resource`, website routing via hooks) and invisible to the detector — the 296-check parity sweep is the route/method evidence here |
| env (82) | partial | ~25 `FLOW_*` (Tier 4), ~20 `FRAPPE_*` bench/site config (DB/Redis externalization is by-design different: Turso file + in-process queue; `FRAPPE_SENTRY_DSN`/`FRAPPE_BACKUP_ENCRYPTION_KEY` both shipped as Tier 4 rows (with `DOKTYPE_*` names + `FRAPPE_*` fallbacks)), rest generic CI/editor vars. Doktype documents 26 `DOKTYPE_*` variables + `LOCO_*`/`PORT`/`DATABASE_URL`/`BINDING` |
| error-path (1,143) | partial | throw-site inventory; doktype parity is envelope-level (`exc_type`/`_server_messages`) verified by parity.py, not per-throw-site |

Detector limits to keep in mind: families are marked partial wherever
sites could not be enumerated (first failure at a JS config file in a
Python repo), and only `export` is ever called complete by the tool.
Treat obligations as a completeness *cross-check* (did we miss a whole
subsystem?), not as a feature list — the tier tables above, read from
Frappe source, remain the parity authority.

### `analyze` scoped per shipped slice (2026-12-23)

RA re-run over the Frappe unit behind each recently shipped slice
(`scripts/rust-anything-audit.sh` stays the repeatable whole-repo view;
these are scoped `include` calls). Status/readiness are RA's static
verdict on the original, not on doktype.

| Shipped slice | Frappe unit (RA status) | Behaviour evidence in doktype |
| --- | --- | --- |
| Custom Reports, builder dialog, charts | `desk/query_report.py` (caution, readiness 50) + `core/doctype/report` (ready, 76) | `scripts/customreport.sh` 21/21 · customizer + chart browser smokes |
| Assignment Rules | `automation/assignment_rule` (ready, 78, priority 75) | `scripts/assignment.sh` 12/12 |
| Auto Repeat | `automation/auto_repeat` (ready, 62) | `scripts/autorepeat.sh` 10/10 |
| Queue lanes + log retention | `utils/background_jobs.py` (caution, 49) | `scripts/queuelanes.sh` 8/8 · `scripts/retention.sh` 13/13 |
| Private files | `core/doctype/file` (caution, 37) | parity file checks · Files-page browser smoke |
| Client Scripts, quick entry | `custom/doctype/client_script` (caution, 15 LOC) + Desk JS `script_manager.js`/`quick_entry.js` | client-script browser smoke 9 checks · quick-entry smokes |
| Form Tour | `desk/doctype/form_tour` (ready, 98, priority 73) | console + tour browser smoke |
| Whole HTTP surface | dynamic dispatch (invisible to RA's route detector) | `scripts/parity.py` 296/296 |

Honest limit: RA cannot certify these as *identical* (or time them for
performance) by itself. `diff`/`gate`/`bench` need an RA-generated
bridge with recorded cases, and doktype is a hand reimplementation, not
an RA port, so there is nothing for RA to replay or benchmark. RA's role
here is scoping and obligation cross-checking; behavioural identity is
what the differential harness above (parity sweep, named scripts,
browser smokes) establishes, and it is green.

### Live comparison against a running Frappe bench (2026-12-23)

`scripts/live-compare.py` calls the same API endpoints against a running
Frappe bench and a running doktype server and compares status codes and
response shapes (values differ by database). On this machine's bench
(`ds.localhost`, Werkzeug :8000, MariaDB + Redis up) over an 11-call
battery: ping, get_logged_user, get_count, search_link and
reportview.get are **identical**; six documented divergences are
classified KNOWN so the script still fails on regressions:
`/api/resource/DocType/<name>` (doktype keeps meta in its own store, use
`/api/doctype/<name>`), the superset list projection (rows carry
`doctype`, default projection has standard + in_list_view columns where
Frappe returns `name` only), and the error envelope being a superset
(extra `error`/`exception`/`http_status_code`/`message` keys the Desk
reads). Unauthenticated calls answer 401 in doktype vs Frappe's 403
PermissionError (the Desk redirects to login on 401). Fixed during the
comparison: `ping` was missing and `search_link` lacked the
`description` key.

### `app capture` / `replay` — recorded-behavior check

Capturing live doktype traffic through the proxy (`--save-cases`):
unauthenticated requests save plaintext replay cases; every
authenticated request (Bearer token, login password body) is marked
`sensitive` and skipped by design — only metadata (method/status/sizes/
timing) lands in `trace.jsonl`. Replaying the one saved case against a
fresh build diffed only volatile fields (`x-request-id`, `db.path`).
Verdict: capture/replay is not a viable authenticated-API regression
corpus here; `scripts/parity.py` (296 checks) + smoke scripts remain
the harness. The capture metadata trace is still useful as a traffic
shape record during debugging.

**Single-binary/resource audit (2026-12-30):** shipped binary
(`--no-default-features --features full`, stripped thin-LTO):
76MB glibc / 70MB musl-static (fully static, verified `ldd`),
idle RSS ~67MB / warm ~74MB (release), peak ~94MB under load;
debug idle 109MB / warm 122MB within budgets. cargo-bloat:
.text 46.6MiB (turso_core 6.7, std 5.8, typst_library 3.5, doktype
3.3), .rodata 19MiB (Typst embedded fonts 8.4MB + web/dist 1.7MB).
The Dec-15 60MB budget is unreachable without breaking the
single-binary promise (drop embedded fonts) or engine safety
(panic=abort breaks the DB-bridge catch_unwind); postgres-feature
removal is a no-op (loco-rs re-pulls it). Budget revised to 80MB
for the shipped configuration with evidence recorded in
`scripts/sizes.sh`. `scripts/sizes.sh` now passes; parity 296/296
against the shipped release binary.

**Email parity slice (2026-12-30):** rewrote `src/mail.rs` to the
Frappe shape — structured recipients (child rows with per-recipient
status), rendered MIME stored in `message`, sender/cc/bcc/reply-to/
in-reply-to/message-id/attachments/priority/expose-recipients,
status lifecycle incl. Sending/Partially Sent, retry+backoff,
per-recipient SMTP transactions via lettre `send_raw` (envelope
TO+CC+BCC), correct outgoing TLS (`use_ssl_for_outgoing` implicit vs
`use_tls` STARTTLS vs plain, AUTH or `no_smtp_authentication`),
account decoration (signature/footer/always_bcc/reply-to addresses,
always-use-account-sender), env fallback account
(`DOKTYPE_SMTP_SERVER/PORT/LOGIN/PASSWORD`, `FRAPPE_MAIL_SERVER`),
sent Communication linking, `frappe.sendmail` alias,
`doktype.email.test_connection/retry`. Legacy `subject`/`retry_count`
mirror fields preserved for Desk/parity clients. Built-in
Email Queue/Account definitions refresh on existing DBs.
Verified: local SMTP capture (envelope, headers, masking, retry) in
`scripts/email.sh` 24/24, plus a live Brevo STARTTLS send to the
requested Gmail address (Sent, account-stamped, secret never logged
or committed — rotate any key pasted into chat).

**Database-tools borrowings + weakness review (2026-12-30):** adopted
from TrailBase/Headla-style competitors, scored against the single-binary
charter — ERD + read-only SQL console in the Desk System Console
(`doktype.db.erd` / `doktype.db.query` / `doktype.db.integrity`, System
Manager-gated), form keyboard save (Ctrl/Cmd+S in `DocForm`), GeoJSON
coordinate validation, and stricter write-time Link integrity. Rejected
with reasons: Wasmtime/WASI script runtime (the QuickJS `frappe.db`
bridge already gives hooks synchronous DB access — proven by a
`before_save` hook test in `scripts/dbconsole.sh`), multi-tenant
per-tenant DB routing (one site per binary is the product), and a
second Node-free lite UI (the committed `web/dist` already builds the
shipped binary without Node; Node is only needed to change the Desk,
and the multi-stage `Dockerfile` handles full rebuilds). Registry
reloads are now incremental (snapshot-compare in
`reload_registry`/`load_merged_defs`, no-op `sync_types` writes skipped,
meta writes skipped when unchanged): a DocType save dropped from ~26s
to ~1s and the parity sweep completes in ~27s end-to-end (296/296;
harness updated for the email slice's structured recipients and
per-recipient outbox filenames). Honest residuals: no DB-level FK
constraints (write-time validation + integrity audit instead — orphans
remain possible via forced deletes/direct file edits, and are
detectable via `doktype.db.integrity`); single-node only (Turso 0.7's
builder is local-file only in this stack, so no shared remote DB, and
scheduler/cache are per-process — vertical scaling is the supported
shape); maturity is what it is (solo-authored, but mitigated by the
parity harness, 30+ named scripts, CI, and this matrix).

**Opportunities slice (2026-12-30, follow-up):** the four listed
opportunities were then taken as far as the stack allows. FK triggers
shipped (see Tier 1 integrity row; Turso probe + lib test prove
INSERT/UPDATE aborts, deletes intentionally unguarded). Remote/shared
Turso: enabled Turso's `sync` feature in the vendored `sea-orm-turso`
adapter — `DOKTYPE_TURSO_REMOTE_URL` (+ `DOKTYPE_TURSO_AUTH_TOKEN`)
makes the local file a synced replica with a background push/pull loop
(live-verified 2026-12-30 against a maintainer Turso Cloud database
in ap-south-1: doktype booted on a synced replica, created a DocType +
document, the row appeared in Turso Cloud via the Hrana HTTP API within
one push tick, and the test DocType drop synced back out — test data
cleaned up, database left intact. Stress test (2026-12-31, debug build,
ap-south-1): cold-replica bootstrap 171s; API inserts degraded to
~4–6 docs/s with lock-contention failures (69/300 sequential failed
despite retries — sync apply thread vs local transactions), sync
visibility lag >90s for 700 rows, direct Hrana batch 50 rows/s. Boot
DDL now retries on "database is locked" (`ensure_table` whole-sync
retry, FK-trigger retry, `begin_retry` + wider backoff in
document_service) which fixes boot aborts but not the throughput
ceiling: remote replica suits low/moderate-write multi-container
sharing, **not** write-heavy production in this stack version — the
local file remains the recommended default. Getting there needed two fixes:
`ring` enabled + `CryptoProvider::install_default` in the adapter (the
sync IoWorker panics without a process provider). The org-token
provisioning route stays dashboard-first (API group creation rejects
location codes for this org); runtime syncing itself needs only the
database URL + scoped DB token. Scheduler remains per-process, run one
designated scheduler replica). Chrome printing:
optional sidecar (above). Deployment: `deploy:stack` task + `deploy/`
templates + `scripts/install.sh` (checksum/signature-verifying
installer, `--service`/`--domain`), Caddy-managed automatic certificates.
Release size after the sync feature: **78 MB** shipped binary (≤80 MB
budget, `scripts/sizes.sh` passes). Release bench (`scripts/bench.sh`,
release binary): boot-to-health 13.1s cold, schema create 121ms,
insert 63 docs/s sequential / 48 concurrent, list p50 3.5ms — insert
throughput is the known headroom item (per-doc tx + version + audit
over sync-commit storage), measured rather than claimed.

