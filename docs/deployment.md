# Deployment (lite & full)

End-to-end deployment for the server editions: build the binary, configure
it, create your backend from the Desk UI, connect your website's forms to
it, and graduate features from the full edition gradually — all on one host.

Typical topology:

```text
browser ──► Caddy/nginx (TLS) ──► doktype-web   (static site, :8080, loopback)
                              └─► doktype lite  (API + Desk, :5150, loopback, behind proxy)
                                          ├─ doktype.db (+ -wal/-log sidecars)   Turso (DocType data)
                                          └─ app.db                              framework DB (users/auth)
```

The server binary speaks plain HTTP and expects to run from a directory
containing `config/` (Loco config is resolved relative to the working
directory). TLS is terminated at your proxy; the app itself needs no ports
exposed beyond loopback in this layout.

## 1. Build

```bash
git clone https://github.com/Mohit-Panaliya/doktype.git && cd doktype
(cd web && npm ci && npm run build)                 # Desk SPA → web/dist (embedded)
cargo build --release --no-default-features --features lite   # server (lite)
cargo build -p doktype-web --profile tiny                   # static host (web)
```

Copy `target/release/doktype-cli`, `target/tiny/doktype-web`, `config/`
and your built site directory to the server. No other runtime files needed.

## 2. Configure

Create the data directory and an env file (paths below are examples):

```bash
sudo mkdir -p /var/lib/doktype /opt/doktype
```

```bash
# /opt/doktype/doktype.env
LOCO_ENV=production
PORT=5150
BINDING=127.0.0.1
DOKTYPE_DB=/var/lib/doktype/doktype.db
DATABASE_URL=sqlite:///var/lib/doktype/app.db?mode=rwc
DOKTYPE_ADMIN_EMAIL=admin@example.com
DOKTYPE_ADMIN_PASSWORD=change-this-first-boot-only
DOKTYPE_CORS_ORIGINS=https://www.example.com
LOG_LEVEL=info
```

| Variable | Purpose |
| --- | --- |
| `LOCO_ENV=production` | use `config/production.yaml` |
| `PORT` / `BINDING` | listen address (keep `127.0.0.1` behind a proxy) |
| `DOKTYPE_DB` | Turso file holding all DocType data (plus `-wal`/`-log` sidecars) |
| `DATABASE_URL` | framework DB (users/sessions) — sqlite file, `?mode=rwc` |
| `DOKTYPE_ADMIN_*` | first-boot admin seed; **change the password in Settings after first login** |
| `DOKTYPE_CORS_ORIGINS` | comma-separated website origins allowed to call the API from the browser (see §5); unset = same-origin only |
| `DOKTYPE_PROCESS_CONTROL=off` | hard-disable the process supervisor endpoints (recommended in production) |

## 3. Run it

```ini
# /etc/systemd/system/doktype.service
[Unit]
Description=doktype (lite)
After=network.target

[Service]
User=doktype
WorkingDirectory=/opt/doktype
EnvironmentFile=/opt/doktype/doktype.env
ExecStart=/opt/doktype/doktype-cli start
Restart=on-failure

[Install]
WantedBy=multi-user.target
```

```bash
sudo systemctl daemon-reload && sudo systemctl enable --now doktype
curl -s localhost:5150/api/health    # {"status":"ok",...}
journalctl -u doktype -f             # logs
```

First boot seeds the DocTypes, tables and `admin@example.com` (or your
`DOKTYPE_ADMIN_*` values). Sign in at `http://<host>:5150/admin` (through
your proxy in production) and change the password immediately.

## 4. Create the backend from the UI

Lite's whole point: the backend is *data*, authored in the Desk — no code,
no migrations, no redeploy to add a table.

1. Desk → **DocTypes → New**: name it (e.g. `Enquiry`), add fields
   (`full_name` Data required, `email` Data required, `message` Text,
   `status` Select `New/Contacted/Closed` with default `New`).
2. Permissions: grant the role your website's API user will hold
   (e.g. `All` with create — and only create — for a public form; see §5).
3. **Save.** The `tabEnquiry` table exists immediately, with REST
   `/api/resource/Enquiry`, Desk list/form pages, and version history.

The same payload via API (what the builder sends):

```bash
curl -s -X POST -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' \
  -d '{"name":"Enquiry","module":"Core",
       "fields":[{"fieldname":"full_name","fieldtype":"Data","label":"Full Name","reqd":1},
                 {"fieldname":"email","fieldtype":"Data","label":"Email","reqd":1},
                 {"fieldname":"message","fieldtype":"Text","label":"Message"},
                 {"fieldname":"status","fieldtype":"Select","label":"Status",
                  "options":"New\nContacted\nClosed","default":"New"}],
       "permissions":[{"role":"All","read":1,"create":1},
                      {"role":"System Manager","read":1,"write":1,"create":1,"delete":1}]}' \
  http://localhost:5150/api/doctype
```

## 5. Connect your website (forms & basic CRUD)

Serve the site with [doktype-web](static-sites.md) (or any static host) and
let its forms call the lite API cross-origin. CORS is opt-in via
`DOKTYPE_CORS_ORIGINS` (§2) — set it to your site's exact origin(s), e.g.
`https://www.example.com` (use `*` only for non-browser clients).

Authenticate with an **API key pair**, not a session cookie and never the
Administrator login: create a low-privilege user for the form (Desk →
Users), grant it only the create permission your form needs, then take its
keys from that user's Settings → API access. The header format is
Frappe-style: `Authorization: token <api_key>:<api_secret>`.

