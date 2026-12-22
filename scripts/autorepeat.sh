#!/usr/bin/env bash
# Auto Repeat: due Active rules copy their reference document on the
# scheduler tick, advance next_schedule_date past today, and complete when
# the end date passed; rules are refused for DocTypes without
# allow_auto_repeat.
#
#   bash scripts/autorepeat.sh
set -uo pipefail
cd "$(dirname "$0")/.."
PORT=${PORT:-8464}
PY=${PYTHON:-$(command -v python3 || command -v python)}
BIN=${DOKTYPE_BIN:-}
if [ -z "$BIN" ]; then
  for candidate in target/debug/doktype-cli.exe target/debug/doktype-cli; do
    [ -x "$candidate" ] && BIN=$candidate && break
  done
fi
[ -n "$BIN" ] && [ -x "$BIN" ] || { echo "FAIL autorepeat | binary missing"; exit 1; }

WORK=target/autorepeat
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
import datetime, json, sys, time, urllib.error, urllib.parse, urllib.request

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

call("POST", "/api/resource/Module%20Def", token, {"module_name": "Test", "app_name": "autorepeat"})
st, body = call("POST", "/api/doctype", token, {
    "name": "RepeatItem",
    "module": "Test",
    "allow_auto_repeat": 1,
    "fields": [
        {"fieldname": "title", "fieldtype": "Data", "label": "Title", "reqd": 1, "in_list_view": 1},
        {"fieldname": "status", "fieldtype": "Select", "label": "Status", "options": "Open\nClosed", "in_list_view": 1},
    ],
    "permissions": [
        {"role": "System Manager", "read": 1, "write": 1, "create": 1, "delete": 1, "report": 1},
        {"role": "All", "read": 1, "create": 1, "write": 1},
    ],
})
check("RepeatItem DocType (allow_auto_repeat)", st in (200, 201), f"{st} {str(body)[:200]}")

st, body = call("POST", "/api/resource/RepeatItem", token, {"title": "Original", "status": "Open"})
original = unwrap(body).get("name")
check("reference document created", st in (200, 201) and original, f"{st} {str(body)[:200]}")

# ToDo does not allow auto repeat -> refused.
st, body = call("POST", "/api/resource/Auto%20Repeat", token, {
    "reference_doctype": "ToDo", "reference_document": "x", "frequency": "Daily",
    "start_date": "2026-12-15", "next_schedule_date": "2026-12-15",
})
check("rule refused without allow_auto_repeat", st == 400, f"{st} {str(body)[:180]}")

st, body = call("POST", "/api/resource/Auto%20Repeat", token, {
    "reference_doctype": "RepeatItem", "reference_document": original,
    "frequency": "Daily", "start_date": "2026-12-15", "next_schedule_date": "2026-12-15",
})
rule = unwrap(body).get("name")
check("due rule created", st in (200, 201) and rule, f"{st} {str(body)[:200]}")

def items():
    st, body = call("GET", "/api/resource/RepeatItem?limit_page_length=50&fields=" + urllib.parse.quote(json.dumps(["name", "title"])), token)
    return unwrap(body) if st == 200 else []

deadline = time.time() + 45
copies = []
while time.time() < deadline:
    rows = items()
    copies = [r for r in rows if r.get("name") != original]
    if copies:
        break
    time.sleep(2)
check("tick created a repeated document", len(copies) == 1, str(copies)[:300])
check("copy carries the reference values", copies and copies[0].get("title") == "Original", str(copies)[:200])

st, body = call("GET", f"/api/resource/Auto%20Repeat/{q(rule)}", token)
rule_doc = unwrap(body)
next_date = str(rule_doc.get("next_schedule_date", ""))[:10]
check("next schedule date advanced past today",
      next_date >= datetime.date.today().isoformat(), next_date)

# End date passed -> Completed, no new copy.
st, body = call("POST", "/api/resource/Auto%20Repeat", token, {
    "reference_doctype": "RepeatItem", "reference_document": original,
    "frequency": "Daily", "start_date": "2026-11-01", "next_schedule_date": "2026-11-01",
    "end_date": "2026-11-02",
})
ended = unwrap(body).get("name")
deadline = time.time() + 30
status = ""
while time.time() < deadline:
    st, body = call("GET", f"/api/resource/Auto%20Repeat/{q(ended)}", token)
    status = str(unwrap(body).get("status", ""))
    if status == "Completed":
        break
    time.sleep(2)
check("expired rule becomes Completed", status == "Completed", status)

# make_auto_repeat method (Desk button) returns a rule with today's schedule.
st, body = call("POST", "/api/method/frappe.automation.doctype.auto_repeat.auto_repeat.make_auto_repeat",
                token, {"doctype": "RepeatItem", "docname": original, "frequency": "Weekly"})
made = unwrap(body)
check("make_auto_repeat method creates a rule", st == 200
      and made.get("reference_document") == original
      and made.get("frequency") == "Weekly"
      and str(made.get("next_schedule_date", ""))[:10] == datetime.date.today().isoformat(),
      f"{st} {str(made)[:220]}")

print(f"autorepeat: {len(failures)} failure(s)")
sys.exit(1 if failures else 0)
PY
