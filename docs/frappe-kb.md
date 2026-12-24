# Frappe knowledge base — official docs, distilled

What Frappe's official documentation (and its Desk frontend source) says the
framework does, mapped against doktype. This is the research layer behind the
[parity matrix](parity-matrix.md): the matrix rows are the verdicts; this page
records where the claims came from and what the Desk can do that we haven't
built yet.

## Sources (downloaded 2026-12-16, research workspace only)

- **docs.frappe.io/framework** — all 285 current-version pages from the
  site's `llms.txt` index (User guides, Developer/API guides, Desk, Printing,
  Workspace, Reports, Web Forms, Automations…), fetched as Markdown.
- **`frappe/frappe_docs`** repo — the docs source (282 Markdown files).
- **Local framework clone** (`frappe/frappe` version-16) — source of truth
  for semantics; the docs describe, the code decides.
- **Rust Anything 6.1.0** (dev tool, registered in OpenCode) —
  `analyze --whole-app` over the clone and over the Desk JS bundle, plus
  `obligations` inventory. Repeatable via `scripts/rust-anything-audit.sh`.
  Detector limits: the route detector only sees the vendored `flow/harness`
  FastAPI routes (Frappe's dynamic `/api/method` dispatch is invisible to
  it), and `app capture` skips authenticated traffic by design — so the
  source-read matrix stays authoritative and Rust Anything is the
  completeness cross-check (did we miss a whole subsystem?).

The raw downloads live outside the repo (they're Frappe's copyrighted docs,
same as the framework clone); this page is our own synthesis with links.

## Desk UI capability map (from the official Desk docs + JS inventory)

Rust Anything scoped analysis of `frappe/public/js/**` finds 66 units /
~114k LOC. The Desk's centers of gravity: `form/` (13.2k LOC) + `form/controls/`
(8.6k), `list/` (6.5k) + `ui/filters`, `views/` (kanban 3k + kanban_v2 2.6k,
reports 4.3k, workspace, calendar, gantt, image, map, inbox, file, dashboard),
`ui/` (8.5k shared components), `print_format_builder` (6.5k).

| Desk area (official docs) | Frappe capability | doktype |
| --- | --- | --- |
| Navigation (desktop, dock, sidebar, workspace switching) | app rail + module sidebars + workspace pages | 🟡 sidebar + Home workspace; no dock/desktop-icons model |
| Awesomebar (⌘K global search — *Keyboard Shortcuts* page) | fuzzy search over pages/reports/doctypes/records, keyboard navigation | ✅ palette + `Ctrl/Cmd+K` focus (added with this KB pass) |
| Form view (controls, layout, sections/tabs) | ~45 fieldtypes, layout breaks, formatters, custom controls via `make_control` | ✅ core fieldtypes in `DocFieldInput`; ❌ custom-control API, ❌ quill-mentions, ❌ scanner/color/phone/icon pickers |
| Form scripts (client-script guide: validation, fetch-on-change, property tweaking) | browser JS per DocType with `frm` API | ❌ Client Script doctype/engine (Tier 4) |
| Server scripts (server-script guide) | Python hooks + API methods | ✅ QuickJS DocType Events + API methods (incl. query/virtual hooks) |
| System Console (desk scripting) | browser REPL over server APIs | 🟡 `db:console` CLI task exists; no Desk console page |
| List view (filters, group-by, stats) | saved filters, group-by sidebar counts, bulk edit | ✅ filters/bulk; group-by sidebar shipped with this pass |
| Views: kanban / calendar / gantt / tree | view factory with per-view config (Kanban Board doctype for kanban) | ✅ all five views; kanban field auto-derived (no board-config doctype) |
| Views: image gallery, map, file browser, inbox, dashboard page | dedicated pages per view/world | ❌ gallery/map/file-browser/inbox pages; dashboard ≈ workspace home |
| Workspace (shortcuts, charts, cards, blocks) | block-based content (`views/workspace/blocks`) | 🟡 native home renders shortcuts/number-cards/group-by charts from our content format; block model (spacers, custom HTML blocks) not replicated |
| Reports (query/script/custom, report builder) | SQL builder UI + script reports + chart reports | ✅ Query + Script reports; ❌ visual builder UI (Tier 3) |
| Printing (print view, format editor, letter heads) | HTML print page, visual format builder, server-side PDF generators | ✅ Typst PDF + Letter Head; ❌ visual builder, ❌ HTML execution (recorded decision) |
| Data Import wizard | template download, field mapping, per-row errors | 🟡 single-shot CSV import (hooks + per-row errors exist) |
| Files (uploader, attachments, thumbnails) | drag-drop uploader with progress, dedup, thumbnails | ✅ upload/dedup/thumbnails; ❌ progress UI, ❌ file-browser page |
| Onboarding tours | guided product tours (`onboarding_tours`) | ❌ |
| Workflow visual builder | graph editor for Workflow states/transitions | ❌ (engine + form buttons shipped) |
| Print Format Builder | drag-drop print layout editor | ❌ (template-text editor shipped) |
| Form Builder | drag-drop form layout for DocTypes | ❌ (field-editor builder shipped) |

