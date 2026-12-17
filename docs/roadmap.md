# Roadmap

Remaining work, in execution order. Task numbers match the working task list
and the gap references in [frappe-compat.md](frappe-compat.md).

Status: ✅ done · 🟡 partial · 🔄 in progress · ⬜ not started

**Update 2026-12-15 (Tier 1 complete):** engine correctness shipped —
hooks inside `document_service` (incl. `"*"` wildcard + naming timing),
optimistic locking, rename/delete cascades + link guard, DocPerm bit
gates + select-only lists, `fetch_from` modes + `validate_link_and_fetch`
+ Desk fetch-confirm, `link_filters` + `link_query` hook, naming modes
(autoincrement/UUID/prompt dialog/Document Naming Rule), masking,
internal save flags, `permission_query_conditions` hook, print
draft/cancelled gate, and the docs Mermaid→SVG fix. Next: **Tier 2**
meta-derived surfaces (kanban/calendar/workspace/dashboard — see
[frappe-checklist.md](frappe-checklist.md#suggested-order)). `frappe.db.*`
script queries remain Tier 3.

**Earlier 2026-12-15 update:** the rename to doktype is complete; OpenAPI/TS
generation, app bundles + watch, MCP, runtime feature flags + CORS, the
web-edition static upgrade, the deployment guide and the exact Full
parity matrix have shipped (see CONTEXT.md §6). The 2026-12-03 snapshot
below is retained as history — its "Next up" item 1 (commit #58) is long
landed; current next steps are CONTEXT.md §7.

## Where we are (2026-12-03)

> Full session handoff — session log, architecture, exact run/verify commands,
> guardrails, quality rating — lives in [handoff.md](handoff.md).

- **Desk direction settled**: the doktype Desk is the Vue 3 SPA in `web/`
  (Reka UI 2.12 headless primitives + vue-sonner + Espresso tokens), served at
  `/admin` and embedded in the binary. Task #58 is verified end-to-end in the
  browser. The vendored frappe/frappe frontend stays in `desk/` and remains
  reachable at `/desk` — it is **no longer the migration target** and nothing
  should be deleted or repointed without an explicit decision.
- **Uncommitted at handoff**: all of #58 (web source, rebuilt `web/dist`,
  `README.md`, `docs/frappe-compat.md`, `docs/roadmap.md`, `src/controllers/doctype.rs`,
  `src/desk.rs`). Last commit: `816e463`.
- **Scaffold `cargo test` suite**: fixed (Dec 2026) — boot admin seeding is
  skipped in the test environment (fixtures own `users.id` 1–2), the 401
  assertion accepts doktype's full Frappe error envelope, and login-response
  snapshots strip the per-login `csrf_token` before snapshotting.
  `cargo test` is green: 23 lib + 25 integration (`#[serial]`, ~9 min).
- **Verification baseline (green)**: smoke 20/20, parity 296/296, variants
  lite 14/14 · full 14/14 · web 4/4, sizes dist 1588 KB / doktype-web 487 KB.

## Next up (handoff order)

1. **Kanban board-config persistence** — save the kanban group-by field
   per DocType/user (KB backlog; today it resets per visit).
2. **Link-field create-from-link** — quick-create from Link dropdowns via
   the Quick Entry dialog (parity-matrix Tier 2 row).
3. **Form tour + system console page** — remaining KB-backlog Desk pages.
4. **Custom Report builder dialog + graph/chart reports** — server side
   shipped; the Desk column-builder and chart rendering are pending.
5. **Distribution hardening** — signed binaries, musl/static sizing +
   stripped release (≤60 MB `sizes.sh` budget), Docker image; add the
   slow scaffold suite (~9 min) to CI.
6. **Tier 4** — portal pages, translations, multi-site, inbound
   mail-to-Doc.
2. ~~Fix the scaffold `cargo test` suite~~ **done** — 23 lib + 25
   integration tests green in parallel invocations (serial internally);
   snapshots refreshed, `csrf_token` scrubbed pre-snapshot (see above).
7. **Parked**: #57 vendored-Desk cutover — only resume by explicit decision.

Landed since the original list: CI (#25 — lint/test/variants green on
every push), scaffold `cargo test` suite fixed (23 + 25), LICENSE + NOTICE,
v0.1.0 release tarballs (unsigned), `frappe.db.*` bridge (#47 core),
Users/detail surfaces (generic list/form + Singles redirect).

Every step: run `scripts/smoke.sh`, `scripts/parity.py` (fresh instance),
`scripts/variants.sh` (lite/full/web) and the UI smoke in a browser before
calling it done.

Goal: the **entire Frappe feature surface we can reproduce**, implemented in
Rust on Loco, with protocol-level compatibility (REST, `/api/method`, DocType
JSON, `tab<DocType>` tables) so existing clients, scripts and mental models
keep working. Python/Redis/MariaDB stay out of the runtime; their
*capabilities* are reimplemented natively instead.

## Verification harness

| Tool | Covers |
| --- | --- |
| `scripts/smoke.sh` | boots a throwaway DB, exercises auth, `/api/method` matrix, concurrency |
| `scripts/parity.py` | 296-check Frappe parity sweep against a running server (health, auth, DocType engine, full document lifecycle, methods, permissions, users, shares, files, scripts, cache, comments/timeline/assignments/tags, CSV export/import, workflow & bulk edit, scheduler & queue, email queue & notifications, query reports, print formats, saved filters, global search, realtime SSE, activity/access/error logs, Desk) |
| `scripts/cli.sh` | exercises `db:console` (arg and stdin), `db:backup`/`db:restore` (overwrite guard, `force:1`), `db:checkpoint`, `config:set`/`config:get`, `logs` |
| `scripts/ratelimit.sh` | boots with `DOKTYPE_RATE_LIMIT`, asserts 429 envelope + `Retry-After` and the health exemption |
| `scripts/variants.sh` | boots lite, full and the `doktype-web` host; asserts the Desk UI loads in each, the Dev surface is on only in full, and the audit log DocTypes record logins/creates in both |
| `scripts/memory.sh` | boots a throwaway instance, enforces idle/warm RSS budgets (128/160 MB debug; knobs `DOKTYPE_DB_POOL`, `DOKTYPE_CACHE_ENTRIES`) |
| `scripts/sizes.sh` | enforces the embedded Desk bundle (≤ 2048 KB), static-host binary (≤ 1024 KB) and release binary (≤ 60 MB) budgets |
| `scripts/bench.sh` | boots a throwaway instance and reports boot time, DocType schema create, insert throughput (sequential + parallel) and list p50/p95 baselines to `target/bench/results.json` |

Run parity against a fresh instance:

```bash
DOKTYPE_DB=target/e2e/doktype.db PORT=8455 ./target/debug/doktype-cli.exe start &
python scripts/parity.py        # DOKTYPE_BASE=http://localhost:8455 by default
```

## Phase 1 — Frappe parity sweep fixes ✅

Closed by the parity harness: duplicate autoname → `409 DuplicateEntryError`,
`allow_rename` defaulting to allowed, REST list returning every field,
`{#####}` / `.YYYY.` naming tokens, `frappe.client.set_value(values=…)`,
`frappe.client.rename_doc` returning the new name.

## Desk UI — two frontends

Decision (2026-12-03): **the doktype Desk SPA in `web/` is the product Desk**
(`/admin`). The vendored Frappe Desk stays available at `/desk` as a
reference/protocol check but is not the migration target; do not delete `web/`
or repoint `/admin` without an explicit call.

| # | Goal | Scope |
| --- | --- | --- |
| 52 | ✅ frappe-ui Desk (superseded) | app shell on `frappe-ui` 1.2 + Espresso tokens; replaced by #58 |
| 58 | ✅ Reka UI Desk | `/admin` SPA rebuilt on Reka UI 2.12 headless primitives + vue-sonner; frappe-ui retained only for the Espresso Tailwind preset. Fixed migration gaps: `surface-base` token rename, Dialog `#actions` footer, lowercase `sort_order` round-trip. Verified in-browser (dropdown, dialog, select, checkbox, toasts, timeline) with smoke 20/20, parity 296/296, variants lite/full/web |
| 53 | ✅ Vendor Frappe frontend source | `desk/` tracks frappe/frappe at pinned commit `ac52f93` (v16 shell / module_sidebars / dock); LICENSE + app source committed, `node_modules` ignored |
| 54 | ✅ Build with Frappe's own esbuild | bundles emitted to `desk/sites/assets/frappe/dist` (`desk`, `list`, `form`, `controls`, `libs`, …), `assets.json` drives `frappe.boot.assets`; sourcemaps excluded from git |
| 55 | 🟡 Serve desk.html + boot + assets | `/desk` + `/app` render `frappe/www/desk.html` via minijinja with a v16 boot payload — `workspaces.pages`, `module_sidebars`, `canonical_shell`, `entity_module`, `module_app`, `home_shell`, `docs` meta bundle; `/assets/*` serves the built tree; login sets `sid`/`csrf_token`/`user_id` cookies so session-expiry check passes. Parking lot: land more Desk stubs only if we resume the vendored path |
| 57 | ⬜ Vendored-Desk cutover (paused) | Original plan was browser E2E on `/desk`, then delete `web/` and repoint `/admin` to the vendored Desk. **Paused by the #58 decision** — only resume if we explicitly choose the vendored Desk over the Reka SPA. Cleanup already done for the SPA; the cutover steps (variants/CI/scripts/`admin.rs`/xtask repoint) remain written down here if needed |

## Phase 2 — Accounts & sessions (Frappe framework basics)

| # | Goal | Scope |
| --- | --- | --- |
| 18 | ✅ Password change endpoint + Desk page | `frappe.core.doctype.user.user.change_password` parity, policy checks, Settings page |
| 31 | ✅ Sessions & CSRF parity | `sid` cookie sessions, CSRF tokens, API key/secret (`token k:s`), session list/revoke |
| 32 | ✅ User & permission model | `tabUser` mirror, user permissions (row-level), doc shares, role profiles, permlevel field filtering; Desk users page still open |

## Phase 3 — Runtime services a DocType expects

| # | Goal | Scope |
| --- | --- | --- |
| 33 | ✅ Cache subsystem | per-user namespaced TTL cache (`frappe.cache.get_value/set_value/delete_value/clear/stats/invalidate`), doctype/docname tags, automatic flush on every write, hit/miss/eviction stats |
| 34 | ✅ Background jobs & scheduler | `Scheduled Job Type` with 5-field cron (`*`, ranges, lists, steps, day OR semantics), background tick, `Scheduled Job Log`; persistent `RQ Job` queue with JSON args, exponential-backoff retries and last-error retention; `doktype.scheduler.run_job` / `doktype.queue.enqueue` / `doktype.queue.run_job`, Desk Run Now buttons |
| 35 | ✅ Email parity | `Email Queue` doctype with retries, `doktype.email.enqueue` / `send`, `frappe.email.queue.flush`, file outbox (`DOKTYPE_MAIL_DIR`), Desk Send Now, assignment and @mention notification emails (templates pending) |
| 36 | ✅ Files & attachments | `File` DocType, multipart `upload_file`, `/files` + `/private/files` with owner/linked-doc auth, `frappe.delete_file` with blob purge, Desk attach upload |
| 40 | ✅ Realtime via SSE | `/api/events` + `/admin/api/events` broadcast stream (`doc_update` on create/update/delete/submit/cancel/amend/rename), per-user read filtering, Desk auto-refresh of open forms |
| 37 | ✅ Comments, tags, assignments & timeline | `Comment` DocType with forced author + read-access check, `frappe.desk.form.load.get_docinfo` timeline (comments + versions + assignments + tags), `frappe.desk.form.assign_to.add/remove` (ToDo + Assignment comment), `frappe.client.add_tag/remove_tag` (Tag Link), Desk Activity tab with composer, tags and assignee chips |
| 39 | ✅ Global search + saved filters | `frappe.utils.global_search.search` across readable DocTypes (name, title field, `in_global_search` fields), permission-filtered, Desk palette with record hits; `List Filter` doctype (owner-scoped) with `frappe.desk.listview.get_saved_filters/save_filter/delete_filter`, Desk filter builder (field/value chips, Save/apply/delete) |
| 43 | ✅ Workflow states/actions, duplicate, bulk edit | `Workflow`/`Workflow State`/`Workflow Action Master` (+ Document State/Transition child tables), `frappe.model.workflow.get_transitions` and `apply_workflow` (role-gated transitions, auto submit/cancel on doc_status change), `frappe.client.bulk_update` with per-row errors, Desk workflow action buttons + state badge, Duplicate button, list bulk-edit toolbar |
| 38 | ✅ Reports, print formats, CSV | `frappe.desk.reportview.export_query` (permission-filtered CSV → private File, Desk Export button), `data_import.import_file` (RFC 4180 CSV → create with hooks, per-row error report, Desk Import button), query reports (`Report` doctype, SELECT-only guard, `frappe.desk.query_report.run`, Desk Reports page), `Print Format` doctype (Typst templates with `doctype`/`name`/`fields`/`field_*` bindings), `download_pdf` honours `print_format`/`format`, Desk per-record format selector |
| 28 | 🟡 Embedded QuickJS | sandboxed runtime (memory/stack/time limits), script registry with hot reload on save, engine hooks incl. wildcard + query hooks (Tier 1); `frappe.db.*` script queries still to come (Tier 3) |
| 42 | ✅ QuickJS hooks | `Server Script` DocType (DocType Event / API), before_insert/before_save/before_submit/before_cancel/on_trash veto hooks, after-insert/on_update/on_submit/on_cancel hooks, `/api/method/script.<name>` methods, `frappe.scripts.reload` |

## Phase 3b — Rust-native differentiators (agreed priorities)

Beyond parity: capabilities the Python/Redis/wkhtmltopdf stack cannot match.
Ordered by cost — Typst first, QuickJS next (milestone above), zero-downtime
schema changes last.

| # | Goal | Scope |
| --- | --- | --- |
| 45 | ✅ Typst print/PDF engine | in-process Typst compile (`frappe.utils.print_format.download_pdf` + `frappe.typst.download_pdf`), embedded fonts, escaped data injection, Desk PDF button; user formats via #38 |
| 46 | ✅ Zero-downtime DocType migration | online type-drift detection, batched background backfill with progress + crash resume, `frappe.schema.migration_status`; physical table never rebuilt |

## Phase 4 — Operations & performance

| # | Goal | Scope |
| --- | --- | --- |
| 41 | ✅ Bench-parity CLI | `db:console` (SQL arg or stdin, tabular output), `db:restore` (main file + MVCC sidecars, `force:1` guard), `config:get`/`config:set` (dotted YAML keys), `logs` (tail + grep); `Activity Log`/`Access Log`/`Error Log` DocTypes written automatically by the engine (create/update/submit/cancel/rename/delete, login/logout/failures, 5xx errors, `frappe.utils.log_error`); sliding-window rate limiting via `DOKTYPE_RATE_LIMIT`/`DOKTYPE_RATE_LIMIT_WINDOW` with Frappe-shaped 429 + `Retry-After` |
| 26 | ✅ Bench harness | `scripts/bench.sh`: boot→health, schema create, sequential/parallel insert throughput, list p50/p95; JSON baselines (debug build: 1.8 s boot, 34 ms schema, ~80 ins/s, 14 ms p50) |
| 44 | ✅ Trim idle RSS | Turso pool default 4 (`DOKTYPE_DB_POOL`), cache cap 4096 (`DOKTYPE_CACHE_ENTRIES`), 8 MB tokio worker stacks; `scripts/memory.sh` enforces 128/160 MB idle/warm budgets (measured ~106/113 MB debug, ~57 MB release idle). CI wiring lands with #25 |
| 27 | ✅ Size budgets | `scripts/sizes.sh`: Desk bundle ≤ 2048 KB, static host ≤ 1024 KB (measured 487 KiB), release ≤ 60 MB Windows budget (`DOKTYPE_RELEASE_BUDGET_KB` override; Linux full binary ≈126 MB unstripped — budget reset tracked, CONTEXT §7.6); web/binary variants built by `variants.sh` |

## Phase 5 — Crate architecture & build speed

| # | Goal | Scope |
| --- | --- | --- |
| 19 | ⬜ Split `doktype-core` | DocType model, registry, naming |
| 20 | ⬜ Split `doktype-engine` | document service, permissions, versions |
| 21 | ⬜ Split `doktype-api` | controllers; thin Loco shell on top |
| 22 | ✅ Fast build profile | `.cargo/config.toml` links with `rust-lld` (fixes the Windows PDB link failures); `profile.dev` keeps line tables for doktype (`debug = 1`) and no debug info for dependencies |
| 23 | ⬜ `xtask` | dev/build/test/smoke workflows without shell scripts |
| 24 | ⬜ sccache + baselines | measured build-time numbers |
| 25 | ⬜ GitHub Actions CI | lint, build matrix (web/lite/full), smoke + parity on Linux |

## Phase 6 — Docs & release

| # | Goal | Scope |
| --- | --- | --- |
| 29 | 🟡 Docs: quickstart + compat matrix refresh | Quickstart/install guide landed ([getting-started.md](getting-started.md)) and the docs are now a VitePress site ([config](https://github.com/Mohit-Panaliya/doktype/blob/main/docs/.vitepress/config.mts), local search, dark mode) deployed to GitHub Pages by `.github/workflows/docs.yml`; remaining: Docker image, release notes, compat-matrix refresh |
| — | ⬜ Release matrix | signed binaries per platform, checksums |

## Non-goals

Multi-tenancy (one binary = one site), Python runtime, Redis/MariaDB, Node at
runtime. DocType changes never require a rebuild — that property is preserved
by every phase above.
