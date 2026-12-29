#!/usr/bin/env bash
# Web Form subroutes (Frappe get_page_info_from_web_form parity):
# base definition, create (submit), list (own documents), doc view,
# update (submit/{docname}, allow_edit-gated), ownership + login gates.
#
#   bash scripts/webform.sh
set -uo pipefail
cd "$(dirname "$0")/.."
PORT=${PORT:-8492}
PY=${PYTHON:-$(command -v python3 || command -v python)}
BIN=${DOKTYPE_BIN:-}
if [ -z "$BIN" ]; then
  for candidate in target/debug/doktype-cli.exe target/debug/doktype-cli; do
    [ -x "$candidate" ] && BIN=$candidate && break
  done
fi
[ -n "$BIN" ] && [ -x "$BIN" ] || { echo "FAIL webform | binary missing"; exit 1; }

WORK=target/webform-test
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
import json, sys, urllib.error, urllib.request

port = sys.argv[1]
base = f"http://127.0.0.1:{port}"
failures = []

def call(method, path, body=None, token=None):
    req = urllib.request.Request(base + path, method=method,
        headers={"Content-Type": "application/json",
                 **({"Authorization": "Bearer " + token} if token else {})},
        data=json.dumps(body).encode() if body is not None else None)
    try:
        with urllib.request.urlopen(req) as resp:
            return resp.status, json.loads(resp.read() or b"{}")
    except urllib.error.HTTPError as e:
        return e.code, json.loads(e.read() or b"{}")

def check(name, cond, detail=""):
    print(("PASS " if cond else "FAIL ") + name + ("" if cond else f"  <- {detail}"))
    if not cond:
        failures.append(name)

def login(email, password):
    st, body = call("POST", "/api/auth/login", body={"email": email, "password": password})
    return body.get("token") if st == 200 else None

admin = login("admin@example.com", "admin")
check("login admin", bool(admin))
if not admin:
    sys.exit(1)

st, body = call("POST", "/api/doctype", token=admin, body={
    "name": "WfItem", "module": "Custom",
    "fields": [
        {"fieldname": "title", "fieldtype": "Data", "label": "Title", "reqd": 1},
        {"fieldname": "notes", "fieldtype": "Data", "label": "Notes"},
    ],
    "permissions": [
        {"role": "System Manager", "read": 1, "write": 1, "create": 1, "delete": 1, "report": 1},
    ],
})
check("WfItem DocType created", st in (200, 201), f"{st} {str(body)[:250]}")

def make_form(route, **extra):
    body = {
        "title": f"Form {route}", "route": route, "doc_type": "WfItem",
        "published": 1, "login_required": 1, "allow_multiple": 1,
        "web_form_fields": [
            {"fieldname": "title", "label": "Title", "fieldtype": "Data", "reqd": 1},
            {"fieldname": "notes", "label": "Notes", "fieldtype": "Data"},
        ],
    }
    body.update(extra)
    return call("POST", "/api/resource/Web%20Form", token=admin, body=body)

st, body = make_form("feedback", allow_edit=1)
check("editable Web Form created", st in (200, 201), f"{st} {str(body)[:250]}")
st, body = make_form("feedback-ro", allow_edit=0)
check("read-only Web Form created", st in (200, 201), f"{st} {str(body)[:250]}")
st, body = make_form("feedback-draft", published=0, allow_edit=1)
check("draft Web Form created", st in (200, 201), f"{st} {str(body)[:250]}")

st, body = call("GET", "/api/webform/feedback")
check("form definition is public and carries edit flags",
      st == 200 and (body.get("allow_edit") is True) and (body.get("login_required") is True),
      f"{st} {str(body)[:250]}")

st, body = call("GET", "/api/webform/feedback-draft")
check("unpublished form definition 404s", st == 404, f"{st} {str(body)[:160]}")

st, body = call("POST", "/api/webform/feedback/submit", token=admin,
                body={"values": {"title": "First", "notes": "n1", "hacker": "x"}})
doc_a = ((body.get("message") or {}).get("name") or "")
check("submit creates a document", st == 200 and bool(doc_a), f"{st} {str(body)[:250]}")

st, body = call("POST", "/api/webform/feedback/submit", body={"values": {"title": "Guest try"}})
check("guest submit on login_required form refused", st == 401, f"{st} {str(body)[:200]}")

st, body = call("GET", "/api/webform/feedback/list", token=admin)
rows = body.get("data") or []
check("list shows the owner's documents",
      any(r.get("name") == doc_a and r.get("title") == "First" for r in rows), rows)

st, body = call("GET", "/api/webform/feedback/list")
check("guest list on login_required form refused", st == 401, f"{st} {str(body)[:160]}")

st, body = call("GET", f"/api/webform/feedback/doc/{doc_a}", token=admin)
data = body.get("data") or {}
check("doc view returns whitelisted values only",
      st == 200 and data.get("title") == "First" and "hacker" not in data, f"{st} {str(body)[:300]}")

st, body = call("POST", f"/api/webform/feedback/submit/{doc_a}", token=admin,
                body={"values": {"notes": "n2"}})
check("update through the form succeeds", st == 200, f"{st} {str(body)[:250]}")
st, body = call("GET", f"/api/webform/feedback/doc/{doc_a}", token=admin)
check("updated value persisted, title untouched",
      (body.get("data") or {}).get("notes") == "n2" and (body.get("data") or {}).get("title") == "First",
      str(body)[:250])

# Second user: neither owner nor permitted on WfItem.
call("POST", "/api/auth/register", body={
    "email": "plain@example.com", "password": "plainpass123", "name": "Plain User"})
plain = login("plain@example.com", "plainpass123")
check("login plain user", bool(plain))
st, body = call("GET", f"/api/webform/feedback/doc/{doc_a}", token=plain)
check("non-owner doc access refused", st == 403, f"{st} {str(body)[:200]}")
st, body = call("GET", "/api/webform/feedback/list", token=plain)
check("non-owner list is empty", st == 200 and (body.get("data") or []) == [], f"{st} {str(body)[:200]}")

# allow_edit=0 form: create works, update refused.
st, body = call("POST", "/api/webform/feedback-ro/submit", token=admin,
                body={"values": {"title": "Locked"}})
doc_b = ((body.get("message") or {}).get("name") or "")
check("read-only form still creates", st == 200 and bool(doc_b), f"{st} {str(body)[:250]}")
st, body = call("POST", f"/api/webform/feedback-ro/submit/{doc_b}", token=admin,
                body={"values": {"notes": "nope"}})
check("update refused when allow_edit is off", st == 403 and "Editing is not allowed" in str(body),
      f"{st} {str(body)[:250]}")

print(f"webform: {len(failures)} failure(s)")
sys.exit(1 if failures else 0)
PY
