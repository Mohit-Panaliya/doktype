# Agent guide for this Loco app

This is a **Loco** (loco.rs) application — an all-in-one, batteries-included Rust
web framework. Routing, the database (Sea-ORM), background jobs, a scheduler,
mailers, tasks, storage, caching, and testing are already integrated. **Prefer
Loco's built-ins and generators over adding external crates or wiring
infrastructure by hand.**

## Project context (doktype) — read this first

Full session handoff (state, session log, architecture, commands, guardrails,
quality rating): **[docs/handoff.md](docs/handoff.md)**.

doktype is a **Frappe replica on Rust + Loco + Turso** (MVCC): zero-recompile
DocType changes, a single binary, and a drop-in Frappe API (REST v1/v2,
`/api/method`, DocType JSON, `tab<DocType>` tables). Python/Redis/MariaDB never
run at runtime — their capabilities are reimplemented natively. Goal: the whole
Frappe feature surface we can reproduce.

Extra layout beyond the Loco scaffold:

```
web/                  # doktype Desk SPA — Vue 3 + Vite + Tailwind 3 + Reka UI 2.12 + vue-sonner
web/src/ui/           # the Reka kit (Select, Dialog, Dropdown, Checkbox, inputs…)
desk/                 # vendored frappe/frappe frontend (pinned), served at /desk only
src/desk.rs           # boot payload + meta for the vendored Desk
src/admin.rs          # embeds web/dist via include_dir! — rebuild after `vite build`
scripts/              # smoke.sh, parity.py, variants.sh, cli.sh, sizes.sh, memory.sh, bench.sh
docs/                 # VitePress docs site: getting-started, architecture, api, handoff,
                      # roadmap, frappe-compat, stack-comparison (deployed to GitHub Pages)
```

Decisions in force:

- **The Desk is `web/` at `/admin`** (Reka UI kit, Espresso tokens from the
  frappe-ui Tailwind preset). `desk/` + `/desk` stays as a protocol reference;
  it is not the migration target and must not replace `web/` without an
  explicit call. See "Where we are" in [docs/roadmap.md](docs/roadmap.md) for
  the live state and the ordered next steps.
- frappe-ui is kept **only** for its Tailwind preset + `style.css`. UI
  primitives are Reka UI; tokens are `surface-base` (not `surface-white`),
  `ink-*` for text/fill, `outline-*` for borders only.
- DocType changes never require a rebuild — do not break that property.
- Windows: a running `doktype-cli.exe` locks the binary — `taskkill //IM
  doktype-cli.exe //F` before `cargo build`.
- After any `vite build`, rebuild the binary so `include_dir!` picks up
  `web/dist`.

Verification gates (run before calling anything done): `scripts/smoke.sh`
(throwaway DB, 20 checks), `scripts/parity.py` (296 checks, needs a server on
`:8455`), `scripts/variants.sh` (lite/full/web editions, Desk loads in each),
`scripts/sizes.sh`, plus a browser pass over `/admin` (login, list, form save,
dialog, select, toasts). The scaffold `cargo test` suite is green (23 lib +
25 integration, `#[serial]` over the shared `doktype_test.sqlite`; slow —
~9 min — but deterministic: boot admin seeding is skipped in the test
environment and login snapshots strip the per-login `csrf_token`).

## Where things live

```
src/app.rs            # impl Hooks for App — registers routes/workers/tasks (the wiring hub)
src/controllers/      # HTTP handlers grouped into Routes
src/models/_entities/ # GENERATED Sea-ORM entities — do not hand-edit
src/models/*.rs       # your model logic
src/workers/          # background jobs
src/tasks/            # CLI/admin tasks
src/mailers/          # email
migration/            # Sea-ORM migrations
config/*.yaml         # per-environment config (LOCO_ENV)
tests/                # request/model/task tests
```

## How to work in this app

- **Add features with generators**, then edit:
  `cargo loco generate model|scaffold|controller|worker|task|mailer|migration ...`.
  The generators also wire new code into `src/app.rs`.
- **Everything uses `AppContext` (`ctx`)**: `ctx.db`, `ctx.config`,
  `ctx.mailer`, `ctx.storage`, `ctx.cache`, `ctx.queue_provider`. Don't create
  your own DB pool, server, or job queue.
- Start every controller/model/worker/task with `use loco_rs::prelude::*;`.
- App code returns `loco_rs::Result<T>` and uses `?`.
- Config is YAML in `config/`; secrets come from the environment via the
  `get_env` Tera helper inside the YAML.
- Primary/foreign keys are `i64` (this is Loco 0.17+).
- Tests: `request::<App, _, _>(|request, ctx| async move { ... }).await;`.

## Useful commands

```
cargo loco start            # run the app
cargo loco db migrate       # apply migrations
cargo loco routes           # list routes
cargo loco task <name>      # run a task
cargo loco doctor           # check the environment
```

## Learn more

- Framework agent guide: https://loco.rs/AGENTS.md
- Full single-file reference: https://loco.rs/llms-full.txt
- Docs: https://loco.rs/docs
