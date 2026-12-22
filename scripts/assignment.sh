#!/usr/bin/env bash
# Assignment Rules: ToDos are auto-assigned on save from a condition,
# closed/reopened by the close condition, and cancelled by the unassign
# condition; rules are round-robin across users; ToDo is a forbidden target.
#
#   bash scripts/assignment.sh
set -uo pipefail
cd "$(dirname "$0")/.."
PORT=${PORT:-8463}
PY=${PYTHON:-$(command -v python3 || command -v python)}
BIN=${DOKTYPE_BIN:-}
if [ -z "$BIN" ]; then
  for candidate in target/debug/doktype-cli.exe target/debug/doktype-cli; do
    [ -x "$candidate" ] && BIN=$candidate && break
  done
fi
[ -n "$BIN" ] && [ -x "$BIN" ] || { echo "FAIL assignment | binary missing"; exit 1; }

WORK=target/assignment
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

for _ in $(seq 1 120); do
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

call("POST", "/api/resource/Module%20Def", token, {"module_name": "Test", "app_name": "assign"})
st, body = call("POST", "/api/doctype", token, {
    "name": "AItem",
    "module": "Test",
    "fields": [
        {"fieldname": "title", "fieldtype": "Data", "label": "Title", "reqd": 1, "in_list_view": 1},
        {"fieldname": "status", "fieldtype": "Select", "label": "Status", "options": "Open\nClosed\nCancelled", "in_list_view": 1},
    ],
    "permissions": [
        {"role": "System Manager", "read": 1, "write": 1, "create": 1, "delete": 1, "report": 1},
        {"role": "All", "read": 1, "create": 1, "write": 1},
    ],
})
check("AItem DocType created", st in (200, 201), f"{st} {str(body)[:200]}")

# ToDo is a forbidden target (Frappe AssignmentRule.validate_document_types).
st, body = call("POST", "/api/resource/Assignment%20Rule", token, {
    "name": "Bad Rule", "document_type": "ToDo", "description": "x",
    "assign_condition": "doc.status == 'Open'",
})
check("rule on ToDo rejected", st == 400, f"{st} {str(body)[:180]}")

st, body = call("POST", "/api/resource/Assignment%20Rule", token, {
    "name": "AItem Rule",
    "document_type": "AItem",
    "priority": 10,
    "description": "Handle the item",
    "assign_condition": "doc.status == 'Open'",
    "unassign_condition": "doc.status == 'Cancelled'",
    "close_condition": "doc.status == 'Closed'",
    "rule": "Round Robin",
    "users": [{"user": "admin@example.com"}],
})
check("Assignment Rule created", st in (200, 201), f"{st} {str(body)[:220]}")

def todos_for(name):
    st, body = call("GET", f"/api/resource/ToDo?filters={urllib.parse.quote(json.dumps([['reference_type','=','AItem'],['reference_name','=',name]]))}&limit_page_length=20", token)
    return unwrap(body) if st == 200 else []

st, body = call("POST", "/api/resource/AItem", token, {"title": "First", "status": "Open"})
first = unwrap(body).get("name")
check("matching doc created", st in (200, 201) and first, f"{st} {str(body)[:200]}")
rows = todos_for(first)
check("rule assigned a ToDo on create", len(rows) == 1
      and rows[0].get("allocated_to") == "admin@example.com"
      and rows[0].get("assignment_rule") == "AItem Rule"
      and rows[0].get("status") == "Open", str(rows)[:300])

call("PUT", f"/api/resource/AItem/{q(first)}", token, {"status": "Closed"})
rows = todos_for(first)
check("close condition closes the ToDo", rows and rows[0].get("status") == "Closed", str(rows)[:300])

call("PUT", f"/api/resource/AItem/{q(first)}", token, {"status": "Open"})
rows = todos_for(first)
check("reopened when the close condition no longer holds", rows and rows[0].get("status") == "Open", str(rows)[:300])

call("PUT", f"/api/resource/AItem/{q(first)}", token, {"status": "Cancelled"})
rows = todos_for(first)
check("unassign condition cancels the ToDo", rows and rows[0].get("status") == "Cancelled", str(rows)[:300])

st, body = call("POST", "/api/resource/AItem", token, {"title": "Second", "status": "Open"})
second = unwrap(body).get("name")
rows = todos_for(second)
check("new assignment after unassign", st in (200, 201) and len(rows) == 1 and rows[0].get("status") == "Open", str(rows)[:300])

st, body = call("POST", "/api/resource/AItem", token, {"title": "Third", "status": "Closed"})
third = unwrap(body).get("name")
check("non-matching condition assigns nothing", st in (200, 201) and todos_for(third) == [], str(todos_for(third))[:200])

# Disabled rule does nothing.
call("POST", "/api/resource/Assignment%20Rule", token, {
    "name": "Disabled Rule", "document_type": "AItem", "disabled": 1,
    "description": "off", "assign_condition": "doc.status == 'Closed'",
    "users": [{"user": "admin@example.com"}],
})
st, body = call("POST", "/api/resource/AItem", token, {"title": "Fourth", "status": "Closed"})
fourth = unwrap(body).get("name")
check("disabled rule does not assign", st in (200, 201) and todos_for(fourth) == [], str(todos_for(fourth))[:200])

print(f"assignment: {len(failures)} failure(s)")
sys.exit(1 if failures else 0)
PY
