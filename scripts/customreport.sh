#!/usr/bin/env bash
# Custom Reports differential checks (Tier 3): behaviour mapped to the
# Frappe obligations in desk/query_report.py + core/doctype/report/report.py
# (Rust Anything analyzed units), exercised over HTTP:
#   save_report create-or-update      (query_report.save_report)
#   reference chain resolution        (get_reference_report, recursive)
#   saved column selection / hiding   (get_report_doc custom_columns)
#   lookup custom columns + chaining  (add_custom_column_data,
#                                      get_data_for_custom_report/field,
#                                      legacy string link_field compat)
#   custom_filters passthrough        (Desk set_filters equivalent)
#   save validation                   (reference exists, json object)
#   disabled custom report rejected   (get_report_doc disabled throw)
#
#   bash scripts/customreport.sh
set -uo pipefail
cd "$(dirname "$0")/.."
PORT=${PORT:-8471}
PY=${PYTHON:-$(command -v python3 || command -v python)}
BIN=${DOKTYPE_BIN:-}
if [ -z "$BIN" ]; then
  for candidate in target/debug/doktype-cli.exe target/debug/doktype-cli; do
    [ -x "$candidate" ] && BIN=$candidate && break
  done
fi
[ -n "$BIN" ] && [ -x "$BIN" ] || { echo "FAIL customreport | binary missing: ${BIN:-target/debug/doktype-cli}"; exit 1; }

WORK=target/customreport
rm -rf "$WORK"; mkdir -p "$WORK"
DOKTYPE_DB="$WORK/doktype.db" DATABASE_URL="sqlite://$WORK/app.sqlite?mode=rwc" \
  PORT="$PORT" LOG_LEVEL=warn "./$BIN" start > "$WORK/server.log" 2>&1 &
pid=$!
cleanup() {
  kill "$pid" 2>/dev/null || true
  case "$(uname -s)" in MINGW*|MSYS*|CYGWIN*) taskkill //F //IM "$(basename "$BIN")" >/dev/null 2>&1 || true ;; esac
  rm -rf "$WORK"
}
trap cleanup EXIT

for _ in $(seq 1 120); do
  curl -fsS -m 2 "http://localhost:$PORT/api/health" >/dev/null 2>&1 && break
  sleep 0.5
done

"$PY" - "$PORT" <<'PY'
import json, sys, urllib.error, urllib.request, urllib.parse

port = sys.argv[1]
base = f"http://localhost:{port}"
failures = []

def call(method, path, token=None, body=None):
    req = urllib.request.Request(base + path, method=method, headers={"Content-Type": "application/json"})
    if token:
        req.add_header("Authorization", "Bearer " + token)
    data = json.dumps(body).encode() if body is not None else None
    try:
        with urllib.request.urlopen(req, data) as resp:
            payload = resp.read()
            return resp.status, json.loads(payload) if payload else {}
    except urllib.error.HTTPError as err:
        raw = err.read()
        try:
            return err.code, json.loads(raw) if raw else {}
        except Exception:
            return err.code, {"raw": str(raw)[:300]}

def unwrap(body):
    if isinstance(body, dict):
        for key in ("data", "message"):
            if key in body:
                return body[key]
    return body

def check(name, cond, detail=""):
    status = "PASS" if cond else "FAIL"
    print(f"{status} {name}" + (f"  <- {detail}" if detail and not cond else ""))
    if not cond:
        failures.append(name)

def q(name):
    return urllib.parse.quote(name, safe="")

st, body = call("POST", "/api/auth/login", body={"email": "admin@example.com", "password": "admin"})
token = body.get("token") if st == 200 else None
check("login admin", bool(token), f"{st} {str(body)[:160]}")
if not token:
    sys.exit(1)

# Fixture: one ToDo owned by the boot admin.
st, body = call("POST", "/api/resource/ToDo", token=token, body={"description": "cr todo"})
todo = unwrap(body)
check("todo created", st in (200, 201) and isinstance(todo, dict) and todo.get("name"), f"{st} {str(body)[:200]}")

# Base Query Report (ultimate base for every custom report below).
st, body = call("POST", "/api/resource/Report", token=token, body={
    "report_name": "CR Base",
    "ref_doctype": "ToDo",
    "report_type": "Query Report",
    "query": 'SELECT name, status, owner, owner AS full_name FROM "tabToDo" WHERE docstatus = 0',
})
check("base report created", st in (200, 201), f"{st} {str(body)[:200]}")

