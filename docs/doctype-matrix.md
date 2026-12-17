# DocType matrix — Frappe Framework vs doktype, property by property

The exact comparison behind [Frappe compatibility](frappe-compat.md),
checked against a local **Frappe Framework 16.62.0** checkout
(`frappe/core/doctype/doctype/doctype.json`,
`frappe/core/doctype/docfield/docfield.json`,
`frappe/core/doctype/docperm/docperm.json`) and doktype's engine code
(`src/doctype.rs`, `src/document_service.rs`, `src/permissions.rs`,
`src/naming.rs`, Desk builder in `web/`).

Scope is the **framework only** — ERPNext/HRMS/other apps are out of scope
(framework first, ecosystem later). Status key:

- ✅ **Typed + enforced** — a real struct field, validated/applied server-side.
- 🟡 **Partial** — typed but enforcement is incomplete, *or* preserved
  verbatim in the flattened `extra` map (round-trips through save/load/
  export, Frappe apps' JSON imports cleanly) without engine semantics.
- ❌ **Missing** — not represented at all.

Because both `DocType` and `DocField` serialize through a flattened
`extra` map, *no* Frappe property is silently dropped today — the 🟡
"extra-preserved" rows are about enforcement, not data loss.

Counted from the tables below: **DocType properties 31 ✅ · 30 🟡** · **DocField properties 34 ✅ · 22 🟡** · **DocPerm properties 17 ✅ · 1 🟡**
(grouped rows cover several Frappe properties each, so the property count
is higher than the row count).

## DocType properties

Frappe fields of types Section/Column/Tab Break and `sb*`/`cb*` layout
fields are the DocType *form's own layout*, not properties — grouped in
the last row.

| Frappe property | doktype | Notes |
| --- | --- | --- |
| `module` (Link) | ✅ | Typed + validated: must name an existing Module Def record (built-in modules seeded at boot; bundle installs auto-create theirs) |
| `is_submittable` | ✅ | docstatus lifecycle enforced |
| `istable` | ✅ | Child tables via parent documents |
| `issingle` | ✅ | `tabSingles` save/get; Desk list route redirects to the single's form |
| `editable_grid` | 🟡 | Typed; grid-editing behavior is Desk-side and partial |
| `quick_entry` | ✅ | Typed; list Add opens the Quick Entry dialog when set (builder toggle shipped) |
| `track_changes` | ✅ | `tabVersion` history + Desk tab |
| `track_seen` | ✅ | Typed + executed: `_seen` stamped on HTTP loads (Frappe `add_seen`), reset to the saving user on create/update, exposed on reads (row writers pass `_seen` through) |
| `track_views` | ✅ | Typed + executed: seeded `View Log` doctype; engine records a row on HTTP document loads |
| `custom` | ✅ | Typed flag with semantics: UI/API-created DocTypes are `custom=1`; standard (seeded) DocTypes cannot be deleted via the API; legacy non-seed DocTypes are marked custom on load |
| `beta`, `deprecated` | 🟡 | Extra-preserved only |
| `fields` (Table → DocField) | ✅ | Runtime registry; field table below |
| `autoname` | ✅ | `hash`/`field:`/`format:`/`naming_series:`/`autoincrement` (counter)/`UUID` (v7 + validation) enforced; `prompt` without a name errors with Frappe's message (Desk prompt dialog shipped) |
| `naming_rule` | 🟡 | Extra-preserved (form-UI label that sets `autoname` in Frappe's JS); naming also consults Document Naming Rule rows |
| Document Naming Rule (`document_type`, prefix/counter/prefix_digits/priority/conditions) | ✅ | Seeded; consulted before `autoname` (ignored-doctype set mirrors Frappe: log/meta doctypes, DefaultValue, Patch Log) |
| `description` | 🟡 | Extra-preserved (Desk builder can set it; not a typed field) |
| `image_field` | 🟡 | Typed; limited Desk rendering use |
| `timeline_field` | 🟡 | Extra-preserved |
| `max_attachments` | ✅ | Typed + enforced: File saves count existing attachments against the target DocType limit (Frappe `validate_attach` message) |
| `hide_toolbar` | 🟡 | Extra-preserved |
| `allow_copy` | ✅ | Typed; Desk Duplicate button gated on the flag (Frappe checks client-side; server create stays open, parity). Seeds ToDo/Customer/Item opt in |
| `allow_rename` | ✅ | Rename endpoint respects it (default allow) |
| `allow_import` | ✅ | Typed + enforced: `import_file` rejects when off with Frappe's message (no System Manager exemption, mirroring `validate_doctype`) |
| `allow_events_in_timeline` | 🟡 | Typed; timeline filtering not enforced |
| `allow_auto_repeat` | 🟡 | Typed only — no recurrence engine (see exact matrix) |
| `title_field` | ✅ | Link display + list titles |
| `search_fields` | ✅ | Feeds global search (honored in the search field list) |
| `default_print_format` | ✅ | Fallback format in `download_pdf` when no format is requested (verified via disabled-default probe) |
| `sort_field` / `sort_order` | ✅ | Validated (`asc`/`desc`); default list ordering |
| `field_order` | ✅ | Applied at meta load/save: fields reordered per list, unlisted fields keep relative order |
| `document_type` | 🟡 | Extra-preserved (module-section classification) |
| `icon`, `color` | 🟡 | Extra-preserved |
| `show_preview_popup` | 🟡 | Extra-preserved |
| `show_name_in_global_search` | ✅ | Typed + enforced: `name` joins global-search fields only when set (default off, Frappe parity) |
| `permissions` (Table → DocPerm) | ✅ | Table below |
| `restrict_to_domain` | 🟡 | Extra-preserved (no Domain doctype) |
| `read_only` (DocType-level, "User Cannot Search") | ✅ | Extra-preserved + enforced: global search skips these DocTypes |
| `in_create` | ✅ | Typed ("User Cannot Create"); Desk hides Add actions when set (server insert stays open — Frappe parity, no server check exists there either) |
| `has_web_view`, `route`, `is_published_field` | 🟡 | Extra-preserved (no portal/web-view engine) |
| `allow_guest_to_view` | 🟡 | Typed; no guest/portal surface to apply it to |
| `engine` (InnoDB/MyISAM) | 🟡 | Extra-preserved, ignored (Turso/SQLite storage) |
| `is_tree` | ✅ | Typed + executed: `lft`/`rgt` columns auto-added; bounds recomputed transactionally on create/update (parent moves)/delete (full DFS rebuild, contiguous 1..2n); parent field from `nsmt_parent_field` or self-Link; bounds exposed on document reads |
| `nsmt_parent_field` | ✅ | Extra-read and executed: nested-set parent resolution prefers this field over self-Link heuristics |
| `documentation` | 🟡 | Extra-preserved |
| `actions` (Table → DocType Action) | ✅ | Seeded istable doctype; rows parsed from DocType JSON and executed as Desk form buttons (`Server Action` xcall with `{doc}` + local sync, `Route` navigation) |
| `links` (Table → DocType Link) | ✅ | Seeded istable doctype; Desk form Connections panel shows per-link counts (reverse Link fields or child-table rows), click navigates to the target list |
| `subject_field`, `sender_field`, `sender_name_field`, `email_append_to`, `recipient_account_field` | 🟡 | Extra-preserved; email subject/sender derivation and mail-to-doc creation not implemented |
| `index_web_pages_for_search`, `website_search_field` | 🟡 | Extra-preserved (no web pages) |
| `is_virtual` | ✅ | No table is synced; list/get resolve via `virtual_get_list`/`virtual_get_doc` Server Script providers (Frappe controller contract), rows masked/permlevel-filtered by the engine; writes rejected as read-only (provider-less doctypes list empty) |
| `default_email_template` | 🟡 | Extra-preserved (no Email Template doctype) |
| `migration_hash` | 🟡 | Extra-preserved (internal Frappe bookkeeping, ignored) |
| `states` (Table → DocType State) | 🟡 | Extra-preserved; workflows use the Workflow doctype instead |
| `show_title_field_in_link` | 🟡 | Typed; Desk link rendering is title-first regardless |
| `translated_doctype`, `link_display_mode`, `show_image_in_link` | 🟡 | Extra-preserved |
| `make_attachments_public`, `protect_attached_files` | 🟡 | `make_attachments_public` enforced on File saves (forces `is_private=0`); `protect_attached_files` serving enforcement pending (private-file owner/link checks already apply) |
| `enable_upload_first_workflow` | 🟡 | Extra-preserved |
| `queue_in_background` | 🟡 | Extra-preserved (save/submit always run inline paths) |
| `default_view`, `force_re_route_to_default_view` | 🟡 | `default_view` applied by the Desk (initial List/Kanban/Calendar/Gantt/Tree when no `?view=`); `force_re_route_to_default_view` preserved only |
| `is_calendar_and_gantt` | 🟡 | Typed; native Desk always offers Calendar/Gantt views (flag not used as a gate) |
| `row_format`, `grid_page_length`, `rows_threshold_for_grid_search` | 🟡 | Extra-preserved |
| `allow_bulk_edit` (DocType-level) | ✅ | Extra-preserved + Desk-enforced: bulk bar hidden when off (field-level options also filtered) |
| Layout fields (`sb*`, `cb*`, `*_section`, `*_tab`, `form_builder`) | — | Form layout of the DocType form itself, not properties |

## DocField properties

| Frappe property | doktype | Notes |
| --- | --- | --- |
| `label` | ✅ | Typed |
| `fieldtype` | ✅ | 45 Frappe options; see field-type table in [Frappe compatibility](frappe-compat.md#field-types) |
| `fieldname` | ✅ | Validated (length/charset) in `DocType::validate` |
| `reqd` | ✅ | Mandatory enforced on create/update |
| `precision` | ✅ | Typed + enforced: Float/Currency/Percent values rounded to `precision` digits on save (Currency defaults to 2 when unset); Desk/list formatting uses it too |
| `length` | ✅ | Enforced on save (create/update/fetch): string values longer than the declared length are rejected (storage stays TEXT; no VARCHAR(n) DDL) |
| `search_index` | 🟡 | Typed; indexes are created at table sync for `search_index`/Link/standard-filter/unique fields (index drops for removed fields not managed) |
| `in_list_view` | ✅ | Desk list columns |
| `in_standard_filter` | ✅ | Desk filter bar |
| `in_global_search` | ✅ | Global search scope |
| `in_preview` | 🟡 | Typed; preview-popup rendering partial |
| `allow_in_quick_entry` | ✅ | Typed; field joins the Quick Entry dialog field set (field-editor toggle shipped) |
| `bold` | 🟡 | Typed; Desk form styling only |
| `translatable` | 🟡 | Extra-preserved (no translation system) |
| `collapsible` | ✅ | Typed + Desk section-collapse rendering (manual toggle + `collapsible_depends_on` initial state) |
| `collapsible_depends_on` | ✅ | Extra-preserved + Desk-evaluated: collapsible section starts collapsed while the expression is false |
| `options` | ✅ | Select enums, Link targets, Table child type |
| `default` | ✅ | Applied on create |
| `fetch_from` | ✅ | Applied on save via the source Link field (overwrite unless `fetch_if_empty`); `validate_link_and_fetch` API shipped |
| `fetch_if_empty` | ✅ | Typed; gates fetch_from overwrite vs fill-if-empty |
| `depends_on` | ✅ | Typed; evaluated in the Desk with a safe expression parser (doc/parent refs, comparisons, `&&`/`||`/`!`/`eval:`; `fn:`/function calls unsupported → visible). Server does not enforce — Frappe parity (client-side only) |
| `mandatory_depends_on` | ✅ | Typed; Desk form treats the field as mandatory when the expression is true and blocks save. Server stays reqd-only — Frappe parity (`_get_missing_mandatory_fields` checks `reqd == 1` only) |
| `read_only_depends_on` | ✅ | Extra-preserved + Desk-evaluated: field renders read-only in the form while the expression is true |
| `hidden` | ✅ | Typed; excluded from API/Desk rendering |
| `read_only` | ✅ | Changes ignored on update (stored value kept); settable on create |
| `unique` | ✅ | DB unique enforcement on create/update |
| `set_only_once` | ✅ | Change rejected after first set |
| `allow_bulk_edit` (field-level) | ✅ | Extra-preserved + Desk-enforced: bulk-edit field options exclude fields with the flag off (`bulk_update` itself exists) |
| `permlevel` | ✅ | Field-level permissions enforced (masking/write rules) |
| `ignore_user_permissions` | ✅ | Typed + enforced: field is exempt from user-permission restriction groups in list filtering and write checks |
| `allow_on_submit` | ✅ | Enforced by docstatus lifecycle |
| `report_hide` | 🟡 | Extra-preserved |
| `remember_last_selected_value` | 🟡 | Extra-preserved |
| `ignore_xss_filter` | 🟡 | Typed; HTML sanitization on save is limited either way |
| `in_filter` | 🟡 | Extra-preserved |
| `no_copy` | ✅ | Skipped on duplicate |
| `print_hide`, `print_hide_if_no_value`, `print_width`, `width` | 🟡 | `print_hide`/`print_hide_if_no_value` enforced in `download_pdf`; `print_width`/`width` remain layout hints (Typst templates control print layout) |
| `columns` | 🟡 | Typed; form column layout in Desk |
| `description` | 🟡 | Typed; used as Desk placeholder fallback (no help popup) |
| `oldfieldname`, `oldfieldtype` | ✅ | `oldfieldname` renames execute at table sync (data preserved, type drift queued for backfill); column retention matches Frappe sync (indexes dropped for deleted fields, columns not dropped) |
| `alignment`, `hide_days`, `hide_seconds`, `hide_border` | 🟡 | Extra-preserved (Duration/display cosmetics) |
| `non_negative` | ✅ | Coercion rejects negatives |
| `max_height` | 🟡 | Extra-preserved |
| `show_dashboard` | 🟡 | Extra-preserved (no dashboards) |
| `is_virtual` (field-level) | ✅ | Enforced: virtual fields are skipped in storage/values |
| `documentation_url` | 🟡 | Extra-preserved |
| `sort_options` | 🟡 | Extra-preserved |
| `link_filters` | ✅ | Typed (JSON); honored by `search_link` server-side and by the Desk link widget's search dropdown (static filters; `eval:` expressions not evaluated) |
| `not_nullable` | 🟡 | Extra-preserved (`reqd` is the enforced NOT NULL analog) |
| `show_on_timeline` | 🟡 | Extra-preserved |
| `placeholder` | ✅ | Typed; Desk input placeholder (with `description` as fallback) |
| `make_attachment_public` | 🟡 | Extra-preserved |
| `sticky` | 🟡 | Extra-preserved |
| `mask` (field-level) | ✅ | Typed; value masked for readers without Mask access at the field's permlevel (`mask_field_value` patterns: Phone/Email/Date/Time/default) |
| `button_color`, `show_description_on_click` | 🟡 | Extra-preserved (Button field cosmetics) |
| `in_import_template` | 🟡 | Extra-preserved |

## DocPerm properties

Frappe's `DocPerm` has 18 real properties. Ours types all 18
(`mask` included since the masking work).

| Frappe property | doktype | Enforced? |
| --- | --- | --- |
| `role` | ✅ | Yes — role matching incl. Administrator/System Manager bypass |
| `if_owner` | ✅ | Yes — owner-scoped read/list |
| `permlevel` | ✅ | Yes — field masking + write restriction |
| `read` | ✅ | Yes (`Action::Read`) |
| `write` | ✅ | Yes (`Action::Write`) |
| `create` | ✅ | Yes (`Action::Create`) |
| `delete` | ✅ | Yes (`Action::Delete`) |
| `submit` | ✅ | Yes (`Action::Submit`, lifecycle endpoints) |
| `cancel` | ✅ | Yes (`Action::Cancel`) |
| `amend` | ✅ | Yes (`Action::Amend`) |
| `share` | ✅ | Yes (`Action::Share`, doc shares) |
| `report` | ✅ | Enforced — `query_report.run` requires the bit on `ref_doctype` (Frappe `query_report.py:314`) |
| `export` | ✅ | Enforced — SM-or-bit; if_owner-only export post-checks every row is caller-owned (`can_export` semantics) |
| `import` | ✅ | Enforced — SM-or-bit at `import_file` entry (`can_import` semantics) |
| `print` | ✅ | Read-or-Print gate (`validate_print_permission` parity): print-only users load via the unchecked path; draft/cancelled prints gated by the seeded Print Settings single (`allow_print_for_draft`=1 / `allow_print_for_cancelled`=0 defaults, Frappe PermissionError messages) |
| `email` | 🟡 | UI-hint only — Frappe has no server gate for this bit either (verified in source); intentionally unenforced server-side |
| `select` | ✅ | Enforced — select-only lists are shared-docs-only (+ user-permission restrictions); link search goes through the same list path |
| `mask` | ✅ | Typed + enforced — masked value shown unless the user holds Mask access at the field's permlevel (Frappe `get_masked_fields` semantics) |

## What this means for "framework first"

The storage/round-trip story is strong: because unknown properties are
preserved in flattened `extra` maps (and DocTypes serialize whole from
`__doktype_doctype`), a Frappe v16 DocType JSON tree imports into doktype
without losing metadata — enforced behavior is the smaller subset above.
Priority order for closing 🟡→✅, by user impact: `depends_on`/
`mandatory_depends_on` server-side evaluation (Desk client eval exists),
presentation/routing props, then ecosystem. (Shipped since the audit:
fetch_from modes, link_filters, DocPerm bits, masking, naming modes +
Document Naming Rule, hook naming timing, print draft/cancelled gate.) Ecosystem features
(ERPNext-class apps) deliberately come after the framework matrix is
closed — app bundles are the vehicle when that phase starts.
