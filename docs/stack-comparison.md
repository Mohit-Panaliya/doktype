# Stack comparison: what stays alive, and what it costs

doktype exists because a Frappe-style backend normally needs a small fleet of
processes. This page measures what each stack costs at rest and what you give up.

## Measured on this machine

Windows 11 x64 · Node v24.22.1 · rustc release build · empty database · idle
measured after boot, "loaded" after 100 mixed `/api/health` + `/admin/` requests.
Working set (the number Task Manager calls memory).

| Runtime | Processes | Idle | After load | Boot to first 200 |
| --- | --- | --- | --- | --- |
| **doktype full** (release, default) | 1 | **42.0 MB** | 44.7 MB | 1.6 s cold (first boot seeds schema), 0.3 s warm |
| **doktype lite** (release) | 1 | **31.1 MB** | 32.8 MB | 1.4 s cold, 0.3 s warm |
| **doktype-web** (tiny profile) | 1 | **4.3 MB** | — | < 50 ms, 487 KiB binary |
| Node 24 `http` hello world | 1 | 40.9 MB | — | 215 ms |
| Express 5 hello world | 1 | 46.5 MB | — | 1.7 s |
| Next.js standalone (community reports) | 1 | ~100–250 MB | — | 1–3 s |
| Frappe bench (vendor guidance) | 6–7 | **~400 MB minimum** for 2 gunicorn workers + 1 worker set, *before* MariaDB | — | tens of seconds |

Linux release measurements (idle RSS, for comparison): **web 2.1 MiB** (7.1 MiB peak under a 200-connection load), **lite 58 MiB**, **full 57 MiB** — the server editions are within noise of each other because their dependency sets are (unconditional today; see [Architecture](architecture.md#editions)). Linux binary sizes: full/lite ≈126 MB unstripped (embedded Desks + Typst fonts), web 487 KiB. The Windows table above predates embedding the vendored Desk bundle, so its binary/RSS figures are lower.

The doktype numbers include the embedded Desk bundle, JWT auth, the DocType engine,
a pooled Turso database with MVCC and the full REST/`/api/method` surface. The
Node rows are hello-world servers with no database. That is the point: a
Frappe-equivalent doktype costs about the same as an Express hello world, because
the database, cache and queue are inside the same process.

Reproduce ours with [`scripts/measure.sh`](https://github.com/Mohit-Panaliya/doktype/blob/main/scripts/measure.sh); Node numbers
come from a plain `node server.js` in `bench/node` (not shipped).

## What a Frappe bench adds on top

From Frappe's own sizing guidance, a bench at minimum runs gunicorn (2 workers),
background workers, a scheduler, socket.io, Redis cache, Redis queue and
MariaDB — around **400 MB before MariaDB**, spread over 6–7 processes. Each
process has its own runtime baseline (Python, Node, C) and each one must be
supervised, restarted and backed up.

doktype replaces that list one-for-one:

| Frappe process | doktype mechanism | Status |
| --- | --- | --- |
| gunicorn workers | axum/tokio in the single binary | ✅ |
| background workers (RQ) | in-process job pool over Turso | ✅ (#34) |
| scheduler | in-process cron loop, logs to Turso | ✅ (#34) |
| socket.io | SSE endpoint | ✅ (#40) |
| Redis cache | LRU cache layer with Turso persistence | ✅ (#33) |
| Redis queue | `tabQueue Job` rows in the same DB | ✅ (#34) |
| MariaDB | Turso file (+ `-wal`/`-log` sidecars) | ✅ |
| nginx-ish static | embedded asset server / `doktype-web` variant | ✅ |
| bench CLI | Loco tasks + process supervisor (`db:console`, `db:backup`/`db:restore`, `config:get`/`config:set`, `logs`) | ✅ (#41) |

Memory-wise the trade is simple: **one 30–45 MB process instead of 400 MB+ of
runtime plus a database server.** On a 512 MB VPS that is one barely-running
Frappe site versus a full doktype Desk plus headroom, and the 4 MB web variant
hosts a marketing site on the smallest instance you can rent.

## Trade-offs we accept

* **Build time, not run time.** Rust compiles slowly the first time (this
  machine: ~45 min cold release, ~4 min incremental for the app crate). DocType
  changes never trigger a build — they are data.
* **Binary size.** ~126 MB unstripped on Linux (both Desks, Typst fonts;
  ~84 MB before the vendored Desk was embedded). Stripping/LTO is tracked
  (#27, CONTEXT §7.6); the web variant is 487 KiB.
* **Rust DX lens.** No Python `bench console` REPL; `db:console` runs SQL from
  an argument or stdin, and HTTP APIs cover the rest (#41). Embedded QuickJS
  (#28/#42) brings back script hooks.
* **No write concurrency from external processes** (one binary owns the file).
  In return, single-writer semantics remove a class of race conditions.

## Why the numbers look this way

`doktype-web` is a `std`-only `tiny_http` loop with no async runtime: its
Linux idle RSS is 2.1 MiB. `doktype lite` adds tokio, Loco, SeaORM and the
Turso client — the RSS floor is dominated by the tokio worker pool and Turso
page caches (58 MiB idle on Linux, 31 MB Windows working set in the older
table above). `doktype full` adds the process supervisor; today both server
editions link the same dependencies, so their footprints match. Trimming
thread counts, pool sizes and page caches is tracked as a follow-up (#44).

## References

* Frappe Cloud — [Guidelines for choosing a server plan](https://docs.frappe.io/cloud/servers/guidelines-for-choosing-a-server-plan)
  (~400 MB per bench at minimum workers).
* Express vs Rust Axum with Postgres — [idle 60 MB vs 7.5 MB](https://medium.com/@martin128/express-vs-rust-axum-12x-less-memory-same-speed-with-postgres-41f254f03512) (Linux).
* Axum vs Next.js hello-world on Orange Pi — [45× lower RAM, 12× throughput](https://www.reddit.com/r/rust/comments/1hlugxg/simple_axum_rust_vs_nextjs_node_hello_world/).
* Next.js docs — [memory usage guidance](https://nextjs.org/docs/app/guides/memory-usage).
