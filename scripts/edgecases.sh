#!/usr/bin/env bash
# Edge cases around the 2026-12-30 hardening slice:
#  * FK triggers vs rename cascade (rename a linked-to Customer)
#  * delete guard (417) still intact with triggers present
#  * self-Link (tree parent) + Singles-target links
#  * Geolocation coercion variants (string coords, [lng,lat], null geometry)
#  * SQL console: semicolon inside a string literal (known conservative
#    rejection), keyword-in-literal acceptance, EXPLAIN
#  * ERD self-loop edge on a self-linking DocType
#
#   bash scripts/edgecases.sh
set -uo pipefail
cd "$(dirname "$0")/.."
PORT=${PORT:-8474}
PY=${PYTHON:-$(command -v python3 || command -v python)}
BIN=${DOKTYPE_BIN:-}
if [ -z "$BIN" ]; then
  for candidate in target/debug/doktype-cli.exe target/debug/doktype-cli; do
    [ -x "$candidate" ] && BIN=$candidate && break
  done
fi
[ -n "$BIN" ] && [ -x "$BIN" ] || { echo "FAIL edgecases | binary missing"; exit 1; }

WORK=target/edgecases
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

for _ in $(seq 1 150); do
  curl -fsS -m 2 "http://127.0.0.1:$PORT/api/health" >/dev/null 2>&1 && break
  sleep 0.5
done

"$PY" - "$PORT" <<'PY'
import json, sys, urllib.error, urllib.parse, urllib.request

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

call("POST", "/api/resource/Module%20Def", token, {"module_name": "Edge", "app_name": "edgecases"})
PERMS = [{"role": "System Manager", "read": 1, "write": 1, "create": 1, "delete": 1, "report": 1},
         {"role": "All", "read": 1, "create": 1, "write": 1}]

# --- Rename cascade vs FK triggers -------------------------------------
st, body = call("POST", "/api/resource/Customer", token, {"customer_name": "Rename Me"})
cust = unwrap(body).get("name") if st in (200, 201) else None
check("customer created", bool(cust), f"{st} {str(body)[:200]}")

st, body = call("POST", "/api/doctype", token, {
    "name": "EdgeOrder", "module": "Edge", "autoname": "field:title",
    "fields": [
        {"fieldname": "title", "fieldtype": "Data", "label": "Title", "reqd": 1},
        {"fieldname": "customer", "fieldtype": "Link", "label": "Customer", "options": "Customer"},
        {"fieldname": "where", "fieldtype": "Geolocation", "label": "Where"},
        {"fieldname": "settings_ref", "fieldtype": "Link", "label": "Settings Ref", "options": "LDAP Settings"},
    ],
    "permissions": PERMS,
})
check("EdgeOrder DocType created", st in (200, 201), f"{st} {str(body)[:250]}")

st, body = call("POST", "/api/resource/EdgeOrder", token, {"title": "Order 1", "customer": cust})
check("order linked to customer", st in (200, 201), f"{st} {str(body)[:250]}")

# Delete guard: referenced Customer cannot be deleted (417), force aside.
st, body = call("DELETE", f"/api/resource/Customer/{q(cust)}", token)
check("delete guard blocks referenced customer (417)", st == 417, f"{st} {str(body)[:220]}")

# Rename the customer: cascade must update the Link (and FK triggers must
# not abort the cascade — parent name changes first by design).
st, body = call("POST", "/api/method/frappe.client.rename_doc", token,
                {"doctype": "Customer", "old_name": cust, "new_name": "Renamed Customer"})
check("rename referenced customer succeeds", st == 200, f"{st} {str(body)[:250]}")
st, body = call("GET", "/api/resource/EdgeOrder/Order%201", token)
doc = unwrap(body) if st == 200 else {}
check("link cascaded to new name", doc.get("customer") == "Renamed Customer", str(doc)[:250])

# --- Self-link + Singles-target links -----------------------------------
st, body = call("POST", "/api/doctype", token, {
    "name": "EdgeCategory", "module": "Edge", "autoname": "field:title", "is_tree": 1,
    "fields": [
        {"fieldname": "title", "fieldtype": "Data", "label": "Title", "reqd": 1},
        {"fieldname": "parent_category", "fieldtype": "Link", "label": "Parent", "options": "EdgeCategory"},
    ],
    "permissions": PERMS,
})
check("self-link DocType created", st in (200, 201), f"{st} {str(body)[:250]}")
st, body = call("POST", "/api/resource/EdgeCategory", token, {"title": "Root"})
check("tree root created", st in (200, 201), f"{st} {str(body)[:220]}")
st, body = call("POST", "/api/resource/EdgeCategory", token,
                {"title": "Child", "parent_category": "Root"})
