#!/usr/bin/env bash
# Queue lanes: a process drains only DOKTYPE_QUEUE_LANES (default all), so
# short-lane work is not stuck behind long jobs. This server runs with
# lanes=short: the short job must finish while default/long stay queued.
#
#   bash scripts/queuelanes.sh
set -uo pipefail
cd "$(dirname "$0")/.."
PORT=${PORT:-8467}
PY=${PYTHON:-$(command -v python3 || command -v python)}
BIN=${DOKTYPE_BIN:-}
if [ -z "$BIN" ]; then
  for candidate in target/debug/doktype-cli.exe target/debug/doktype-cli; do
    [ -x "$candidate" ] && BIN=$candidate && break
  done
fi
[ -n "$BIN" ] && [ -x "$BIN" ] || { echo "FAIL queuelanes | binary missing"; exit 1; }

WORK=target/queuelanes
rm -rf "$WORK"; mkdir -p "$WORK"
DOKTYPE_DB="$WORK/doktype.db" DATABASE_URL="sqlite://$WORK/app.sqlite?mode=rwc" \
  PORT="$PORT" BINDING=127.0.0.1 LOG_LEVEL=warn DOKTYPE_QUEUE_LANES=short \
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
import json, sys, time, urllib.error, urllib.parse, urllib.request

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

st, body = call("POST", "/api/resource/Server%20Script", token, {
    "script_type": "API", "method_name": "lanejob",
    "script": "function run() { return { lane: 'ran' }; }",
})
check("lane job script created", st in (200, 201), f"{st} {str(body)[:200]}")

jobs = {}
for lane in ("short", "default", "long"):
    st, body = call("POST", "/api/resource/RQ%20Job", token, {
        "method": "script.lanejob", "status": "queued", "queue": lane,
        "next_run": "2026-01-01 00:00:00",
    })
    jobs[lane] = unwrap(body).get("name")
    check(f"{lane} job created", st in (200, 201) and jobs[lane], f"{st} {str(body)[:200]}")

def status(name):
    st, body = call("GET", f"/api/resource/RQ%20Job/{urllib.parse.quote(name)}", token)
    return str(unwrap(body).get("status", "")) if st == 200 else f"ERR{st}"

deadline = time.time() + 40
while time.time() < deadline and status(jobs["short"]) != "finished":
    time.sleep(2)

check("short-lane job ran", status(jobs["short"]) == "finished", status(jobs["short"]))
check("default-lane job untouched", status(jobs["default"]) == "queued", status(jobs["default"]))
check("long-lane job untouched", status(jobs["long"]) == "queued", status(jobs["long"]))

print(f"queuelanes: {len(failures)} failure(s)")
sys.exit(1 if failures else 0)
PY
