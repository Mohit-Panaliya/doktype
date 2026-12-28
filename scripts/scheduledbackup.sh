#!/usr/bin/env bash
# Scheduled backups (bench parity): the built-in Scheduled Job Type method
# `doktype.db.backup` snapshots into $DOKTYPE_BACKUP_DIR on cron, via Run
# Now, and honours the backup-encryption key; stopped jobs never fire.
#
#   bash scripts/scheduledbackup.sh
set -uo pipefail
cd "$(dirname "$0")/.."
PORT=${PORT:-8490}
export PORT
PY=${PYTHON:-$(command -v python3 || command -v python)}
BIN=${DOKTYPE_BIN:-}
if [ -z "$BIN" ]; then
  for candidate in target/debug/doktype-cli.exe target/debug/doktype-cli; do
    [ -x "$candidate" ] && BIN=$candidate && break
  done
fi
[ -n "$BIN" ] && [ -x "$BIN" ] || { echo "FAIL scheduledbackup | binary missing"; exit 1; }

WORK=target/scheduledbackup-test
rm -rf "$WORK"; mkdir -p "$WORK/backups"
BACKUP_DIR="$(pwd)/$WORK/backups"
export DOKTYPE_DB="$WORK/doktype.db"
export DATABASE_URL="sqlite://$WORK/app.sqlite?mode=rwc"
export LOG_LEVEL=warn
export DOKTYPE_BACKUP_DIR="$BACKUP_DIR"

pid=""
start_server() {
  local extra="$1" log="$2"
  eval "$extra \"./$BIN\" start > \"$WORK/$log\" 2>&1 &"
  pid=$!
  for _ in $(seq 1 120); do
    curl -fsS -m 2 "http://127.0.0.1:$PORT/api/health" >/dev/null 2>&1 && return 0
    sleep 0.5
  done
  echo "FAIL scheduledbackup | server did not come up"
  return 1
}
stop_server() { kill "$pid" 2>/dev/null || true; sleep 2; }
cleanup() {
  [ -n "$pid" ] && kill "$pid" 2>/dev/null || true
  case "$(uname -s)" in MINGW*|MSYS*|CYGWIN*) [ -n "$pid" ] && taskkill //PID "$pid" //T //F >/dev/null 2>&1 || true ;; esac
}
trap cleanup EXIT

count_backups() { ls "$BACKUP_DIR"/doktype-*.db 2>/dev/null | wc -l | tr -d ' '; }

start_server "" boot1.log || exit 1

"$PY" - "$PORT" "$BACKUP_DIR" <<'PY'
import glob, json, os, sys, time, urllib.error, urllib.parse, urllib.request

port, backup_dir = sys.argv[1], sys.argv[2]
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

def backups():
    return sorted(glob.glob(os.path.join(backup_dir, "doktype-*.db")))

st, body = call("POST", "/api/auth/login", body={"email": "admin@example.com", "password": "admin"})
token = body.get("token") if st == 200 else None
check("login admin", bool(token), f"{st} {str(body)[:160]}")
if not token:
    sys.exit(1)

st, body = call("POST", "/api/resource/Scheduled%20Job%20Type", token=token,
    body={"method": "doktype.db.backup", "cron_format": "0 2 * * *", "stopped": 0})
job = (body.get("data") or {}).get("name") or "doktype.db.backup"
check("Scheduled Job Type created", st in (200, 201) and job == "doktype.db.backup", f"{st} {str(body)[:200]}")

# Run Now: immediate snapshot through the scheduler path.
st, body = call("POST", "/api/method/doktype.scheduler.run_job", token=token,
    body={"scheduled_job_type": "doktype.db.backup"})
msg = body.get("message") or {}
try:
    details = json.loads(msg.get("details") or "{}")
except Exception:
    details = {}
check("Run Now reports a backup", st == 200 and bool(details.get("backup")) and details.get("encrypted") is False, f"{st} {str(body)[:250]}")
files = backups()
check("Run Now wrote one snapshot", len(files) == 1, files)
if files:
    head = open(files[0], "rb").read(15)
    check("snapshot is plaintext sqlite without a key", head == b"SQLite format 3", head)

st, body = call("GET", "/api/resource/Scheduled%20Job%20Log?limit_page_length=20&fields="
    + urllib.parse.quote(json.dumps(["scheduled_job_type", "status", "details"])), token=token)
logs = body.get("data") or []
check("Scheduled Job Log records Success",
      any(l.get("status") == "Success" and "doktype-" in str(l.get("details") or "") for l in logs), logs[:2])

# Cron due-fire: backdate next_execution; the 5s tick must run the job.
call("PUT", "/api/resource/Scheduled%20Job%20Type/doktype.db.backup", token=token,
     body={"next_execution": "2020-01-01 00:00:00"})
deadline = time.time() + 30
while time.time() < deadline and len(backups()) < 2:
    time.sleep(1)
check("cron tick fires the due backup job", len(backups()) >= 2, backups())

# Stopped jobs never fire, even when due.
call("PUT", "/api/resource/Scheduled%20Job%20Type/doktype.db.backup", token=token,
     body={"stopped": 1, "next_execution": "2020-01-01 00:00:00"})
before = len(backups())
time.sleep(8)
check("stopped job does not fire", len(backups()) == before, f"{before} -> {len(backups())}")
call("PUT", "/api/resource/Scheduled%20Job%20Type/doktype.db.backup", token=token, body={"stopped": 0})

print(f"scheduledbackup: {len(failures)} failure(s)")
sys.exit(1 if failures else 0)
PY
rc1=$?
[ $rc1 -eq 0 ] || echo "FAIL scheduledbackup | phase 1"
stop_server

# Encrypted scheduled backup once a key is configured.
start_server "DOKTYPE_BACKUP_ENCRYPTION_KEY=scheduled-test-key" boot2.log || exit 1
"$PY" - "$PORT" "$BACKUP_DIR" <<'PY'
import glob, json, os, sys, urllib.error, urllib.request
port, backup_dir = sys.argv[1], sys.argv[2]
base = f"http://127.0.0.1:{port}"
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
st, body = call("POST", "/api/auth/login", body={"email": "admin@example.com", "password": "admin"})
token = body.get("token") if st == 200 else None
assert token, "login failed"
st, body = call("POST", "/api/method/doktype.scheduler.run_job", token=token,
    body={"scheduled_job_type": "doktype.db.backup"})
msg = body.get("message") or {}
try:
    details = json.loads(msg.get("details") or "{}")
except Exception:
    details = {}
assert details.get("encrypted") is True, f"expected encrypted backup: {st} {str(body)[:250]}"
path = details.get("backup") or ""
head = open(path, "rb").read(24) if path and os.path.exists(path) else b""
assert b"doktype-backup-enc" in head, f"snapshot lacks enc header: {head!r}"
print("PASS encrypted scheduled backup carries the doktype-backup-enc header")
PY
rc2=$?
stop_server

fail=0
[ $rc1 -eq 0 ] || fail=$((fail+1))
[ $rc2 -eq 0 ] || fail=$((fail+1))
echo "scheduledbackup: $fail failure(s)"
[ "$fail" -eq 0 ]
