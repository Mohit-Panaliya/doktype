# Getting started

Everything needed to go from a clone to a running doktype instance, create your
first DocType, call the API, and run the verification suite. Verified against
commit `1a4c8f2` (2026-12-03).

## 1. Prerequisites

| Tool | Version used | Why |
| --- | --- | --- |
| Rust (stable) | current stable | server binary (`cargo`, MSVC toolchain on Windows) |
| Node.js + npm | v24.22.1 | builds the Desk SPA in `web/` (not needed at runtime) |
| Python 3 | 3.8+ | `scripts/parity.py` (harness only) |
| Git Bash | — | the `scripts/*.sh` harness is bash (Windows: use Git Bash, not cmd) |
| Visual Studio Build Tools | 2019+ with C++ | Windows native linking |

Native libraries: none. No PostgreSQL/MariaDB/Redis/Python at runtime.

## 2. Clone and build

```bash
git clone https://github.com/Mohit-Panaliya/rweb.git
cd rweb

# 1) build the Desk SPA (type-checks, then bundles into web/dist)
cd web
npm install
npm run build          # or `npm run build:fast` to skip vue-tsc
cd ..

# 2) build the server — the binary embeds web/dist via include_dir!
cargo build            # full edition, target/debug/rweb-cli(.exe)
```

Order matters: `web/dist` is compiled into the binary, so re-run `npm run build`
and then `cargo build` after any UI change. A plain `cargo build` without
building the UI still works (the committed `web/dist` is used).

On Windows, a running `rweb-cli.exe` locks the output binary; stop it first:

```bash
taskkill //IM rweb-cli.exe //F
```

`.cargo/config.toml` already selects `rust-lld` for faster links; `profile.dev`
uses line tables for this crate and no debug info for dependencies.

## 3. Run it

```bash
# dev database lives at data/rweb.db (gitignored); PORT defaults to 5150
RWEB_DB=data/rweb.db ./target/debug/rweb-cli.exe start     # Windows
RWEB_DB=data/rweb.db ./target/debug/rweb-cli start         # Linux / macOS
```

| URL | What |
| --- | --- |
| http://localhost:5150/admin | doktype Desk (Vue 3 + Reka UI) — the product UI |
| http://localhost:5150/admin/login | sign-in page |
| http://localhost:5150/desk | vendored Frappe Desk (reference/protocol check) |
| http://localhost:5150/api/health | health probe (no auth) |

First boot seeds an administrator: **`admin@example.com` / `admin`**. Override
with `RWEB_ADMIN_EMAIL` / `RWEB_ADMIN_PASSWORD`; the default prints a warning.
Change the password from **Settings** after the first login.

Any `PORT` / `RWEB_DB` works:

```bash
PORT=8470 RWEB_DB=target/ui-test/rweb.db ./target/debug/rweb-cli.exe start
```

The full edition also starts the background tick (scheduler/queue) and the dev
process supervisor. Disable with `RWEB_SCHEDULER=off` / `RWEB_PROCESS_CONTROL=off`.

## 4. Create your first DocType

1. Open http://localhost:5150/admin and sign in.
2. **DocTypes → New DocType**: set a name (e.g. `Note`), module `Desk`.
3. **Add Field**: `title` (Data, required), `body` (Text). Optionally set
   naming (`field:title` or a series like `NOTE-.####`).
4. **Save** — the table `tabNote`, its API and its list/form pages exist
   immediately. No rebuild, no restart, no migration file.
5. Go to **DocTypes → Note → New**, save a record, then open it again from the
   list. Submitting/cancelling uses the toolbar; **Versions** shows history.

The same flow through the API:

```bash
# login → token + csrf_token (also set as sid / csrf_token cookies)
curl -s -c /tmp/rweb.cookies -H 'Content-Type: application/json' \
  -d '{"email":"admin@example.com","password":"admin"}' \
  http://localhost:5150/api/auth/login

# mutations on session cookies need X-Frappe-CSRF-Token
curl -s -b /tmp/rweb.cookies \
  -H 'X-Frappe-CSRF-Token: <csrf_token from the login body>' \
  -H 'Content-Type: application/json' \
  -d '{"title":"hello"}' \
  http://localhost:5150/api/resource/Note
```

