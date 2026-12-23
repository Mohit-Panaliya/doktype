#!/usr/bin/env bash
# Mail-to-doc: an inbound email creates a document of an email_append_to
# DocType with meta-derived subject/sender fields and a linked Communication.
#
#   bash scripts/mailtodoc.sh
set -uo pipefail
cd "$(dirname "$0")/.."
PORT=${PORT:-8470}
PY=${PYTHON:-$(command -v python3 || command -v python)}
BIN=${DOKTYPE_BIN:-}
if [ -z "$BIN" ]; then
  for candidate in target/debug/doktype-cli.exe target/debug/doktype-cli; do
    [ -x "$candidate" ] && BIN=$candidate && break
  done
fi
[ -n "$BIN" ] && [ -x "$BIN" ] || { echo "FAIL mailtodoc | binary missing"; exit 1; }

WORK=target/mailtodoc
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

call("POST", "/api/resource/Module%20Def", token, {"module_name": "Test", "app_name": "mailtodoc"})
st, body = call("POST", "/api/doctype", token, {
    "name": "InboxItem",
    "module": "Test",
    "email_append_to": 1,
    "subject_field": "title",
    "sender_field": "sender",
    "sender_name_field": "sender_name",
    "fields": [
        {"fieldname": "title", "fieldtype": "Data", "label": "Title", "in_list_view": 1},
        {"fieldname": "sender", "fieldtype": "Data", "label": "Sender", "in_list_view": 1},
        {"fieldname": "sender_name", "fieldtype": "Data", "label": "Sender Name"},
        {"fieldname": "account", "fieldtype": "Link", "label": "Account", "options": "Email Account"},
    ],
    "permissions": [
        {"role": "System Manager", "read": 1, "write": 1, "create": 1, "delete": 1, "report": 1},
        {"role": "All", "read": 1, "create": 1, "write": 1},
    ],
})
check("InboxItem DocType (email_append_to)", st in (200, 201), f"{st} {str(body)[:250]}")

st, body = call("POST", "/api/resource/Email%20Account", token, {
    "email_account_name": "Support", "email_id": "support@example.com",
})
check("Support email account created", st in (200, 201), f"{st} {str(body)[:200]}")

long_subject = "Re: " + "A very long subject line " * 10
st, body = call("POST", "/api/method/doktype.email.receive", token, {
    "doctype": "InboxItem",
    "subject": long_subject,
    "sender": "jane@example.com",
    "sender_name": "Jane Doe",
    "content": "<p>Hello from mail</p>",
    "message_id": "<abc@example.com>",
    "email_account": "Support",
})
out = unwrap(body) if st == 200 else {}
check("receive creates the document", st == 200 and out.get("document") and out.get("communication"),
      f"{st} {str(body)[:250]}")

st, body = call("GET", f"/api/resource/InboxItem/{q(str(out.get('document', 'x')))}", token)
doc = unwrap(body) if st == 200 else {}
check("subject derived into subject_field (140 cap)",
      st == 200 and len(str(doc.get("title", ""))) == 140 and str(doc.get("title", "")).startswith("Re: "),
      str(doc)[:250])
check("sender + sender name derived",
      doc.get("sender") == "jane@example.com" and doc.get("sender_name") == "Jane Doe", str(doc)[:250])

st, body = call("GET", f"/api/resource/Communication/{q(str(out.get('communication', 'x')))}", token)
comm = unwrap(body) if st == 200 else {}
check("Communication linked to the document",
      st == 200 and comm.get("reference_doctype") == "InboxItem"
      and comm.get("reference_name") == out.get("document")
      and comm.get("sent_or_received") == "Received"
      and comm.get("message_id") == "<abc@example.com>",
      str(comm)[:300])

# A DocType without email_append_to is refused.
st, body = call("POST", "/api/method/doktype.email.receive", token, {
    "doctype": "ToDo", "subject": "x", "sender": "a@b.c",
})
check("non-append DocType refused", st == 400, f"{st} {str(body)[:180]}")

# Non-admins cannot inject mail.
call("POST", "/api/auth/register", body={"name": "mail outsider", "email": "mail-outsider@example.com", "password": "12341234"})
st, body = call("POST", "/api/auth/login", body={"email": "mail-outsider@example.com", "password": "12341234"})
outsider = body.get("token") if st == 200 else None
if outsider:
    st, body = call("POST", "/api/method/doktype.email.receive", outsider, {
        "doctype": "InboxItem", "subject": "x", "sender": "a@b.c",
    })
    check("receive rejects non-admins", st == 403, f"{st} {str(body)[:180]}")
else:
    check("receive rejects non-admins", False, "outsider login failed")

print(f"mailtodoc: {len(failures)} failure(s)")
sys.exit(1 if failures else 0)
PY
