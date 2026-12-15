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

Counted from the tables below: **DocType properties 12 ✅ · 47 🟡** ·
**DocField properties 19 ✅ · 37 🟡** · **DocPerm properties 15 ✅ · 3 🟡**
(grouped rows cover several Frappe properties each, so the property count
is higher than the row count).

## DocType properties

Frappe fields of types Section/Column/Tab Break and `sb*`/`cb*` layout
fields are the DocType *form's own layout*, not properties — grouped in
the last row.

| Frappe property | doktype | Notes |
| --- | --- | --- |
| `module` (Link) | ✅ | Typed; free-text grouping (no Module Def validation) |
| `is_submittable` | ✅ | docstatus lifecycle enforced |
| `istable` | ✅ | Child tables via parent documents |
| `issingle` | ✅ | `tabSingles` save/get (Desk page is the gap, see compat map) |
| `editable_grid` | 🟡 | Typed; grid-editing behavior is Desk-side and partial |
| `quick_entry` | 🟡 | Typed; quick-entry dialog behavior partial |
| `track_changes` | ✅ | `tabVersion` history + Desk tab |
| `track_seen` | 🟡 | Typed; seen-tracking not meaningfully enforced |
| `track_views` | 🟡 | Typed; view counting not enforced |
| `custom` | 🟡 | Typed flag only (custom vs standard distinction) |
| `beta`, `deprecated` | 🟡 | Extra-preserved only |
| `fields` (Table → DocField) | ✅ | Runtime registry; field table below |
| `autoname` | 🟡 | `hash`/`field:`/`format:`/`naming_series:` enforced; `prompt` → hash; `autoincrement`/`UUID` degrade to series names (no DB autoincrement/UUID-native naming) |
| `naming_rule` | 🟡 | Extra-preserved. In Frappe this is a form-UI select whose JS sets `autoname` (label→pattern map in `doctype.js`); a label-only JSON without a pattern doesn't drive naming here |
| `description` | 🟡 | Extra-preserved (Desk builder can set it; not a typed field) |
| `image_field` | 🟡 | Typed; limited Desk rendering use |
| `timeline_field` | 🟡 | Extra-preserved |
| `max_attachments` | 🟡 | Typed; attachment-count enforcement is not verified in the engine |
| `hide_toolbar` | 🟡 | Extra-preserved |
| `allow_copy` | 🟡 | Typed; duplicate-document exists, flag gating is partial |
| `allow_rename` | ✅ | Rename endpoint respects it (default allow) |
| `allow_import` | 🟡 | Typed; CSV import exists, per-DocType gate is partial |
| `allow_events_in_timeline` | 🟡 | Typed; timeline filtering not enforced |
| `allow_auto_repeat` | 🟡 | Typed only — no recurrence engine (see exact matrix) |
| `title_field` | ✅ | Link display + list titles |
| `search_fields` | ✅ | Feeds global search |
| `default_print_format` | ✅ | Default for the PDF path |
| `sort_field` / `sort_order` | ✅ | Validated (`asc`/`desc`); default list ordering |
| `document_type` | 🟡 | Extra-preserved (module-section classification) |
| `icon`, `color` | 🟡 | Extra-preserved |
| `show_preview_popup` | 🟡 | Extra-preserved |
| `show_name_in_global_search` | 🟡 | Typed; name matching in search is not flag-gated |
| `permissions` (Table → DocPerm) | ✅ | Table below |
| `restrict_to_domain` | 🟡 | Extra-preserved (no Domain doctype) |
| `read_only` (DocType-level, "User Cannot Search") | 🟡 | Extra-preserved |
| `in_create` | 🟡 | Typed ("User Cannot Create"); Desk-side gating only |
| `has_web_view`, `route`, `is_published_field` | 🟡 | Extra-preserved (no portal/web-view engine) |
| `allow_guest_to_view` | 🟡 | Typed; no guest/portal surface to apply it to |
| `engine` (InnoDB/MyISAM) | 🟡 | Extra-preserved, ignored (Turso/SQLite storage) |
| `is_tree` | 🟡 | Typed only — no tree queries (vs Frappe nested-set) |
| `nsm_parent_field` | 🟡 | Extra-preserved |
| `documentation` | 🟡 | Extra-preserved |
| `actions` (Table → DocType Action) | 🟡 | Extra-preserved; custom buttons are done via Server Scripts instead |
| `links` (Table → DocType Link) | 🟡 | Extra-preserved; connections are derived from Link fields instead |
| `subject_field`, `sender_field`, `sender_name_field`, `email_append_to`, `recipient_account_field` | 🟡 | Extra-preserved; email subject/sender derivation and mail-to-doc creation not implemented |
| `index_web_pages_for_search`, `website_search_field` | 🟡 | Extra-preserved (no web pages) |
| `is_virtual` | 🟡 | Typed only — no table-less/virtual DocType execution (table still syncs) |
| `default_email_template` | 🟡 | Extra-preserved (no Email Template doctype) |
| `migration_hash` | 🟡 | Extra-preserved (internal Frappe bookkeeping, ignored) |
| `states` (Table → DocType State) | 🟡 | Extra-preserved; workflows use the Workflow doctype instead |
| `show_title_field_in_link` | 🟡 | Typed; Desk link rendering is title-first regardless |
| `translated_doctype`, `link_display_mode`, `show_image_in_link` | 🟡 | Extra-preserved |
| `make_attachments_public`, `protect_attached_files` | 🟡 | Extra-preserved (file privacy is enforced via the File doctype, not these flags) |
| `enable_upload_first_workflow` | 🟡 | Extra-preserved |
| `queue_in_background` | 🟡 | Extra-preserved (save/submit always run inline paths) |
| `default_view`, `force_re_route_to_default_view` | 🟡 | Extra-preserved (no kanban/calendar views to default to) |
| `is_calendar_and_gantt` | 🟡 | Typed only (see exact matrix: views ❌) |
| `row_format`, `grid_page_length`, `rows_threshold_for_grid_search` | 🟡 | Extra-preserved |
| `allow_bulk_edit` (DocType-level) | 🟡 | Extra-preserved; bulk edit itself exists (`bulk_update`) |
| Layout fields (`sb*`, `cb*`, `*_section`, `*_tab`, `form_builder`) | — | Form layout of the DocType form itself, not properties |

