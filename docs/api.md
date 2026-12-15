# HTTP API

doktype serves a Frappe-shaped API. Every route is also mirrored under
`/admin/api/...`, which is what the embedded Desk calls.

## Authentication

- `Authorization: Bearer <token>` — JWT from login; no CSRF header needed.
- Session cookies — login sets `sid` and `csrf_token`; mutations sent with
  those cookies must include `X-Frappe-CSRF-Token: <csrf_token>`.
- API key/secret — `Authorization: token <key>:<secret>`.

Errors follow Frappe's envelope (`exc_type`, `exception`, `_server_messages`);
duplicates return `409 DuplicateEntryError`.

## Auth — `/api/auth`

| Method | Path | Body / notes |
| --- | --- | --- |
| POST | `/register` | `{email, password, name}` |
| GET | `/verify/{token}` | verifies a registered email |
| POST | `/login` | `{email, password}` → `{token, csrf_token, pid, name, is_verified}` and sets `sid`/`csrf_token` cookies |
| POST | `/forgot` | `{email}` |
| POST | `/reset` | `{token, password}` |
| GET | `/current` (alias `/me`) | current user; Bearer token |
| POST | `/magic-link` | `{email}` |
| GET | `/magic-link/{token}` | signs in |
| POST | `/resend-verification-mail` | `{email}` |
| POST | `/change-password` | password-policy checks |
| POST | `/logout` | revokes the current session |
| GET | `/sessions` | list active sessions |
| DELETE | `/sessions/{sid}` | revoke one session |
| GET | `/api-keys` | API credentials for the current user |
| POST | `/users/{email}/password` | administrator sets a user password |

First boot seeds `admin@example.com` / `admin`; override with
`DOKTYPE_ADMIN_EMAIL` / `DOKTYPE_ADMIN_PASSWORD`.

## Health — `/api/health`

No auth. Reports `status`, `version`, `pid`, `uptime_seconds`, `db` (path,
bytes, pool size, journal mode, DocType count), `requests` (total and 4xx/5xx
errors), and — full edition only — `processes` (tracked dev processes).

## DocType metadata — `/api/doctype`

| Method | Path | Notes |
| --- | --- | --- |
| GET | `/` | list all DocTypes |
| POST | `/` | create or update `{name, fields, permissions, naming, ...}` |
| GET | `/{name}` | read one |
| DELETE | `/{name}` | drop |

Saving a DocType creates or alters its `tab<DocType>` table immediately; the
DDL busts the quote-aware metadata cache, so no restart is involved.

## Documents — `/api/resource/{doctype}`

| Method | Path | Notes |
| --- | --- | --- |
| GET | `/{doctype}` | list; `?filters=&limit=&offset=&order_by=` |
| POST | `/{doctype}` | create (autoname applied) |
| GET | `/{doctype}/{name}` | read |
| PUT | `/{doctype}/{name}` | update (PATCH too) |
| DELETE | `/{doctype}/{name}` | delete; refuses when other docs link here (`LinkExistsError` 417) — `?force=1` overrides |
| POST | `/{doctype}/{name}/submit` | docstatus `0 → 1` |
| POST | `/{doctype}/{name}/cancel` | `1 → 2` |
| POST | `/{doctype}/{name}/amend` | `2 →` new draft |
| POST | `/{doctype}/{name}/rename` | `{new_name}` (cascades to every Link/Dynamic Link field) |
| GET | `/{doctype}/{name}/versions` | change history |

## Whitelisted methods — `/api/method/{method}`

`GET` or `POST`; args via query string or JSON body. Responses are
`{"message": ...}`.

```
frappe.ping                     → "pong"                (no auth)
frappe.auth.get_logged_user     → email
frappe.utils.now                → "YYYY-MM-DD HH:MM:SS"
frappe.client.get_list          ?doctype=&fields=&filters=&limit_start=&limit_page_length=
frappe.client.get_count         ?doctype=&filters=
frappe.client.get               ?doctype=&name=
frappe.client.insert            {"doc": {...}}
frappe.client.set_value         {"doctype","name","fieldname","value"}
frappe.client.submit / cancel   ?doctype=&name=
frappe.client.rename_doc        {"doctype","old_name","new_name"}
frappe.client.delete            {"doctype","name","force"?}
frappe.client.validate_link_and_fetch {"doctype","docname","fields_to_fetch":[{"fieldname","source_fieldname"}]}
```

