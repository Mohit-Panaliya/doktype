#!/usr/bin/env bash
# Database tools borrowings (TrailBase-style): the Desk ERD data method
# (doktype.db.erd), the read-only SQL console method (doktype.db.query),
# Geolocation coordinate validation, strict Link target checks, and the
# incremental registry reload (a DocType save / Custom Field write must
# stay fast instead of re-syncing every table).
#
#   bash scripts/dbconsole.sh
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
[ -n "$BIN" ] && [ -x "$BIN" ] || { echo "FAIL dbconsole | binary missing"; exit 1; }

WORK=target/dbconsole
rm -rf "$WORK"; mkdir -p "$WORK"
DOKTYPE_DB="$WORK/doktype.db" DATABASE_URL="sqlite://$WORK/app.sqlite?mode=rwc" \
  PORT="$PORT" BINDING=127.0.0.1 LOG_LEVEL=warn \
  "./$BIN" start > "$WORK/server.log" 2>&1 &
pid=$!
cleanup() {
  kill "$pid" 2>/dev/null || true
  case "$(uname -s)" in MINGW*|MSYS*|CYGWIN*) taskkill //PID "$pid" //T //F >/dev/null 2>&1 || true ;; esac
}
trap cleanup EXIT

for _ in $(seq 1 240); do
  curl -fsS -m 2 "http://127.0.0.1:$PORT/api/health" >/dev/null 2>&1 && break
  sleep 0.5
done

"$PY" - "$PORT" <<'PY'
import json, sys, time, urllib.error, urllib.parse, urllib.request

port = sys.argv[1]
base = f"http://127.0.0.1:{port}"
failures = []

def call(method, path, token=None, body=None):
    req = urllib.request.Request(base + path, method=method, headers={"Content-Type": "application/json"})
    if token:
        req.add_header("Authorization", "Bearer " + token)
    data = json.dumps(body).encode() if body is not None else None
    try:
        with urllib.request.urlopen(req, data, timeout=120) as resp:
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
    print(("PASS " if cond else "FAIL ") + name + ("" if cond else f"  <- {detail}"))
    if not cond:
        failures.append(name)

def q(name):
    return urllib.parse.quote(name, safe="")

st, body = call("POST", "/api/auth/login", body={"email": "admin@example.com", "password": "admin"})
token = body.get("token") if st == 200 else None
check("login admin", bool(token), f"{st} {str(body)[:160]}")
if not token:
    sys.exit(1)

# A Customer to link to (also proves the seeded DocType exists).
st, body = call("POST", "/api/resource/Customer", token, {"customer_name": "Geo Customer"})
customer = unwrap(body).get("name", "Geo Customer") if st in (200, 201) else "Geo Customer"
check("create Customer", st in (200, 201), f"{st} {str(body)[:220]}")

call("POST", "/api/resource/Module%20Def", token, {"module_name": "Test", "app_name": "dbconsole"})
t0 = time.time()
st, body = call("POST", "/api/doctype", token, {
    "name": "GeoPlace",
    "module": "Test",
    "autoname": "field:title",
    "fields": [
        {"fieldname": "title", "fieldtype": "Data", "label": "Title", "reqd": 1},
        {"fieldname": "location", "fieldtype": "Geolocation", "label": "Location"},
        {"fieldname": "customer", "fieldtype": "Link", "label": "Customer", "options": "Customer"},
    ],
    "permissions": [
        {"role": "System Manager", "read": 1, "write": 1, "create": 1, "delete": 1, "report": 1},
        {"role": "All", "read": 1, "create": 1, "write": 1},
    ],
})
elapsed = time.time() - t0
check("GeoPlace DocType created", st in (200, 201), f"{st} {str(body)[:250]}")
check("DocType save is fast (incremental reload)", elapsed < 20, f"{elapsed:.1f}s")