```html
<form id="enquiry">
  <input name="full_name" required placeholder="Full name">
  <input name="email" type="email" required placeholder="Email">
  <textarea name="message" placeholder="How can we help?"></textarea>
  <button>Send enquiry</button>
</form>
<script>
const API = "https://api.example.com";            // your lite server (via proxy)
const KEY = "xxxxxxxxxxxx:yyyyyyyyyyyyyyyyyyyy";  // dedicated low-privilege API key
document.getElementById("enquiry").addEventListener("submit", async (e) => {
  e.preventDefault();
  const doc = Object.fromEntries(new FormData(e.target));
  const res = await fetch(`${API}/api/resource/Enquiry`, {
    method: "POST",
    headers: { "Content-Type": "application/json",
               "Authorization": `token ${KEY}` },
    body: JSON.stringify(doc),
  });
  const body = await res.json();
  alert(res.ok ? `Saved as ${body.data.name}` : `Failed: ${body.message || res.status}`);
});
</script>
```

Security notes: an embedded key is visible to anyone who views the page —
scope it to the minimum (create-only on the form's DocType, dedicated user,
rotation on suspicion). For anything more sensitive, put a tiny proxy
endpoint in front (a Server Script API method validating input server-side
is a good fit) so the key never reaches the browser. Never embed an
Administrator/System Manager key in a public page.

## 6. Enable Full-edition features gradually

Lite ships the engine, API, Desk, scheduler/queue, Server Scripts, PDF,
email and realtime. The one piece it *doesn't* enable by default is the one
thing full adds: the **process supervisor** (`/api/dev/processes`, Desk Dev
page) — powerful (it runs shell commands) and unnecessary in production.

Settings → **Feature flags** (Administrator/System Manager) toggles, live
and persisted as `Feature Flag` documents:

| Flag | Lite default | Full default | Gates |
| --- | --- | --- | --- |
| `process_supervisor` | off | on | `/api/dev/*` + Dev page |
| `server_scripts` | on | on | QuickJS hooks + `script.*` methods |
| `pdf_generation` | on | on | `download_pdf` methods + Desk button |
| `realtime` | on | on | `/api/events` SSE stream |
| `email` | on | on | Email Queue enqueue/flush |

API equivalents: `GET /api/feature-flags`,
`PUT /api/feature-flags/{name}` with `{"enabled": true}`. Turning
`server_scripts` off empties the in-memory script index immediately
(hooks stop, `script.*` methods 404) and back on reloads it. The supervisor
additionally obeys `DOKTYPE_PROCESS_CONTROL=off` as a hard kill-switch in
both editions — flip the flag *or* set the env to disable it.

## 7. Proxy & TLS

**Managed stack (recommended):** doktype generates the whole deployment —
reverse proxy, domain TLS with automatic certificates, systemd unit, and
update path — in one command:

```bash
doktype-cli task deploy:stack domain:example.com email:ops@example.com out:./deploy
cd deploy && docker compose up -d        # doktype + Caddy; certs are automatic
# or bare metal: scripts/install.sh --service --domain example.com
```

Point the DNS `A`/`AAAA` record at the host first; Caddy issues and renews
the Let's Encrypt certificate. Templates also live in `deploy/` in the
repo. Optional shared database across containers:
`DOKTYPE_TURSO_REMOTE_URL=libsql://your-db.turso.io` +
`DOKTYPE_TURSO_AUTH_TOKEN=…` on the doktype service (local replica syncs
to Turso Cloud; run the scheduler on one designated replica).

Manual Caddy (automatic HTTPS):

```caddyfile
www.example.com {
    reverse_proxy 127.0.0.1:8080        # doktype-web static site
}
api.example.com {
    reverse_proxy 127.0.0.1:5150        # doktype lite
}
```

nginx equivalent: `location / { proxy_pass http://127.0.0.1:5150; }` with
the usual `proxy_set_header` lines, TLS from your preferred provider.
Doktype itself is HTTP-only by design (Loco/Tokio dev servers are not edge
TLS terminators); frame it this way in production.

## 8. Backup, upgrade, rollback

```bash
sudo systemctl stop doktype
./doktype-cli task db:backup to:/var/backups/doktype-$(date +%F).db   # Turso file + sidecars
sudo systemctl start doktype
# restore: point DOKTYPE_DB at the snapshot and start
```

Upgrade: build the new binary, stop the service, back up (§8 above),
replace `doktype-cli`, start, `curl /api/health`. Lite and full binaries
are interchangeable on the same database files, so an upgrade can also be
an edition switch. Rollback is the previous binary plus the pre-upgrade
backup. Recommended cadence: nightly `db:backup` via timer/cron while the
service is stopped briefly, or copy the three files
(`doktype.db`, `doktype.db-wal`, `doktype.db-log`, plus `app.db`) after a
`db:checkpoint`. Full maintenance tasks: `db:console`, `db:checkpoint`,
`db:vacuum` (see [Getting started](getting-started.md#8-database-backup-restore)).

## 9. Website templates (fastest path to a live site)

Settings → **Website templates** (or `doktype.website.templates` /
`doktype.website.apply_template`) publishes a Tailwind starter page —
landing, pricing, contact, or article — as a published Web Page at
`/webpages/<route>` in one click, no frontend build. Templates load
utilities from the Tailwind Play CDN; for fully offline deployments,
swap the script tag for a self-hosted `tailwind.css` via the Website
Theme. Exported static sites can then be served by the tiny
`doktype-web` host below.

## 10. Put the static site next to it

For the website half of this deployment see
[Static sites](static-sites.md): build the site, ship `dist/` plus the
487 KiB `doktype-web` binary (its own systemd unit, `DOKTYPE_WEB_ROOT`
pointing at `dist`), and set `DOKTYPE_CORS_ORIGINS` on the lite service to
the site's public origin. Updates to the site are then just a new `dist/`
— no backend restart, and hashed JS/CSS assets swap atomically under
their fingerprinted names.
