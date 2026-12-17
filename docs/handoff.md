# Handoff — doktype state as of 2026-12-03

> **2026-12-15 note:** this is a dated snapshot (Tier 1 engine work has
> since completed — hooks/save-flags/query-hooks/print gate; see the
> CONTEXT.md appendix). Current state, decisions,
> benchmarks and shipped features live in
> [CONTEXT.md](https://github.com/Mohit-Panaliya/doktype/blob/main/CONTEXT.md)
> (repo root) — start there.

Self-contained context for the next agent. Read this, then
[roadmap.md](roadmap.md) ("Where we are", "Next up") and the project section
of [AGENTS.md](https://github.com/Mohit-Panaliya/doktype/blob/main/AGENTS.md). Development is intentionally paused here;
nothing in the working tree is half-finished.

## 1. What doktype is

A **Frappe replica on Rust + Loco + Turso** (MVCC), built by Mohit P / Imran A
(ArchisDev):

- **Charter**: "we will make all frappe features if possible in rust loco".
- Protocol-level compatibility: REST v1 + v2, `/api/method`, DocType JSON,
  `tab<DocType>` tables, Frappe error envelopes, `sid`/`csrf_token` cookies.
- **Single binary**, **zero-recompile DocType changes** (DocTypes are data),
  no Python / Redis / MariaDB at runtime — their capabilities are rebuilt
  natively (cache, queue, scheduler, email, Typst PDF, QuickJS, SSE).
- One binary = one site (multi-tenancy is a non-goal).

## 2. Current state snapshot

| Item | Value |
| --- | --- |
| Branch / commit | `main` @ `a79e2d3` ("Rebuild the Desk SPA on Reka UI primitives"), pushed to `github.com/Mohit-Panaliya/doktype` |
| Previous commit | `816e463` vendored Frappe Desk + backend wiring |
| Working tree | clean at handoff |
| Rust | edition 2021, Loco `loco-rs` 1.4.0, axum 0.8, Sea-ORM 2.0 + `crates/sea-orm-turso`, Typst 0.13, rquickjs 0.9 |
| Frontend | Vue 3.5.46 + Vite + Tailwind 3 + **Reka UI 2.12.0** + vue-sonner 2.0.9 (frappe-ui 1.2.0 for the Tailwind preset only) |
| Dev OS | Windows 10.0.26300, Git Bash, Node v24.22.1, Python (for `scripts/parity.py`) |

Verified gates at this commit (all green):

- `scripts/smoke.sh` — 20/20
- `scripts/parity.py` — 296/296 (against a live server)
- `scripts/variants.sh` — lite 14/14, full 14/14, web 4/4
- `scripts/sizes.sh` — `web/dist` 1588 KB (budget 2048), `doktype-web` 487 KB (release-binary ≤60 MB budget still open: ~132 MB unstripped)
- Browser pass over `/admin`: login, list, form save, DocType create/save,
  dropdown, dialog (overlay + footer buttons), Select round-trip, Checkbox,
  toasts, comments, versions — zero console errors

Resolved (Dec 2026): the scaffold `cargo test` suite is green (23 lib +
25 integration). Causes were (a) the boot-seeded admin colliding with seed
fixtures on `users.id` — admin seeding is now skipped in the test
environment; (b) stale auth snapshots + per-login `csrf_token` volatility —
snapshots refreshed and login responses scrub `csrf_token` pre-snapshot;
(c) one scaffold assertion expecting a bare `{error, description}` body —
now subset-checked against doktype's full Frappe error envelope.

## 3. What the last session did (session log)

1. Started from the vendored-Frappe-Desk track (#53–#57).
2. **User pivot**: "check existing things we have build just check everything
   we though working or not and wok on Ui with reka ui dont waste time on
   building from frappe" → the product Desk is the `web/` SPA; stop building
   the Frappe frontend.
3. Migrated `web/` from frappe-ui components to a hand-rolled **Reka UI kit**
   (`web/src/ui/`), added vue-sonner toasts, kept frappe-ui **only** for its
   Espresso Tailwind preset + `style.css`.
4. Defects found and fixed during browser verification:
   - `bg-surface-white` → `bg-surface-base` across 22 files (frappe-ui 1.2
     removed the token; dialogs had no backdrop and pages looked transparent).
   - Two invalid `bg-outline-*` usages → `bg-surface-gray-2` / `surface-gray-3`.
   - [web/src/ui/Dialog.vue](https://github.com/Mohit-Panaliya/doktype/blob/main/web/src/ui/Dialog.vue) lacked the `#actions`
     slot → dialogs rendered without footer buttons. Added the slot region.
   - DocType save failed with `sort_order must be 'asc' or 'desc'` (UI sent
     `ASC`/`DESC`). Fixed three ways: lowercase values in
     [web/src/components/DocTypeBuilder.vue](https://github.com/Mohit-Panaliya/doktype/blob/main/web/src/components/DocTypeBuilder.vue),
     server-side normalization in [src/controllers/doctype.rs](https://github.com/Mohit-Panaliya/doktype/blob/main/src/controllers/doctype.rs)
     (`dt.sort_order = dt.sort_order.trim().to_ascii_lowercase()`), and the
     in-memory meta default `desc` in [src/desk.rs](https://github.com/Mohit-Panaliya/doktype/blob/main/src/desk.rs).
5. Rebuilt both editions + `doktype-web`, ran the full harness, and committed
   `a79e2d3` (96 files, includes rebuilt `web/dist`).

## 4. Architecture map

Backend (src/):

```
app.rs               Hooks: routes, workers, tasks, after_routes (trailing-slash v2)
controllers/         api_v2.rs, auth.rs, doctype.rs, files.rs, health.rs, method.rs, resource.rs
doctype.rs           DocType model/validation (sort_order accepts "", asc, desc)
document_service.rs  CRUD lifecycle, hooks, versions, MVCC retry
naming.rs, permissions.rs, shares.rs, user_permissions.rs, authz.rs
schema_migrations.rs zero-downtime type drift + batched backfill
cache.rs, scheduler.rs, workers/, mail.rs, files (controllers/files.rs)
realtime.rs          SSE (/api/events, /admin/api/events)
search.rs, workflow.rs, comments.rs, audit.rs, rate_limit.rs, metrics.rs
pdf.rs               Typst print/PDF
scripts.rs           QuickJS runtime + Server Script hooks
desk.rs              boot payload for the vendored Desk (/desk)
admin.rs             include_dir!(web/dist) → serves /admin from the binary
turso_db.rs          pool + MVCC helpers
```

Frontend (`web/`):

```
src/main.ts          createApp + router, vue-sonner CSS
src/router.ts        base /admin/; paths helper; auth + features.dev guards
src/App.vue, style.css
src/pages/           Login, ShellLayout, DoctypeListPage, DocListPage, DocFormPage,
                     DoctypeBuilderPage, ReportsPage, SettingsPage, DevProcessesPage,
                     RouteDispatch, PlaceholderPage, NotFoundPage
src/components/      DocForm, DocFieldEditor, DocFieldInput, ChildTable, DocPermGrid,
                     DocTypeBuilder, AppShell, PageHeader, StatusPill, SelectInput,
                     CheckBox, TextInput, styles.ts
src/ui/              Reka kit: Select, Dialog, Dropdown, Checkbox, Button, TextInput,
                     Badge, Breadcrumbs, ErrorMessage, Sidebar{,Header,Item,Section,
                     CollapseToggle}, sidebar.ts, index.ts
src/api.ts, auth.ts, toast.ts, store.ts
```

Desk URLs: `/admin` (list), `/admin/doctypes`, `/admin/doctypes/new`,
`/admin/doctypes/<DT>`, `/admin/doctypes/<DT>/list`, `/admin/doctypes/<DT>/new`,
`/admin/doctypes/<DT>/<name>`, `/admin/reports`, `/admin/settings`,
`/admin/dev` (full edition only), `/admin/login`.

Vendored Desk (reference only): `/desk` + `/app`, source pinned at `desk/`
(frappe/frappe `ac52f93`), bundles in `desk/sites/assets/frappe/dist`,
templated `desk.html` in [src/desk.rs](https://github.com/Mohit-Panaliya/doktype/blob/main/src/desk.rs).

Build variants (same source, different features; `default = ["full"]`):

```
full (default)  cargo build                    # all services, /dev supervisor
lite            cargo build --no-default-features --features lite
web             cargo build -p doktype-web --profile tiny   # static host, no DB
```

## 5. UI rules that bite

- Tokens: `surface-base` (never `surface-white`), `ink-*` for text/fill,
  `outline-*` **only** for borders. frappe-ui provides the Tailwind preset;
  do not re-import its components.
- Reka `SelectItem` rejects `""` → `Select.vue` round-trips empty via the
  `__doktype_empty__` sentinel; keep that when extending selects.
- `Dialog.vue` renders header only when `title/message` is set and footer only
  when an `#actions` slot exists — pass actions there.
- Toasts: import from `web/src/toast.ts` (vue-sonner); `<Toaster>` is mounted
  in `App.vue`.
- Vite `base: '/admin/'`; dev server 5173 proxies `/api` → 5150. Production
  build must be followed by a cargo rebuild (binary embeds `web/dist`).

## 6. Backend/API facts discovered

- Login: `POST /api/auth/login` `{email, password}` → `{token, csrf_token, pid,
  name, is_verified}`; `sid` + `csrf_token` cookies are set too. Mutations on
  session cookies need `X-Frappe-CSRF-Token` (checked in
  [src/authz.rs](https://github.com/Mohit-Panaliya/doktype/blob/main/src/authz.rs)); `Authorization: Bearer <token>` is
  accepted without it.
- REST v2 lives at `/api/v2/document/...`; the Desk's `db.js` appends `/`, so
  trailing-slash variants are registered in `Hooks::after_routes` via
  `controllers::api_v2::trailing_routes` (plain duplicate `.route()` panics
  with "Cannot merge two MethodRouters").
- DocType `sort_order` is stored lowercase; validation accepts `""`, `asc`,
  `desc`.
- 5xx/4xx shapes follow Frappe: `exc_type`, `exception`, `_server_messages`.

## 7. How to run and verify (copy-paste)

Step-by-step install and first-run walkthrough: [getting-started.md](getting-started.md).

```bash
# build UI, then binary (binary embeds web/dist)
cd web && npm install && npx vite build && cd ..
taskkill //IM doktype-cli.exe //F        # Windows: running exe locks target/
cargo build                            # full; lite with --no-default-features --features lite
cargo build -p doktype-web --profile tiny # web host

# run a dev server (default port 5150)
PORT=8470 DOKTYPE_DB=target/ui-test/doktype.db ./target/debug/doktype-cli.exe start
#   Desk:   http://localhost:8470/admin
#   /desk:  http://localhost:8470/desk
#   health: http://localhost:8470/api/health

# verification harness
bash scripts/smoke.sh                  # throwaway DB, 20 checks (own port 8399)
PORT=8455 DOKTYPE_DB=target/e2e/doktype.db DOKTYPE_BASE=http://localhost:8455 \
  ./target/debug/doktype-cli.exe start &  # then:
python scripts/parity.py               # 296 checks, default base :8455
bash scripts/variants.sh               # expects target/variants/doktype-{lite,full,web}.exe, port 8457
bash scripts/sizes.sh; bash scripts/cli.sh; bash scripts/ratelimit.sh
bash scripts/memory.sh; bash scripts/bench.sh
```

Variant binaries are produced by `cargo xtask build-lite` / `build-web`
([xtask/src/main.rs](https://github.com/Mohit-Panaliya/doktype/blob/main/xtask/src/main.rs)) or by copying cargo outputs into
`target/variants/`.

## 8. Next steps (ordered, mirrors ROADMAP "Next up")

1. ~~Fix scaffold `cargo test`~~ **done** — 23 lib + 25 integration green
   alongside the shell harnesses (CI runs lib + harnesses; the scaffold
   suite is slow and runs locally).
2. Kanban board-config persistence, then Link-field create-from-link.
3. Form tour + system console page (KB backlog).
4. Custom Report Desk column-builder dialog + graph/chart reports.
5. Distribution hardening: signed binaries, musl/static + stripped
   release (≤60 MB budget; ~132 MB today), Docker image; scaffold suite
   into CI. LICENSE/NOTICE + unsigned v0.1.0 tarballs shipped.
6. Tier 4: portal, translations, multi-site, inbound mail-to-Doc.
7. Parked: #57 vendored-Desk cutover; #55 further `/desk` stubs. Resume only
   by explicit decision. (CI #25, fast build profile #22, `frappe.db.*`
   bridge #47 core, and generic Users/detail surfaces have landed.)

## 9. Guardrails for the next agent

- **Standing workflow (2026-12-15): commit + push `main` per completed
  batch, then verify the live GitHub Pages site after docs changes.**
  (Supersedes the earlier commit-on-approval rule from the 2026-12-03
  handoff.)
- Never persist or print PATs/SSH keys; never run `gh auth status` (echoes
  tokens). A previously pasted PAT must be revoked, never stored or reused.
- Public copy uses "Mohit P" / "Imran A" — no full names.
- Do not break: zero-recompile DocTypes, single binary, no Python/Redis/
  MariaDB at runtime, Frappe protocol shapes.
- Test older features on every run; UI-test all three editions (lite, full,
  web) — standing user requirement.
- Windows quirks: `taskkill //IM doktype-cli.exe //F` before rebuilds; rebuild
  the binary after `vite build`; Git Bash paths use `/`.

## 10. Quality rating at handoff — 84/100

| Dimension | Weight | Score | Notes |
| --- | --- | --- | --- |
| Frappe feature parity | 30% | 88 | Very broad surface, self-verified by a 296-check harness; remaining gaps: Custom Report builder dialog, graph/chart reports, portal/translations/multi-site, inbound mail-to-Doc, partial `/desk` |
| Engine & architecture | 20% | 88 | DocType engine, MVCC retries, zero-downtime drift migration; still a monolith (crate split pending) |
| API compatibility | 15% | 90 | REST v1/v2 + `/api/method` + envelopes + CSRF/session parity, exercised by the Desk and scripts |
| Desk UI | 10% | 84 | Reka kit verified end-to-end across list views (kanban/calendar/gantt/tree/gallery/map), Files, Inbox, Quick Entry, print preview; form tour/system console/visual builders pending; vendored `/desk` partial |
| Testing & CI | 10% | 78 | CI green on every push (lint fmt+clippy, lib+smoke+parity+bench, variants+memory+sizes); `cargo test` 23+25 green locally; remaining: scaffold suite (~9 min) not yet in CI, browser smokes live in `/tmp` |
| Ops & release | 10% | 62 | LICENSE/NOTICE + v0.1.0 tarballs (linux/macOS/Windows, checksummed, unsigned); CLI/backup/rate-limit solid; remaining: signed + stripped/static binaries (~132 MB vs ≤60 MB budget), Docker image |
| Docs & handoff | 5% | 90 | README, compat matrix, roadmap, this handoff |

**Production readiness ≈ 72/100** (same artifact, judged by “can a stranger
deploy and trust it today?”): CI, tests, LICENSE and release artifacts now
exist; the blockers are unsigned/oversized binaries, no Docker image, the
scaffold suite running outside CI, and the Tier-3/4 feature tail. As an
engineering artifact and Frappe-compatibility effort, 84/100.

## 11. Laptop handoff (2026-12-17)

Continuing on another machine: clone the repo (state at handoff —
`main` pushed, CI green; full record in the repo-root `CONTEXT.md`
appendix, “Laptop handoff (2026-12-17)”). Set up your own GitHub auth
(SSH key or `gh auth login`); do not reuse any token shared in chat —
rotate/revoke pasted credentials. Builds: `cargo build` for dev
(`vendored-desk` feature on by default); shipped binary via
`cargo build --release --locked --no-default-features --features full`
(~73 MB, `/desk` redirects to `/admin`). Browser harness one-time setup
and verification gates (fmt/clippy → lib tests → smoke → customreport →
parity 296 → full `cargo test` → `bash scripts/ui/run-all.sh`) are
listed in `CONTEXT.md`; the smokes themselves live in `scripts/ui/`.
Next: distribution hardening (musl-static build, Docker image, scaffold
suite into CI, signed binaries), then Tier 4.