## DocField properties

| Frappe property | doktype | Notes |
| --- | --- | --- |
| `label` | ✅ | Typed |
| `fieldtype` | ✅ | 45 Frappe options; see field-type table in [Frappe compatibility](frappe-compat.md#field-types) |
| `fieldname` | ✅ | Validated (length/charset) in `DocType::validate` |
| `reqd` | ✅ | Mandatory enforced on create/update |
| `precision` | ✅ | Typed; numeric formatting in Desk/list |
| `length` | 🟡 | Typed; storage is TEXT/INTEGER/REAL — declared length is not enforced as VARCHAR(n) |
| `search_index` | 🟡 | Typed; no explicit index management parity |
| `in_list_view` | ✅ | Desk list columns |
| `in_standard_filter` | ✅ | Desk filter bar |
| `in_global_search` | ✅ | Global search scope |
| `in_preview` | 🟡 | Typed; preview-popup rendering partial |
| `allow_in_quick_entry` | 🟡 | Typed; quick-entry behavior partial |
| `bold` | 🟡 | Typed; Desk form styling only |
| `translatable` | 🟡 | Extra-preserved (no translation system) |
| `collapsible` | 🟡 | Typed; section-collapse rendering in Desk |
| `collapsible_depends_on` | 🟡 | Extra-preserved (JS expression, not evaluated) |
| `options` | ✅ | Select enums, Link targets, Table child type |
| `default` | ✅ | Applied on create |
| `fetch_from` | 🟡 | Typed; parsed but not applied on save (see compat map) |
| `fetch_if_empty` | 🟡 | Extra-preserved |
| `depends_on` | 🟡 | Typed; Desk conditional rendering partial, no server enforcement |
| `mandatory_depends_on` | 🟡 | Typed; parsed only |
| `read_only_depends_on` | 🟡 | Extra-preserved |
| `hidden` | ✅ | Typed; excluded from API/Desk rendering |
| `read_only` | ✅ | Write-rejected on update |
| `unique` | ✅ | DB unique enforcement on create/update |
| `set_only_once` | ✅ | Change rejected after first set |
| `allow_bulk_edit` (field-level) | 🟡 | Extra-preserved (`bulk_update` itself exists) |
| `permlevel` | ✅ | Field-level permissions enforced (masking/write rules) |
| `ignore_user_permissions` | 🟡 | Typed; user-permission filtering interaction is partial |
| `allow_on_submit` | ✅ | Enforced by docstatus lifecycle |
| `report_hide` | 🟡 | Extra-preserved |
| `remember_last_selected_value` | 🟡 | Extra-preserved |
| `ignore_xss_filter` | 🟡 | Typed; HTML sanitization on save is limited either way |
| `in_filter` | 🟡 | Extra-preserved |
| `no_copy` | ✅ | Skipped on duplicate |
| `print_hide`, `print_hide_if_no_value`, `print_width`, `width` | 🟡 | Extra-preserved; Typst templates control print layout instead |
| `columns` | 🟡 | Typed; form column layout in Desk |
| `description` | 🟡 | Typed help text (Desk tooltip/help) |
| `oldfieldname`, `oldfieldtype` | 🟡 | Extra-preserved (column rename/drop is the missing migration piece) |
| `alignment`, `hide_days`, `hide_seconds`, `hide_border` | 🟡 | Extra-preserved (Duration/display cosmetics) |
| `non_negative` | ✅ | Coercion rejects negatives |
| `max_height` | 🟡 | Extra-preserved |
| `show_dashboard` | 🟡 | Extra-preserved (no dashboards) |
| `is_virtual` (field-level) | ✅ | Enforced: virtual fields are skipped in storage/values |
| `documentation_url` | 🟡 | Extra-preserved |
| `sort_options` | 🟡 | Extra-preserved |
| `link_filters` | 🟡 | Extra-preserved; dynamic Link `get_query` filtering not enforced |
| `not_nullable` | 🟡 | Extra-preserved (`reqd` is the enforced NOT NULL analog) |
| `show_on_timeline` | 🟡 | Extra-preserved |
| `placeholder` | 🟡 | Typed; Desk input placeholder |
| `make_attachment_public` | 🟡 | Extra-preserved |
| `sticky` | 🟡 | Extra-preserved |
| `mask` (field-level) | 🟡 | Extra-preserved |
| `button_color`, `show_description_on_click` | 🟡 | Extra-preserved (Button field cosmetics) |
| `in_import_template` | 🟡 | Extra-preserved |

## DocPerm properties

Frappe's `DocPerm` has 18 real properties. Ours types 17 of them
(everything except `mask`, which round-trips via `extra`).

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
| `print` | 🟡 | Read-or-Print gate (`validate_print_permission` parity): print-only users load via the unchecked path; draft/cancelled print restrictions not implemented |
| `email` | 🟡 | UI-hint only — Frappe has no server gate for this bit either (verified in source); intentionally unenforced server-side |
| `select` | ✅ | Enforced — select-only lists are shared-docs-only (+ user-permission restrictions); link search goes through the same list path |
| `mask` | 🟡 | Extra-preserved only — per-role field masking is permlevel-based here, not DocPerm.mask |

## What this means for "framework first"

The storage/round-trip story is strong: because unknown properties are
preserved in flattened `extra` maps (and DocTypes serialize whole from
`__doktype_doctype`), a Frappe v16 DocType JSON tree imports into doktype
without losing metadata — enforced behavior is the smaller subset above.
Priority order for closing 🟡→✅, by user impact: field enforcement
(`fetch_from`, `depends_on` server-side, `link_filters`), DocPerm bit
enforcement (`report`/`export`/`import`/`print`/`select` checks are
one-line gates each), then presentation props. Ecosystem features
(ERPNext-class apps) deliberately come after the framework matrix is
closed — app bundles are the vehicle when that phase starts.