JWT (`Authorization: Bearer <token>`) is accepted without the CSRF header.
Full endpoint list: [README.md](https://github.com/Mohit-Panaliya/rweb/blob/main/README.md#http-api).

## 5. Editions (one codebase)

All three build from the same source; DocTypes and data are runtime state, so
switching editions never needs a recompile.

| Edition | Build | Use |
| --- | --- | --- |
| **full** (default) | `cargo build` | everything: engine, API, Desk, scheduler/queue, dev process supervisor |
| **lite** | `cargo build --no-default-features --features lite` | CRUD + Desk + API, no background workers/supervisor |
| **web** | `cargo build -p rweb-web --profile tiny` | standalone static host (`RWEB_WEB_ROOT`), no DB/tokio |

`cargo xtask build-lite` / `cargo xtask build-web` and
`scripts/variants.sh` build/verify all editions.

## 6. Verify a change

```bash
# 1) unit + integration (known-red scaffold tests, see note below)
cargo test

# 2) smoke: boots its own throwaway DB on :8399
bash scripts/smoke.sh

# 3) Frappe parity: needs a running server (default http://localhost:8455)
PORT=8455 RWEB_DB=target/e2e/rweb.db ./target/debug/rweb-cli.exe start &
python scripts/parity.py

# 4) the rest of the harness
bash scripts/cli.sh          # db:console/backup/restore/checkpoint, config, logs
bash scripts/ratelimit.sh    # 429 envelope + Retry-After
bash scripts/variants.sh     # lite + full + web all serve the Desk (port 8457)
bash scripts/memory.sh       # idle/warm RSS budgets (96/160 MB debug)
bash scripts/sizes.sh        # dist <= 2048 KB, static host <= 1024 KB, release <= 60 MB
bash scripts/bench.sh        # boot, schema create, throughput, list p50/p95
```

UI smoke (manual): login, list a DocType, create + save a record, open a dialog,
use a Select, trigger a success toast — no console errors.

> Known issue: the scaffold `cargo test` suite is currently red — tests share
> `rweb_test.sqlite` (seeding trips `UNIQUE users.id`) and auth insta snapshots
> predate `csrf_token`. Treat `smoke.sh` + `parity.py` as the green gates until
> it is fixed (tracked in [roadmap.md](roadmap.md)).

## 7. Development loop

```bash
# terminal 1 — API + embedded Desk
cargo run                       # or ./target/debug/rweb-cli start

# terminal 2 — Desk with HMR (proxies /api -> :5150, base /admin/)
cd web && npm run dev           # http://localhost:5173/admin/
```

Before committing UI work, run `npm run build` and `cargo build` so the embedded
bundle matches the source.

## 8. Database, backup, restore

The database is one Turso file plus MVCC sidecars (`data/rweb.db` by default).

```bash
./target/debug/rweb-cli task db:backup to:backups/2026-12-03.db   # refuses overwrite
RWEB_DB=backups/2026-12-03.db ./target/debug/rweb-cli start        # restore = point at it
./target/debug/rweb-cli task db:checkpoint
RWEB_DB_EXPERIMENTAL_VACUUM=1 ./target/debug/rweb-cli task db:vacuum
```

Stop the server before backup/vacuum. Full environment table:
[README.md](https://github.com/Mohit-Panaliya/rweb/blob/main/README.md#environment).

## 9. Troubleshooting

| Symptom | Cause / fix |
| --- | --- |
| `Access is denied (os error 5)` on build | running `rweb-cli.exe`; `taskkill //IM rweb-cli.exe //F` |
| UI changes not visible in the binary | rebuild `web/` then `cargo build` (embedded `web/dist`) |
| Login loops back | clear cookies for the host; session/CSRF cookies are per-port |
| `sort_order must be 'asc' or 'desc'` | stored form is lowercase; UI sends lowercase, server normalizes |
| Dialog has no footer buttons | action slot is `#actions` on `web/src/ui/Dialog.vue` |
| Process won't die on 5150 | `PORT=...` another port, or kill the stale `rweb-cli` / `rweb-web` |
| `cargo test` fails on `users.id` | known scaffold isolation issue, not your change |

Next: [handoff.md](handoff.md) for the session state and
[roadmap.md](roadmap.md) for what comes next.
