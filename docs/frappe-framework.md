# Frappe Framework — complete reference

Generated from a pristine clone of `frappe/frappe` branch `version-16`
**16.66.0** (commit `e3c5247`) downloaded 2026-12-15 for comparison
against doktype. This page documents the framework itself — every module,
every DocType, the engine, permissions, naming, and the Desk UI — as the
reference for [Frappe compatibility](frappe-compat.md),
[DocType matrix](doctype-matrix.md) and the [audit checklist](frappe-checklist.md).
Scope note: this is the **framework** (`frappe/frappe`) only. ERPNext,
HRMS and other apps are separate codebases built *on* this framework and
are deliberately out of scope here.

> Regenerate inventories after re-cloning: the module/DocType/API tables
> below are extracted from the source tree; narrative sections summarize
> the code paths cited. Your bench copy at
> `~/frappe/frappe-bench/apps/frappe` was 16.62.0 (`3a3434b`) when checked;
> 1,314 files differ from this 16.66.0 clone (patch drift).

## 1. What Frappe Framework is

Frappe is a full-stack, metadata-driven web framework (Python + MariaDB/
PostgreSQL + Redis + Node socket.io, "Full stack web framework with Python,
Javascript, MariaDB, Redis, Node" — `frappe/hooks.py`). Applications are
defined as **DocTypes**: database tables, forms, lists, reports and
permissions generated from metadata (`frappe/core/doctype/doctype/`),
so business apps (ERPNext etc.) are mostly DocTypes + controllers + hooks
on top of this core.

Runtime processes (bench `Procfile`): web (gunicorn/werkzeug via
`frappe/app.py`), background workers (RQ, multiple queues), scheduler,
socket.io (Node realtime), Redis (cache + queue + realtime pub/sub).

Request lifecycle, condensed: HTTP → `frappe/app.py` WSGI →
`frappe/handler.py` executes whitelisted methods → auth/session →
`Document` objects (`frappe/model/document.py`) over the database layer
(`frappe/database/`) → JSON envelope with `_server_messages`; Desk SPA
(`frappe/public/js/`, built by esbuild into `sites/assets`) drives
`/desk` forms/lists via `desk/form/load.py` + `desk/reportview.py`.

## 2. Repository layout (framework package `frappe/`)

Top-level areas: `api`, `automation`, `automation_engine`, `build`, `change_log`, `commands`, `contacts`, `core`, `custom`, `data`, `database`, `desk`, `desktop_icon`, `dock`, `email`, `flow`, `geo`, `gettext`, `integrations`, `locale`, `mcp`, `model`, `modules`, `patches`, `printing`, `public`, `pulse`, `query_builder`, `realtime`, `search`, `studio`, `system`, `templates`, `test_module`, `testing`, `tests`, `types`, `users`, `utils`, `website`, `workflow`, `www`.

Key files: `frappe/__init__.py` (public API + hooks loading),
`frappe/hooks.py` (framework hook defaults), `frappe/model/` (Document,
Meta, DB query, naming, rename/delete), `frappe/database/` (backends:
database, db_manager, operator_map, query, schema, sequence, utils), `frappe/auth.py`, `frappe/permissions.py`,
`frappe/core/` (User/Role/Session/DocType system doctypes),
`frappe/desk/` (Desk UI backend: form load, reportview, search, calendar/
kanban/gantt/tree views), `frappe/public/js/` (Desk frontend),
`frappe/website/` (portal/website rendering), `frappe/email/`,
`frappe/printing/`, `frappe/automation/` (workflow/schedules removed to
workflow module in part), `frappe/integrations/`, `frappe/custom/`
(customization overlay), `frappe/commands/` (bench commands),
`frappe/tests/` (121 test files at top level).

## 3. Modules and their DocTypes

| Module | DocTypes | Sub-areas |
| --- | --- | --- |
| `automation` | 16 | sidebar, workspace |
| `contacts` | 7 | report, sidebar |
| `core` | 108 | api, dashboard_chart, number_card, page, permission_type, report, web_form |
| `custom` | 7 | fixtures, report |
| `desk` | 69 | dashboard_chart, doctype_settings, form, number_card, page, report, sidebar_item_type |
| `email` | 17 | assets, page, sidebar, workspace |
| `flow` | 20 | api, assistant, commands, daemon, knowledge, lib, memory, sidebar, templates, tools, triggers, utils, workspace |
| `geo` | 2 | report, sidebar |
| `integrations` | 24 | frappe_providers, sidebar, workspace |
| `printing` | 8 | page, print_style, sidebar, workspace |
| `studio` | 7 | commands, sidebar |
| `website` | 39 | css, dashboard_chart, js, number_card, page_renderers, report, sidebar, web_form, web_template, website_components, website_theme, workspace |
| `workflow` | 9 | page, sidebar |

Total DocType definition files (incl. child/single): **333**.

## 4. Complete DocType index

Generated from every `**/doctype/<name>/<name>.json`. Flags: ● = set
(`istable` child table · `issingle` single · `is_submittable` docstatus
lifecycle applies).

| DocType | Module | Child | Single | Submittable |
| --- | --- | --- | --- | --- |
| Assignment Rule | Automation |  |  |  |
| Assignment Rule Day | Automation | ● |  |  |
| Assignment Rule User | Automation | ● |  |  |
| Auto Repeat | Automation |  |  |  |
| Auto Repeat Day | Automation | ● |  |  |
| Auto Repeat User | Automation | ● |  |  |
| Automation Action | Automation | ● |  |  |
| Automation Event Subscription | Automation |  |  |  |
| Automation Flow | Automation |  |  |  |
| Automation Run | Automation |  |  |  |
| Automation Run Step | Automation | ● |  |  |
| Automation Settings | Automation |  | ● |  |
| Automation Trigger Queue | Automation |  |  |  |
| Milestone | Automation |  |  |  |
| Milestone Tracker | Automation |  |  |  |
| Reminder | Automation |  |  |  |
| Address | Contacts |  |  |  |
| Address Template | Contacts |  |  |  |
| Contact | Contacts |  |  |  |
| Contact Email | Contacts | ● |  |  |
| Contact Phone | Contacts | ● |  |  |
| Gender | Contacts |  |  |  |
| Salutation | Contacts |  |  |  |
| API Request Log | Core |  |  |  |
| Access Log | Core |  |  |  |
| Activity Log | Core |  |  |  |
| Amended Document Naming Settings | Core | ● |  |  |
| Attachment Queue | Core |  |  |  |
| Audit Trail | Core |  | ● |  |
| Block Module | Core | ● |  |  |
| Comment | Core |  |  |  |
| Communication | Core |  |  |  |
| Communication Link | Core | ● |  |  |
| Custom DocPerm | Core |  |  |  |
| Custom Icon | Core |  |  |  |
| Custom Role | Core |  |  |  |
| Data Export | Core |  | ● |  |
| Data Import | Core |  |  |  |
| Data Import Log | Core |  |  |  |
| Data Import Skipped Row | Core | ● |  |  |
| Data Import Value Mapping | Core | ● |  |  |
| DefaultValue | Core | ● |  |  |
| Deleted Document | Core |  |  |  |
| DocField | Core | ● |  |  |
| DocPerm | Core | ● |  |  |
| DocShare | Core |  |  |  |
| DocType | Core |  |  |  |
| DocType Action | Core | ● |  |  |
| DocType Link | Core | ● |  |  |
| DocType Settings Map | Core |  |  |  |
| DocType Settings Map Item | Core | ● |  |  |
| DocType State | Core | ● |  |  |
| Doctype To Sync | Core | ● |  |  |
| Document Naming Rule | Core |  |  |  |
| Document Naming Rule Condition | Core | ● |  |  |
| Document Naming Settings | Core |  | ● |  |
| Document Share Key | Core |  |  |  |
| Domain | Core |  |  |  |
| Domain Settings | Core |  | ● |  |
| DuckDB Sync | Core |  |  | ● |
| DuckDB Sync Item | Core | ● |  |  |
| Dynamic Link | Core | ● |  |  |
| Error Log | Core |  |  |  |
| File | Core |  |  |  |
| Has Domain | Core | ● |  |  |
| Has Role | Core | ● |  |  |
| Installed Application | Core | ● |  |  |
| Installed Applications | Core |  | ● |  |
| Language | Core |  |  |  |
| Log Setting User | Core | ● |  |  |
| Log Settings | Core |  | ● |  |
| Logs To Clear | Core | ● |  |  |
| MCP Access Role | Core | ● |  |  |
| Module Def | Core |  |  |  |
| Module Profile | Core |  |  |  |
| Navbar Item | Core | ● |  |  |
| Navbar Settings | Core |  | ● |  |
| Package | Core |  |  |  |
| Package Import | Core |  |  |  |
| Package Release | Core |  |  |  |
| Page | Core |  |  |  |
| Patch Log | Core |  |  |  |
| Permission Inspector | Core |  | ● |  |
| Permission Log | Core |  |  |  |
| Permission Type | Core |  |  |  |
| Prepared Report | Core |  |  |  |
| RQ Job | Core |  |  |  |
| RQ Worker | Core |  |  |  |
| Recorder | Core |  |  |  |
| Recorder Event | Core | ● |  |  |
| Recorder Query | Core | ● |  |  |
| Recorder Suggested Index | Core | ● |  |  |
| Report | Core |  |  |  |
| Report Column | Core | ● |  |  |
| Report Filter | Core | ● |  |  |
| Role | Core |  |  |  |
| Role Permission for Page and Report | Core |  | ● |  |
| Role Profile | Core |  |  |  |
| SMS Log | Core |  |  |  |
| SMS Parameter | Core | ● |  |  |
| SMS Settings | Core |  | ● |  |
| Scheduled Job Log | Core |  |  |  |
| Scheduled Job Type | Core |  |  |  |
| Scheduler Event | Core |  |  |  |
| Security Settings | Core |  | ● |  |
| Security Settings Contact | Core | ● |  |  |
| Security Settings Language | Core | ● |  |  |
| Server Script | Core |  |  |  |
| Session Default | Core | ● |  |  |
| Session Default Settings | Core |  | ● |  |
| Submission Queue | Core |  |  |  |
| Success Action | Core |  |  |  |
| System Settings | Core |  | ● |  |
| Translation | Core |  |  |  |
| User | Core |  |  |  |
| User Document Type | Core | ● |  |  |
| User Email | Core | ● |  |  |
| User Group | Core |  |  |  |
| User Group Member | Core | ● |  |  |
| User Invitation | Core |  |  |  |
| User Permission | Core |  |  |  |
| User Role | Core | ● |  |  |
| User Role Profile | Core | ● |  |  |
| User Select Document Type | Core | ● |  |  |
| User Session Display | Core | ● |  |  |
| User Social Login | Core | ● |  |  |
| User Type | Core |  |  |  |
| User Type Module | Core | ● |  |  |
| User Workspaces | Core | ● |  |  |
| Version | Core |  |  |  |
| View Log | Core |  |  |  |
| Client Script | Custom |  |  |  |
| Custom Field | Custom |  |  |  |
| Customize Form | Custom |  | ● |  |
| Customize Form Field | Custom | ● |  |  |
| DocType Layout | Custom |  |  |  |
| DocType Layout Field | Custom | ● |  |  |
| Property Setter | Custom |  |  |  |
| Bulk Update | Desk |  | ● |  |
| Calendar View | Desk |  |  |  |
| Console Log | Desk |  |  |  |
| Custom HTML Block | Desk |  |  |  |
| Custom Sidebar | Desk |  |  |  |
| Custom Workspace | Desk |  |  |  |
| Dashboard | Desk |  |  |  |
| Dashboard Chart | Desk |  |  |  |
| Dashboard Chart Field | Desk | ● |  |  |
| Dashboard Chart Link | Desk | ● |  |  |
| Dashboard Chart Source | Desk |  |  |  |
| Dashboard Settings | Desk |  |  |  |
| Desktop Icon | Desk |  |  |  |
| Desktop Layout | Desk |  |  |  |
| Desktop Settings | Desk |  | ● |  |
| Dock | Desk |  |  |  |
| Dock Item | Desk | ● |  |  |
| Event | Desk |  |  |  |
| Event Notifications | Desk | ● |  |  |
| Event Participants | Desk | ● |  |  |
| Form Tour | Desk |  |  |  |
| Form Tour Step | Desk | ● |  |  |
| Global Search DocType | Desk | ● |  |  |
| Global Search Settings | Desk |  | ● |  |
| Kanban Board | Desk |  |  |  |
| Kanban Board Column | Desk | ● |  |  |
| Kanban Board Field | Desk | ● |  |  |
| Kanban Board Group Field | Desk | ● |  |  |
| List Filter | Desk |  |  |  |
| List View Settings | Desk |  |  |  |
| Module Onboarding | Desk |  |  |  |
| Note | Desk |  |  |  |
| Note Seen By | Desk | ● |  |  |
| Notification Log | Desk |  |  |  |
| Notification Settings | Desk |  |  |  |
| Notification Subscribed Document | Desk | ● |  |  |
| Notification Type | Desk |  |  |  |
| Notification Type Preference | Desk | ● |  |  |
| Number Card | Desk |  |  |  |
| Number Card Link | Desk | ● |  |  |
| Onboarding Permission | Desk | ● |  |  |
| Onboarding Step | Desk |  |  |  |
| Onboarding Step Map | Desk | ● |  |  |
| Route History | Desk |  |  |  |
| Sidebar | Desk |  |  |  |
| Sidebar Allowed Item Type | Desk | ● |  |  |
| Sidebar Item | Desk | ● |  |  |
| Sidebar Item Group | Desk |  |  |  |
| Sidebar Item Group Link | Desk | ● |  |  |
| Sidebar Item Type | Desk |  |  |  |
| System Console | Desk |  | ● |  |
| System Health Report | Desk |  | ● |  |
| System Health Report Errors | Desk | ● |  |  |
| System Health Report Failing Jobs | Desk | ● |  |  |
| System Health Report Queue | Desk | ● |  |  |
| System Health Report Tables | Desk | ● |  |  |
| System Health Report Workers | Desk | ● |  |  |
| Tag | Desk |  |  |  |
| Tag Link | Desk |  |  |  |
| ToDo | Desk |  |  |  |
| Workspace | Desk |  |  |  |
| Workspace Chart | Desk | ● |  |  |
| Workspace Custom Block | Desk | ● |  |  |
| Workspace Link | Desk | ● |  |  |
| Workspace Number Card | Desk | ● |  |  |
| Workspace Quick List | Desk | ● |  |  |
| Workspace Shortcut | Desk | ● |  |  |
| Workspace Sidebar | Desk |  |  |  |
| Workspace Sidebar Item | Desk | ● |  |  |
| Auto Email Report | Email |  |  |  |
| Document Follow | Email |  |  |  |
| Email Account | Email |  |  |  |
| Email Domain | Email |  |  |  |
| Email Flag Queue | Email |  |  |  |
| Email Group | Email |  |  |  |
| Email Group Member | Email |  |  |  |
| Email Queue | Email |  |  |  |
| Email Queue Recipient | Email | ● |  |  |
| Email Rule | Email |  |  |  |
| Email Template | Email |  |  |  |
| Email Unsubscribe | Email |  |  |  |
| IMAP Folder | Email | ● |  |  |
| Notification | Email |  |  |  |
| Notification Recipient | Email | ● |  |  |
| Reply To Address | Email | ● |  |  |
| Unhandled Email | Email |  |  |  |
| Flow Agent | Flow |  |  |  |
| Flow Agent Knowledge Base | Flow | ● |  |  |
| Flow Agent Memory | Flow |  |  |  |
| Flow Agent Skill | Flow | ● |  |  |
| Flow Agent Sub Agent | Flow | ● |  |  |
| Flow Agent Tool | Flow | ● |  |  |
| Flow Knowledge Base | Flow |  |  |  |
| Flow Knowledge Chunk | Flow |  |  |  |
| Flow Knowledge Settings | Flow |  | ● |  |
| Flow Knowledge Source | Flow |  |  |  |
| Flow Model | Flow |  |  |  |
| Flow Provider | Flow |  |  |  |
| Flow Run | Flow |  |  |  |
| Flow Session | Flow |  |  |  |
| Flow Session Attachment | Flow | ● |  |  |
| Flow Session Message | Flow | ● |  |  |
| Flow Settings | Flow |  | ● |  |
| Flow Skill | Flow |  |  |  |
| Flow Tool | Flow |  |  |  |
| Flow Trigger | Flow |  |  |  |
| Country | Geo |  |  |  |
| Currency | Geo |  |  |  |
| Connected App | Integrations |  |  |  |
| Geolocation Settings | Integrations |  | ● |  |
| Google Calendar | Integrations |  |  |  |
| Google Contacts | Integrations |  |  |  |
| Google Settings | Integrations |  | ● |  |
| Integration Request | Integrations |  |  |  |
| LDAP Group Mapping | Integrations | ● |  |  |
| LDAP Settings | Integrations |  | ● |  |
| OAuth Authorization Code | Integrations |  |  |  |
| OAuth Bearer Token | Integrations |  |  |  |
| OAuth Client | Integrations |  |  |  |
| OAuth Client Role | Integrations | ● |  |  |
| OAuth Provider Settings | Integrations |  | ● |  |
| OAuth Scope | Integrations | ● |  |  |
| OAuth Settings | Integrations |  | ● |  |
| Push Notification Settings | Integrations |  | ● |  |
| Query Parameters | Integrations | ● |  |  |
| Slack Webhook URL | Integrations |  |  |  |
| Social Login Key | Integrations |  |  |  |
| Token Cache | Integrations |  |  |  |
| Webhook | Integrations |  |  |  |
| Webhook Data | Integrations | ● |  |  |
| Webhook Header | Integrations | ● |  |  |
| Webhook Request Log | Integrations |  |  |  |
| Letter Head | Printing |  |  |  |
| Network Printer Settings | Printing |  |  |  |
| Print Format | Printing |  |  |  |
| Print Format Field Template | Printing |  |  |  |
| Print Format Snippet | Printing |  |  |  |
| Print Heading | Printing |  |  |  |
| Print Settings | Printing |  | ● |  |
| Print Style | Printing |  |  |  |
| Studio App | Studio |  |  |  |
| Studio App File | Studio |  |  |  |
| Studio Component | Studio |  |  |  |
| Studio Component Input | Studio | ● |  |  |
| Studio Page | Studio |  |  |  |
| Studio Page Resource | Studio | ● |  |  |
| Studio Page Variable | Studio | ● |  |  |
| About Us Settings | Website |  | ● |  |
| About Us Team Member | Website | ● |  |  |
| Color | Website |  |  |  |
| Company History | Website | ● |  |  |
| Contact Us Settings | Website |  | ● |  |
| Discussion Reply | Website |  |  |  |
| Discussion Topic | Website |  |  |  |
| Help Article | Website |  |  |  |
| Help Category | Website |  |  |  |
| Personal Data Deletion Request | Website |  |  |  |
| Personal Data Deletion Step | Website | ● |  |  |
| Personal Data Download Request | Website |  |  |  |
| Portal Menu Item | Website | ● |  |  |
| Portal Settings | Website |  | ● |  |
| Social Link Settings | Website | ● |  |  |
| Top Bar Item | Website | ● |  |  |
| UTM Campaign | Website |  |  |  |
| UTM Medium | Website |  |  |  |
| UTM Source | Website |  |  |  |
| Web Form | Website |  |  |  |
| Web Form Field | Website | ● |  |  |
| Web Form List Column | Website | ● |  |  |
| Web Form Request | Website |  |  |  |
| Web Page | Website |  |  |  |
| Web Page Block | Website | ● |  |  |
| Web Page View | Website |  |  |  |
| Web Template | Website |  |  |  |
| Web Template Field | Website | ● |  |  |
| Website Meta Tag | Website | ● |  |  |
| Website Route Meta | Website |  |  |  |
| Website Route Redirect | Website | ● |  |  |
| Website Script | Website |  | ● |  |
| Website Settings | Website |  | ● |  |
| Website Sidebar | Website |  |  |  |
| Website Sidebar Item | Website | ● |  |  |
| Website Slideshow | Website |  |  |  |
| Website Slideshow Item | Website | ● |  |  |
| Website Theme | Website |  |  |  |
| Website Theme Ignore App | Website | ● |  |  |
| Workflow | Workflow |  |  |  |
| Workflow Action | Workflow |  |  |  |
| Workflow Action Master | Workflow |  |  |  |
| Workflow Action Permitted Role | Workflow | ● |  |  |
| Workflow Document State | Workflow | ● |  |  |
| Workflow State | Workflow |  |  |  |
| Workflow Transition | Workflow | ● |  |  |
| Workflow Transition Task | Workflow | ● |  |  |
| Workflow Transition Tasks | Workflow |  |  |  |

## 5. DocType system

- **Meta** (`frappe/model/meta.py`): `load_from_db` → `process()` merges
  Custom Fields (`add_custom_fields`) and Property Setters over the JSON
  definition; tables sync via `bench migrate` (`sync_for`/`import`).
- **Properties**: property-by-property comparison lives in
  [DocType matrix](doctype-matrix.md) (DocType/DocField/DocPerm).
- **Field types** (45 options in `docfield.json`): Autocomplete, Attach, Attach Image, Attachment Gallery, Barcode, Button, Check, Code, Color, Column Break, Currency, Data, Date, Datetime, Duration, Dynamic Link, Float, Fold, Geolocation, Heading, HTML, HTML Editor, Icon, Image, Int, JSON, Link, Long Text, Markdown Editor, Password, Percent, Phone, Read Only, Rating, Section Break, Select, Signature, Small Text, Tab Break, Table, Table MultiSelect, Text, Text Editor, Time, Vue Component.
  Engine-validated types, stored-as-text types and layout types are
  tabulated in [Frappe compatibility](frappe-compat.md#field-types).
- **Naming** (`frappe/model/naming.py:set_new_name`): before_naming →
  amended suffix → autoincrement (DB sequence) → `UUID` (uuid7) →
  issingle → v16 Naming Rule doctype → controller `autoname()` →
  `autoname` property (`field:` / `naming_series:` / `prompt` client
  dialog / `format:` with `{.YYYY.}` tokens + `#` series / legacy
  fieldname) → hash fallback; counters in `tabSeries`.
- **Virtual & tree**: `is_virtual` doctypes run through controller
  classes instead of tables; `is_tree` + `nsm_parent_field` maintain
  nested-set `lft`/`rgt` (`frappe/utils/nestedset.py`).

## 6. Document lifecycle & hooks

`Document.insert` (`model/document.py:676`): `check_if_latest`
(optimistic locking on `modified`) → `_validate_links` →
`before_insert` → `set_new_name` → parent-in-children →
permlevel validation → `run_before_save_methods` (`validate` +
`before_save` doc_events) → `_validate` (mandatory, links, selects,
fetch_from) → insert parent+children → `after_insert` →
amended-from handling + attachment copy → `run_post_save_methods`
(`on_update`, submit/cancel variants). App hooks merge from every
installed app's `hooks.py` (`doc_events` incl. `"*"` wildcard).

Doktype today: hooks run at the REST controller layer, naming inside the
service, no optimistic locking — see the
[checklist](frappe-checklist.md#document-lifecycle--hooks-p0).

## 7. Permissions & security

`frappe/permissions.py`: `has_permission` layers role DocPerms
(read/write/create/delete/submit/cancel/amend/report/export/import/
print/email/share/select/mask), permlevel field access, `if_owner`,
shares, user-permission match conditions (`db_query.py:1048
build_match_conditions`, incl. select-only → shared-docs-only lists) and
app `permission_query_conditions` hooks (`db_query.py:1180`).
Sessions (`sid`), CSRF tokens, API keys (`token key:secret`), password
policy/lockout (`frappe/auth.py`), guest access and website permissions
(`has_website_permission`, `__init__.py:655`) complete the surface.

## 8. Database & query layer

Backends in `frappe/database/`: database, db_manager, operator_map, query, schema, sequence, utils. `DatabaseQuery`
(`model/db_query.py`) builds permission-aware list SQL (match conditions,
owner constraint, user permissions, group-by validation in
`desk/reportview.py`). `frappe.db` exposes `get_value/set_value/get_list`
(permission-filtered) vs `get_all` (unfiltered, internal), `sql` (raw),
transactions with retry on deadlock. Rename/delete cascade through
`model/rename_doc.py` / `model/delete_doc.py` (link fields, dynamic
links, references).

## 9. Desk UI (the `/desk` frontend)

Frontend source: `frappe/public/js/frappe/` — areas: build_events, color_picker, data_import, doctype, file_uploader, form, icon_picker, list, model, phone_picker, scanner, ui, utils, views, web_form, widgets.
Form lifecycle (`form/form.js`): `before_load` → server `run_onload`
(`desk/form/load.py:413`) → `onload` → field-change triggers via
`script_manager.trigger(fieldname)` → client `validate`/`before_save`
scripts → save → refresh. List views (`list/list_view.js`): filter area,
saved filters, group-by sidebar, bulk ops; view factory switches
list/kanban/calendar/gantt/tree/image/map views. Link widget:
`desk/search.py:search_link` with images (`get_image_field`), standard
filters and app `get_query` hooks. Workspace/Home, dashboard charts and
number cards are DocTypes rendered by the boot payload.

## 10. Background jobs, scheduler, email, realtime, files

- **Jobs:** RQ via Redis (`utils/background_jobs.py:121 enqueue`, queues
  short/default/long, failed-job TTL/retention); `bench worker` processes.
- **Scheduler:** tick enqueues `Scheduled Job Type` rows (cron format or
  interval) plus app-declared `scheduler_events` hooks
  (`utils/scheduler.py`).
- **Email:** `Email Queue` + flush (`email/queue.py:140`), Email Account
  selection, Email Templates, Notification doctype rules, inbound mail
  append (`email_append_to` hooks).
- **Realtime:** socket.io Node server; `frappe.publish_realtime` emits
  `doc_update` (permission-filtered), notification alerts and progress.
- **Files:** `File` doctype with content-hash dedup, image thumbnails,
  public/private serving, attachment panels in forms.

## 11. Reports, print, import/export

Report types (`core/doctype/report/report.json`): Report Builder, Query
Report, Script Report, Custom Report — gated by the `report` DocPerm bit.
Print: HTML Print Formats rendered server-side (wkhtmltopdf) with Letter
Head / Print Heading / Print Style doctypes and builder pages under
`printing/`. Data Import wizard (template from DocFields, insert/update/
upsert modes, error-log doctype); fixtures declared in app `hooks.py`
sync records both ways.

## 12. Customization, apps & hooks

Apps are Python packages with `hooks.py`; the framework loads merged hooks
(`frappe/__init__.py:get_hooks`). Hook keys defined by the framework
itself (72): `app_name`, `app_title`, `app_publisher`, `app_description`, `app_license`, `app_logo_url`, `develop_version`, `app_home`, `app_email`, `before_install`, `after_install`, `after_app_install`, `before_app_uninstall`, `after_app_uninstall`, `page_js`, `app_include_js`, `app_include_css`, `app_include_icons`, `doctype_js`, `web_include_js`, `web_include_css`, `web_include_icons`, `email_css`, `website_route_rules`, `page_renderer`, `website_redirects`, `base_template`, `write_file_keys`, `notification_config`, `notification_skip_email_types`, `notification_self_notify_types`, `before_tests`, `email_append_to`, `calendars`, `on_session_creation`, `on_login`, `on_logout`, `pdf_header_html`, `pdf_body_html`, `pdf_footer_html`, `pdf_generator`, `permission_query_conditions`, `has_permission`, `has_website_permission`, `jinja`, `require_type_annotated_api_methods`, `standard_queries`, `doc_events`, `scheduler_events`, `sounds`, `setup_wizard_exception`, `before_migrate`, `after_migrate`, `otp_methods`, `user_data_fields`, `global_search_doctypes`, `override_whitelisted_methods`, `ignore_links_on_delete`, `before_request`, `after_request`, `before_job`, `after_job`, `extend_bootinfo`, `export_python_type_annotations`, `standard_help_items`, `default_log_clearing_doctypes`, `persistent_cache_keys`, `user_invitation`, `expose_discovery_source`, `after_app_build`, `add_to_apps_screen`, `code_only_modules`.
Per-site customization without touching app code: **Custom Field**,
**Property Setter**, **Custom DocPerm** (`frappe/custom/doctype/*`),
applied over meta at load time (§5). Patches (`frappe/patches.txt`,
tracked in `tabPatch Log`) run data migrations on `bench migrate`.

## 13. Bench commands & sites

Bench manages sites under `sites/` (one folder per site: config, DB,
logs) and apps under `apps/`. Framework commands registered from
`frappe/commands/` (68 `@click.command` handlers), including:
`generate_pot_file`, `update_po_files`, `create_po_file`, `trigger_scheduler_event`, `enable_scheduler`, `disable_scheduler`, `scheduler`, `set_maintenance_mode`, `show_pending_jobs`, `start_scheduler`, `ready_for_migration`, `install_app`, `list_apps`, `add_system_manager`, `add_user_for_sites`, `disable_user`, `migrate`, `migrate_to`, `run_patch`, `reload_doc`, `reload_doctype`, `add_to_hosts`, `_use`, `remove_from_installed_apps`, `set_password`, `set_admin_password`, `set_last_active_for_user`, `publish_realtime`, `start_recording`, `stop_recording`, `build_search_index`, `clear_log_table`, `trim_tables`, `bypass_patch`, `sync_desktop_icons`, `build_message_files`, `get_untranslated`, `update_translations`, `import_translations`, `migrate_translations`….

## 14. Public Python API (`frappe/__init__.py`)

Module-level functions (75): `init`, `connect`, `connect_replica`, `destroy`, `setup_redis_cache_connection`, `errprint`, `print_sql`, `log`, `set_user`, `get_user`, `get_roles`, `get_request_header`, `_in_request_or_test`, `whitelist`, `is_whitelisted`, `read_only`, `write_only`, `only_for`, `get_domain_data`, `only_has_select_perm`, `has_permission`, `has_website_permission`, `is_table`, `get_precision`, `generate_hash`, `set_value`, `get_meta_module`, `delete_doc`, `reload_doctype`, `reload_doc`, `rename_doc`, `get_module`, `scrub`, `unscrub`, `get_module_path`, `get_app_path`, `get_app_source_path`, `get_site_path`, `get_pymodule_path`, `get_module_list`, `get_all_apps`, `get_installed_apps`, `get_doc_hooks`, `_load_app_hooks`, `get_hooks`, `append_hook`, `setup_module_map`, `get_file_items`, `get_file_json`, `read_file`, `get_attr`, `call`, `_get_cached_signature_params`, `get_newargs`, `make_property_setter`, `import_doc`, `respond_as_web_page`, `redirect`, `redirect_to_message`, `build_match_conditions`, `get_list`, `get_all`, `get_value`, `as_json`, `are_emails_muted`, `task`, `get_doctype_app`, `logger`, `get_desk_link`, `get_website_settings`, `get_active_domains`, `is_setup_complete`, `ping`, `validate_and_sanitize_search_inputs`, `override_whitelisted_method`.

## 15. Whitelisted HTTP API surface (core files)

- `frappe/client.py` — `frappe.client.*` RPC used by integrations/scripts.
- `frappe/desk/form/load.py` — boot + getdoc/getdoctype/get_docinfo.
- `frappe/desk/reportview.py` — list/report queries behind the Desk.
- `frappe/desk/search.py` — link search and widgets.

""" + "
".join(wl_sections) + """

Plus `frappe.client.*` CRUD (`get_list/get_count/get/get_value/insert/
insert_many/save/set_value/rename_doc/submit/cancel/delete/bulk_update`)
which doktype mirrors — see [HTTP API](api.md) for the doktype surface and
the [checklist](frappe-checklist.md) for gaps.

## 16. Website, portal, i18n

`frappe/website/`: Web Page/Web Template rendering, route rules
(`hooks.py:website_route_rules`), published-field gating, guest access —
the portal half of Frappe, which doktype's web edition deliberately does
not reimplement (prebuilt sites instead). Translations: `Translation`
doctype tables + `frappe.gettext`/`_()` in server and JS, per-user
language/timezone/formats on the User doctype.

## 17. How doktype compares — pointers

This page is the *reference*; the comparisons live elsewhere so they can
evolve independently:

- [DocType matrix](doctype-matrix.md) — every DocType/DocField/DocPerm
  property, Frappe vs doktype.
- [Frappe compatibility](frappe-compat.md) — area summary + detailed
  feature tables (68 ✅ · 18 🟡 · 11 ❌ of 97 counted there).
- [Audit checklist](frappe-checklist.md) — deep-dive findings with
  file-level references and the prioritized change list.
- [Stack comparison](stack-comparison.md) — runtime cost vs a bench.

*Source: `frappe/frappe` clone `version-16` @ e3c5247 (16.66.0),
downloaded 2026-12-15 to `~/frappe/frappe-framework`; local bench copy
at `~/frappe/frappe-bench/apps/frappe` was 16.62.0. Framework only —
ERPNext/HRMS apps in the same bench were not used.*

