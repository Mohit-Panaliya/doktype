# Frappe Framework basics — mental model, ER diagram, where to start

New to Frappe (or to doktype's parity work)? Start here. This page builds
the framework **bottom-up, in dependency order**: disk layout → Meta →
tables → Document → naming/validation → permissions → APIs → Desk UI →
platform services → customization. Everything below is from the actual
Frappe 16 source (`~/frappe/frappe-framework`, also covered in the
[complete reference](frappe-framework.md)); doktype status pointers go to
the [DocType matrix](doctype-matrix.md), [compatibility map](frappe-compat.md)
and [audit checklist](frappe-checklist.md).

## 1. The one-sentence model

> **A DocType is a table, a form, a list view, a REST resource and a
> permission matrix — all declared in one JSON file — and a Document is a
> row of that table with a lifecycle (insert → save → submit → cancel →
> amend) attached.**

If you understand that sentence, the rest of Frappe is consequences:
Meta describes the table, Document operates on rows, permissions gate
every operation, and the Desk UI is a generic renderer of Meta.

## 2. Anatomy from disk upward

```text
bench/
├── sites/
│   ├── apps.txt                  # which apps this bench has
│   ├── common_site_config.json   # bench-wide config (redis, ports…)
│   └── <site>/                   # one site = one database + config
│       ├── site_config.json      # db credentials, installed apps, flags
│       ├── private/  public/  logs/  locks/
│       └── indexes/  touched_tables.json
└── apps/
    └── <app>/                    # a frappe app (here: the framework itself)
        ├── <app>/
        │   ├── hooks.py          # app definition + extension points
        │   ├── modules.txt       # module names (Core, Desk, Email, …)
        │   ├── core/doctype/     # modules → DocTypes
        │   │   └── user/
        │   │       ├── user.json     # ← the DocType definition (Meta source)
        │   │       ├── user.py       # controller (hooks: validate, on_update…)
        │   │       └── user.js       # Desk form behavior (client scripts)
        │   ├── model/            # Document, Meta, naming, db_query…
        │   ├── desk/             # Desk backend (load, reportview, search)
        │   └── public/js/        # Desk frontend framework (form/list/views)
        └── frappe-bench internals (env, config, Procfile processes)
```

| Layer | On disk | At runtime | Role |
| --- | --- | --- | --- |
| Bench | `bench/apps`, `bench/sites` | processes: web, workers, scheduler, socket.io | the machine room |
| Site | `sites/<site>/site_config.json` | one MariaDB/Postgres DB per site | tenancy unit (doktype: one site per binary, by design) |
| App | `apps/<app>/<app>/hooks.py` | merged hooks + installed-apps list | installable package (ERPNext is an *app*, not the framework) |
| Module | `modules.txt` + `Module Def` doctype | grouping of DocTypes in the sidebar | namespace |
| DocType | `<module>/doctype/<name>/<name>.json` | `tab<DocType>` table + Meta object | table + form + API + permissions in one |

## 3. ER diagram — the core entities and how they connect

Solid boxes are real DocTypes/tables; `App` and `Site` are framework
concepts (installed-apps list, site directory) shown for orientation.
"Loose" references are Frappe's Link-by-name pattern: a field stores the
target DocType name + document name as strings, not a foreign key.

![Frappe core ER diagram: App/Site/Module, DocType with DocField/DocPerm children, customization overlays, Documents with loose references (Version/Comment/File/DocShare), users/roles/permissions, workflow, jobs and email entities](/frappe-er.svg)

<details>
<summary>Mermaid source</summary>

```mermaid
erDiagram
    APP ||--o{ MODULE_DEF : "provides (app_name)"
    SITE ||--o{ DOCTYPE : "instantiates tables for"
    MODULE_DEF ||--o{ DOCTYPE : "groups (module)"
    DOCTYPE ||--o{ DOCFIELD : "children (parentfield=fields)"
    DOCTYPE ||--o{ DOCPERM : "children (permissions)"
    DOCTYPE ||--o{ CUSTOM_FIELD : "customized by (dt)"
    DOCTYPE ||--o{ PROPERTY_SETTER : "overridden by"
    DOCTYPE ||--o{ DOCUMENT_NAMING_RULE : "naming override (v16)"
    DOCTYPE ||--o{ WORKFLOW : "document_type"
    DOCTYPE ||--o{ DOCUMENT : "rows in tab<DocType>"
    DOCTYPE ||--o{ SINGLE_VALUE : "tabSingles rows"
    DOCTYPE }o--|| NAMING_SERIES : "autoname counters (tabSeries)"
    DOCTYPE ||--o{ REPORT : "ref_doctype (optional)"
    DOCTYPE ||--o{ PRINT_FORMAT : "doc_type"
    DOCTYPE ||--o{ NOTIFICATION : "document_type"
    WORKFLOW ||--o{ WORKFLOW_STATE : "states table"
    WORKFLOW ||--o{ WORKFLOW_TRANSITION : "transitions table"
    DOCUMENT ||--o{ DOCUMENT : "child rows (parent/parenttype/idx)"
    DOCUMENT ||--o{ VERSION : "ref_doctype + docname (loose)"
    DOCUMENT ||--o{ COMMENT : "reference_doctype + name (loose)"
    DOCUMENT ||--o{ FILE : "attached_to_doctype/name (loose)"
    DOCUMENT ||--o{ DOCSHARE : "shared doc (loose)"
    USER ||--o{ HAS_ROLE : "child table (Has Role)"
    ROLE ||--o{ HAS_ROLE : "granted via"
    ROLE ||--o{ DOCPERM : "role link"
    USER ||--o{ USER_PERMISSION : "restrictions + defaults"
    DOCTYPE ||--o{ USER_PERMISSION : "allow doctype"
    USER ||--o{ DOCUMENT : "owner"
    SCHEDULED_JOB_TYPE ||--o{ SCHEDULED_JOB_LOG : "runs logged"
    EMAIL_ACCOUNT ||--o{ EMAIL_QUEUE : "sends as"

    APP {
        string app_name PK
        string title
        string version
    }
    SITE {
        string site_name PK
        json installed_apps "list of app names"
        json site_config "db creds, flags"
    }
    MODULE_DEF {
        string module_name PK
        string app_name
        link restrict_to_domain "optional"
    }
    DOCTYPE {
        string name PK "e.g. ToDo"
        string module
        string autoname "hash | field:x | format:… | naming_series:"
        int istable
        int issingle
        int is_submittable
    }
    DOCFIELD {
        string fieldname
        string fieldtype "45 options (see matrix)"
        string label
        int reqd
        int permlevel
        string parent "the DocType name"
        string parentfield "usually: fields"
    }
    DOCPERM {
        link role "Role"
        int permlevel
        int read
        int write
        int create
        int delete
        int submit
        int cancel
        int amend
        int if_owner
    }
    CUSTOM_FIELD {
        link dt "target DocType"
        string fieldname
        string fieldtype
        int is_custom_field "overlay marker"
    }
    PROPERTY_SETTER {
        link doc_type "target DocType"
        string field_name
        string property
        json value
    }
    DOCUMENT_NAMING_RULE {
        link document_type "target DocType"
        string naming_rule "v16 rule select"
        int priority
    }
    NAMING_SERIES {
        string name PK "series prefix key (tabSeries)"
        int current
    }
    DOCUMENT {
        string name PK
        string owner "User"
        datetime creation
        datetime modified
        int docstatus "0 draft · 1 submitted · 2 cancelled"
        string parent "child rows: parent doc"
        string parenttype
        int idx "child row order"
    }
    SINGLE_VALUE {
        string doctype
        string field
        json value "tabSingles rows"
    }
    VERSION {
        string ref_doctype
        string docname
        json data "field diffs (tabVersion)"
    }
    COMMENT {
        string comment_type "Comment/Info/Like/…"
        string reference_doctype
        string reference_name
    }
    FILE {
        string attached_to_doctype
        string attached_to_name
        string file_url
    }
    DOCSHARE {
        string share_doctype
        string share_name
        link user "User (or Role via read_by_role)"
    }
    USER {
        string name PK "email"
        string first_name
        int enabled
    }
    ROLE {
        string name PK
        int disabled
    }
    HAS_ROLE {
        link role "Role"
        string parent "User"
    }
    USER_PERMISSION {
        link user "User"
        link allow "DocType (what the restriction is on)"
        string for_value "allowed value / default"
        int is_default
    }
    WORKFLOW {
        link document_type "DocType"
        int is_active
    }
    WORKFLOW_STATE {
        string workflow_state
        int doc_status
        link parent "Workflow"
    }
    WORKFLOW_TRANSITION {
        link state "from Workflow State"
        link next_state "to Workflow State"
        string action
    }
    SCHEDULED_JOB_TYPE {
        string method "dotted path or cron target"
        string cron_format
        int stopped
    }
    SCHEDULED_JOB_LOG {
        link scheduled_job_type
        string status
    }
    EMAIL_ACCOUNT {
        string email_id
        int default_outgoing
    }
    EMAIL_QUEUE {
        string sender
        string status "Not Sent/Sent/Error"
    }
    NOTIFICATION {
        link document_type "DocType"
        string event "on create/update/…"
    }
    REPORT {
        link ref_doctype "optional"
        string report_type "Query/Report Builder/Script/Custom"
    }
    PRINT_FORMAT {
        link doc_type "DocType"
        string format_data "HTML or Jinja template"
    }
```

</details>

How to read it:

- **Meta is the root.** `DOCTYPE → DOCFIELD/DOCPERM` are child tables
  (rows carry `parent`/`parenttype`/`parentfield`/`idx` — the child-row
  pattern `DOCUMENT → DOCUMENT` uses for every Table field).
- **Documents are generic rows.** `tab<DocType>` isn't drawn per DocType;
  every document carries the standard columns plus one column per DocField.
- **Loose references everywhere:** Version, Comment, File, DocShare point
  at documents by (`ref_doctype`, `name`) string pairs — no FKs, which is
  why rename/delete must cascade manually (checklist §B).
- **Permissions attach at three levels:** `ROLE → DOCPERM` (type-level),
  `USER → USER_PERMISSION` (row-level values), `DOCSHARE` (per-document).

## 4. Dependency map — what depends on what, where to start

![Dependency flowchart: bench/sites/apps through modules and Meta to tables, Document, permissions, APIs, Desk UI and platform services](/frappe-flow-deploy.svg)

<details>
<summary>Mermaid source</summary>

```mermaid
flowchart TD
    A[Bench: sites + apps on disk] --> B[App: hooks.py + modules.txt]
    B --> C[Module Def]
    C --> D[Meta: DocType / DocField / DocPerm JSON]
    D --> E[Table sync: tab&lt;DocType&gt;, tabSingles, tabSeries]
    D --> F[Custom overlay: Custom Field / Property Setter]
    F --> D
    E --> G[Document engine: insert/save/submit/cancel]
    G --> H[Naming: autoname modes + series]
    G --> I[Validation: mandatory, links, fetch_from, depends_on]
    G --> J[Hooks: doc_events, controller methods]
    J --> G
    G --> K[Permissions: has_permission + match conditions]
    E --> K
    K --> L[frappe.db + query layer]
    L --> M[APIs: frappe.client, desk load/reportview/search]
    M --> N[Desk UI: boot, form, list, kanban/calendar/gantt, workspace]
    G --> N
    K --> N
    G --> O[Platform services: jobs, scheduler, email, files, realtime, print, reports]
    O --> G
    P[Patches + bench migrate] --> E
    Q[Website / portal] --> N
```

</details>

**Start order (most important first):**

1. **Meta first.** Everything — tables, forms, APIs, permissions — is a
   projection of DocType JSON. If you can read `doctype.json` fluently
   (fields, permissions, naming, flags), Frappe stops being mysterious.
   *Doktype: `src/doctype.rs` registry + `__doktype_doctype` blob; see
   [DocType matrix](doctype-matrix.md).*
2. **Tables second.** Meta → DDL sync (`tab<DocType>`, child tables,
   `tabSingles`, `tabSeries`). Doktype syncs online at save time.
3. **Document third.** The lifecycle *is* the framework: naming →
   validation → hooks → insert → versioning. Most parity gaps live here
   (see checklist §B).
4. **Permissions fourth**, because they wrap Document *and* queries —
   learn `has_permission` + match conditions before any list endpoint.
5. **APIs fifth** — they are thin: `frappe.client.*`, desk load/search/
   reportview mostly serialize Meta+Document+permissions.
6. **Desk UI sixth** — a generic renderer of Meta (form/list/views are
   generated from the same JSON); read `form.js` lifecycle after the
   backend order makes sense.
7. **Services last** (jobs, email, files, realtime, print, reports) —
   they are Document consumers with their own DocTypes.
8. **Customization/ecosystem anytime after Meta** — the overlay and app
   hooks only make sense once Meta loading is clear.

## 4a. Backtrack: everything starts at DocType

Reverse the arrow: instead of asking "what is the Desk?", ask "what can be
*derived* from a DocType definition?" In the Frappe source this is
measurable — **99 fields** across framework DocTypes are Links to DocType
itself (`Workflow.document_type`, `Webhook.webhook_doctype`,
`Notification.document_type`, `Kanban Board.reference_doctype`,
`Dashboard Chart.document_type`, `Number Card.document_type`,
`Web Form.doc_type`, `Print Format.doc_type`, `Report.ref_doctype`,
`Assignment Rule.document_type`, `Auto Repeat.reference_doctype`,
`Client Script.dt`, `Custom Field.dt`, `Property Setter.doc_type`,
`Server Script.reference_doctype`, `Email Template.reference_doctype`,
`Calendar View.reference_doctype`, `DocType Link.link_doctype`, …),
and `get_meta()` consumers concentrate in `desk/` (form load, reportview,
search), `model/`, `website/` and `printing/`. Doktype mirrors this: 26
source files consume the registry — every derived surface below already
reads Meta rather than per-DocType code, which is exactly why OpenAPI,
MCP tools and bundles came almost free.

![Backtrack flowchart rooted at DocType: Meta fanning out to tables, Document, permissions, APIs, Desk surfaces and generated integrations](/frappe-flow-backtrack.svg)

<details>
<summary>Mermaid source</summary>

```mermaid
flowchart LR
    DT["DocType JSON<br/>the root definition"]
    DT --> META["Meta<br/>+ custom overlay"]
    META --> TABLE["tab tables<br/>DDL sync"]
    META --> DOC["Document lifecycle<br/>naming · validation · hooks"]
    META --> PERM["Permissions<br/>DocPerm + query conditions"]
    META --> API["REST + desk APIs"]
    META --> FORM["Desk form<br/>controls from DocFields"]
    META --> LIST["List · Kanban · Calendar · Gantt · Tree"]
    META --> SEARCH["Link + global search"]
    META --> PRINT["Print formats"]
    META --> REPORT["Reports (ref_doctype)"]
    META --> NOTIF["Notifications / Webhooks"]
    META --> WF["Workflow (document_type)"]
    META --> WEB["Web forms / portal"]
    META --> GEN["Doktype-generated: OpenAPI · TS client · MCP · bundles"]
    TABLE --> DOC
    DOC --> API
    PERM --> API
    PERM --> FORM
    DOC --> SVC["Jobs · Email · Files · Realtime"]
```

</details>

Which subsystem depends on DocType, and how much of it we get for free:

| Subsystem | Depends on DocType via | Doktype today |
| --- | --- | --- |
| Meta + storage | the definition itself | ✅ registry + JSON-blob meta store |
| Tables/DDL | DocFields → columns; istable/issingle | ✅ `ensure_table`, online ALTER |
| Document lifecycle | fields, autoname, permissions | ✅ core; hook *layer* differs (checklist §B) |
| Naming | `autoname`/`naming_series` + Naming Rule doctype | 🟡 modes partial (autoincrement/UUID/prompt) |
| Validation/links/fetch | DocField props (`fetch_from`, `link_filters`, …) | 🟡 fetch-if-empty only; filters not enforced |
| Permissions (core bits) | DocPerm rows | ✅ read/write/create/delete/submit/cancel/amend/share |
| Query protection | meta + perms + user perms + shares | ✅ list conditions; permission-query hook ❌ |
| REST + desk APIs | meta-driven endpoints | ✅ (derived) |
| Desk form | DocFields → controls, `depends_on` eval | ✅ controls; client scripts ❌ |
| Desk list + views | fields (status/date/parent for board/calendar/tree) | 🟡 list ✅; kanban/calendar/gantt/tree ❌ |
| Link + global search | Link fields, `search_fields`, `title_field`, `image_field` | 🟡 search ✅; filters/images partial |
| Print | `Print Format.doc_type`, field bindings | 🟡 Typst ✅; HTML/Letter Head ❌ |
| Reports | `Report.ref_doctype` | 🟡 Query ✅; builder/script ❌ |
| Workflow | `Workflow.document_type` + states/transitions tables | ✅ transitions engine |
| Notifications/webhooks | `Notification/Webhook.document_type` on document events | 🟡 assignment emails ✅; rules/webhooks ❌ (needs engine hooks first) |
| Jobs/scheduler | mostly independent (method strings, cron) | ✅ Scheduled Job Type + RQ tick |
| Email/files/realtime | loose `reference_doctype` + name | 🟡 queue/files/SSE ✅; templates/dedup ❌ |
| Custom overlay | `Custom Field.dt`, `Property Setter.doc_type` | ❌ (Meta-layer build) |
| Virtual/tree kinds | `is_virtual`, `is_tree` + `nsm_parent_field` | ❌ semantics (parsed only) |
| Web forms/portal | `Web Form.doc_type`, `has_web_view`/`route` | ❌ (static + lite API DIY today) |

**Efficient build order = topological order over this graph** (full detail
in the [checklist](frappe-checklist.md#suggested-order)):

- **Tier 0 — done:** Meta storage, table sync, document CRUD, core
  permissions, basic Desk, REST/desk APIs, OpenAPI/MCP/bundles (all
  registry-derived proofs).
- **Tier 1 — engine correctness — ✅ done (2026-12-15):** hooks in
  `document_service` (+ naming timing, `"*"` wildcard), optimistic
  locking, rename cascades, delete link-guard/force, DocPerm bit gates +
  select-only access, `fetch_from` modes + `validate_link_and_fetch` +
  Desk fetch prompt, `link_filters` + `link_query` hook, naming modes
  (autoincrement/UUID/prompt dialog/Document Naming Rule), masking,
  internal save flags, `permission_query_conditions` hook, print
  draft/cancelled gate. Everything below sits on this.
- **Tier 2 — meta-derived surfaces (cheapest parity per effort):**
  kanban/calendar/gantt/tree list views, Workspace rendering, Dashboard
  Chart/Number Card aggregation, DocType Action buttons, Web Form engine —
  each is a renderer over existing Meta + list APIs, no new storage model.
- **Tier 3 — services depth:** notification rules + webhooks (on Tier-1
  engine hooks), email templates/accounts, print-pipeline decision,
  report builder/script reports, file dedup/thumbnails, `frappe.db.*`
  script APIs (the sync-sandbox/async-DB bridge is the blocker).
- **Tier 1.5 — DocType-engine identity (before remaining Tier 2):**
  Custom Field/Property Setter overlay ✅ shipped; virtual DocTypes,
  nested-set maintenance, length/precision/password semantics,
  Module Def validation, DocType Action execution next.
- **Tier 4 — ecosystem:** Customize Form UI, patches/bundle lifecycle,
  portal engine, translations, multi-site (only if strategy changes).

Rule of thumb for every new feature: **if it can be derived from the
registry/Meta, generate it — never hand-code per-DocType logic.** That is
how Frappe itself stays small, and why Tier 2 is mostly rendering work.

## 5. Core concepts in dependency order

### 5.1 Sites, apps, modules (the packaging layer)

A **bench** holds `apps/` (installable packages) and `sites/` (tenancies).
An **app** is a folder `<app>/<app>/` with `hooks.py` (metadata + every
extension point), `modules.txt` (its Module Defs), and per-module
`doctype/` folders. A **site** picks installed apps (`sites/apps.txt` +
per-site `site.json`), gets its own database, and resolves hooks from all
installed apps merged. Frappe itself is the `frappe` app; ERPNext is
another app on top — which is why this site documents the framework only.

### 5.2 Meta: DocType / DocField / DocPerm

`frappe/model/meta.py` loads a DocType's JSON into a Meta object and
merges DB customizations (Custom Fields appended, Property Setters
overriding field properties) — see [DocType matrix](doctype-matrix.md)
for every property. Child tables (`fields`, `permissions`) are stored as
child rows (`tabDocField`, `tabDocPerm`) keyed by `parent`.

### 5.3 Tables & sync

Inbox: `sync_for`/`import_file` writes JSON files to `tab<DocType>`
DDL (MariaDB/Postgres). Singles use `tabSingles`; naming counters use
`tabSeries`. Doktype instead syncs online (ALTER at DocType save) and
stores meta as a JSON blob — same shape, different sync timing.

### 5.4 Document lifecycle

`frappe/model/document.py`: insert = `check_if_latest` → `_validate_links`
→ `before_insert` → `set_new_name` → permlevel check →
`run_before_save_methods` (`validate` + `before_save`) → `_validate`
(mandatory/links/selects/fetch) → insert → `after_insert` →
`run_post_save_methods` (`on_update`). Submit/cancel add docstatus
transitions; amend creates a new draft from a cancelled doc; delete goes
through `delete_doc` (references, dynamic links, versions, files).
Hooks fire **inside** Document for every entry point — the single most
important behavioral fact for parity (checklist §B).

### 5.5 Naming

`frappe/model/naming.py:set_new_name`: amended suffix → autoincrement
(DB sequence) → `UUID` (uuid7, validated) → single (name = doctype) →
Document Naming Rule (v16) → controller `autoname()` → `autoname`
property (`field:`, `naming_series:`, `prompt` dialog, `format:` with
`.YYYY.` tokens and `#` series runs, legacy fieldname) → hash fallback.

### 5.6 Validation, links, fetch

Server (`document.py`): mandatory (`_validate_mandatory:1459`, reqd
fields incl. child rows), link existence + cancelled-link warnings,
select enums, fetch_from applied during link validation (overwrite
unless `fetch_if_empty`), dynamic-link target from a sibling field.
Client (`form.js` + controls): `depends_on`/`mandatory_depends_on`/
`read_only_depends_on` expression evaluation, link widget
(`search_link` + `link_filters` + fetch prompt via
`validate_link_and_fetch`), grid editing.

### 5.7 Permissions & query protection

`has_permission` (`permissions.py:81`) = DocPerm role check (incl.
permlevel) + `if_owner` + shares + user-permission match conditions
injected into list SQL (`db_query.py:build_match_conditions:1048`),
incl. the select-only → shared-docs-only path. `frappe.db.get_list`
applies all of it; `get_all` bypasses (internal).

### 5.8 APIs & Desk UI

Whitelisted RPC: `frappe.client.*` (get/insert/set_value/submit/…),
`desk/form/load.py` (boot, getdoc/getdoctype/get_docinfo — comments,
versions, assignments, attachments, milestones), `desk/reportview.py`
(list/report queries), `desk/search.py` (link search). The Desk SPA
(`public/js/frappe/`) renders everything from Meta: form lifecycle
(`before_load`→`onload`→field triggers→client validate→save), list view
with filters/group-by, kanban/calendar/gantt/tree views, Workspace home,
dashboard charts/number cards, global search.

### 5.9 Platform services

RQ job queues (short/default/long) + `Scheduled Job Type` cron tick;
Email Queue/Account/Template + Notification rules; File doctype with
dedup/thumbnails; socket.io realtime (`doc_update`, notifications,
progress); HTML print formats (wkhtmltopdf) + Letter Head; Query/Script/
Custom reports; Data Import wizard; fixtures sync. Each is mostly
DocTypes + a queue/tick on top of Document — learn them last.

### 5.10 Customization & ecosystem

Custom Field / Property Setter / Custom DocPerm overlays (Meta load),
app `hooks.py` (doc_events, scheduler_events, permission queries,
route rules…), patches (one-shot `patches.txt` migrations tracked in
`tabPatch Log`), Virtual DocTypes (controller-backed, no table),
nested-set trees, website/portal rendering, translations. Doktype status
per item: [audit checklist](frappe-checklist.md).

## 6. Reading path (in dependency order)

**To understand Frappe:** `hooks.py` → `modules.txt` →
`core/doctype/user/user.json` (a real DocType end-to-end) →
`core/doctype/doctype/doctype.json` + `docfield.json` (the Meta schema) →
`model/meta.py` → `model/naming.py` → `model/document.py` (insert/save) →
`permissions.py` → `model/db_query.py` → `client.py` →
`desk/form/load.py` → `public/js/frappe/form/form.js` →
`public/js/frappe/list/list_view.js`.

**To implement parity in doktype** (checklist order): engine hooks +
naming timing → optimistic locking → rename/delete cascades → DocPerm
bit enforcement → fetch/link-filter semantics → custom overlay →
Desk views (kanban/calendar/workspace) → services polish.

## 7. Glossary

| Term | Meaning |
| --- | --- |
| Bench | Directory holding apps + sites + env (the dev machine room) |
| Site | One tenancy: own DB, config, files; `sites/<site>/` |
| App | Installable package (`hooks.py`, modules, DocTypes) |
| Module | Grouping of DocTypes inside an app (`Module Def`) |
| DocType | Table + form + list + API + permissions defined in one JSON |
| Meta | The runtime object built from a DocType definition |
| DocField / DocPerm | Child-table rows: a field / a permission row |
| Document | A row of `tab<DocType>` with lifecycle behavior |
| Single | DocType with exactly one document (`tabSingles`) |
| Child table | `istable` DocType whose rows hang off a parent doc |
| Virtual DocType | Controller-backed DocType with no table |
| Hook | App-declared extension point (`doc_events`, scheduler, …) |
| Patch | One-shot migration script tracked in `tabPatch Log` |
| Workspace | Desk home page definition (shortcuts/charts/cards) |