## Developer-guide coverage (official guides → our tiers)

| Official guide area | Where it lands for doktype |
| --- | --- |
| Basics, DocType/meta, permissions, naming | Tiers 0–1.5 ✅ (see DocType matrix) |
| Desk scripting (client + server scripts, system console) | server ✅ / client ❌ Tier 4 / console 🟡 |
| Reports & printing guides | Query/Script reports ✅, Letter Head ✅; builder UI + HTML execution ❌ recorded |
| Portal development, Web Pages, website routing | Tier 4 (web edition serves prebuilt sites by design) |
| Web Forms (`portal-web-form`) | ✅ v1 engine (Tier 2) |
| Automations (notifications, webhooks, auto-repeat, assignment rules) | notifications/webhooks ✅; auto-repeat + assignment rules Tier 3 |
| Integrations (Google Workspace, Razorpay, WhatsApp, payment gateways) | Tier 4 scope-out (ecosystem phase) |
| Database settings (read replicas, tenancy) | ❌ by design (single-file Turso, one site per binary) |
| Caching, background jobs, scheduler | ✅ in-process equivalents (Tier 0) |
| Automated testing (bench run-tests, selenium) | 🟡 parity/smoke harnesses + scaffold `cargo test` green (23 lib + 25 integration) |
| Deployment (bench, production setup) | ✅ systemd/proxy deployment doc; ❌ bench itself (by design) |
| Data migration tool, data import/export | 🟡 CSV import/export + bundles; wizard parity pending |
| Flow (AI agents, `FLOW_*` env, agent harness) | ❌ Tier 4 watch item (doktype MCP is our agent surface today) |
| OAuth2 / connected apps | ❌ Tier 4 (JWT + API keys only) |
| SQLite search / full-text search APIs | 🟡 global search shipped; SQLite FTS5 backing not exposed 1:1 |
| `get_query` / overriding link queries | ✅ as `link_query` script hook (Tier 1) |

## UI improvements shipped from this pass

Found by comparing the KB/JS inventory against the native Desk:

- **HTML print format preview** — Jinja print formats (`print_format_type`,
  `html`, `css`) render server-side and preview in the Desk dialog; PDF
  downloads stay Typst-only.
- **List-view client scripts** — `frappe.listview_settings` hooks run in
  the Desk list: `onload`/`refresh`, `add_fields` (extra projection),
  `get_indicator` (status pill replaces the docstatus pill).
- **List group-by sidebar** — pick a Select field in the filter bar; counts
  per value render as clickable chips that toggle a server filter
  (Frappe `ui/group_by` parity, client-aggregated over a 500-row fetch).
