#!/usr/bin/env bash
# Job log retention: finished RQ Jobs and Scheduled Job Logs are capped by
# count (and age) on every scheduler tick; queued work is never pruned.
#
#   bash scripts/retention.sh
set -uo pipefail
cd "$(dirname "$0")/.."
PORT=${PORT:-8462}
PY=${PYTHON:-$(command -v python3 || command -v python)}
BIN=${DOKTYPE_BIN:-}
if [ -z "$BIN" ]; then
  for candidate in target/debug/doktype-cli.exe target/debug/doktype-cli; do
    [ -x "$candidate" ] && BIN=$candidate && break
  done
fi
[ -n "$BIN" ] && [ -x "$BIN" ] || { echo "FAIL retention | binary missing"; exit 1; }

WORK=target/retention
rm -rf "$WORK"; mkdir -p "$WORK"
DOKTYPE_DB="$WORK/doktype.db" DATABASE_URL="sqlite://$WORK/app.sqlite?mode=rwc" \
  PORT="$PORT" LOG_LEVEL=warn \
  DOKTYPE_JOB_CAP=2 DOKTYPE_JOB_LOG_CAP=1 DOKTYPE_JOB_RETENTION_DAYS=7 \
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
import json, sys, time, urllib.error, urllib.request

port = sys.argv[1]
base = f"http://127.0.0.1:{port}"
failures = []

from urllib.parse import quote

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

def check(name, cond, detail=""):
    print(("PASS " if cond else "FAIL ") + name + ("" if cond else f"  <- {detail}"))
    if not cond:
        failures.append(name)

st, body = call("POST", "/api/auth/login", body={"email": "admin@example.com", "password": "admin"})
token = body.get("token") if st == 200 else None
check("login admin", bool(token), f"{st} {str(body)[:160]}")
if not token:
    sys.exit(1)

queued_names = []
for i in range(4):
    st, body = call("POST", f"/api/resource/{quote('RQ Job')}", token, {"method": f"script.noop{i}", "status": "finished"})
    check(f"finished job {i} created", st in (200, 201), f"{st} {str(body)[:160]}")
st, body = call("POST", f"/api/resource/{quote('RQ Job')}", token, {"method": "script.keepme", "status": "queued", "next_run": "2099-01-01 00:00:00"})
queued = (body.get("data") or body).get("name")
queued_names.append(queued)
check("queued job created", st in (200, 201) and queued, f"{st} {str(body)[:160]}")

st, body = call("POST", f"/api/resource/{quote('Scheduled Job Type')}", token, {"method": "script.noop", "cron_format": "0 0 1 1 *"})
sjt = (body.get("data") or body).get("name") if st in (200, 201) else None
check("scheduled job type created", bool(sjt), f"{st} {str(body)[:160]}")
for i in range(3):
    st, body = call("POST", f"/api/resource/{quote('Scheduled Job Log')}", token, {"scheduled_job_type": sjt or "test", "status": "ok", "details": f"run {i}"})
    check(f"job log {i} created", st in (200, 201), f"{st} {str(body)[:160]}")

def count(doctype, filters):
    st, body = call("GET", f"/api/resource/{quote(doctype)}?filters={quote(json.dumps(filters))}&limit_page_length=100", token)
    rows = body.get("data", []) if st == 200 else []
    return len(rows) if isinstance(rows, list) else 0

# The queue tick runs every few seconds; give it up to 30s to prune.
deadline = time.time() + 30
finished = logs = 99
while time.time() < deadline:
    finished = count("RQ Job", [["status", "=", "finished"]])
    logs = count("Scheduled Job Log", [])
    if finished <= 2 and logs <= 1:
        break
    time.sleep(2)

check("finished jobs capped at 2", finished == 2, f"finished={finished}")
check("job logs capped at 1", logs == 1, f"logs={logs}")
still = count("RQ Job", [["name", "=", queued_names[0]]])
check("queued job survives pruning", still == 1, f"queued={still}")

print(f"retention: {len(failures)} failure(s)")
sys.exit(1 if failures else 0)
PY