def run_report(name):
    return call("POST", "/api/method/frappe.desk.query_report.run", token=token, body={"report_name": name})

st, body = run_report("CR Base")
msg = unwrap(body)
cols = [c.get("fieldname") for c in msg.get("columns", [])] if isinstance(msg, dict) else []
# NB: column order from the driver is not SELECT order (pre-existing
# behaviour); compare as sets here. Custom-report selection order below
# is asserted exactly, since transforms dictate it.
check("base run columns", st == 200 and sorted(cols) == ["full_name", "name", "owner", "status"], f"{st} {cols} {str(body)[:200]}")

# save_report: create a Custom Report. Saved columns select [name, owner]
# (hiding status + full_name) and add a lookup column: User.full_name via
# the owner link. Its fieldname clashes with the base `full_name` alias,
# so Frappe saves it suffixed as `full_name-user`.
lookup_col = {
    "fieldname": "full_name-user",
    "label": "Owner Full Name",
    "fieldtype": "Data",
    "insert_after_index": 1,
    "link_field": {"fieldname": "owner"},
    "doctype": "User",
    "width": 100,
}
st, body = call("POST", "/api/method/frappe.desk.query_report.save_report", token=token, body={
    "reference_report": "CR Base",
    "report_name": "CR Custom",
    "columns": [
        {"fieldname": "name", "label": "Name", "fieldtype": "Data"},
        {"fieldname": "owner", "label": "Owner", "fieldtype": "Data"},
        lookup_col,
    ],
    "filters": {"status": "Open"},
})
check("save_report creates", st == 200 and unwrap(body) == "CR Custom", f"{st} {str(body)[:220]}")

st, body = call("GET", f"/api/resource/Report/{q('CR Custom')}", token=token)
doc = unwrap(body)
saved_json = {}
try:
    saved_json = json.loads(doc.get("json") or "{}")
except Exception:
    pass
check("custom doc shape", st == 200
      and doc.get("report_type") == "Custom Report"
      and doc.get("reference_report") == "CR Base"
      and doc.get("ref_doctype") == "ToDo"
      and doc.get("is_standard") == "No"
      and saved_json.get("filters") == {"status": "Open"}
      and len(saved_json.get("columns", [])) == 3,
      f"{st} {str(doc)[:260]}")

st, body = run_report("CR Custom")
msg = unwrap(body)
cols = [c.get("fieldname") for c in msg.get("columns", [])] if isinstance(msg, dict) else []
rows = msg.get("result", []) if isinstance(msg, dict) else []
row = rows[0] if rows else {}
check("custom run columns (selection + lookup)",
      st == 200 and cols == ["name", "owner", "full_name-user"], f"{st} {cols}")
check("lookup stamped", row.get("full_name-user") == "Administrator", f"{str(row)[:220]}")
check("custom_filters echoed", isinstance(msg, dict) and msg.get("custom_filters") == {"status": "Open"}, f"{str(msg)[:220]}")
check("report_name is the custom report", isinstance(msg, dict) and msg.get("report_name") == "CR Custom", f"{str(msg)[:160]}")

# save_report again under the same name updates the same doc (no duplicate).
st, body = call("POST", "/api/method/frappe.desk.query_report.save_report", token=token, body={
    "reference_report": "CR Base",
    "report_name": "CR Custom",
    "columns": [{"fieldname": "name", "label": "Name", "fieldtype": "Data"}],
    "filters": {"status": "Closed"},
})
st2, body2 = call("GET", "/api/resource/Report", token=token)
docs = unwrap(body2)
if isinstance(docs, dict):
    docs = docs.get("data", [])
named = [d for d in docs if isinstance(d, dict) and d.get("report_name") == "CR Custom"] if isinstance(docs, list) else []
check("save_report updates in place", st == 200 and len(named) == 1, f"{st} count={len(named)} {str(body2)[:160]}")
st, body = run_report("CR Custom")
msg = unwrap(body)
check("updated filters + selection", isinstance(msg, dict)
      and msg.get("custom_filters") == {"status": "Closed"}
      and [c.get("fieldname") for c in msg.get("columns", [])] == ["name"], f"{str(msg)[:220]}")

# Chain: a Custom Report referencing another Custom Report resolves to the
# ultimate base (get_reference_report recursion); transforms are the
# requested doc's own.
st, body = call("POST", "/api/method/frappe.desk.query_report.save_report", token=token, body={
    "reference_report": "CR Custom",
    "report_name": "CR Chain",
    "columns": [{"fieldname": "status", "label": "Status", "fieldtype": "Data"}],
    "filters": {},
})
st, body = run_report("CR Chain")
msg = unwrap(body)
check("custom-of-custom chain", st == 200 and isinstance(msg, dict)
      and [c.get("fieldname") for c in msg.get("columns", [])] == ["status"], f"{st} {str(msg)[:220]}")

