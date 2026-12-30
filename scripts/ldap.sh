#!/usr/bin/env bash
# LDAP directory auth (doktype.integrations.ldap_authenticate):
# disabled-settings gating, unreachable-directory handling, and admin
# gate always run. A live bind/search round-trip runs only when
# DOKTYPE_LDAP_TEST_URL (+ _BASE_DN/_USER/_PASSWORD) points at a real
# directory; otherwise that section SKIPs honestly.
#
#   bash scripts/ldap.sh
set -uo pipefail
cd "$(dirname "$0")/.."
PORT=${PORT:-8473}
PY=${PYTHON:-$(command -v python3 || command -v python)}
BIN=${DOKTYPE_BIN:-}
if [ -z "$BIN" ]; then
  for candidate in target/debug/doktype-cli.exe target/debug/doktype-cli; do
    [ -x "$candidate" ] && BIN=$candidate && break
  done
fi
[ -n "$BIN" ] && [ -x "$BIN" ] || { echo "FAIL ldap | binary missing"; exit 1; }

WORK=target/ldap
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

DOKTYPE_LDAP_TEST_URL="${DOKTYPE_LDAP_TEST_URL:-}" \
DOKTYPE_LDAP_TEST_BASE_DN="${DOKTYPE_LDAP_TEST_BASE_DN:-}" \
DOKTYPE_LDAP_TEST_USER="${DOKTYPE_LDAP_TEST_USER:-}" \
DOKTYPE_LDAP_TEST_PASSWORD="${DOKTYPE_LDAP_TEST_PASSWORD:-}" \
"$PY" - "$PORT" <<'PY'
import json, os, sys, urllib.error, urllib.parse, urllib.request

port = sys.argv[1]
base = f"http://127.0.0.1:{port}"
failures = []

def call(method, path, token=None, body=None):
    req = urllib.request.Request(base + path, method=method, headers={"Content-Type": "application/json"})
    if token:
        req.add_header("Authorization", "Bearer " + token)
    data = json.dumps(body).encode() if body is not None else None
    try:
        with urllib.request.urlopen(req, data, timeout=60) as resp:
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

# Disabled by default: the method reports enabled=false without dialling out.
st, body = call("POST", "/api/method/doktype.integrations.ldap_authenticate", token,
                {"username": "jane", "password": "secret"})
out = unwrap(body) if st == 200 else {}
check("disabled LDAP reports enabled=false", st == 200 and out.get("enabled") is False
      and out.get("authenticated") is False, f"{st} {str(body)[:220]}")

# Enabled but unreachable directory: graceful authenticated=false, not a 500.
st, body = call("PUT", "/api/resource/LDAP%20Settings/LDAP%20Settings", token, {
    "enabled": 1,
    "ldap_server_url": "ldap://127.0.0.1:3893",
    "base_dn": "dc=example,dc=com",
    "ldap_search_string": "uid={0}",
})
check("LDAP Settings saved", st == 200, f"{st} {str(body)[:220]}")
st, body = call("POST", "/api/method/doktype.integrations.ldap_authenticate", token,
                {"username": "jane", "password": "secret"})
out = unwrap(body) if st == 200 else {}
check("unreachable directory fails closed (no 500)",
      st == 200 and out.get("enabled") is True and out.get("authenticated") is False
      and "directory" in str(out.get("reason", "")),
      f"{st} {str(body)[:260]}")

# Non-admins are refused.
call("POST", "/api/auth/register", body={"name": "ldap outsider", "email": "ldap-outsider@example.com", "password": "12341234"})
st, body = call("POST", "/api/auth/login", body={"email": "ldap-outsider@example.com", "password": "12341234"})
outsider = body.get("token") if st == 200 else None
if outsider:
    st, body = call("POST", "/api/method/doktype.integrations.ldap_authenticate", outsider,
                    {"username": "jane", "password": "secret"})
    check("ldap_authenticate rejects non-admins", st == 403, f"{st} {str(body)[:180]}")
else:
    check("ldap_authenticate rejects non-admins", False, "outsider login failed")

# Live bind/search round-trip against a real directory when configured.
test_url = os.environ.get("DOKTYPE_LDAP_TEST_URL", "")
if test_url:
    st, body = call("PUT", "/api/resource/LDAP%20Settings/LDAP%20Settings", token, {
        "enabled": 1,
        "ldap_server_url": test_url,
        "base_dn": os.environ.get("DOKTYPE_LDAP_TEST_BASE_DN", "dc=example,dc=com"),
        "ldap_search_string": "uid={0}",
    })
    check("live LDAP settings saved", st == 200, f"{st} {str(body)[:200]}")
    user = os.environ.get("DOKTYPE_LDAP_TEST_USER", "")
    password = os.environ.get("DOKTYPE_LDAP_TEST_PASSWORD", "")
    st, body = call("POST", "/api/method/doktype.integrations.ldap_authenticate", token,
                    {"username": user, "password": password})
    out = unwrap(body) if st == 200 else {}
    check("live bind authenticates the test user",
          st == 200 and out.get("authenticated") is True and bool(out.get("dn")),
          f"{st} {str(body)[:260]}")
    st, body = call("POST", "/api/method/doktype.integrations.ldap_authenticate", token,
                    {"username": user, "password": "definitely-wrong"})
    out = unwrap(body) if st == 200 else {}
    check("live bind rejects a wrong password",
          st == 200 and out.get("authenticated") is False,
          f"{st} {str(body)[:260]}")
else:
    print("SKIP live LDAP bind (set DOKTYPE_LDAP_TEST_URL/_BASE_DN/_USER/_PASSWORD)")

print(f"ldap: {len(failures)} failure(s)")
sys.exit(1 if failures else 0)
PY
