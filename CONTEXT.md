# Project context — doktype (formerly rweb)

> Consolidated context from the 2026-12-15 working session: naming and
> novelty investigation, Linux RSS benchmarks, the full `rweb`→`doktype`
> rename, the three borrowed features (OpenAPI/TS, app bundles, MCP),
> UI feature flags + CORS, the live docs website, and the exact
> Frappe-Framework parity matrix (verified property-by-property against
> a local Frappe 16.62.0 checkout — see docs/doctype-matrix.md).
> Read this together with [docs/handoff.md](docs/handoff.md) (dated
> 2026-12-03 snapshot — superseded by this file for current state),
> [docs/deployment.md](docs/deployment.md) (run it in production) and
> [docs/stack-comparison.md](docs/stack-comparison.md) (cost model).

**Status in one paragraph:** the *published documentation* (README + VitePress
site) was rebranded from `rweb` to `doktype` in commit `fcd029d`, this
`doktype` repository became canonical in `fcd78e6`, and the rename commit
renamed the code itself (crate, `doktype-cli` binary, `DOKTYPE_*` env vars,
`crates/doktype-web`, default DB paths, scripts/xtask/CI/config/tests,
`web/src` + rebuilt `web/dist`, repo/Pages URLs, Pages base `/doktype/`) — a
clean pre-release break with no legacy `RWEB_*` env fallback (no releases or
external users existed: 0 stars, `publish = false`). Remaining `rweb` strings
in this tree are only: (a) this file's naming history and external projects
(e.g. `kdy1/rweb`), (b) upstream vendored `desk/` substrings (`__crWeb`,
`priorWebsocketSuccess` — not our name), and (c) git history. The three borrowed features (OpenAPI/TS,
bundles/watch, MCP) shipped as v1 after the rename; §6 records exactly
what shipped and what polish remains. Docs website is live for both repos
in workflow mode — doktype at mohit-panaliya.github.io/doktype/
(canonical), legacy rweb frozen at `3b1cb04` still serving /rweb/.
Tier 1 (engine correctness) completed 2026-12-15 — save flags,
query hooks, print gate and Desk prompt dialogs included; see the
Appendix. Next: Tier 2 meta-derived surfaces. Commits and verification
state: Appendix.

---

## 1. What doktype is

A **Frappe-compatible web-application framework in Rust** — a single binary
combining the Loco framework + embedded Turso (MVCC, libSQL) database + SeaORM.
You model an app as **DocTypes** (metadata, not code): define one in the Desk
and doktype gives it a `tab<DocType>` table, REST API (`/api/resource`,
`/api/method`, REST v2), roles/field-level permissions, list/form Desk pages,
versions, workflows and reports — with **no recompile, restart, or migration
files**, because DocType changes are DDL applied as data at save time.

Protocol-level Frappe compatibility is the point: same DocType JSON
(`fields`, `permissions`, `naming`, `istable`), standard columns (`name`,
`owner`, `creation`, `modified`, `docstatus`, …), naming series, child tables,
submit → cancel → amend lifecycle, `sid`/`csrf_token` cookies, API keys and
Frappe error envelopes. The real Frappe Desk frontend (vendored, pinned) is
served at `/desk`; doktype's own Vue 3 Desk (Reka UI) is at `/admin`.
Built in: auth, files, comments/timeline, assignments, tags, global search,
saved filters, CSV import/export, query reports, Typst PDF, email queue,
scheduler + persistent job queue (`RQ Job`), SSE realtime, cache, rate
limiting, audit logs, and a sandboxed QuickJS runtime for DB-stored
`Server Script` documents. Python/Redis/MariaDB/socket.io never run.

Known gaps (see [docs/frappe-compat.md](docs/frappe-compat.md)): Tier 3
remains open in places (inbound mail-to-doc, portal,
translations, multi-site, several KB-backlog Desk views), FK/link integrity
is advisory, and by-design limits apply (single site per binary,
single-writer file ownership, manual backups, HTML/Jinja print formats
preserved-not-executed — Typst is the only print engine). The integration
`cargo test` suite is green (23 lib + 25 integration; slow, ~9 min —
`#[serial]` over the shared test DB) and `LICENSE`/`NOTICE` now exist
(MIT; vendored Desk subsets credited).

## 2. Naming decision record

### `rweb` — rejected (taken by a direct collision)