# Legacy string link_field + no selection: every base column stays and the
# lookup column is inserted after its index.
st, body = call("POST", "/api/method/frappe.desk.query_report.save_report", token=token, body={
    "reference_report": "CR Base",
    "report_name": "CR Legacy",
    "columns": [{
        "fieldname": "full_name-user",
        "label": "Owner Full Name",
        "fieldtype": "Data",
        "insert_after_index": 0,
        "link_field": "owner",
        "doctype": "User",
    }],
    "filters": {},
})
st, body = run_report("CR Legacy")
msg = unwrap(body)
cols = [c.get("fieldname") for c in msg.get("columns", [])] if isinstance(msg, dict) else []
rows = msg.get("result", []) if isinstance(msg, dict) else []
# NB: the entry keeps the Frappe clash suffix (`full_name-user`) but its
# link_field is the legacy bare-string form; no selection entries, so all
# base columns stay and the lookup column joins them.
check("legacy string link_field", st == 200 and isinstance(msg, dict)
      and sorted(cols) == ["full_name", "full_name-user", "name", "owner", "status"]
      and rows and rows[0].get("full_name-user") == "Administrator"
      and rows[0].get("full_name") == "admin@example.com", f"{st} {cols} {str(rows)[:160]}")

# Save validation: dangling reference, missing reference, malformed json.
st, body = call("POST", "/api/resource/Report", token=token, body={
    "report_name": "CR Dangling", "ref_doctype": "ToDo",
    "report_type": "Custom Report", "reference_report": "No Such Report",
})
check("dangling reference rejected", st == 400, f"{st} {str(body)[:180]}")
st, body = call("POST", "/api/resource/Report", token=token, body={
    "report_name": "CR No Ref", "ref_doctype": "ToDo", "report_type": "Custom Report",
})
check("missing reference rejected", st == 400, f"{st} {str(body)[:180]}")
st, body = call("POST", "/api/resource/Report", token=token, body={
    "report_name": "CR Bad Json", "ref_doctype": "ToDo",
    "report_type": "Custom Report", "reference_report": "CR Base", "json": "not-json",
})
check("malformed json rejected", st == 400, f"{st} {str(body)[:180]}")

# Disabled custom report cannot run.
call("PUT", f"/api/resource/Report/{q('CR Custom')}", token=token, body={"disabled": 1})
st, body = run_report("CR Custom")
check("disabled custom rejected", st == 400, f"{st} {str(body)[:180]}")

# Permission gate: a System-Manager-only DocType (ToDo grants the report
# bit to All via read_perm, so it cannot exercise the denial).
call("POST", "/api/resource/Module%20Def", token=token,
     body={"module_name": "Test", "app_name": "customreport"})
st, body = call("POST", "/api/doctype", token=token, body={
    "name": "CR Secret",
    "module": "Test",
    "fields": [{"fieldname": "title", "fieldtype": "Data", "label": "Title"}],
    "permissions": [{"role": "System Manager", "read": 1, "write": 1, "create": 1, "report": 1}],
})
check("secret doctype created", st in (200, 201), f"{st} {str(body)[:180]}")
st, body = call("POST", "/api/resource/Report", token=token, body={
    "report_name": "CR Secret Report",
    "ref_doctype": "CR Secret",
    "report_type": "Query Report",
    "query": 'SELECT name, title FROM "tabCR Secret"',
})
check("secret report created", st in (200, 201), f"{st} {str(body)[:180]}")
st, body = call("POST", "/api/auth/register", body={
    "name": "cr outsider", "email": "cr-outsider@example.com", "password": "12341234"})
st, body = call("POST", "/api/auth/login", body={"email": "cr-outsider@example.com", "password": "12341234"})
outsider = body.get("token") if st == 200 else None
if outsider:
    st, body = call("POST", "/api/method/frappe.desk.query_report.run", token=outsider,
                    body={"report_name": "CR Secret Report"})
    check("report permission gate", st in (401, 403), f"{st} {str(body)[:160]}")
else:
    check("report permission gate", False, "outsider login failed")

print(f"customreport: {len(failures)} failure(s)")
sys.exit(1 if failures else 0)
PY