# Custom Field write triggers a registry reload — must stay fast and merge.
t0 = time.time()
st, body = call("POST", "/api/resource/Custom%20Field", token, {
    "dt": "GeoPlace", "fieldname": "note", "label": "Note", "fieldtype": "Data",
    "insert_after": "append",
})
elapsed = time.time() - t0
check("Custom Field created", st in (200, 201), f"{st} {str(body)[:250]}")
check("Custom Field reload is fast", elapsed < 20, f"{elapsed:.1f}s")
st, body = call("GET", "/api/doctype/GeoPlace", token)
dt = unwrap(body) if st == 200 else {}
names = [f.get("fieldname") for f in dt.get("fields", [])]
check("custom field merged into meta", "note" in names, f"{st} {names}")

# Geolocation validation.
st, body = call("POST", "/api/resource/GeoPlace", token, {
    "title": "Delhi", "location": {"lat": 28.61, "lng": 77.2}, "customer": customer,
})
check("valid {lat,lng} accepted", st in (200, 201), f"{st} {str(body)[:250]}")
st, body = call("POST", "/api/resource/GeoPlace", token, {
    "title": "Feature Point",
    "location": {"type": "Feature", "geometry": {"type": "Point", "coordinates": [77.2, 28.61]}},
})
check("valid GeoJSON Feature accepted", st in (200, 201), f"{st} {str(body)[:250]}")
st, body = call("POST", "/api/resource/GeoPlace", token, {
    "title": "Too North", "location": {"lat": 999, "lng": 77.2},
})
check("out-of-range latitude rejected", st == 400, f"{st} {str(body)[:250]}")
st, body = call("POST", "/api/resource/GeoPlace", token, {
    "title": "Garbage", "location": "not json at all",
})
check("non-JSON geolocation rejected", st == 400, f"{st} {str(body)[:250]}")

# Strict Link integrity (before the hook exists, so the engine's own
# link check is what rejects).
st, body = call("POST", "/api/resource/GeoPlace", token, {
    "title": "Bad Link", "customer": "No Such Customer",
})
check("dangling Link rejected", st == 400 and "Could not find" in json.dumps(body),
      f"{st} {str(body)[:250]}")

# Server Script hooks CAN query the DB (frappe.db bridge): a before_save
# hook on GeoPlace looks up the linked Customer and stamps the note.
st, body = call("POST", "/api/resource/Server%20Script", token, {
    "script_type": "DocType Event",
    "reference_doctype": "GeoPlace",
    "doctype_event": "before_save",
    "script": 'if (doc.customer) {\n  var cust = frappe.db.get_value("Customer", doc.customer, "customer_name");\n  if (cust) doc.note = "linked:" + cust;\n}',
    "disabled": 0,
})
check("Server Script hook created", st in (200, 201), f"{st} {str(body)[:250]}")
st, body = call("POST", "/api/resource/GeoPlace", token, {
    "title": "Hooked Place", "customer": customer,
})
hooked = unwrap(body).get("name", "") if st in (200, 201) else ""
check("hook-created GeoPlace saved", st in (200, 201), f"{st} {str(body)[:250]}")
st, body = call("GET", f"/api/resource/GeoPlace/{q(hooked)}", token)
doc = unwrap(body) if st == 200 else {}
check("before_save hook read Customer via frappe.db",
      doc.get("note") == "linked:Geo Customer", str(doc)[:300])

# ERD data.
st, body = call("POST", "/api/method/doktype.db.erd", token, {})
erd = unwrap(body) if st == 200 else {}
nodes = {n.get("name"): n for n in erd.get("doctypes", [])}
edges = erd.get("edges", [])
check("ERD lists GeoPlace + ToDo", "GeoPlace" in nodes and "ToDo" in nodes,
      f"{st} {str(body)[:200]}")
check("ERD has GeoPlace->Customer link edge",
      any(e.get("from") == "GeoPlace" and e.get("field") == "customer"
          and e.get("to") == "Customer" and e.get("kind") == "link" for e in edges),
      str([e for e in edges if e.get("from") == "GeoPlace"])[:250])
check("ERD node carries fields",
      any(f.get("fieldname") == "location" for f in nodes.get("GeoPlace", {}).get("fields", [])),
      str(nodes.get("GeoPlace"))[:250])