check("self-link to existing parent accepted", st in (200, 201), f"{st} {str(body)[:220]}")
st, body = call("POST", "/api/resource/EdgeCategory", token,
                {"title": "Orphan", "parent_category": "No Such Parent"})
check("self-link to missing parent rejected", st == 400, f"{st} {str(body)[:220]}")

st, body = call("POST", "/api/resource/EdgeOrder", token,
                {"title": "Order S", "settings_ref": "LDAP Settings"})
check("link to a Single (its own name) accepted", st in (200, 201), f"{st} {str(body)[:220]}")
st, body = call("POST", "/api/resource/EdgeOrder", token,
                {"title": "Order Bad", "settings_ref": "Bogus Settings"})
check("link to a Single with a bogus name rejected", st == 400, f"{st} {str(body)[:220]}")

# --- Geolocation coercion variants ---------------------------------------
cases = [
    ("string coords", {"lat": "28.61", "lng": "77.20"}, True),
    ("bare [lng,lat] pair", [77.20, 28.61], True),
    ("GeoJSON point", {"type": "Point", "coordinates": [77.20, 28.61]}, True),
    ("null geometry Feature", {"type": "Feature", "geometry": None}, False),
    ("lng out of range", {"lat": 10, "lng": 190}, False),
    ("lat negative out of range", {"lat": -91, "lng": 10}, False),
    ("missing lng", {"lat": 10}, False),
    ("plain text", "somewhere", False),
]
for i, (label, value, ok) in enumerate(cases):
    st, body = call("POST", "/api/resource/EdgeOrder", token,
                    {"title": f"Geo {i}", "where": value})
    check(f"geo: {label} -> {'accepted' if ok else 'rejected'}",
          (st in (200, 201)) if ok else (st == 400), f"{st} {str(body)[:200]}")

# --- SQL console edges -----------------------------------------------------
st, body = call("POST", "/api/method/doktype.db.query", token, {"sql": "EXPLAIN SELECT 1"})
out = unwrap(body) if st == 200 else {}
check("SQL EXPLAIN works", st == 200 and out.get("row_count", 0) >= 1, f"{st} {str(body)[:200]}")
st, body = call("POST", "/api/method/doktype.db.query", token,
                {"sql": "SELECT 'delete;drop' AS w"})
# Documented conservative behaviour: any ';' in the statement is refused,
# even inside a string literal (single-statement guarantee beats lexing).
check("SQL semicolon-in-literal conservatively refused (known limitation)",
      st == 400, f"{st} {str(body)[:200]}")
st, body = call("POST", "/api/method/doktype.db.query", token,
                {"sql": "WITH x AS (SELECT 1 AS one) DELETE FROM x"})
check("SQL WITH…DELETE refused", st == 400, f"{st} {str(body)[:200]}")
st, body = call("POST", "/api/method/doktype.db.query", token,
                {"sql": "SELECT \"name\" FROM \"tabEdgeOrder\" LIMIT 1000"})
out = unwrap(body) if st == 200 else {}
check("SQL row cap truncates at limit+probe", st == 200 and out.get("row_count", 0) <= 500,
      f"{st} {str(out)[:160]}")

# --- ERD self-loop ---------------------------------------------------------
st, body = call("POST", "/api/method/doktype.db.erd", token, {})
erd = unwrap(body) if st == 200 else {}
edges = erd.get("edges", [])
check("ERD carries the self-link edge",
      any(e.get("from") == "EdgeCategory" and e.get("to") == "EdgeCategory"
          and e.get("field") == "parent_category" for e in edges),
      str([e for e in edges if e.get("from") == "EdgeCategory"])[:250])
check("ERD carries the Singles-target link edge",
      any(e.get("from") == "EdgeOrder" and e.get("field") == "settings_ref"
          and e.get("to") == "LDAP Settings" for e in edges),
      str([e for e in edges if e.get("from") == "EdgeOrder"])[:250])

print(f"edgecases: {len(failures)} failure(s)")
sys.exit(1 if failures else 0)
PY