Updates carrying a stale `modified` fail with 417 `TimestampMismatchError`
(Frappe `check_if_latest`; partial updates without `modified` pass).
`prompt`-named DocTypes reject creates without `name` — supply one, or let
the Desk's name dialog collect it. `fetch_from` fields are applied on save
(overwrite unless `fetch_if_empty`).

Desk-specific methods (`frappe.desk.form.load.get_docinfo`, `search_link`,
workflow, list filters, report view, export/import, print formats) are covered
in the [compatibility matrix](frappe-compat.md).

## REST v2 — `/api/v2`

The vendored Desk uses the v2 document API:

```
GET    /api/v2/document/{doctype}              list
GET    /api/v2/document/{doctype}/{name}       read (also with a trailing slash)
POST   /api/v2/document/{doctype}              create
PATCH  /api/v2/document/{doctype}/{name}       update
DELETE /api/v2/document/{doctype}/{name}       delete
GET    /api/v2/doctype/{doctype}/meta          meta
GET    /api/v2/doctype/{doctype}/count         count
```

Trailing-slash variants are registered explicitly because the Desk appends `/`.

## Dev processes — `/api/dev` (full edition)

Gated to Administrator / System Manager; disable with `DOKTYPE_PROCESS_CONTROL=off`.

| Method | Path | Notes |
| --- | --- | --- |
| GET | `/processes` | list (pid, status, exit code, started, log tail) |
| POST | `/processes` | `{id, command, cwd?}` start a child process |
| POST | `/processes/{id}/stop` | stop the tree |
| GET | `/processes/{id}/logs` | last 2000 lines |
| DELETE | `/processes/{id}` | forget entry |

## OpenAPI & TypeScript client

Generated live from DocType metadata — see [Integrations](integrations.md) for
the field-type mapping and client usage.

| Method | Path | Notes |
| --- | --- | --- |
| GET | `/api/openapi.json` | OpenAPI 3.1 document (authenticated) |
| GET | `/api/openapi.ts` | Generated TypeScript client (`DoktypeClient` + interfaces) |

Offline equivalents: `cargo run task openapi:export to:openapi.json ts:doktype-client.ts`.

## App bundles

Portable DocType + Server Script packages (single JSON or directory form).
System Manager / Administrator only. Details and the `examples/todo-app`
walkthrough: [Integrations](integrations.md).

| Method | Path | Notes |
| --- | --- | --- |
| POST | `/api/app-bundle/export` | `{name?, version?}` → bundle document |
| POST | `/api/app-bundle/import` | `{bundle, conflict?: fail\|skip\|overwrite}` → per-item report |

Tasks: `app:export`, `app:import`, `app:watch` (polling hot-import loop).

## MCP — `/mcp`

Stateless Streamable-HTTP MCP server (JSON-RPC 2.0), authenticated like the
REST API. `POST /mcp` handles `initialize`, `ping`, `tools/list`,
`tools/call`; `GET /mcp` returns server info. Tools: `list_doctypes`,
`describe_doctype`, `list_documents`, `get_document`, `create_document`,
`update_document`, `delete_document` — all through the document service with
the caller's permissions. See [Integrations](integrations.md).

## Feature flags — `/api/feature-flags`

Runtime toggles (Desk: Settings → Feature flags), Administrator/System
Manager only. See [Deployment](deployment.md#6-enable-full-edition-features-gradually)
for per-edition defaults.

| Method | Path | Notes |
| --- | --- | --- |
| GET | `/api/feature-flags` | Catalog with effective `enabled`, edition default, override state |
| PUT | `/api/feature-flags/{name}` | `{enabled: bool}` persists an override |

Flags: `process_supervisor` (off in lite, on in full), `server_scripts`,
`pdf_generation`, `realtime`, `email` (on in both editions).

## Other surfaces

- `/api/files` — multipart upload; files served at `/files` and
  `/private/files` with owner/linked-doc checks.
- `/api/events` — SSE stream (doc updates, notifications), mirrored at
  `/admin/api/events`.
- `/desk` and `/app` — vendored Frappe frontend (reference).
- `/admin` — doktype Desk SPA.
