#!/usr/bin/env bash
# Contacts/geo data DocTypes: Country/Currency masters are seeded at boot;
# Contact carries Contact Email/Phone child rows and Dynamic Links, and
# Address requires a Country link.
#
#   bash scripts/contacts.sh
set -uo pipefail
cd "$(dirname "$0")/.."
PORT=${PORT:-8481}
PY=${PYTHON:-$(command -v python3 || command -v python)}
BIN=${DOKTYPE_BIN:-}
if [ -z "$BIN" ]; then
  for candidate in target/debug/doktype-cli.exe target/debug/doktype-cli; do
    [ -x "$candidate" ] && BIN=$candidate && break
  done
fi
[ -n "$BIN" ] && [ -x "$BIN" ] || { echo "FAIL contacts | binary missing"; exit 1; }

WORK=target/contacts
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

st, body = call("POST", "/api/auth/login", body={"email": "admin@example.com", "password": "admin"})
token = body.get("token") if st == 200 else None
check("login admin", bool(token), f"{st} {str(body)[:160]}")
if not token:
    sys.exit(1)

for doctype, expect in [("Country", {"India", "United States"}), ("Currency", {"INR", "USD"})]:
    st, body = call("GET", f"/api/resource/{urllib.parse.quote(doctype)}?limit_page_length=50&fields=" + urllib.parse.quote(json.dumps(["name"])), token)
    names = {d.get("name") for d in unwrap(body) if isinstance(d, dict)} if st == 200 else set()
    check(f"{doctype} seeded", expect.issubset(names), f"{st} {names}")

st, body = call("POST", "/api/resource/Address", token, {
    "address_title": "HQ", "address_type": "Office",
    "address_line1": "1 Infinite Loop", "city": "Mumbai", "country": "India",
})
addr = unwrap(body)
check("Address created", st in (200, 201) and isinstance(addr, dict) and addr.get("country") == "India",
      f"{st} {str(body)[:250]}")

st, body = call("POST", "/api/resource/Address", token, {
    "address_title": "No Country", "address_type": "Office",
    "address_line1": "Nowhere", "city": "Nowhere",
})
check("Address requires a Country", st == 400, f"{st} {str(body)[:180]}")

st, body = call("POST", "/api/resource/ToDo", token, {"description": "contact link target"})
link_target = unwrap(body).get("name") if isinstance(unwrap(body), dict) else "x"
check("link target ToDo created", st in (200, 201) and link_target, f"{st} {str(body)[:160]}")

st, body = call("POST", "/api/resource/Contact", token, {
    "first_name": "Jane", "last_name": "Doe", "full_name": "Jane Doe",
    "email_id": "jane@example.com", "mobile_no": "+91 98200 00000",
    "salutation": "Ms", "gender": "Female", "company_name": "Acme",
    "address": addr.get("name") if isinstance(addr, dict) else "",
    "email_ids": [{"email_id": "jane@example.com", "is_primary": 1},
                  {"email_id": "jane.doe@work.example", "is_primary": 0}],
    "phone_nos": [{"phone": "+91 22 4000 0000", "is_primary_phone": 1},
                  {"phone": "+91 98200 00000", "is_primary_mobile_no": 1}],
    "links": [{"link_doctype": "ToDo", "link_name": link_target}],
})
contact = unwrap(body)
check("Contact with child tables created", st in (200, 201) and isinstance(contact, dict)
      and contact.get("full_name") == "Jane Doe", f"{st} {str(body)[:300]}")

if isinstance(contact, dict) and contact.get("name"):
    st, body = call("GET", f"/api/resource/Contact/{urllib.parse.quote(contact['name'])}", token)
    full = unwrap(body) if st == 200 else {}
    emails = full.get("email_ids") or []
    phones = full.get("phone_nos") or []
    links = full.get("links") or []
    check("child rows round-trip", len(emails) == 2 and len(phones) == 2 and len(links) == 1,
          f"emails={len(emails)} phones={len(phones)} links={len(links)}")

print(f"contacts: {len(failures)} failure(s)")
sys.exit(1 if failures else 0)
PY
