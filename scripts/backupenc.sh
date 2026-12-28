#!/usr/bin/env bash
# Backup encryption: with DOKTYPE_BACKUP_ENCRYPTION_KEY set, db:backup
# seals the snapshot (doktype-backup-enc:v1 header), restore decrypts it,
# and a wrong/missing key fails loudly instead of restoring ciphertext.
# Also covers Domain gating (DOKTYPE_DOMAIN hides other domains' modules
# from /api/doctype).
#
#   bash scripts/backupenc.sh
set -uo pipefail
cd "$(dirname "$0")/.."
PORT=${PORT:-8483}
PY=${PYTHON:-$(command -v python3 || command -v python)}
BIN=${DOKTYPE_BIN:-}
if [ -z "$BIN" ]; then
  for candidate in target/debug/doktype-cli.exe target/debug/doktype-cli; do
    [ -x "$candidate" ] && BIN=$candidate && break
  done
fi
[ -n "$BIN" ] && [ -x "$BIN" ] || { echo "FAIL backupenc | binary missing"; exit 1; }

WORK=target/backupenc
rm -rf "$WORK"; mkdir -p "$WORK"
export DOKTYPE_DB="$WORK/main.db"
export DATABASE_URL="sqlite://$WORK/app.sqlite?mode=rwc"
export LOG_LEVEL=warn
export DOKTYPE_BACKUP_ENCRYPTION_KEY="test-backup-key-0123456789"

DOKTYPE_DB="$WORK/main.db" DATABASE_URL="sqlite://$WORK/app.sqlite?mode=rwc" \
  PORT="$PORT" BINDING=127.0.0.1 LOG_LEVEL=warn DOKTYPE_DOMAIN=Education \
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

fail=0
note() { echo "$1"; }
check() { if eval "$2"; then note "PASS $1"; else note "FAIL $1  <- $3"; fail=$((fail+1)); fi; }

TOKEN=$("$PY" - "$PORT" <<'PY'
import json, sys, urllib.request
port = sys.argv[1]
req = urllib.request.Request(f"http://127.0.0.1:{port}/api/auth/login",
    data=json.dumps({"email": "admin@example.com", "password": "admin"}).encode(),
    headers={"Content-Type": "application/json"}, method="POST")
with urllib.request.urlopen(req) as resp:
    print(json.loads(resp.read()).get("token", ""))
PY
)
[ -n "$TOKEN" ] || { echo "FAIL backupenc | login failed"; exit 1; }
note "PASS login admin"

# Domain rows exist; restrict a module to Healthcare, then confirm the
# Education site cannot see its DocTypes.
"$PY" - "$PORT" "$TOKEN" <<'PY'
import json, sys, urllib.error, urllib.request
port, token = sys.argv[1], sys.argv[2]
base = f"http://127.0.0.1:{port}"
def call(method, path, body=None):
    req = urllib.request.Request(base + path, method=method,
        headers={"Content-Type": "application/json", "Authorization": "Bearer " + token},
        data=json.dumps(body).encode() if body is not None else None)
    try:
        with urllib.request.urlopen(req) as resp:
            return resp.status, json.loads(resp.read() or b"{}")
    except urllib.error.HTTPError as e:
        return e.code, json.loads(e.read() or b"{}")
st, body = call("GET", "/api/resource/Domain?limit_page_length=20&fields=" + __import__("urllib.parse").parse.quote(json.dumps(["name"])))
names = {d.get("name") for d in (body.get("data") or [])}
assert {"Education", "Healthcare"} <= names, f"domains seeded: {names}"
print("PASS domains seeded")
# Healthcare-only module + its DocType.
call("POST", "/api/resource/Module%20Def", {"module_name": "HealthMod", "app_name": "health", "restrict_to_domain": "Healthcare"})
st, body = call("POST", "/api/doctype", {"name": "HealthRecord", "module": "HealthMod",
    "fields": [{"fieldname": "title", "fieldtype": "Data", "label": "Title"}],
    "permissions": [{"role": "System Manager", "read": 1, "write": 1, "create": 1, "report": 1}]})
assert st == 400 and "restricted" in str(body), f"expected foreign-domain refusal, got {st} {str(body)[:200]}"
print("PASS DocType save in a foreign-domain module is refused")
st, body = call("GET", "/api/doctype")
names = {d.get("name") for d in (body if isinstance(body, list) else body.get("data") or [])}
assert "HealthRecord" not in names, "foreign-domain DocType leaked into /api/doctype"
print("PASS foreign-domain DocType hidden from /api/doctype")
PY
[ $? -eq 0 ] || fail=$((fail+1))

# CLI tasks cannot open a DB the server holds (Turso file lock): stop it.
kill "$pid" 2>/dev/null || true
sleep 2

# Encrypted backup -> restore decrypts; wrong key is refused.
"$BIN" task db:backup to:"$WORK/enc.db" >"$WORK/b.log" 2>&1
check "encrypted backup exits 0" "[ $? -eq 0 ]" "$(cat $WORK/b.log)"
check "backup carries the enc header" "head -c 24 $WORK/enc.db | grep -q doktype-backup-enc" "$(head -c 40 $WORK/enc.db)"
check "backup is not plaintext sqlite" "! head -c 15 $WORK/enc.db | grep -q 'SQLite format 3'" ""

"$BIN" task db:restore from:"$WORK/enc.db" to:"$WORK/restored.db" >"$WORK/r.log" 2>&1
check "restore decrypts exits 0" "[ $? -eq 0 ]" "$(cat $WORK/r.log)"
check "restored file is sqlite" "head -c 15 $WORK/restored.db | grep -q 'SQLite format 3'" ""

DOKTYPE_BACKUP_ENCRYPTION_KEY=wrong-key "$BIN" task db:restore from:"$WORK/enc.db" to:"$WORK/bad.db" >"$WORK/bad.log" 2>&1
RC=$?
check "wrong key restore refused" "[ $RC -ne 0 ] && [ ! -f $WORK/bad.db ]" "rc=$RC"

echo "backupenc: $fail failure(s)"
[ "$fail" -eq 0 ]