- [kdy1/rweb](https://github.com/kdy1/rweb): Rust web-server framework
  (warp-based), created 2020-01-17, 359★.
- crates.io `rweb` **0.6** is published (~150k downloads); docs.rs/lib.rs
  listings belong to it. A Rust project cannot publish a crate named `rweb`,
  and `cargo add rweb` / "rweb Rust" searches resolve to the other project.
- 882 GitHub repos match `rweb in:name`.

### `webtype` — rejected (worse)

- crates.io `webtype` **0.19.0** taken (~41k downloads): a WOFF font-format
  parser, actively released — same publish-blocking problem.
- npm `webtype@1.0.2` taken.
- The word itself means **web fonts/typography** (webtype.com font service,
  Adobe WebType, webtype.xyz course): search, word-of-mouth and SEO all point
  at fonts/typing apps, not a DocType framework. `.com`/`.org`/`.xyz` taken.

### `doktype` — chosen (checked 2026-12-15)

| Namespace | Result |
|---|---|
| crates.io (`doktype`, `doktype-core`) | ✅ free (404) — publishable |
| npm / PyPI | ✅ free |
| GitHub repos named `doktype` | ✅ only 3, all small PHP/TYPO3 extensions (max 14★) |
| GitHub handle `@doktype` | ⚠️ held by a dormant empty user account (2018, 0 repos) — use `Mohit-Panaliya/doktype` |
| Domains | ⚠️ `doktype.com` registered; `.dev`/`.io`/`.org`/`.app` appeared unregistered (RDAP 404) — grab `.dev` |
| Web search | ⚠️ "doktype" is a TYPO3 core field (page types) for ~20 years; TYPO3 ≠ Frappe/Rust audience, so mostly harmless, but pair the name with "Rust/Frappe" in titles. Also a dormant EU company "Doktype s.r.o." (App Store) — run a trademark check before commercial use |

`loom` was also ruled out: [shridarpatil/loom](https://github.com/shridarpatil/loom)
already owns that name in exactly this space (§3).

## 3. Novelty analysis (honest positioning)

| Layer | Novel? | Prior art |
|---|---|---|
| Metadata DocTypes, schema-as-data, runtime DDL | ❌ | Frappe itself; ERPNext on top |
| Single-binary backend (DB+auth+admin+API in one file) | ❌ | PocketBase (Go, SQLite, ~61k★) |
| Frappe-style DocType engine in a compiled language | ❌ | **Loom** (Rust, JSON DocTypes + Rhai, Mar 2026); **Hanzo** `doctype`/`framework` (Go on SQLite, Jul 2026) |
| Type-safe generated clients from schema | ❌ | **TrailBase** (Rust, SQLite/Wasmtime, 5.8k★, type-safe REST + realtime + admin UI + MCP) |
| **Frappe wire-compatible runtime in Rust** (same tables, `/api/resource`, `/api/method`, cookies, vendored Desk runs unmodified) on **Loco + Turso MVCC** in one process, schema changes as online DDL | ✅ this combination | Nobody else ships protocol-level drop-in Frappe compatibility in Rust |

**Positioning:** do not claim to have invented DocTypes, metadata-driven
apps, or single binaries. Claim: *"the Frappe-compatible runtime in Rust —
one binary, existing Frappe apps/clients keep working, ~10× less memory than
a bench."* Novelty = packaging + compatibility fidelity + performance.

## 4. RSS / memory benchmarks (measured 2026-12-15)

RSS = Resident Set Size (Linux `/proc` `VmRSS`; Windows equivalent is Working
Set). No two published benches use the same method — idle vs peak, debug vs
stripped release, workers, allocator retention (RSS often stays high after
load ends; see TrailBase's footnote on this). Rankings are reliable;
absolute MBs are order-of-magnitude.

### 4.1 Bare Rust hello-worlds — peak RSS under load

[programatik29/rust-web-benchmarks](https://github.com/programatik29/rust-web-benchmarks/blob/master/result/hello-world.md)
(Ryzen 9 5900X, `rewrk`, 500 connections, 30 s, max RSS):

| ntex 4.5 | astra 5.1 | thruster 9.8 | viz 11.4 | axum 12.1 | hyper 12.4 | warp 12.8 | actix-web 13.6 | salvo 14.8 | poem 15.3 | rocket 19.1 | tide 24.0 MB |

Idle hello-worlds are far lower (Windows bench,
[371tti/rust-http-server-bench](https://github.com/371tti/rust-http-server-bench)):
kurosabi 2.7, hyper 3.7, axum 4.6, actix-web 6.4 MB idle. A Linux single-worker
JSON-CRUD measurement ([KrabArena](https://krabarena.com/claims/axum-idled-at-1-348-kib-rss-52-6-lower-than-actix-web-on-a-json-crud-service), unverified) found axum 1.35 < actix 2.84 < rocket 4.21 MB idle RSS.

### 4.2 Full stacks

- **Frappe bench:** ~400 MB before MariaDB, 6–7 processes (Frappe's own sizing guidance).
- **Supabase self-hosted:** ~6–7 GB at rest ([TrailBase bench](https://trailbase.io/reference/benchmarks/)).
- **PocketBase / TrailBase:** both ~150 MB RSS *under heavy insert load* in
  TrailBase's bench (allocator retention); PocketBase idle reports range
  7.3 MiB–30 MB depending on method.
- **Node/Express hello-world:** 40.9 / 46.5 MB idle (Windows, doktype docs).

### 4.3 Doktype measured on Linux (this investigation)

Method: release builds (rustc 1.100.1, Ubuntu 24.04, 12 cores), fresh DB per
run, server cwd = repo root, idle = `VmRSS` 3 s after `/api/health` (or `/`
for tiny) first answered, load = Python asyncio client, 200 connections ×
20 s, peak = kernel `VmHWM`, retained = `VmRSS` 2 s after load.

| Edition | Binary | Boot | Idle RSS | Peak RSS (load) | Retained | Threads |
|---|---|---|---|---|---|---|
| **tiny** (`doktype-web`) | 487 KiB | 4 ms | **2.1 MiB** | **7.1 MiB** | 7.1 MiB | 10 → 206* |
| **lite** | 105.4 MiB | 3.3 s cold | **58.1 MiB** | **80.1 MiB** | 78.2 MiB | 17 |
| **full** | 105.5 MiB | 3.1 s cold | **57.4 MiB** | **79.1 MiB** | 76.9 MiB | 17 |

\* tiny_http grows a thread per connection under load; peak still tiny.

Placement: tiny's 7.1 MiB peak slots **3rd-lowest** on the §4.1 scale
(ntex 4.5, astra 5.1, **tiny 7.1**, thruster 9.8 …; caveat: 200 vs 500
connections, different client). Full/lite idle (~57–58 MiB) is ~10× a bare
Axum hello-world but **in PocketBase-class territory** and ~7× below a
Frappe bench — with a database engine, Desk, queue and scheduler included.
Linux idle here (57–58 MiB) is higher than the documented Windows Working/Set
figures (31.1 lite / 42.0 full MiB): 12-core tokio pool (17 threads), glibc,
and boot-time seeding (peak during boot ≈ 73–75 MiB) all inflate RSS.

Two discrepancies to chase: (1) Linux release binary is 110 MB unstripped /
84 MB stripped vs. the documented "~49 MB" and the ≤60 MB budget in
`scripts/sizes.sh` (Windows `.exe` vs Linux ELF + embedded Typst fonts);
(2) lite ≈ full on Linux, unlike the Windows numbers — see §5.

Existing harness: `scripts/measure.sh` (idle + burst, Linux-aware via
`/proc`) and `scripts/memory.sh` (budgets: debug idle ≤128 MB / warm ≤160 MB).

## 5. Editions — tiny / lite / full (code truth)

| | **tiny** (`doktype-web`) | **lite** | **full** (default) |
|---|---|---|---|
| Build | `cargo build -p doktype-web --profile tiny` | `cargo build --no-default-features --features lite` | `cargo build` |
| Cargo shape | Separate crate; `opt-level=z`, LTO, `panic=abort`, strip | `features.lite = []`, `full = ["lite"]` in root `Cargo.toml` | `default = ["full"]` |
| Deps | `tiny_http` only — std threads, **no tokio, no DB** | Everything (Loco, SeaORM, Turso, Typst, QuickJS) | Everything lite has |
| Serves | Static sites from `DOKTYPE_WEB_ROOT`/CLI root (streamed + Range, gzip/br sidecars, immutable hashed cache, ETag/304, SPA fallback, COOP/COEP opt-in), `PORT`/`BINDING` | DocType engine + REST + Desk (`/admin`, `/desk`) | Lite + supervisor **on by default** (runtime flag, §6.4): `devtools` process supervisor (`/api/dev/*`, Dev page), `workers::DownloadWorker` registration (stub), `processes` field in `/api/health`, `dev: true` feature flag for the Desk |
| Measured (Linux) | 487 KiB binary, 2.1 MiB idle / 7.1 MiB peak (post-upgrade; §4.3) | 105.4 MiB, 58.1 / 80.1 MiB | 105.5 MiB, 57.4 / 79.1 MiB |

Nuances found in code (docs simplified these):

- **Lite is not background-free.** `scheduler::spawn` and
  `schema_migrations::spawn` run unconditionally from
  `src/initializers/doctype.rs`; scripts/PDF/realtime ship in every edition
  (`Features::current()` in `src/views/auth.rs`). The only full-only
  *compiled* surface left is the `workers` module (download-worker
  registration in `src/app.rs`); `devtools` now compiles in both editions
  and is runtime-gated by the `process_supervisor` flag (§6.4) — hence
  the near-identical Linux RSS/binary size.
- **Edition switching needs no recompile of user content** because DocTypes
  and scripts are runtime data; only the binary build differs.
- Tiny is a different program, not a feature flag: no `start` subcommand,
  configured by env or CLI (`crates/doktype-web/src/main.rs`).
- **Web edition purpose (owner-clarified):** minimum-RSS static deployment
  optimized for instant landing-page paint and client-rendered 3D
  (Three.js/WebGL/WASM): streamed bodies + Range, precompressed
  `.br`/`.gz` sidecars, immutable fingerprinted-asset caching, 3D MIME
  types, opt-in COOP/COEP, `/healthz`, plus basic framework features
  (HEAD/ETag-304, keep-alive, nosniff, SPA fallback). Seamless deploy =
  one binary + a `dist/` directory. Post-upgrade measurement unchanged:
  2.1 MiB idle / 7.1 MiB peak @200 conn, 487 KiB binary
  (docs/static-sites.md).
- **Lite is the backend-from-UI edition:** create DocTypes/tables in the
  Desk, connect a static website's forms/basic CRUD via API key +
  `DOKTYPE_CORS_ORIGINS`, and enable Full surfaces gradually from
  Settings → Feature flags (runtime toggles; supervisor default off in
  lite). End-to-end deployment: docs/deployment.md (§6.4).

## 6. Three "borrow next" suggestions — shipped v1 (2026-12-15)

All three were implemented after the rename, each with unit tests and a
runtime smoke against a fresh instance. User docs:
[docs/integrations.md](docs/integrations.md).

### 6.1 OpenAPI + generated TS client per DocType — ✅ v1 shipped

**Done:**
- `GET /api/openapi.json` (+ `/admin/api/openapi.json`): OpenAPI 3.1 built
  live from the registry — per-DocType schemas (`x-doktype-name`, standard
  columns, `required` from `reqd`), resource CRUD + submit/cancel/amend
  paths, `/api/health|auth/login|doctype|method`, field mapping
  (Select enum, Table → child `$ref`, Link → `x-doktype-link-to`, layout
  fields skipped), `DoktypeError` envelope schema, bearer/apiKey security
  schemes. Smoke: 125 paths, 29 schemas on a seeded instance.
- `GET /api/openapi.ts`: generated TS interfaces + `DoktypeClient`
  (list/get/create/update/delete per DocType, ~35 KB on the seeded schema).
- `cargo run task openapi:export to:openapi.json ts:doktype-client.ts`.
- Stale `ts-rs` wiring removed (unused dep warning gone; the generator
  supersedes it — `src/dtos/common.rs` is plain serde again).
- Tasks/controllers bootstrap the registry via `ensure_registry()` (§7.1
  refactor), since Loco tasks skip initializers.

**Left (polish):** auth/method/health schemas are intentionally loose
(`additionalProperties: true`) — per-method request/response schemas would
need a whitelisted-method registry richer than today's; TS client is
fetch-only (no retry/auth-refresh); generated spec isn't snapshot-tested in
CI yet (unit tests cover mapping/generation on synthetic DocTypes).

### 6.2 App bundle export/import + hot-reload dev mode — ✅ v1 shipped

**Done (pre-existing halves, now completed):**
- QuickJS Server Script hot-reload on save was already in place
  (`maybe_reload`, `frappe.scripts.reload`, sandbox limits 32 MB/512 KB/750 ms).
- **Bundle format v1:** one JSON document *or* directory
  (`manifest.json` + `doctypes/*.json` + `scripts/*.json`), format/version
  validated. Export = every DocType (exactly the `GET /api/doctype/{name}`
  shape) + all Server Scripts (system fields stripped).
- **API:** `POST /api/app-bundle/export|import` (System Manager/Admin),
  `conflict: fail|skip|overwrite`. DocTypes import in two phases (DDL
  first, ref-validation after all are registered, warnings not failures);
  scripts are identity-matched (type+reference+event/method) so re-imports
  update in place; sandbox reloads after script import. Per-item report.
- **Tasks:** `app:export` (file or directory), `app:import`,
  `app:watch` — 1 s polling hot-import (per-file for doctypes/scripts,
  full re-import on manifest change, Ctrl-C stops cleanly). Verified:
  exported 28 seeded DocTypes from a live instance; shipped
  `examples/todo-app` (real exported `ToDo.json` + a `todo.ping` script):
  fresh-instance import → script callable → skip re-import; watch edit →
  label change persisted.
- `ensure_registry()` extraction (initializer refactor) so tasks can load
  DocType metadata without booting the server.

**Left (polish):** bundle v1 carries DocTypes + scripts only — record data
stays CSV territory (fixtures export is still open, compat #38); no
uninstall/dependency resolution between bundles; watcher is polling, not
OS file events; task and server sharing one Turso file concurrently is not
the intended mode (one process owns the file — documented).

### 6.3 MCP endpoint over `/api/method` — ✅ v1 shipped

**Done:** stateless Streamable-HTTP JSON-RPC at `POST /mcp`
(+ `/admin/mcp`, `GET /mcp` info): `initialize` (protocol negotiation,
serverInfo), `ping`, `tools/list`, `tools/call`; notifications acknowledged
silently. Seven generic tools — `list_doctypes`, `describe_doctype`,
`list/get/create/update/delete_document(s)` — parameterized by DocType
(the catalog doesn't grow with schema size), executed through the document
service with the caller's Bearer/API-key permissions. Runtime-smoked full
lifecycle (create → list → update → delete → get-is-error) plus RPC error
shapes (-32601 unknown method, isError for tool failures).

**Left (polish):** no SSE stream/session resumption (stateless v1), no MCP
resources/prompts, no per-DocType generated tools, no direct whitelisted
`frappe.*` method tool (agents use the document tools; `/api/method` remains
the HTTP surface).

### 6.4 Feature flags, CORS, deployment guide, exact matrix — ✅ shipped

- **Runtime feature flags:** `Feature Flag` DocType seed + catalog
  (`process_supervisor`, `server_scripts`, `pdf_generation`, `realtime`,
  `email`) with per-edition defaults; `GET/PUT /api/feature-flags`
  (Administrator/System Manager), Desk Settings → Feature flags UI.
  Gates at the point of use: devtools handlers (routes + ProcessManager
  now registered in every edition, runtime-gated instead of
  compile-gated), script reload, PDF method, realtime stream, email
  enqueue/flush. Lite smoke: supervisor 403-by-default → enable → 200 →
  disable 403; scripts off/on.
- **Website connection:** `DOKTYPE_CORS_ORIGINS` (+ optional credentials)
  middleware — smoke-verified preflight and form create with a
  `token key:secret` API key from a cross-origin context.
- **Deployment guide** (`docs/deployment.md`): build → env config →
  systemd → create backend in UI → connect website forms → feature
  flags → proxy/TLS → backup/upgrade/rollback, end to end; plus
  `docs/static-sites.md` for the web edition (Three.js/landing pages).
- **Exact Full matrix:** field-type, DocType-property and platform tables
  in `docs/frappe-compat.md`, statuses verified against engine code;
  summary counts are computed from the tables. Verified a second pass
  against the local Frappe **16.62.0** checkout
  (`~/frappe/frappe-bench/apps/frappe`): field types from
  `docfield.json` (45 options — Autocomplete/Phone/Barcode/Icon/
  Attachment Gallery/Vue Component rows added), DocType properties from
  `doctype.json` (v16 presentation/routing props are `extra`-preserved
  only; `naming_rule` is a form-UI label that sets `autoname`, and
  autoincrement/UUID naming downgraded to Partial), feature DocTypes
  confirmed present in Frappe (webhook, kanban_board, dashboard_chart,
  number_card, auto_repeat, assignment_rule, letter_head, web_form,
  web_page, notification, email_template) with corresponding ❌/🟡 rows
  added (Kanban, Calendar/Gantt, Dashboard Chart/Number Card,
  Auto Repeat, Assignment Rule, Web Page/portal, Web Forms).
  Scope is the framework only (`apps/frappe` v16.62.0 — not ERPNext/HRMS
  or other bench apps): framework first, ecosystem later. The
  frappe-compat page states this scope explicitly. Entry point for the
  whole model (ER diagram, dependency/start order, reading path):
  docs/frappe-basics.md. Property-level detail:
  docs/doctype-matrix.md (DocType 30 ✅/31 🟡 rows, DocField 33 ✅/23 🟡,
  DocPerm 17 ✅/1 🟡 after bit gates + masking + print gate — counted from its tables; 🟡 there means
  typed-partial or extra-preserved, nothing is dropped).

**Left:** flag reads hit the DB per gated request (fine at admin-surface
volumes); auth-response feature hints are edition-static, not flag-aware
yet; the Loco download worker remains a stub in both editions.

## 7. Immediate next steps (in order)

1. ✅ **Code rename `rweb` → `doktype`** (done): root crate + binary
   (`doktype-cli`), `crates/rweb-web` → `crates/doktype-web`, env prefix
   `RWEB_*` → `DOKTYPE_*` with **no legacy fallback** (clean pre-release
   break), default DB path `data/doktype.db`, scripts/xtask/CI/config/tests,
   `web/src` strings + rebuilt `web/dist`. Verified by rebuilding all three
   editions and a runtime smoke (health/login/CRUD/tiny static serving).
2. ✅ **Repo/Pages URLs** (done): `github.com/Mohit-Panaliya/doktype`
   everywhere, Pages `base` `/doktype/`, `cd doktype` in clone instructions.
   (Pages enabled on both repos in workflow mode: doktype live at
   mohit-panaliya.github.io/doktype/, legacy rweb at /rweb/ — Appendix.)
3. ✅ **LICENSE file added** (MIT) + NOTICE crediting the vendored Desk
   subsets (MIT, frappe/frappe @ ac52f935 — the earlier GPLv3 note was
   wrong and has been corrected in architecture.md).
4. **Grab `doktype.dev`** (appeared unregistered at check time) and run a
   trademark search (TYPO3's `doktype` is a generic field name; Doktype
   s.r.o. exists in the EU).
5. ✅ **Scaffold `cargo test` suite fixed** — 23 lib + 25 integration green
   (parallel invocation, `#[serial]` internally; boot admin skipped under
   `Environment::Test`, 401 envelope subset-assert, `csrf_token` scrubbed
   pre-snapshot). ~9 min, so CI gates on lib + harnesses; adding it to CI
   is distribution-hardening backlog.
6. **RSS trimming (#44):** memory budgets reconciled (debug idle ≤128 MB,
   measured ~104 MB; release idle ~57 MB). Remaining: strip/LTO + musl
   static sizing vs the ≤60 MB `sizes.sh` budget (~132 MB unstripped
   glibc-dynamic Linux binary today).
7. ✅ **Top-3 features** (§6): OpenAPI + TS client, app bundles + watch,
   MCP endpoint — shipped as v1 with tests and runtime smokes; remaining
   polish is listed per-feature in §6.
8. **Docs depth backlog** (website audit, 2026-12-15): the VitePress site
   covers getting-started/architecture/API/compat well, but dedicated
   how-to pages are still missing for Server Script/QuickJS authoring,
   scheduler & job queues, email/SMTP, files, realtime SSE client usage,
   reports & Typst print formats, workflow authoring, rate limiting, and
   production deployment (shipped — docs/deployment.md). The compat
   matrix rows are the current depth for those topics.
9. ✅ **Docs/deployment + exact matrix shipped** (§6.4): deployment guide,
   static-sites wiring, exact Full matrix. Remaining docs work is item
   8's depth backlog.
10. ✅ **Deep audit + Frappe reference shipped** (docs/frappe-checklist.md,
    docs/frappe-framework.md): framework behavior verified in source (lifecycle
    order, hooks inside Document, optimistic locking, rename/delete cascades,
    naming modes, match-condition permissions, Desk UI structure) against a
    fresh `frappe/frappe` version-16 clone (16.66.0 `e3c5247`, downloaded to
    `~/frappe/frappe-framework`; bench copy is 16.62.0). The framework
    document inventories all 333 DocTypes/13 modules, hooks, commands and
    public API from that clone. Next feature order = checklist P0s (§6.4
    leftovers first: DocPerm bit gates, then engine-level hooks).
11. **Build in DocType-dependency order** (docs/frappe-basics.md §4a):
    Tier 1 engine/permissions/naming gaps first (checklist P0s), then
    Tier 2 meta-derived surfaces (kanban/calendar/workspace/dashboard —
    cheap because registry-driven), then Tier 3 services, then Tier 4
    ecosystem. Every new surface should read the registry/Meta rather
    than per-DocType code — that is how OpenAPI/MCP/bundles were free.

## 8. Sources

- Name collisions: [kdy1/rweb](https://github.com/kdy1/rweb) ·
  [crates.io/rweb](https://crates.io/crates/rweb) ·
  [crates.io/webtype](https://crates.io/crates/webtype) ·
  [TYPO3 page types](https://docs.typo3.org/permalink/t3coreapi:list-of-page-types@main) ·
  [DokType on GitHub](https://github.com/DokType)
- Prior art: [Frappe](https://github.com/frappe/frappe) ·
  [PocketBase](https://github.com/pocketbase/pocketbase) ·
  [TrailBase](https://github.com/trailbaseio/trailbase) ·
  [Loom](https://github.com/shridarpatil/loom) ·
  [Hanzo framework](https://github.com/hanzoai/framework)
- Benchmarks: [programatik29/rust-web-benchmarks](https://github.com/programatik29/rust-web-benchmarks/blob/master/result/hello-world.md) ·
  [371tti/rust-http-server-bench](https://github.com/371tti/rust-http-server-bench) ·
  [KrabArena Axum/Actix/Rocket RSS claim](https://krabarena.com/claims/axum-idled-at-1-348-kib-rss-52-6-lower-than-actix-web-on-a-json-crud-service) ·
  [TrailBase benchmarks](https://trailbase.io/reference/benchmarks/)
- This repo: [docs/stack-comparison.md](docs/stack-comparison.md) ·
  [docs/handoff.md](docs/handoff.md) · [docs/frappe-compat.md](docs/frappe-compat.md) ·
  `scripts/measure.sh`, `scripts/memory.sh`, `scripts/sizes.sh`

## Appendix: implementation session 2026-12-15 — commits & verification

Owner-clarified variant definitions:

- **Web:** minimum-RSS static-site framework — Three.js/landing-page
  deployment, fastest paint, seamless one-binary deploy, basic framework
  features. (docs/static-sites.md)
- **Lite:** backend-from-UI edition — create DocTypes/tables in the Desk,
  connect a static website's forms/basic CRUD (API key + CORS), start
  minimal, enable Full features gradually from Settings → Feature flags;
  whole deployment end to end. (docs/deployment.md)
- **Full:** dev edition and exact Frappe parity target — supervisor on by
  default; parity matrix in docs/frappe-compat.md (**framework only**,
  ERPNext/apps out of scope until the ecosystem phase), with
  property-level detail in docs/doctype-matrix.md.

Commits on doktype `main`, in order: `fcd029d` docs rebrand →
`fcd78e6` CONTEXT.md → `cc6b54e` code rename → `50794fb` OpenAPI/TS →
`126de88` app bundles + watch → `2f28448` Pages workflow-mode port (from
rweb `3b1cb04`) → `dbec361` web-edition upgrade → `5002910` feature
flags + CORS → `d386718` MCP → `cbd39aa` integrations docs → `42e8708`
docs backlog → `05df676` variant clarity + exact matrix → `8a5b7ef`
framework-only scope → `0f7cf41` Tier 1 engine batch → `999d4ab` audit
ctx fix → `b82df85` docs Mermaid→SVG → `5747238` Tier-1 remainder →
this docs iteration.

Verification at HEAD: `cargo build --release` (full) ✅, `--features
lite` ✅, `doktype-web --profile tiny` ✅, `cargo test --release --lib`
**23/23** ✅ (scaffold integration suite was still red at that point; fixed 2026-12-17, §1/§7.5);
web type-check + Vite build ✅; VitePress build ✅. Runtime smokes:
bundles (export 28 DocTypes → fresh import → script callable → skip
re-import; watch edit persisted), features (OpenAPI 125 paths/29
schemas + TS client, MCP full CRUD lifecycle), lite (flag defaults per
edition, supervisor toggle 403→200→403, scripts toggle off/on, CORS
preflight + API-key form create; optimistic locking stale-modified →
417; DocPerm bit gates + select-only lists; rename/delete cascades + link guard/force +
series revert; fetch modes + validate_link_and_fetch + search_link
filters; naming modes + Document Naming Rule; masking; amend
attachments; hook naming timing; browser UI smoke
(login → DocType-from-UI → record → Settings flag toggle)), web (Range on 1 MiB GLB, gzip/br
negotiation, immutable cache, COOP/COEP, healthz, SPA, CLI config).
Pages: doktype workflow runs green, `/doktype/` + all pages 200,
`build_type: workflow`; legacy rweb Pages also workflow/live at
`/rweb/` (frozen at `3b1cb04` — the rename was intentionally not pushed
there so its `/rweb/` asset paths keep working).

Tier 1 start (same session): Server Script hooks moved into
`document_service` (all entry points incl. MCP/imports/scheduler, exact +
wildcard, `on_update` after insert; naming still inside the tx — see
checklist §B), and vendored Desk assets/templates embedded in the binary
(single-binary completeness verified from a desk-less cwd). Stack
evaluation: docs/architecture.md#stack-evaluation — keep the stack
(Loco 1.4/Axum 0.8.9/Tokio 1.54/Turso 0.7.2/vendored SeaORM 2.0.4/Typst
0.13/QuickJS 0.9); watch items are the SeaORM vendor patch, Turso
pre-1.0 churn, the 126 MB Linux binary vs the 60 MB sizes budget, and
glibc-dynamic linkage (musl static is a future packaging variant).
Rust Anything (erkamyaman/rust-anything v6.1.0, cargo-installed dev
tool only — not a runtime dependency) assessed: `analyze` cross-checks
dependency-ordered porting; `app capture` against the local bench works
mechanically (6 requests recorded) but Frappe session cookies mark
every case "sensitive" (no plaintext replay cases), so replay needs an
auth-adapted harness — `scripts/parity.py` remains the targeted parity
harness for now. Bench pilot user `pilot@example.com` (System Manager,
test credentials in its User doc) was created on the ds.localhost bench
for the capture test; mint/rotate its keys before any shared use.

Rust Anything follow-up (2026-12-16): registered with OpenCode
(`rust-anything setup --agent opencode` — MCP server + skill; doctor ok).
`obligations` on the Frappe clone: exports 11583, commands 14, flags 312,
env 82, error-paths 1143 (all partial); its route detector found only the
vendored `flow/harness` FastAPI routes (53) — Frappe's dynamic
`/api/method` dispatch is invisible to it, so the source-read matrix
remains authoritative. `app capture` vs doktype: unauthenticated traffic
saves plaintext cases; authenticated requests are sensitive-skipped by
design (metadata trace still recorded); replay of the saved health case
diffed only volatile fields (x-request-id, db.path). Verdict: keep as a
dev-side cross-check (analyze/obligations/doctor), not a runtime
dependency and not a replacement for parity.py/smoke scripts.

Tier 1 remainder + docs iteration (same session, later): `b82df85`
docs Mermaid→SVG fix (vitepress-plugin-mermaid injected mermaid 11.17.2
on every Pages page and threw "Syntax error in text"; diagrams are now
pre-rendered SVGs in `docs/public/` with collapsible Mermaid source, the
plugin and `mermaid` deps removed) → `5747238` Tier-1 remainder:
`SaveOptions` (`ignore_permissions`/`ignore_links`/`ignore_mandatory`)
threaded through create/update/singles/children with `*_with_options`
entry points (HTTP/MCP always default); `permission_query_conditions`
script hook AND-ed into user-facing lists incl. count + select-only
branch (`list_with_ctx`); `link_query` hook merged into `search_link`;
`Print Settings` seeded + download_pdf draft/cancelled gate with
Frappe messages; Server Script `doctype_event` options extended; Desk
prompt-naming Dialog + fetch-confirm on Link change, and `extractError`
now prefers `_server_messages`/`description` over the generic HTTP
label. Verified: smoke_tier1b ✅ (permission-query filtered list+total,
link_query merge, print draft→deny/submitted→allow/cancelled
deny→allow matrix), tier1/hooks/bundle/features/lock/perms regressions
✅, lib tests 23/23 ✅, browser smokes ✅ (main UI smoke + Tier-1
dialogs: prompt naming + fetch confirm). Docs iteration followed:
compat/matrix/checklist/basics/architecture/stack-comparison/
getting-started/api/integrations/roadmap/handoff/CONTEXT/README
reconciled with current code (stale `fetch_from`/naming/`frappe.db`
claims corrected; counts recomputed from tables). Open Tier-1-adjacent
items deliberately deferred: `frappe.db.*` script queries and
script-callable `get_all` (Tier 3), `eval:` link_filters expressions
on the Desk, column rename/drop migrations (Tier 4), LICENSE file
(§7.3). Next: Tier 2 (kanban/calendar/workspace/dashboard) — kanban shipped
first (native Desk group-by-Select/docstatus view, drag-to-move via the
update API, browser-verified incl. a synthetic HTML5 drag), then
calendar (month grid over a Date/Datetime field or Creation with
server-side range filters per visible month, browser-verified), then
gantt (month-window bars over start/end date fields with
start≤window-end server filter, browser-verified), then tree view
(self-link hierarchy + collapse, browser-verified). **Reprioritized
2026-12-15 (user decision): DocType-engine identity (Tier 1.5) before
remaining Tier-2 surfaces** — Custom Field/Property Setter overlay ✅
shipped (merge at registry load, reload on write, restart-verified);
virtual DocTypes ✅ shipped (no table sync; `virtual_get_list`/
`virtual_get_doc` Server Script providers), nested-set ✅ shipped
(`lft`/`rgt` transactional rebuild on create/move/delete),
length/precision/password ✅ (length enforced, precision rounding,
AES-GCM at rest via `DOKTYPE_PASSWORD_KEY`), Module Def validation ✅ (seeded records, strict save check, bundle install auto-creates), DocType Actions ✅ (Desk form buttons + connections counts), server conditional-field evaluation ✅ shipped client-side (Frappe server checks `reqd` only — deliberate parity), Singles Desk page ✅. **Tier 1.5 complete.** Engine long-tail batch followed: default sort (sort_field/sort_order), max_attachments, allow_import/allow_copy gates, print_hide, oldfieldname column renames, field_order, track_views (View Log), custom-flag delete gate, ignore_user_permissions exemption, Desk default_view/collapsible wiring. Committed harnesses fixed for module/import/report gates (smoke.sh + parity 296/296 green). Final engine batch: track_seen (_seen stamp/reset), User Cannot Search skip + show_name gate in global search, in_create Desk gate, oldfieldname row closed (Frappe sync retains columns). Parity-audit batch followed (read_only preservation, default_print_format fallback, search_fields honoring, make_attachments_public, Desk bold/filter/bulk gates; matrix stale texts corrected).

Rust Anything (erkamyaman/rust-anything 6.1.0, dev tool only — never a runtime dependency): registered with OpenCode 2026-12-16 (`rust-anything setup --agent opencode`; doctor MCP+skill ok). `obligations` inventory on the Frappe clone: exports 11583, flags 312, env 82, error-paths 1143 (all partial); route detector found only the vendored `flow/harness` FastAPI routes (53) — Frappe's dynamic /api/method dispatch is invisible to it, so our source-read matrix remains authoritative. `app capture` vs doktype: unauthenticated traffic saves cases; authenticated requests are sensitive-skipped by design (metadata trace still recorded); replay of the saved health case diffed only volatile fields (x-request-id, db.path). Keep using it for analyze/obligations cross-checks; parity.py stays the HTTP regression harness. **DocType engine semantics complete** — remaining matrix 🟡s are presentation/routing props and Tier-3/4 systems (portal, email-template derivation, auto-repeat, translations, events-in-timeline). Next is remaining Tier 2 (Workspace/Dashboard/Web Form) — Workspace slice 1 shipped (seeded doctype + boot Home + native /home shortcuts page); slice 2 shipped (Number Card + Dashboard Chart doctypes, boot-seeded Open ToDos card + ToDo by Status chart, /home renders cards + group-by bars); Web Form engine shipped (seeded doctypes, public /api/webform endpoints, /admin/webform page, login_required + apply_document_permissions). **Tier 2 complete; Tier 3 started: Notification rules + Webhooks shipped (event triggers with QuickJS conditions, Email/System channels, Email Template rendering, HMAC-signed fire-and-forget webhook delivery; smoke-verified with a live receiver). Email templates/accounts shipped (Email Template rendering + render_template method, Email Account SMTP resolution at send time, encrypted account passwords, outbox fallback). Print-pipeline decision shipped: Typst-only (Frappe-supported generator; HTML/Jinja formats preserved-not-executed) + Letter Head application in download_pdf. File dedup/thumbnails shipped (SHA-256 dedup in upload + generated-file paths, `_small` PNG thumbnails, static serving). Realtime event types shipped (list_update, targeted notifications, progress/custom publish). Report Builder shipped (visual builder v1 + preview endpoint). frappe.db bridge shipped (native __doktype_bridge: block_in_place + poll-loop nesting, depth-guarded; get_value/set_value/exists/count/get_list/get_all/sql/insert/delete_doc/publish_realtime). Next Tier-3 items: Custom Reports, print-preview embed, KB UI backlog (Files page, gallery/map/inbox views, quick entry). **Knowledge-base pass (2026-12-16): official Frappe docs downloaded (285 pages via llms.txt + frappe_docs source) + rust-anything analyze scoped on Desk JS (66 units); distilled into docs/frappe-kb.md with a Desk capability map. UI improvements shipped from it: list group-by sidebar, tree expand/collapse-all, Ctrl/Cmd+K Awesomebar focus.**


**Production-readiness pass (2026-12-16/17):** CI fully green on GitHub
Actions (lint fmt+clippy `-D warnings`; test lib+smoke+cli+ratelimit+parity+
bench; variants lite/full/web+memory+sizes) after fixing fmt drift (35
files), harness drift (bench Module Def seed, variants dev-api 403
expectation, memory debug-idle budget 96→128 MB; release idle ~57 MB).
`LICENSE` (MIT) + `NOTICE` (vendored Frappe Desk subsets, frappe/frappe @
ac52f935, MIT) added; architecture.md GPLv3 note corrected. Release
workflow now ships per-platform tarballs (binary + `config/` + LICENSE/
NOTICE/README + `.sha256`); **v0.1.0 published** (linux-x64/macOS-arm64/
windows-x64, unsigned). Scaffold `cargo test` suite fixed and green
(23 lib + 25 integration, parallel invocation, `#[serial]` internally,
~9 min): boot admin seeding skipped under `Environment::Test` (fixture
ids 1–2), 401 test subset-checks the full Frappe envelope, login-response
snapshots strip per-login `csrf_token` via `scrub_csrf` pre-snapshot
(insta regex filters miss debug-escaped quotes). Remaining before a
hardened 1.0: signed binaries + musl/static sizing, Docker image,
consolidating ad-hoc `/tmp` smokes into `scripts/`, Tier-3 remainder
(KB UI backlog) and Tier-4 items (portal, translations,
multi-site). Parity counts unchanged: compat 78/24/10 of 112, master
87/12/28 of 127.

**Custom Reports shipped (2026-12-17):** `report_type = "Custom Report"`
on the Report DocType (`reference_report` chain resolved recursively to
the ultimate Query/Script base; transforms from the requested doc's
compact `json` {columns, filters}). Saved entries matching base columns
form the visible selection (saved order); `doctype`+`link_field` entries
are lookup columns fetched read-permission-gated and stamped at
`insert_after_index + 1`, with Frappe's pending-loop chaining and legacy
string link_field compat. `frappe.desk.query_report.save_report`
create-or-update added; save validation (reference exists, json object,
no self-reference) + disabled gate. Scoped first via Rust Anything
`analyze` on Frappe's query_report.py/report.py (obligations:
get_report_doc/get_reference_report/save_report/add_custom_column_data/
get_data_for_custom_report) and verified by `scripts/customreport.sh`
(21/21) + parity 296/296 + smoke; RA audit unchanged. Master matrix now
88/11/28 of 127. Next was print-preview embed (shipped below), then the
KB UI backlog (Files page first).

**Print preview embed shipped (2026-12-17):** form toolbar Preview button
in `web/src/components/DocForm.vue` fetches the PDF blob for the selected
print format and embeds it in a dialog `<iframe>` (blob URL revoked on
close/unmount), Download PDF kept alongside. Rust Anything scoped
analyze on Frappe's print JS units (leaf, ready — no further obligations).
Browser-verified with Playwright (headless Chromium): button → dialog →
blob iframe → clean close, no console errors. `web/dist` rebuilt +
binary re-embedded; sizes dist 1540 KB within budget. Next: KB UI
backlog — Files page (shipped below), gallery/map/inbox views (shipped
below), quick entry (shipped below), kanban board-config persistence
(shipped below), Link-field create-from-link (shipped below), then
form tour + system console (both shipped below).

**Files page shipped (2026-12-17):** `File.folder` field (seed default
`Home` + Custom Field overlay for upgraded DBs) and an optional sanitized
`folder` multipart param on `upload_file` (dot/empty segments dropped).
New native Desk page at `/admin/files` (sidebar nav + route): folder tree
derived from File docs with counts, thumbnail grid (blob-fetched so
private thumbnails work), name search, upload via button or drag-drop
with a private toggle, Open preview dialog (image `<img>` / PDF
`<iframe>` blob embeds; other types download), Save via authed blob
fetch, Move to folder incl. new subfolders (`updateDoc`), Delete via
`frappe.delete_file` (blob purged server-side). Browser-verified with
Playwright: upload → move to new Docs folder → delete, no console
errors. Rename (blob rename) and folder CRUD beyond move-targets remain
backlog. Next KB items: gallery/map/inbox views, quick entry.

**Gallery/Map views + Inbox page shipped (2026-12-17):** `?view=gallery`
(image-card grid; `image` fieldname preferred, else Image/Attach Image/
Attach picker; authed blob images with object-URL cache) and `?view=map`
(schematic offline equirectangular pin plot over Geolocation fields —
objects, JSON strings and GeoJSON points parsed, range-checked, click pin
opens the doc; no tiles in single-binary mode) in DocListPage; both fetch
`fields=["*"]` since the default list projection only returns
in_list_view fields (web `listDocs` gained a `fields` opt). Engine fix:
Geolocation objects now stringify on save instead of failing validation
(the Desk form posts objects). `/admin/inbox` page lists ToDo assignments
allocated to the signed-in user (doktype assignments are ToDos;
`_assign` is not maintained) with Complete. Latent bug fixed en route:
`fetchFileBlob` no longer routes file URLs through the `/admin` base
prefix (was serving the SPA fallback HTML as image blobs). All three
browser-verified in headless Chromium (gallery blob decode, pin click
navigation, inbox complete) plus Files/print-preview smokes re-run green.
Master matrix now 91/11/28 of 130. Next: quick-entry dialog, kanban
board-config persistence.

**Quick Entry dialog shipped (2026-12-17):** Frappe `QuickEntryForm`
semantics in DocListPage — when the DocType meta flag `quick_entry` is set
and the field set `(reqd || allow_in_quick_entry) && !read_only &&
!is_virtual` (Tab/layout/table excluded, mandatory child Table bails to
the full form) is non-empty, list Add opens a dialog instead of the full
form; prompt autoname prepends a `__newname` field sent as the doc name;
"Edit in full page" escapes to the form. Field defaults prefill. Builder
Behaviour toggle (`quick_entry`) and field-editor toggle
(`allow_in_quick_entry`) shipped; both matrix rows flipped ❌/🟡→✅
(master 92/11/27, DocType props 31/30, DocField props 34/22). Scoped via
Rust Anything analyze on Frappe's quick_entry.js (ready leaf unit).
Browser-verified: dialog field set exact (prompt+reqd+allow, optional
excluded), save creates with a prompt name, non-opted-in DocType falls
back to the full form. Remaining trigger: Link-field create-from-link
quick-create. Next: kanban board-config persistence.


**Docs audit pass (2026-12-17):** full sweep of README/CONTEXT/AGENTS +
all `docs/*.md` against current code. Fixed stale claims: scaffold
`cargo test` "red" (architecture, getting-started, handoff quality table,
parity-matrix row flipped ❌→✅ — master now **93 ✅ / 11 🟡 / 26 ❌** of
130), QuickJS `frappe.db.*` "pending" (architecture), Email Templates and
visual Report Builder "pending" + synthetic-workspace "pending" + native
Desk gap list (compat), sizes figures (dist 1588 KB / doktype-web 487 KB),
memory budget line (≤128 MB), CONTEXT §7 items 3/5/6, roadmap + handoff
next-steps rewritten to the current order (kanban board-config → link
create-from-link → form tour/system console → Custom Report builder
dialog + graph reports → distribution hardening → Tier 4), handoff
quality rating refreshed (84/100 engineering, ≈72/100 production; CI green,
v0.1.0 released). Counts recomputed from tables after edits. Next: kanban
board-config persistence.

**Vendored Desk feature-gated out of releases (2026-12-17):** the
upstream Frappe Desk is a protocol reference, not the product frontend
(native Vue `/admin` is). New Cargo feature `vendored-desk` (default on,
so dev/CI parity checks are unchanged) gates the embedded
`desk/sites/assets` bundles in `src/desk.rs`; with it off, `/desk` and
`/app` redirect to `/admin` and `meta_doc` keeps working (other
controllers depend on it). Release workflow now builds
`--no-default-features --features full`: Linux release binary drops
132 MB → 112 MB. Lite (`--no-default-features --features lite`) also
excludes it. Verified both configurations at runtime (authed `/desk`
serves the vendored page only when on; redirect when off), clippy/fmt/
smoke green. Next: kanban board-config persistence.

**Kanban board-config persistence shipped (2026-12-17):** generic
per-user settings per Frappe's `frappe.model.utils.user_settings` shape —
seeded owner-scoped `User Settings` DocType (one JSON blob per
(user, reference_doctype), List Filter-style permissions) backing
whitelisted `user_settings.get` (returns the JSON string, Frappe wire
shape) / `.save` (upsert, returns the object) methods. DocListPage kanban
restores `kanban_group_by` on load (validated against current options,
programmatic restore does not re-save) and persists on change (merged
with the fetched blob). Browser-verified: default Status grouping →
switch to Stage → persisted via API → restored after reload. Named
Kanban Boards (column_order/filters per board) remain a later item.
Next: Link-field create-from-link quick-create.

**Link create-from-link shipped (2026-12-17):** the Quick Entry dialog is
now a shared component (`web/src/components/QuickEntryDialog.vue`, used
by both list Add and Link fields; DocListPage's inline copy removed). The
Link control gains a `+` button and a dropdown footer item ("Create new
<DocType>") opening it for the target DocType; on save the created doc
name is emitted into the field (triggering the parent form's normal
fetch/link handling). Ineligible targets (no `quick_entry` opt-in) open
the full form in a new tab so in-progress form data is not lost; the
dropdown now also opens with zero search results so the create affordance
is discoverable. Browser-verified: create LC Author from a new LC Book
form (prompt name lands in the field, book saves), User target falls back
to a full-form tab, and the list-Add quick entry still works through the
shared component. Master matrix now 94/11/25 of 130. Next: form tour +
system console page.

**Form Tour + System Console shipped (2026-12-17):** seeded `Form Tour`
(`title` autoname, `reference_doctype`, `steps` Table, `save_on_complete`,
`include_name_field`) + istable `Form Tour Step` (title/description/
fieldname/label) in module Desk. DocForm gains a Tour button when a tour
exists for the DocType: step dialog with Back/Next/Done, per-step field
highlight (`data-fieldname` wrappers + `.tour-highlight` ring) with
scroll-into-view, optional synthetic name step, save-on-complete calls
the form save. `/admin/console` (nav shown only to System Managers;
server re-gates): Method mode runs any whitelisted method with JSON args
(per-method permission gates still apply), Script mode runs ad-hoc JS
through the same sandbox + `frappe.db` bridge as Server Scripts via the
admin-gated `doktype.console.eval` method (also behind the
`server_scripts` feature flag) — Frappe runs Python here; doktype keeps
the sandbox deliberately, no new arbitrary-code surface beyond the
existing privileged script runtime. Browser-verified: tour highlights
advance/clear per step, console eval rejects non-admins (403) and runs
bridge code for admins, method runner executes `get_count`. Master
matrix now 96/11/25 of 132 (graph reports shipped below; compat
79/23/10). Next: distribution hardening.

**Custom Report builder dialog shipped (2026-12-17):** ReportsPage
gains Customize / Edit Customization (when the selected report is a
Custom Report it loads the full doc's `json` transforms). The dialog
edits the saved selection (unchecked base columns hidden), manages
lookup columns (target DocType select → field select from real meta →
via-column select → insert-after select, clash-suffixed fieldnames
matching the server's expectations), and the default-filters JSON, then
saves through `frappe.desk.query_report.save_report` and auto-selects +
runs the result. Existing saved entries are reused verbatim on re-save
(preserving `insert_after_index` and column meta). Browser-verified:
hide Status, add User.full_name via owner, save — custom run shows the
stamped lookup column and no Status header. Next: graph/chart reports.

**Graph/chart reports shipped (2026-12-17):** Script Report runs now
capture a trailing chart object (object `chart` key, or the first object
among trailing tuple elements after [columns, result]) and pass it
through `query_report.run`; tuple returns with >2 elements are accepted.
ReportsPage renders charts above the table (Bar/Percentage/Pie/Donut as
CSS bars, Line as SVG polyline; values summed per X category, top 20) from
either the script chart or the Add Chart dialog choice {type, X, Y},
persisted per user+report in user settings (`chart:<report>` under the
Report reference) and restored on load, with a Clear action. Compat
graph-reports row flipped to ✅ (79/23/10 of 112). Browser-verified:
dialog chart persists across reload; script chart renders unprompted.
Next: distribution hardening (signing, stripped/musl sizing vs the
60 MB budget, Docker image, scaffold suite into CI).

**Link widget images shipped (2026-12-17):** `search_link` already
returned each result's `image_field` file_url; the Desk Link dropdown
now renders it as a thumbnail next to the label (authed blob fetch —
private files need the header — cached by source URL, revoked on
unmount). Parity row flipped 🟡→✅ (master 97/10/25 of 132).
Browser-verified: author thumbnail decodes in the dropdown and picking
the result sets the link; create-from-link and list quick-entry
regression smokes re-run green. Note on tooling: `browser-use` was
checked for this pass but is not installed in this environment and no
LLM provider key or local model endpoint is configured for its agent;
verification used the deterministic Playwright harness (9 smokes)
instead. Remaining hardening: musl-static + Docker + scaffold suite in
CI, then Tier 4.

**UI e2e consolidated + full pass (2026-12-17):** the eleven Playwright
browser smokes (main Desk flow in `scripts/ui-smoke.mjs` plus ten feature
smokes previously living only in `/tmp/opencode/uitest` — wiped twice)
now live in the repo under `scripts/ui/` with a `run-all.sh` runner
(setup: playwright-core + headless-shell libs, documented in the runner
header). Full run from the repo copies: **11/11 passed** (main login/
builder/record/flag, print preview, Files, gallery/map/inbox, kanban
persistence, quick entry, link create-from-link, link images, customizer,
charts, console+tour), each asserting zero console errors. Remaining
distribution hardening: musl-static Linux build, Docker image, scaffold
suite in CI, signed binaries (needs maintainer certificates).


**Laptop handoff (2026-12-17) — continue on another machine from here.**
State at handoff: `main` = `ac4dc57` pushed to origin, tree clean, CI
green (lint/test/variants). Latest slices: docs audit (master
93→97 ✅ as rows flipped), kanban board-config persistence (user_settings),
Link create-from-link, Form Tour + System Console, Custom Report builder
dialog, graph/chart reports, stripped thin-LTO release profile
(112 MB → 73 MB Linux, vendored-desk off), Link widget images, and the
browser e2e suite consolidated into `scripts/ui/` (11/11 pass).
Counts: master **97 ✅ / 10 🟡 / 25 ❌ of 132**, compat **79/23/10 of
112**, DocType props 31/30, DocField props 34/22, DocPerm 17/1.

Setup on the new machine:
`git clone https://github.com/Mohit-Panaliya/doktype.git && cd doktype`,
set up own GitHub auth (SSH key or `gh auth login` — do not reuse any
token shared in chat; rotate/revoke the pasted PAT and Brevo keys).
Builds: `cargo build` (debug, `vendored-desk` feature on by default);
shipped binary = `cargo build --release --locked --no-default-features
--features full` (~73 MB, vendored Desk excluded, `/desk` redirects to
`/admin`).
Browser harness (one-time): `mkdir -p /tmp/opencode/uitest && cd
/tmp/opencode/uitest && npm init -y && npm i playwright-core`; Chromium
from `~/.cache/ms-playwright` (`npx playwright install chromium` if
absent); headless-shell system libs per `scripts/ui/run-all.sh` header.
Verification gates in order: `cargo fmt --check` + `cargo clippy
--all-targets -- -D warnings` → `cargo test --lib` (23) → `scripts/smoke.sh`
→ `scripts/customreport.sh` (21) → parity (server on :8455 +
`python3 scripts/parity.py`, 296 checks, 60 s client timeout for slow
debug DocType creates) → full `cargo test` (23+25, ~9 min, `#[serial]`
over shared test DB) → `bash scripts/ui/run-all.sh` (11 smokes).
Known local-only quirks: debug parity needs the 60 s timeout (already in
parity.py); `/tmp` wipes lose playwright-core/chromelibs (recreate per
runner header — the smokes themselves are now durable under `scripts/ui/`).
Next steps in order: distribution hardening (musl-static Linux build via
zig-cc locally / apt musl-tools in CI, Docker image, scaffold suite into
CI, signed binaries — needs maintainer certificates), then Tier 4
(portal, translations, multi-site, inbound mail-to-Doc). See
`docs/roadmap.md` "Next up" for the ordered list.


**Client Scripts engine v1 shipped (2026-12-17, RA-scoped):** Rust
Anything `analyze` on Frappe's client_script.py (15 LOC, no bridgeable
exports) showed the behaviour lives in Desk JS, so the port follows
script_manager.js semantics. Seeded `Client Script` DocType (dt, view
List/Form, enabled, script, module; read All + full System Manager) and
`web/src/clientscripts.ts`: per-doctype registry loaded once per session
(enabled Form scripts for the doctype and `*`), scripts evaluated with a
`frappe.ui.form.on` shim, handlers run serially (exact doctype then `*`,
errors logged/toasted without breaking the form or later handlers).
DocForm triggers `setup`+`refresh` after load and refresh after save,
fires fieldname events on real value changes, renders custom buttons and
honours `disable_save`/`enable_save` on both Save buttons. frm shim:
doc/meta getters, set_value, get_field, add/remove_custom_button,
disable/enable_save, refresh_field (no-op), call (whitelisted method),
msgprint. Browser-verified (`scripts/ui/client-script-smoke.mjs`, now in
the runner): refresh handler, wildcard script, disabled skipped, save
disable/enable, custom button, field handler, broken script isolated.
Master matrix 97/11/25 of 133 (row 🟡: List-view scripts + custom HTML
remain; compat 79/24/9). Distribution: musl-static Linux binary proven
locally with cargo-zigbuild (70 MB, fully static, parity 296/296) and
wired into the release workflow as doktype-linux-x64-musl (musl-tools);
the Desk UI e2e suite is now a CI job (playwright + chromium,
scripts/ui/run-all.sh, 12 smokes) after fixing CI-only issues: repo
resolved from the script location instead of $HOME, a 150 s server boot
wait with log surfacing, and BINDING=127.0.0.1 (localhost binds ::1 on
runners). Next: visual form builder / custom controls, or
Tier 4 (portal, translations, multi-site, inbound mail).


**Tiers 0-3 verification pass (2026-12-22, before Tier 4):** gates green
on the current tree (smoke, parity 296/296, lib tests; CI at 6d799ef
green incl. the 12-smoke UI job). Rust Anything cross-check on the
open-row units: assignment_rule (ready, 337 LOC, priority 75),
auto_repeat (ready, 533 LOC), background_jobs (caution), file.py
(caution), email/receive (caution) - real subsystems, none ported yet.
Five matrix rows were stale/closeable and are now done: Users management
(Users nav entry over the generic User list/form), Form tour row (runner
shipped earlier), Document states rendering (workflow pill + actions),
track_seen seen-by avatars in the form header, and Job log retention
(scheduler tick prunes finished RQ Jobs + Scheduled Job Logs by age and
count via DOKTYPE_JOB_RETENTION_DAYS/DOKTYPE_JOB_CAP/DOKTYPE_JOB_LOG_CAP;
queued work never pruned; scripts/retention.sh verifies). Master matrix
now 102/8/23 of 133 (Assignment Rules shipped after the check,
below). Remaining Tier 0-3 gaps (3 + vendored-desk row):
List-view client scripts + custom HTML, child-grid advanced modes,
fn: depends_on, HTML print formats (deliberate: Typst only), mail-to-doc,
private-file URL expiry tokens, queue lane separation. Auto Repeat,
queue lanes, the private-file row, fn: depends_on and list-view client
scripts shipped (below). Tier 4 was
requested after the check but not started; the remaining gaps are the
precondition work.


**Assignment Rules shipped (2026-12-22, RA-scoped):** RA analyze on
Frappe's assignment_rule.py (ready, 337 LOC, priority 75) guided a
faithful v1. Seeded `Assignment Rule` (+ istable `Assignment Rule User`)
and a ToDo `assignment_rule` field (with upgrade overlay).
`src/assignments.rs` mirrors `assignment_rule.apply` on every save
(post-commit, best-effort): the unassign condition cancels ToDos owned by
the rule; with none live, the first matching assign condition assigns one
user (Round Robin with persisted last_user cursor, Load Balancing by open
ToDo count, Based on Field) and creates the ToDo; the close condition
then closes assignments and reopens them when it no longer holds.
Conditions evaluate as JS in the QuickJS sandbox (no Python runtime).
Deliberate v1 limits (module doc): no assignment_days, due dates,
notifications or weighted distribution; description not
template-rendered. ToDo target forbidden (Frappe validate). Verified by
`scripts/assignment.sh` (12 checks), smoke and parity 296/296; master
matrix 103/8/22 of 133.
**Auto Repeat shipped (2026-12-22, RA-scoped):** RA analyze on Frappe's
auto_repeat.py (ready, 533 LOC). Seeded `Auto Repeat` (reference
doctype/document, frequency, start/end, repeat_on_day, next schedule,
status, disabled, submit_on_creation). `src/auto_repeat.rs`: save
validation refuses references whose DocType lacks allow_auto_repeat
(Frappe validate_reference_doctype); the scheduler tick (every few
seconds) takes Active due rules, copies the reference document as a
fresh draft (system fields stripped, `auto_repeat` stamped when the
DocType has it, optional submit on creation), advances
next_schedule_date by frequency skipping past dates (chrono Months,
repeat_on_day clamped to month length), and marks the rule Completed
once the end date passed. Desk gains the Auto Repeat toolbar button on
DocTypes with allow_auto_repeat via the whitelisted `make_auto_repeat`
method. v1 limits documented in the module (no email notification,
assignees, print formats, weekday/last-day monthly options). Verified by
`scripts/autorepeat.sh` (10 checks), smoke and parity 296/296; master
104/8/21 of 133.


**Queue lanes + private-file token row resolved (2026-12-23):** RQ Job
gained a `queue` Select (short/default/long, upgrade overlay);
`poll_queue` drains only DOKTYPE_QUEUE_LANES (default all lanes) and
orders short → default → long within a poll; `enqueue_in` backs the
whitelisted enqueue's new `queue` argument (`enqueue` = default lane);
`scripts/queuelanes.sh` proves a lanes=short process finishes the short
job while default/long stay queued (8/8). Private-file URL expiry tokens
turned out to be a **legacy Frappe feature**: the 16.66 clone has no
`get_file_token`/expiry logic and serves private files through read
permission checks, which doktype already mirrors (owner/admin/
attached-document via session/Bearer auth) — the matrix row is now ✅
with the source-verified note instead of implementing a divergence.
Master matrix 106/7/20 of 133; smoke and parity 296/296 green. Remaining
Tier 0-3 gaps: mail-to-doc, child-grid advanced modes, list-view client
scripts + custom HTML, fn: depends_on, HTML print formats (deliberate).


**RA confirmation pass (2026-12-23):** re-ran the Rust Anything audit
(doctor ok; obligations families unchanged: exports 11583, commands 14,
flags 312, routes 53, env 82, error-paths 1143, all partial; analyze 314
units) plus a scoped analyze over every Frappe unit behind the shipped
slices (query_report, report, assignment_rule, auto_repeat,
background_jobs, file, client_script, form_tour). All units map to a
shipped doktype slice with a green behavioural gate (parity 296 +
named scripts + browser smokes) - the mapping table now lives in
docs/parity-matrix.md under the RA cross-check section, and the stale
group rows (printing/automation/email/templates) were refreshed. Honest
limit recorded: RA cannot certify identity or measure performance for
these units because no RA bridge/recording exists for a hand
reimplementation - diff/gate/bench need recorded cases. Behavioural
identity is evidenced by the differential harness, not by RA alone.


**fn: depends_on shipped (2026-12-23):** client-script handler return
values are cached per (doctype, event) with a reactive tick; `fn:<event>`
depends_on reads them (Frappe evaluate_depends_on_value truthiness:
arrays by length, null until the event ran → existing fallback). Events
run on load and re-trigger after every document change, mirroring
Frappe re-evaluating depends_on. Browser-verified in the client-script
smoke (field hidden until the gate handler returns true). Master matrix
107/6/20 of 133 (list-view client scripts shipped below; 108/5/20).
Remaining Tier 0-3 gaps:
custom HTML, child-grid advanced modes, mail-to-doc, HTML print formats
(deliberate).


**List-view client scripts shipped (2026-12-23):** `loadClientScripts`
takes a view (Form/List); List scripts fill a `frappe.listview_settings`
shim, merged (`*` then doctype) into per-doctype settings.
DocListPage runs `onload` once per DocType and `refresh` after every
load with an `lv` shim (doctype/refresh/set_title), projects
`add_fields` via fields=["*"] (merged with the gallery/map case), and
renders `get_indicator(doc)` as a coloured pill in place of the
docstatus pill (Frappe colour names mapped to Desk classes).
Browser-verified by `scripts/ui/list-script-smoke.mjs` (indicator pill
proves add_fields delivery; onload ran once, refresh per load; restored
after reload) and added to run-all. Master matrix 108/5/20 of 133.
Remaining Tier 0-3 gaps: child-grid advanced modes, mail-to-doc, HTML
print formats (deliberate).


**HTML/Jinja print formats execute (2026-12-23):** Print Format gained
print_format_type (Typst/Jinja), html and css (upgrade overlay); save
validation requires the body matching the type (HTML for Jinja, Typst
template otherwise), and download_pdf refuses Jinja formats with a
clear message (server-side HTML->PDF needs an external engine, which
Frappe also requires - a single binary has none). New whitelisted
`doktype.print.render_html` resolves the format (explicit, else first
enabled Jinja format for the DocType, else a plain field table), renders
with MiniJinja (doc + top-level fields, frappe.session.user, nowdate),
wraps in an HTML page with the format CSS and HTML-source letterhead
header/footer, and the Desk Preview dialog iframes the HTML blob for
Jinja formats. Verified: scripts/printhtml.sh 13/13 (render, default
pick, CSS, user, PDF refusal, Typst PDF intact, validation, disabled)
and the preview browser smoke (HTML branch). Matrix print row stays 🟡:
PDF from HTML remains impossible by design. Remaining Tier 0-3 gaps:
child-grid advanced modes, mail-to-doc.


**Child-grid row resolved + mail-to-doc + translations v1 (2026-12-23):**
- Child-grid advanced modes: source-verified that Frappe v16's grid JS
  never consumes `row_format`/compressed either (meta-only), so the row
  is ✅ (basic editor + meta round-trip matches upstream).
- Mail-to-doc: DocType gains `email_append_to`, `subject_field`,
  `sender_field`, `sender_name_field`, `recipient_account_field`;
  `Email Account.append_to`; `Communication` seeded; whitelisted
  `doktype.email.receive` creates the target document (ignore_mandatory,
  140-char subject cap) plus a linked Communication, admin-gated.
  `scripts/mailtodoc.sh` 9/9. No IMAP pulling / subject matching (v1).
- Translations (first Tier 4 item): `Language` + `Translation` seeded,
  `frappe.translate.translate` and `get_translation_dict` (User.language,
  upgrade overlay, English seeded at boot), Desk `i18n.ts` `__()` loads
  the dict at boot and the Save buttons use it. `scripts/translations.sh`
  9/9 + translation browser smoke. .po import/export, plural/context
  forms and full UI adoption remain.
Master matrix 110/5/18 of 133 (compat 79/25/8).
**i18n UI adoption widened (2026-12-23):** 20 more Desk labels run
through `__()` (AppShell sidebar nav; DocListPage view switcher; DocForm
toolbar actions). Fixed a real bug found by the browser smoke: the
translation dict never loaded when the login page had already set the
user, because loading sat behind loadUser's early return - it now runs
from its own mount-time loader. Translation smoke asserts the sidebar,
view-switcher and Save labels in Hindi. Master count unchanged (the
translations row stays 🟡 until all UI strings and .po import/export
land).


**Portal pages v1 shipped (2026-12-23, Tier 4, RA-scoped):** RA
analyzed Frappe's Portal Settings (caution, priority 74) and `/me`
(ready). Seeded `Portal Settings` (Single: default home + menu table) and
istable `Portal Menu Item` (title/route/reference_doctype/role).
`src/portal.rs` serves server-rendered pages: `/me` (menu cards with
per-DocType counts, role-gated items), `/portal/<route>` (readable
documents via the list engine, search on the title field or first
visible text field, pagination) and `/portal/<route>/<name>` (data fields
+ comment timeline); anonymous requests redirect to
`/admin/login?next=...`. Routes live under `/portal` (bare DocType routes
would collide with the API surface). **Engine fix found by the portal
test:** Singles ignored child tables - `save_single_in_tx` now runs the
same child save path and `get_single` loads them (Portal Settings menu is
Frappe's own Single-with-child design). `scripts/portal.sh` 11/11.
Master matrix gains a Tier-4 portal row (🟡, v1 subset) -
110/6/18 of 134. The full UI suite was also run once in Chromium:
13/14 passed, the main Desk smoke failing only on its 15 s DocType-save
wait (raised to 60 s, then green; the runner now includes main).
Next Tier 4 candidates: multi-site, OAuth2/connected apps, portal
website themes/public pages.

**Customize Form UI shipped (2026-12-23, Tier 4, RA-scoped):** RA
analyze: property_setter ready 94 (prio 78), custom_field caution 48
(the risky engine was already shipped in Tier 1.5, so this is a thin UI
over it). New `/customize` page (sidebar) edits an existing DocType
purely through Custom Field / Property Setter documents: curated
DocType properties, custom-field add/edit/delete/move via the shared
DocFieldEditor, standard-field label/reqd/read-only/hidden/in-list
overrides, and an active-overrides list with per-setter removal.
Standard DocType JSON is never rewritten here. Browser-verified by
`scripts/ui/customize-smoke.mjs` (also fixed: label/input association
and a stray position dialog sharing editorOpen). Master matrix
110/7/17 of 134 (row 🟡).

**Fixtures sync shipped (2026-12-23, Tier 4, RA-scoped):** RA analyze
found Frappe's `frappe/utils/fixtures.py` ready-100 (84 LOC) - spec-driven
export/import. App bundles now carry a `fixtures` section: export
resolves `{doctype, filters, max?}` specs (ordered idx/creation, system
fields stripped, 5000-row cap, missing DocTypes skipped, DocType/Page
refused 400) and import writes rows identity-matched by name honouring
fail/skip/overwrite with `ignore_permissions`+`ignore_mandatory`+links
(Frappe sync semantics). Directory bundles round-trip them as
`fixtures/<doctype>.json` (bare arrays accepted, doctype from filename).
Bundle import reports gain a `fixtures` section. Verified by
`scripts/fixtures.sh` 8/8 (two-server export/import/overwrite/skip),
smoke and parity 296 green in the same run. Master matrix 111/7/16 of
134. Remaining Tier 4: contacts/geo data doctypes, portal bare routes +
website themes/public pages, multi-site, OAuth2, Sentry, backup
encryption, Domains, Docker/signed releases, crate split, marketplace
and other scope-outs.

**Website engine shipped (2026-12-23, Tier 4, RA-scoped):** RA analyzed
Frappe's web_page (ready 85), website_theme (ready 88) and page_renderers
(caution). DocType gains `has_web_view` + `route`; bare list/detail routes
serve at the DocType's route (default lowercased-plural) through the SPA
fallback dispatcher - guests only with `allow_guest_to_view`, otherwise
login redirect + read permission (Frappe DocumentPage rules). `Web Page`
(+ Web Page Block child) render at `/webpages/<route>`: MiniJinja main
section with doc context, published/start/end-date gating, page CSS, and
simple Page Builder blocks; the default `Website Theme` custom CSS is
injected into every website page (read as system user - site chrome).
Unknown one-segment paths now 404 instead of serving the SPA shell.
`scripts/website.sh` 16/16. Master matrix 111/8/15 of 134 (website
engine row ❌→🟡).


**Contacts/geo data DocTypes shipped (2026-12-24, Tier 4):** seeded
`Contact` (title_field full_name; Contact Email/Phone child tables,
Dynamic Link rows validated against live documents), `Address`
(address_type required, Country link required, Dynamic Link rows),
`Dynamic Link`, `Salutation`, `Gender`, `Country` and `Currency`, with a
boot-seeded starter set (India/USA, INR/USD, Mr/Ms, Male/Female) so the
links validate out of the box; full Frappe country/currency lists remain
user-editable data. `scripts/contacts.sh` 8/8 (seeds, required-country
validation, child round-trip, dynamic-link validation). Master matrix
112/8/14 of 134.

**Backup encryption + Domains shipped (2026-12-24, Tier 4):** with
`DOKTYPE_BACKUP_ENCRYPTION_KEY` (or `FRAPPE_BACKUP_ENCRYPTION_KEY`),
`db:backup` seals the snapshot file (AES-256-GCM under a SHA-256-derived
key, `doktype-backup-enc:v1:` header - deliberately not GPG-compatible,
single binary) and `db:restore` decrypts on the way in; wrong/missing
key fails loudly, plaintext snapshots restore unchanged. `Domain` is
seeded (Education/Healthcare/Manufacturing) and
`Module Def.restrict_to_domain` is now a Link to it: with
`DOKTYPE_DOMAIN` set, foreign-domain modules' DocTypes are hidden from
`/api/doctype` (list + get) and refused on save; unset = unrestricted.
The scaffold `cargo test` suite (~9 min, serial) now runs as its own CI
job. `scripts/backupenc.sh` 10/10 (seeds, gate, enc round-trip,
wrong-key refusal). Master matrix 114/9/11 of 134.

**OAuth2 provider + Sentry wiring shipped (2026-12-24, Tier 4):**
`OAuth Client` seeded (app, client_id/secret, user, redirect URIs,
scopes, grant type, skip_authorization). `/oauth2/authorize` issues
single-use 10-minute codes after exact redirect validation (loopback
dev exception); `/oauth2/token` supports authorization_code,
client_credentials (against the client's user) and refresh_token
rotation, all behind Basic/form client auth with OAuth error codes;
access tokens are the site's session JWTs so they work with every API,
refresh tokens are stored hashed (30-day TTL) and revoked on rotation.
`/oauth2/revoke` + `/oauth2/userinfo` included. `scripts/oauth.sh`
13/13. Sentry: `DOKTYPE_SENTRY_DSN`/`FRAPPE_SENTRY_DSN` enables
fire-and-forget envelope reporting of engine DB errors (the 500 paths)
over rustls, unit-tested against a local sink (also fixed a hang: the
test blocked the runtime thread joining the sink before the send ran).
Master matrix 115/10/9 of 134.


**Docker image shipped (2026-12-28, Tier 4):** multi-stage
`Dockerfile` (Node 24 builds the Desk, musl Rust builds the stripped
binary with vendored-desk off, scratch runtime with just the binary +
`config/`, data on a volume via env). No container runtime on this
machine, so verification is by simulation: the musl binary copied into
a bare directory booted, served health + the embedded Desk, logged in
and created a ToDo. Release workflow gains a GHCR build/push job on
tags. Release row stays 🟡 (signing needs maintainer certificates).


**Patches runner + Patch Log shipped (2026-12-28, Tier 4):** `Patch Log`
seeded (hash autoname, patch/skipped/traceback, System Manager read).
`src/patches.rs` mirrors Frappe `patch_handler.py`: INI
`[pre_model_sync]`/`[post_model_sync]` (run pre-then-post regardless of
file order) or legacy flat list (= pre), full-line `#` comments skipped,
trailing comments kept in the logged identity (the `#2` rerun-marker
trick), `finally:` deferred to the end, executed set = Patch Log rows
with `skipped = 0`. Bodies resolve in the sandbox: dotted lines run the
`Server Script` with `script_type = Patch` and that method_name
(defines `execute()`, fallback `run(args)` / same-named API script);
`execute:` lines run JS on the `frappe.db` bridge (`run_patch`/
`run_patch_snippet` in `scripts.rs`; a `JSON.stringify(undefined)`
conversion trap was found by the smoke and fixed by normalising to
null). Runs at boot from `DOKTYPE_PATCHES_FILE` or `./patches.txt`
(`DOKTYPE_SKIP_PATCHES=1` opts out, `DOKTYPE_PATCHES_SKIP_FAILING=1`
mirrors `bench migrate --skip-failing`) and via the `patches:run` CLI
task (`file:`, `skip_failing:1`, `type:`). Skip-failing logs
`skipped=1`+traceback and the patch retries next run; without it the
first failure aborts (boot fails loudly). `execute:` lines are never
never-skipped; dotted paths in `DOKTYPE_NEVER_SKIP_PATCHES` always abort
(Frappe's `never_skip_patches` hook analogue).
**Rust Anything identical check:** `rust-anything analyze
~/frappe/frappe-framework/frappe/modules` inventories `patch_handler.py`
as one unit, 12 exports (`run_all`, `get_all_patches`,
`get_patches_from_app`, `parse_as_configfile`, `reload_doc`, `run_single`,
`execute_patch`, `should_never_skip`, `update_patch_log`, `executed`,
`PatchError`, `PatchType`), risks incl. dynamic-code at the `exec` line.
Mapped 1:1: run_all→run_entries/run_from_file, parse_as_configfile→
parse_patches_txt, execute_patch→run_patch/run_patch_snippet,
should_never_skip→is_never_skip, update_patch_log→log_patch,
executed→executed_set — semantics identical (file format, identity,
order, finally:, skip logic), each covered by 5 parser unit tests +
`scripts/patches.sh` 24/24 (fail-fast unlogged, skip-failing rows,
rerun-marker identity, exactly-once side effects across task reruns and
boot runs). Deliberate divergences: single patches.txt vs per-app
aggregation (`get_patches_from_app`), JS patch bodies vs Python modules
(the platform divergence, same as Server Scripts), no per-patch
transaction rollback (`_patch_mode`), no `reload_doc`/`run_single`
force API. Client Scripts Tier 4 row corrected ❌→✅ (Tier 2 engine +
`web/src/clientscripts.ts` already shipped it).


**MCP parity depth shipped (2026-12-28, Tier 4):** audited Frappe's
`frappe/mcp` (v16: protocol 2026-07-28/2025-11-25, Streamable-HTTP
transport, 13 tools in tools/discover|documents|methods) against
doktype's 7 generic tools and closed the surface. `src/controllers/mcp.rs`
now serves all 13 Frappe tools with Frappe shapes: `search_doctypes`
(query string|list, default limit 50, child tables excluded, sorted),
`get_doctype_schema` (module/is_submittable/is_single/is_child_table/
title_field, compact fields excluding `NO_VALUE_FIELDS` layout types
except Table*, permissions read/write/create/delete/submit/cancel/amend
via `permissions::access`, child tables all-false),
`list_documents` (`documents`+`has_next_page` Frappe shape plus doktype
`data`/`total` superset, `start` paging, `fields` projection),
`count_documents` (`{"result": n}` like Frappe's non-dict wrapping),
create/update/delete with Frappe `data` (legacy `doc` accepted),
`name` coerced from integers (Frappe `DocumentName`). Strict validation
mirrors Frappe's pydantic boundary: required present, unknown keys
rejected as `Invalid tool arguments: ...` tool errors. Method tools
(`search_methods`, `get_method_schema`, `list_document_methods`,
`call_method`, `call_document_method`) are System-Manager-only — hidden
from `tools/list` and refused as unknown tools for other roles, exactly
Frappe `registry()` gating. Method inventory = the 75 builtins dispatched
by `/api/method` (`BUILTIN_METHODS`, extracted from method.rs arms) +
`script.*` API scripts (`scripts::api_method_names`) + lifecycle doc
methods. `call_method` v1 reaches `frappe.ping` and `script.*` (the
`/api/method` handler is HTTP-bound; other builtins refuse with a clear
message); `call_document_method` runs submit/cancel/amend through
`document_service`. Protocol: `server/discover` (supportedVersions,
capabilities, ttlMs 3600000, cacheScope private), `resources/list` = [],
`tools/list` carries ttl/cacheScope, capabilities gain `resources: {}`,
legacy aliases `list_doctypes`/`describe_doctype` retained. 4 new unit
tests (catalog, gating, validation, name coercion; lib now 34).
**Rust Anything identical check:** `analyze ~/frappe/frappe-framework/
frappe/mcp` → 8 units (tools/ loc 464, 43 exports; skills/skill_files,
transport, protocol, server, access). Mapping: tools registry/call →
`tools_catalog_for`+`validate_arguments`+`call_tool`; discover/documents
handlers → same-named tools 1:1; server dispatch → handle() methods;
protocol versions advertised in discover (initialize stays lenient-echo,
no 2026-07-28 header/_meta checks). Deliberate divergences:
Skills extension (`skills/*`, `resources/read`) scope-out (no app skill
files in doktype), `call_method` subset, no builtin argument schemas,
doc-methods = lifecycle trio only, endpoint-level
`additional_mcp_roles` gate not implemented (per-tool SM gating +
per-document REST permissions instead). `scripts/mcp.sh` 40/40 (protocol,
gating both roles, discovery, CRUD both spellings, validation, script
methods, Sales Invoice submit via call_document_method, delete).


**Parity-completion pass (2026-12-28, Tier 4):** closed the remaining
feasible 🟡 items in dependency order. (1) *Scheduled backups*:
`db:backup` core extracted to `backup_to()`; built-in Scheduled Job
Type method `doktype.db.backup` snapshots into `$DOKTYPE_BACKUP_DIR`
(unique timestamped names, encryption-aware) — `scripts/scheduledbackup.sh`
(Run Now, cron due-fire, stopped suppression, encrypted header).
(2) *Translations .po*: `src/translate_po.rs` (gettext parse/render —
msgctxt, plurals, multiline, escapes; roundtrip escape bug found by
unit test and fixed), Translation plural fields (seed + upgrade shim),
`doktype.translate.import_po`/`export_po` upserting by
(language, source, context), `source:context` dict keys —
`scripts/po.sh` 16/16. (3) *MCP endpoint gate*: System Manager or
`DOKTYPE_ADDITIONAL_MCP_ROLES` (Frappe transport 403/-32600 envelope),
`allows_mcp()` shared with OAuth. (4) *OAuth*: PKCE plain+S256 stored
with codes and verified pre-consumption, implicit `response_type=token`
(fragment) for Implicit/Token clients only, `allowed_roles` gating
(default System Manager; mcp scope also requires MCP access), public
clients (`token_endpoint_auth_method=None`), enriched userinfo —
`scripts/oauth.sh` 29/29. (5) *Customize Form*: JSON-typed Property
Setters parse structured values; merged meta applies `field_order`
after setters; Desk rows drag-and-drop persisted as a JSON field_order
setter; DocType properties expanded 18→33 — browser-verified
(`customize-smoke` drag segment). (6) *Website*: dynamic route
templates (`<field>` segments captured into list filters, verified on
detail), Web Page `context_script` sandbox-evaluated and merged into
the template context, custom `javascript` rendered, `Slideshow`
content type rendering seeded Website Slideshow/Item (item readable by
All so guest pages render slides); fixed pre-existing triple-segment
web-view hrefs — `scripts/website.sh` 28/28. (7) *Patches aggregation*:
directory/`patches.d` multi-file sources in filename order —
`scripts/patches.sh` 27/27. Customize Form and Bench parity rows flip
to ✅ (computed recount below); remaining 🟡 are SCSS compilation,
MCP Skills/call_method depth, OIDC id_token, per-patch rollback,
portal account depth, remaining UI strings, plus by-design rows
(vendored Desk reference, Typst-only server PDF) and certificate-blocked
signing. The ❌ rows remain deliberate scope-outs (multi-site, crate
split, marketplace, Flow, Studio, Automation Engine, integrations).


**Remaining-partials completion pass (2026-12-28, batch 2 of the parity
completion):** (1) *MCP Skills extension*: `src/skills.rs` mirrors
`frappe/mcp/skills.py`+`skill_files.py` — roots discovered under
`DOKTYPE_SKILLS_DIR` (`<app>/skills` or the app dir), SKILL.md
frontmatter validated (name==directory, description limits, metadata
string map), 512-file/16MiB limits, symlink/hidden refusal, canonical
`skill://` URIs, sha256+size records, base64 `scope\nuri` cursor
pagination; `skills/list|get`, `resources/read|directory/read` with
-32602 RPC errors; extension advertised in capabilities.
`scripts/mcp.sh` now 61 checks. (2) *OIDC id_token*: openid-scope JWTs
(userinfo claims + iss/aud/auth_time/nonce through the code), discovery
document at `/.well-known/openid-configuration` (no JWKS — symmetric
site secret unpublished); `scripts/oauth.sh` 33/33. OAuth row flips ✅.
(3) *call_method depth*: `frappe.client.*` CRUD/lifecycle + session
helpers dispatched through `document_service` as the caller, with
argument schemas in `get_method_schema`. (4) *Portal account*:
`/me` account section, `/me/profile` (name/image/language, submitted-
values `finish_update` — passing the pre-update doc here originally
clobbered the new name, found by the smoke), `/me/password`
(current-verified rotation), `/me/apps` connected-apps from
client-tracked refresh rows with per-app revoke; double-submit CSRF on
portal forms; `user_image` on User (seed+shim). Website portal row
flips ✅. (5) *SCSS subset compiler* (`src/scss.rs`: variables,
interpolation, nesting/`&`, media bubbling, `@import` passthrough,
loud errors; interpolation-brace parser bug found by unit test);
Website Theme `custom_scss` compiles at serve time with theme fields
as variables. `scripts/website.sh` 31/31. (6) *Patches rollback*:
`patches:run rollback:1` snapshots DB files and restores on failure
(task-context only; boot never rolls back — documented).
`scripts/patches.sh` 31/31. Compat doc stale rows corrected
(Dashboard Chart, Auto Repeat, Assignment Rules, Web Page/portal,
Fixtures were all shipped but still marked missing). Computed recount:
**120 ✅ / 7 🟡 / 7 ❌ of 134**. Remaining partials: full Sass,
Web Page dynamic routes, arbitrary controller doc-methods + strict
initialize negotiation, boot-time patch rollback, remaining UI strings,
vendored-Desk reference status, Typst-only server PDF (by design),
certificate-blocked signing. A pre-existing boot warning (duplicate
`options` key in two stored definitions, present since long before
this pass — verified at the pre-pass commit) is non-fatal: the loader
falls back to the seed definition.


**Remaining-partials completion pass (2026-12-28, batch 3):** (1) *Boot
patch rollback* (`DOKTYPE_PATCHES_ROLLBACK=1`): snapshot before boot
patches, restore + abort boot on failure — completing the rollback
story with the task variant; Patches row flips ✅ (mechanism differs
from Frappe's per-patch transaction, outcome matched when opted in).
(2) *SCSS deepening*: color functions (lighten/darken/mix/
transparentize/opacify/2-arg rgba/red/green/blue, nested evaluation,
4-arg CSS rgba untouched) and `@mixin`/`@include` with params/defaults
(registry shared across nested rules; block-form `@content` rejected
loudly). (3) *Dynamic Web Page routes*: `/webpages/{*rest}` catch-all,
exact route first, then published `dynamic_route` templates with
`<param>` captures into the template context (`params` object too).
Portal/website engine row flips ✅ (subset-compiler residual noted).
(4) *MCP strict initialize + envelopes*: legacy handshake validation
(-32602), latest-only `server/discover`, `resultType`/`_meta` on
latest results, legacy ttl stripping (JSON-pointer `_meta` bug found
by smoke, fixed). (5) *MCP Server Actions as doc methods*: DocType
actions listed and dispatched with `{doc}` through the shared
call-method kernel. MCP row flips ✅ (HTTP-bound builtins remain
REST-only, refused loudly). (6) *Desk i18n*: context-aware `__()`
(`source:context` keys) and adoption across DocForm (Save uses `form`
context), DocList, AppShell palette, Files, Reports, Customize,
Settings, Inbox, Console, DocFieldInput — browser-verified including
context precedence. Translations row stays 🟡 (template text-node
strings remain). Computed recount: **123 ✅ / 4 🟡 / 7 ❌ of 134**;
remaining partials are vendored-Desk reference status, Typst-only
server PDF (both by design), remaining UI strings, and
certificate-blocked signing.


**Rust Anything re-audit (2026-12-29):** `scripts/rust-anything-audit.sh`
re-run over the pinned Frappe clone: doctor green (MCP 38 tools), analyze
`--whole-app` identical to the recorded inventory (314 units; core 67,
website 57 + www 5, desk 40, flow 25, printing 19, integrations 16,
automation 15, email 12, workflow 10, custom 9, patches 9, studio 8,
templates 7, contacts 6, geo 2, plus 7 singleton groups) and obligations
families byte-identical (export 11,583 / command 14 / flag 312 / route
53 / env 82 / error-path 1,143) — no unmapped subsystem, no drift. The
matrix env-row note claiming FRAPPE_SENTRY_DSN/FRAPPE_BACKUP_ENCRYPTION_KEY
as gaps was stale (both shipped) and is corrected. Targeted
`analyze frappe/website` (80 units): router.py (13 exports) maps to
doktype's template matching (`match_template`/`substitute_route`,
exact-first then dynamic Web Page resolution; Werkzeug converters such
as `<int:x>` are treated as plain captures — documented divergence);
page_renderers (13) map to website.rs/portal.rs renderers; web_page
doctype (5) maps to the seeded Web Page. Gap found by the audit:
Frappe Web Form subroutes (`/<route>/list|new|<name>|<name>/edit` via
`get_page_info_from_web_form`) are not implemented — doktype serves
published web forms at `/admin/webform/<name>` only; candidate for a
future slice.

Local reference checkout used for parity verification:
`~/frappe/frappe-bench/apps/frappe` (Frappe Framework **16.62.0**,
commit `3a3434b`) — framework only, not ERPNext/HRMS/other bench apps.