# SQL console.
st, body = call("POST", "/api/method/doktype.db.query", token, {
    "sql": 'SELECT "name" FROM "tabGeoPlace" ORDER BY "name"',
})
out = unwrap(body) if st == 200 else {}
check("SQL SELECT returns rows", st == 200 and out.get("columns") == ["name"]
      and out.get("row_count") == 3, f"{st} {str(body)[:250]}")
st, body = call("POST", "/api/method/doktype.db.query", token, {
    "sql": 'WITH t AS (SELECT 1 AS one) SELECT "one" FROM t',
})
out = unwrap(body) if st == 200 else {}
check("SQL WITH query works", st == 200 and out.get("rows") == [[1]], f"{st} {str(body)[:250]}")
st, body = call("POST", "/api/method/doktype.db.query", token, {
    "sql": "PRAGMA table_info(\"tabGeoPlace\")",
})
out = unwrap(body) if st == 200 else {}
check("SQL PRAGMA works", st == 200 and out.get("row_count", 0) >= 5, f"{st} {str(body)[:250]}")
st, body = call("POST", "/api/method/doktype.db.query", token, {
    "sql": "SELECT 'delete me not' AS word",
})
out = unwrap(body) if st == 200 else {}
check("SQL keyword inside string literal allowed",
      st == 200 and out.get("rows") == [["delete me not"]], f"{st} {str(body)[:250]}")
st, body = call("POST", "/api/method/doktype.db.query", token, {
    "sql": 'INSERT INTO "tabGeoPlace" ("name") VALUES (\'x\')',
})
check("SQL INSERT rejected", st == 400, f"{st} {str(body)[:200]}")
st, body = call("POST", "/api/method/doktype.db.query", token, {
    "sql": "SELECT 1; SELECT 2",
})
check("SQL multi-statement rejected", st == 400, f"{st} {str(body)[:200]}")
st, body = call("POST", "/api/method/doktype.db.query", token, {
    "sql": 'DELETE FROM "tabGeoPlace"',
})
check("SQL DELETE rejected", st == 400, f"{st} {str(body)[:200]}")

# Integrity audit: force-deleting the Customer orphans the GeoPlace
# links; the audit must report them (write-time checks cannot prevent
# a forced delete, so detection is the honest guarantee).
st, body = call("DELETE", f"/api/resource/Customer/{q(customer)}?force=1", token)
check("force-delete Customer", st in (200, 204), f"{st} {str(body)[:200]}")
st, body = call("POST", "/api/method/doktype.db.integrity", token, {})
out = unwrap(body) if st == 200 else {}
orphans = out.get("orphans", [])
check("integrity audit finds orphaned GeoPlace links",
      st == 200 and any(o.get("doctype") == "GeoPlace" and o.get("field") == "customer"
                        and o.get("value") == customer for o in orphans),
      f"{st} {str(body)[:300]}")
check("integrity audit reports checked fields", out.get("checked_fields", 0) > 0,
      str(out)[:200])

# Non-admins are refused both tools.
call("POST", "/api/auth/register", body={"name": "db outsider", "email": "db-outsider@example.com", "password": "12341234"})
st, body = call("POST", "/api/auth/login", body={"email": "db-outsider@example.com", "password": "12341234"})
outsider = body.get("token") if st == 200 else None
if outsider:
    st, body = call("POST", "/api/method/doktype.db.erd", outsider, {})
    check("ERD rejects non-admins", st == 403, f"{st} {str(body)[:180]}")
    st, body = call("POST", "/api/method/doktype.db.query", outsider, {"sql": "SELECT 1"})
    check("SQL rejects non-admins", st == 403, f"{st} {str(body)[:180]}")
    st, body = call("POST", "/api/method/doktype.db.integrity", outsider, {})
    check("integrity rejects non-admins", st == 403, f"{st} {str(body)[:180]}")
else:
    check("ERD rejects non-admins", False, "outsider login failed")
    check("SQL rejects non-admins", False, "outsider login failed")
    check("integrity rejects non-admins", False, "outsider login failed")

print(f"dbconsole: {len(failures)} failure(s)")
sys.exit(1 if failures else 0)
PY
