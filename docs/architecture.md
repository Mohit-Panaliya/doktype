# Architecture

doktype is one process with two storage layers and two frontends. Everything a
DocType needs — validation, permissions, versions, REST, timeline, search — is
provided by the engine, so application work is metadata plus optional hooks.

## The big picture

```
browser ──HTTP──▶ doktype-cli (one process)
                    ├─ /admin   doktype Desk SPA (embedded web/dist)
                    ├─ /desk    vendored Frappe frontend (reference)
                    ├─ /api     auth · doctype · resource · method · files · events
                    └─ /api/v2  document API used by the Desk

                  engine:    doctype · document_service · permissions · naming
                             schema_migrations · workflow · scripts
                  services:  cache · scheduler · queue · mail · search · SSE
                             Typst PDF · audit · rate limiting

                  Loco SeaORM DB                Turso file (MVCC)
                  users / auth / sessions       tab<DocType>, tabSeries, tabSingles, tabVersion
```

## Two databases, never crossed silently

- **Loco `ctx.db` (SeaORM/SQLite)** holds framework state: users, auth,
  sessions. Migrations live in `migration/`.
- **Turso** holds user data. DocType tables are created and altered at runtime
  by raw SQL; SeaORM is not in the hot path. The adapter
  ([`crates/sea-orm-turso`](https://github.com/Mohit-Panaliya/doktype/blob/main/crates/sea-orm-turso))
  adds MVCC (`PRAGMA journal_mode='mvcc'`, `BEGIN CONCURRENT`), a connection
  pool, and an `is_retryable` hint used to retry write conflicts.

## DocType lifecycle

1. `POST /api/doctype` validates the DocType JSON (fields, permissions,
   naming, `istable`, `sort_order`, …) in
   [`src/doctype.rs`](https://github.com/Mohit-Panaliya/doktype/blob/main/src/doctype.rs).
2. The engine creates or alters `tab<DocType>` with the standard columns
   (`name`, `owner`, `creation`, `modified`, `modified_by`, `docstatus`, `idx`)
   and busts the metadata cache — no restart.
3. Reads and writes go through
   [`src/document_service.rs`](https://github.com/Mohit-Panaliya/doktype/blob/main/src/document_service.rs):
   coercion and validation, autoname/naming series, lifecycle transitions
   (submit/cancel/amend), version rows, and hook dispatch.
4. Type drift is migrated online by
   [`src/schema_migrations.rs`](https://github.com/Mohit-Panaliya/doktype/blob/main/src/schema_migrations.rs):
   batched background backfill with progress and crash resume; the physical
   table is never rebuilt.

## Request path

Every controller starts with `use loco_rs::prelude::*;` and receives
`AppContext` (`ctx.db`, `ctx.cache`, `ctx.queue_provider`, …). Routes are
registered in [`src/app.rs`](https://github.com/Mohit-Panaliya/doktype/blob/main/src/app.rs).
REST v2 trailing-slash variants are added in `Hooks::after_routes` because the
vendored Desk's `db.js` appends `/` and plain duplicate routes panic inside
axum.

## Source map

| Area | Where |
| --- | --- |
| DocType model and validation | `src/doctype.rs` |
| CRUD, hooks, versions, lifecycle | `src/document_service.rs` |
| Permissions (role, permlevel, if_owner), shares, user permissions | `src/permissions.rs`, `src/shares.rs`, `src/user_permissions.rs` |
| naming / naming series | `src/naming.rs` |
| Dynamic schema changes | `src/schema_migrations.rs` |
| Auth, sessions, API keys | `src/controllers/auth.rs`, `src/sessions.rs`, `src/api_keys.rs`, `src/authz.rs` |
| REST v1/v2, methods, files | `src/controllers/` |
| Cache, scheduler, queue, workers, mail | `src/cache.rs`, `src/scheduler.rs`, `src/workers/`, `src/mail.rs` |
| Realtime SSE | `src/realtime.rs` |
| Search, saved filters, workflow | `src/search.rs`, `src/workflow.rs` |
| Print/PDF (Typst) | `src/pdf.rs` |
| Server scripts (QuickJS) | `src/scripts.rs` |
| Audit, rate limiting, metrics | `src/audit.rs`, `src/rate_limit.rs`, `src/metrics.rs` |
| Desk embedding (`include_dir!`) | `src/admin.rs` |
| Vendored Desk boot payload | `src/desk.rs` |

## The Desk

The product UI is the Vue 3 SPA in `web/`: Vue Router under the `/admin/`
base, pages for DocType list/builder, record list/form, reports, settings and
dev processes, and a headless component kit in `web/src/ui/` built on Reka UI
2.12 plus vue-sonner toasts and the Espresso token set from the frappe-ui
Tailwind preset. `npm run build` emits `web/dist`, which
[`src/admin.rs`](https://github.com/Mohit-Panaliya/doktype/blob/main/src/admin.rs)
embeds in the binary — so a UI change needs `vite build` **and** a cargo
rebuild.

The vendored Frappe frontend under `desk/` (pinned commit in
`desk/FRAPPE_SHA`) is still served at `/desk` as a protocol reference; it is not
the migration target. Its embedded bundle is behind the `vendored-desk`
Cargo feature (default on for dev/CI parity checks; release binaries build
with `--no-default-features --features full` and redirect `/desk` to
`/admin`, ~20 MB smaller).

## Editions

One codebase, three binaries for three jobs. Edition choice is about
*deployment shape*, not about your app: DocTypes, scripts and data are
runtime state in the same Turso files, so **lite and full are interchangeable
on the same database** (swap the binary — no migration, no content rebuild).
**web** has no database at all and is not interchangeable with them.

| Capability | **web** (static) | **lite** (server) | **full** (dev) |
| --- | --- | --- | --- |
| DocType engine + REST API (`/api/resource`, `/api/method`, `/api/v2`, auth) | — | ✅ | ✅ |
| Desk UIs (`/admin`, vendored `/desk`) | — | ✅ | ✅ |
| Embedded Turso database | — | ✅ | ✅ |
| Scheduler + persistent `RQ Job` queue | — | ✅ | ✅ |
| Server Scripts (QuickJS), Typst PDF, email queue, SSE realtime | — | ✅ | ✅ |
| Process supervisor (`/api/dev/processes`, Desk Dev page) | — | —¹ | ✅ |
| Feature flags from UI (Settings → Feature flags) | — | ✅ | ✅ |
| Connect an external website (forms/API key + CORS env) | is the website | ✅ | ✅ |
| External static-site hosting (own root, ETag/304, SPA fallback) | ✅ | embedded assets only | embedded assets only |
| Idle RSS / binary (Linux release, measured) | 2.1 MiB / 487 KiB | 58 MiB / 120 MiB | 57 MiB / 120 MiB |

¹ Runtime-gated: the supervisor routes exist in lite too; handlers refuse
until `process_supervisor` is enabled in Settings → Feature flags.

Builds: `cargo build -p doktype-web --profile tiny` (web) ·
`cargo build --no-default-features --features lite` (lite) ·
`cargo build` (full, default).

Which should you run?

- **A marketing/docs/member site with no app data** → web. ~2 MiB idle, no
  tokio, no database to back up.
- **A production single-site app whose backend is created from the UI** →
  lite. Create DocTypes/tables in the Desk, let the (static) website submit
  forms / basic CRUD to the API with an API key (`DOKTYPE_CORS_ORIGINS`
  connects the origins), and enable heavier Full-edition surfaces gradually
  from Settings → Feature flags instead of shipping them on day one
  (the process supervisor is the one that's off by default here — it can
  start arbitrary commands, so keep it off in production; on full it can
  also be disabled with `DOKTYPE_PROCESS_CONTROL=off`). Start-to-finish
  deployment: [Deployment](deployment.md).
- **Local development of a full-stack app** (start Vite/workers from the
  Desk) → full.

Honest current state: lite and full link the *same* dependencies today
(Typst, QuickJS, SeaORM and Turso are unconditional; the only full-only
compiled surfaces are the supervisor and the Loco download worker, which is
still a scaffold placeholder — real background work runs in the
scheduler/`RQ Job` tick present in both), which is why their size and RSS
are effectively identical (table above). Making lite genuinely smaller —
optional PDF/script dependencies so a core server is measurably leaner — is
tracked work (#44). Until then, read lite as "server without the dev
supervisor", not "small server". The *idea* — right-size the binary to the
job, from a 0.5 MB / 2 MiB static host to a ~57 MiB full app instead of a
~400 MB bench ([stack comparison](stack-comparison.md)) — is the point; the
lite/full boundary is the part still being sharpened. Frappe parity of the
full edition: [Frappe compatibility](frappe-compat.md).

### Web edition in detail: static sites, landing pages, 3D

The web edition exists for one job: deliver a prebuilt site — landing
pages, docs, and client-rendered 3D/WebGL experiences (Three.js scenes,
WASM modules, GLTF models) — at the minimum possible RSS and the fastest
first paint. One 487 KiB binary, std-only threads, no tokio/DB/config
files: point it at a `dist/` directory (CLI argument or
`DOKTYPE_WEB_ROOT`) and it serves streamed bodies with `Range` support,
precompressed `.br`/`.gz` sidecars, immutable caching for fingerprinted
assets, correct 3D/WASM MIME types, ETag 304s, optional SPA fallback, and
opt-in COOP/COEP headers for multithreaded WASM (`--coop-coep`). Idle RSS
measured at 2.1 MiB. It deliberately has no SSR, API or database — when a
site needs forms with persistence or basic CRUD, it graduates to lite
behind it (see [Static sites](static-sites.md) and
[Deployment](deployment.md)).

## Stack evaluation (2026-12-15)

Current stack at HEAD, kept deliberately — the evaluation question was
whether any piece should be *replaced* before parity work continues.
Verdict up front: **keep the stack**; the risks are maintenance and
packaging items, not architecture. Every component maps to a Frappe
subsystem it has to mirror.

| Component | Version (lockfile) | Role | Watch-outs |
| --- | --- | --- | --- |
| Rust (edition 2021) + Tokio | rustc 1.100.1 · tokio 1.54.1 | runtime; worker pool sized to cores (17 threads here — the RSS floor driver) | thread count is a deployment knob, not a constant |
| Loco on Axum | loco-rs 1.4.0 · axum 0.8.9 | batteries framework (routing, middleware, tasks, generators) | scaffold integration suite green (23 lib + 25 integration, `#[serial]`, ~9 min — local gate; CI runs lib + shell harnesses) |
| Turso (libSQL) via project `sea-orm-turso` fork | turso 0.7.2 · adapter 0.3.0 | user DocType data, MVCC (`BEGIN CONCURRENT`, retry hints), single file + sidecars | pre-1.0 API churn; `VACUUM` still experimental-flagged |
| **Vendored SeaORM** | 2.0.4 (patched copy in `vendor/`) | framework DB + adapter base | the Box-unboxing patch must be rebased on every SeaORM upgrade — the standing maintenance tax |
| SQLite (sqlx) framework DB | sqlx 0.9.1 | users/auth/session (Loco `DATABASE_URL`), separate from Turso by design | two stores to back up (documented in Deployment) |
| Typst | 0.13.1 (+ embedded fonts) | PDF/print rendering | fonts are a major binary-size driver |
| QuickJS (`rquickjs`) | 0.9.0 | Server Script sandbox (32 MB / 512 KB stack / 750 ms ceilings); hooks fire in `document_service` for every entry point incl. `"*"` wildcard, `permission_query_conditions` and `link_query` | Frappe Python hooks are unbounded — long scripts time out here by design; `frappe.db.*` bridge shipped (sync sandbox ↔ async Turso, depth-guarded, Administrator context) |
| MiniJinja | 2.24.0 | vendored `desk.html` rendering only | narrow, contained |
| Own Desk (Vue 3 + Vite + Reka UI) | build-time only | `/admin`, embedded via `include_dir!` | — |
| Vendored Frappe Desk | frappe @ `ac52f93` (see `desk/FRAPPE_SHA`) | `/desk` reference frontend, assets **embedded since 2026-12-15** | MIT (Frappe Framework) — see NOTICE |
| Web edition: `tiny_http` | 0.12.0 | std-thread static serving | thread-per-connection growth under load (206 threads @200 conn measured; RSS still 7 MiB peak) |

Single-binary audit:

- ✅ Engine, API, both Desks (incl. the vendored bundle tree and
  `desk.html` templates), PDF fonts and scripts are embedded — verified
  by running the binary from a directory with no `desk/` checkout and
  fetching `/desk` + a 1.4 MB bundle asset.
- ✅ Dynamic linkage is glibc/libgcc/libm only (`ldd`), so a future
  musl-static build is a packaging variant, not a rewrite.
- ⚠️ Runtime still needs a `config/` directory (or `LOCO_CONFIG`) next to
  the binary plus the two DB files — documented in
  [Deployment](deployment.md); embedding a default config fallback is a
  possible future hardening.
- ⚠️ Size: 126 MB unstripped on Linux (84 MB stripped pre-Desk-embed) vs
  the ≤60 MB `scripts/sizes.sh` budget written for the Windows build —
  the budget/script needs a Linux-aware decision (strip in the release
  profile, or raise with rationale: embedded fonts + Desk assets).

Alternatives considered and rejected for now: swapping Loco for raw
Axum/Actix/Rocket (loses generators/middleware parity leverage; our own
[benchmarks](stack-comparison.md) show the HTTP layer is not the cost),
Postgres-only storage (breaks the one-file deployment story), embedding
a Python runtime (breaks the single-binary/no-Python premise).

## Extension points

- **Desk-driven model changes** — DocTypes, fields, permissions and naming are
  data; no Rust needed.
- **Server Script** — QuickJS for DocType Event and API hooks
  (before/after insert/save/submit/cancel, on_trash, `"*"` wildcard),
  plus `permission_query_conditions` (list SQL fragment) and `link_query`
  (extra search filters) query hooks. Internal `SaveOptions`
  (`ignore_permissions`/`ignore_links`/`ignore_mandatory`) exist on the
  service entry points for importers/installers; HTTP never sets them.
- **Hooks and workers** — Rust `before_*`/`after_*` hook dispatch and Loco
  workers for deeper integration.
- **Generated surfaces** — the OpenAPI document, the TypeScript client and
  the MCP tool catalog are all derived from the same DocType registry at
  runtime (`src/openapi.rs`, `src/controllers/mcp.rs`); they cannot drift
  from the schema.
- **App bundles** — DocTypes + Server Scripts export/import as one JSON
  document or a directory, with a polling watch mode for development
  (`src/app_bundle.rs`, `examples/todo-app`).
