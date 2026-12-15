# Integrations: OpenAPI, app bundles, MCP

Three integrations are generated from the same source of truth — the DocType
registry — so they can never drift from the schema your instance is actually
running. Change a DocType in the Desk, and the spec, the TypeScript types,
and the MCP tool descriptions change with it. No rebuild, no codegen step.

## OpenAPI spec

`GET /api/openapi.json` (authenticated; also `/admin/api/openapi.json`)
returns an OpenAPI 3.1 document built live from the DocType registry:

- one schema per DocType, with `x-doktype-name` carrying the exact DocType
  name, standard columns (`name`, `owner`, `creation`, `modified`,
  `modified_by`, `docstatus`, `idx`), and `additionalProperties: true`;
- resource paths per DocType — list/create, get/update/delete, and
  submit/cancel/amend — plus `/api/health`, `/api/auth/login`,
  `/api/doctype`, and `/api/method/{method}`;
- field-type mapping: `Int` → `integer`, `Float`/`Currency`/`Percent`/
  `Rating`/`Duration` → `number`, `Check` → `boolean`, `Date`/`Datetime`/
  `Time` → `string` with formats, `Select` → string `enum` from its options,
  `Table` → array of the child DocType's schema, `Link` → `string` with an
  `x-doktype-link-to` extension, `JSON` → any value, layout fields skipped;
  `reqd` fields are listed in `required`.

```bash
TOKEN=$(curl -s -X POST -H 'Content-Type: application/json' \
  -d '{"email":"admin@example.com","password":"admin"}' \
  http://localhost:5150/api/auth/login | python3 -c 'import sys,json;print(json.load(sys.stdin)["token"])')
curl -s -H "Authorization: Bearer $TOKEN" http://localhost:5150/api/openapi.json -o openapi.json
```

Or generate files offline (against the configured database — stop the server
or point `DOKTYPE_DB`/`DATABASE_URL` at the instance's files, since one
process owns the Turso file):

```bash
cargo run task openapi:export to:openapi.json ts:doktype-client.ts
```

## Generated TypeScript client

`GET /api/openapi.ts` (also written by the task above with `ts:`) returns a
TypeScript module: one interface per DocType (required fields non-optional,
everything else optional, index signature for extra Frappe fields) and a
`DoktypeClient` with `listX` / `getX` / `createX` / `updateX` / `deleteX`
helpers per DocType.

```ts
import { DoktypeClient, type ToDo } from "./doktype-client";

const client = new DoktypeClient("http://localhost:5150", token);
const { data: todos, total } = await client.listToDo("limit_page_length=20");
const created: ToDo = await client.createToDo({ description: "Ship it", status: "Open" });
await client.updateToDo(created.name!, { status: "Closed" });
```

Regenerate after DocType changes — the client is a snapshot, like any
generated code. The Desk SPA itself uses a hand-written client
(`web/src/api.ts`); the generated one is for external apps.

## App bundles

An **app bundle** packages DocTypes + Server Scripts so an app can move
between instances without a Rust toolchain on either side. Format v1 is
either one JSON document or a directory (the directory form is what
`examples/todo-app` in the repo uses):

```json
{
  "format": "doktype-bundle",
  "version": 1,
  "manifest": { "name": "todo-app", "version": "1.0.0" },
  "doctypes": [ { "name": "ToDo", "module": "Core", "fields": [/* ... */] } ],
  "scripts": [ { "script_type": "API", "method_name": "todo.ping", "script": "..." } ]
}
```

```text
todo-app/
├── manifest.json
├── doctypes/
│   └── ToDo.json
└── scripts/
    └── ping.json
```

DocType entries are exactly the JSON returned by `GET /api/doctype/{name}`;
script entries are `Server Script` documents (system fields such as
`owner`/`creation` are stripped on import). Record *data* is not part of a
v1 bundle — use CSV import/export for data (see
[Frappe compatibility](frappe-compat.md)).

### Export

```bash
# API (System Manager / Administrator)
curl -s -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' \
  -d '{"name":"todo-app","version":"1.0.0"}' \
  http://localhost:5150/api/app-bundle/export -o bundle.json

# or as files, via task (to: ending in .json writes one file, else a directory)
cargo run task app:export name:todo-app version:1.0.0 to:dist/todo-app
```