- **Tree expand/collapse all** buttons in the tree view header.
- **Awesomebar shortcut** — `Ctrl/Cmd+K` focuses global search
  (matches the official *Keyboard Shortcuts* page).
- **Print preview embed** — form toolbar Preview button renders the PDF
  (selected print format) inline in a dialog iframe (blob URL), with
  Download alongside; verified end-to-end in headless Chromium.
- **Auto Repeat** — recurring copies of a reference document driven by
  the scheduler tick, with frequency advancement and end-date completion.
- **Assignment Rules** — `Assignment Rule` DocTypes auto-assign ToDos
  on save (round robin / load balancing / based on field), close or reopen
  them from the close condition, and cancel them from the unassign
  condition; conditions run in the JS sandbox.
- **Customize Form UI** — `/customize` overlays a DocType with custom fields
  and property setters (DocType props + field overrides) without touching
  standard definitions.
- **Website portal v1** — server-rendered `/me` plus per-DocType list and
  detail pages from Portal Settings menu entries (counts, search, pager,
  timeline); anonymous visitors go to the Desk login.
- **Link widget images** — Link dropdown results render the target
  doc's `image_field` thumbnail (authed blob fetch, cached object URLs).
- **Report charts** — Script Reports can return a `chart` (object key or
  trailing tuple element) which `query_report.run` passes through; the
  Desk renders Bar/Line/Percentage/Pie/Donut charts (values summed per
  X category) and the Add Chart dialog persists the {type, X, Y} choice
  per user+report via user settings.
- **Custom Report builder dialog** — ReportsPage Customize/Edit
  Customization opens the visual editor over `save_report`: column
  show/hide selection, lookup-column adder (target DocType + field via
  link column, insert-after positioning, clash suffixing), default
  filters JSON; editing an existing Custom Report reloads its saved
  transforms.
- **Form Tour + System Console** — seeded `Form Tour`/`Form Tour Step`
  DocTypes drive a DocForm tour runner (step dialog, field highlight +
  scroll-into-view, optional name step and save-on-complete); the
  `/admin/console` page runs whitelisted methods and sandboxed JS eval
  (admin-gated server-side, `frappe.db` bridge available). Frappe's
  console runs Python; doktype deliberately keeps the JS sandbox.
- **Link create-from-link** — the Link control's `+` button and dropdown
  footer open the shared Quick Entry dialog for the target DocType and
  land the created doc in the field; ineligible targets open the full
  form in a new tab.
- **Kanban board-config persistence** — the kanban group-by field is
  saved per user + DocType through `frappe.model.utils.user_settings`
  (new owner-scoped `User Settings` DocType) and restored on load.
- **Quick Entry dialog** — list Add opens a dialog (Frappe
  `QuickEntryForm` semantics) when the DocType sets `quick_entry`: fields
  are reqd ∨ allow_in_quick_entry (prompt autoname prepends the name
  field; mandatory child Table bails to the full form), with an
  Edit-in-full-page escape. Builder + field-editor toggles shipped.
- **Gallery + Map list views** — `?view=gallery` image-card grid (Image/
  Attach Image field picker, authed blob images, `*` list projection) and
  `?view=map` schematic offline pin plot over Geolocation fields (objects,
  JSON strings and GeoJSON points accepted; no tile server in a single
  binary). Engine now stringifies Geolocation objects on save.
- **Inbox page** — `/admin/inbox` lists ToDo assignments allocated to the
  signed-in user across DocTypes, with Complete; assignments are ToDos in
  doktype, so there is no per-list inbox filter on `_assign`.
- **Files page** — `/admin/files` browser: derived folder tree (from the
  new `File.folder`, default `Home`, `folder` upload param sanitized
  server-side), thumbnail grid, search, upload (button + drag-drop,
  private toggle), Open preview (image/PDF embed), Save (blob download),
  Move to folder (incl. new subfolders), Delete (blob purged).

Recorded backlog from the inventory (not yet built):
visual builders (form/workflow/print-format), custom controls API.