### Import

```bash
curl -s -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' \
  -d '{"bundle": ' "$(cat bundle.json)" ', "conflict": "overwrite"}' \
  http://localhost:5150/api/app-bundle/import
# task: cargo run task app:import from:examples/todo-app conflict:overwrite
```

`conflict` decides what happens when an item already exists: `fail` (report
an error per conflicting item), `skip`, or `overwrite` (the default in code
examples — right for upgrades). The response is a per-item report:

```json
{ "doctypes": { "imported": [], "overwritten": ["ToDo"], "skipped": [] },
  "scripts": { "imported": ["SCR-00001"], "overwritten": [], "skipped": [] },
  "failed": [], "warnings": [] }
```

Details that matter:

- DocTypes import in two phases — tables are created/altered first, links
  are validated after every DocType is registered — so bundles whose
  DocTypes reference each other import cleanly. Structural validation
  failures are per-item errors, not a rolled-back import.
- Scripts are matched by identity (`script_type` + `reference_doctype` +
  event/method), so re-importing updates the same script instead of
  duplicating it. The QuickJS sandbox reloads after a script import
  (callable immediately at `/api/method/script.<method_name>`). Script
  events include the query hooks `permission_query_conditions` and
  `link_query` alongside the DocType lifecycle events.

### Watch mode (development loop)

```bash
cargo run task app:watch dir:examples/todo-app
```

Imports the directory once, then polls every second: editing
`doctypes/*.json` or `scripts/*.json` hot-imports just that file with
`overwrite` semantics; editing `manifest.json` triggers a full re-import.
Ctrl-C stops. Polling is deliberate v1 behaviour (no OS file events, works
the same on Windows) — run the watch task against the instance's database
files with the server stopped, since one process owns the Turso file.

Try it: import `examples/todo-app`, then
`POST /api/method/script.todo.ping` with body `{"x": 1}` returns
`{"message": {"pong": true, "args": {"x": 1}}}`.

## MCP endpoint

For AI agents and MCP clients, doktype exposes a stateless Streamable-HTTP
MCP server at `POST /mcp` (mirrored at `/admin/mcp`; `GET /mcp` returns
server info). Authentication is doktype's own — Bearer token or API
key/secret — and every tool call runs through the same document service and
permission checks as the REST API, as the calling user.

Tools (generic over DocTypes, so the catalog stays small):

| Tool | Arguments | Does |
| --- | --- | --- |
| `list_doctypes` | — | every DocType with module/kind/autoname |
| `describe_doctype` | `doctype` | full DocType metadata (fields, required, permissions) |
| `list_documents` | `doctype`, `limit?`, `offset?`, `order_by?`, `filters?` | list documents |
| `get_document` | `doctype`, `name` | read one document |
| `create_document` | `doctype`, `doc` | create (validated/coerced server-side) |
| `update_document` | `doctype`, `name`, `doc` | patch fields |
| `delete_document` | `doctype`, `name`, `force?` | delete (link-guarded unless `force`) |

```bash
# initialize
curl -s -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"initialize",
       "params":{"protocolVersion":"2025-03-26","capabilities":{},
                 "clientInfo":{"name":"my-agent","version":"0.1"}}}' \
  http://localhost:5150/mcp

# tools/call
curl -s -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' \
  -d '{"jsonrpc":"2.0","id":2,"method":"tools/call",
       "params":{"name":"create_document",
                 "arguments":{"doctype":"ToDo","doc":{"description":"from MCP","status":"Open"}}}}' \
  http://localhost:5150/mcp
```

Typical client configuration (Streamable HTTP transport):

```json
{
  "mcpServers": {
    "doktype": {
      "url": "http://localhost:5150/mcp",
      "headers": { "Authorization": "Bearer <token-from-/api/auth/login>" }
    }
  }
}
```

Recommended flow for agents: `list_doctypes` → `describe_doctype` → operate.
v1 limits: stateless transport (no SSE stream or session resumption —
notifications/initialized is acknowledged silently), no MCP resources or
prompts, and no per-DocType generated tools.
