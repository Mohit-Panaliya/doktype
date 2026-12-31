#!/usr/bin/env bash
# Memory budgets (#44): boot a throwaway instance, measure idle RSS once
# /api/health answers, apply a light workload (login + 50 creates + list),
# then measure again and enforce the budgets.
#
#   bash scripts/memory.sh
#
# Budgets in MB, overridable:
#   DOKTYPE_IDLE_BUDGET_MB=128   DOKTYPE_WARM_BUDGET_MB=160
# Debug builds are what CI tests; release idle is roughly half
# (~57 MB). The idle budget was raised 96 -> 128 MB in Dec 2026 after
# the vendored Desk bundle, Typst fonts and image/reqwest deps were
# embedded (measured debug idle ~106 MB, warm ~113 MB).
set -uo pipefail
cd "$(dirname "$0")/.."
PORT=${PORT:-8465}
PY=${PYTHON:-$(command -v python3 || command -v python)}
IDLE_BUDGET_MB=${DOKTYPE_IDLE_BUDGET_MB:-128}
WARM_BUDGET_MB=${DOKTYPE_WARM_BUDGET_MB:-160}
BIN=${DOKTYPE_BIN:-}
if [ -z "$BIN" ]; then
  for candidate in target/debug/doktype-cli.exe target/debug/doktype-cli; do
    [ -x "$candidate" ] && BIN=$candidate && break
  done
fi
[ -n "$BIN" ] && [ -x "$BIN" ] || { echo "FAIL memory | binary missing: ${BIN:-target/debug/doktype-cli}"; exit 1; }

db=target/memory
mkdir -p "$db"
rm -f "$db"/doktype.db* "$db"/app.sqlite*
DOKTYPE_DB="$db/doktype.db" DATABASE_URL="sqlite://$db/app.sqlite?mode=rwc" PORT="$PORT" \
  LOG_LEVEL=warn nohup "./$BIN" start > "$db/server.log" 2>&1 &
pid=$!
cleanup() {
  kill "$pid" 2>/dev/null || true
  case "$(uname -s)" in MINGW*|MSYS*|CYGWIN*) taskkill //F //IM "$(basename "$BIN")" >/dev/null 2>&1 || true ;; esac
}
trap cleanup EXIT

status=0
for _ in $(seq 1 180); do
  curl -sf "http://localhost:$PORT/api/health" >/dev/null && break
  sleep 0.5
done
health=$(curl -s -o /dev/null -w '%{http_code}' "http://localhost:$PORT/api/health")
if [ "$health" != "200" ]; then
  echo "FAIL memory | health returned $health (see $db/server.log)"
  exit 1
fi

# Working set in KB: VmRSS on Linux, tasklist on Windows.
rss_kb() {
  if [ -r "/proc/$pid/status" ]; then
    awk '/VmRSS/{print $2}' "/proc/$pid/status"
  else
    tasklist //FI "IMAGENAME eq $(basename "$BIN")" //FO CSV //NH 2>/dev/null \
      | head -1 | sed 's/.*,"\([0-9,]*\) K"/\1/' | tr -d ',' || echo 0
  fi
}
mb() { awk -v kb="$1" 'BEGIN { printf "%.1f", kb / 1024 }'; }

sleep 2
idle=$(rss_kb)

"$PY" - "$PORT" <<'PY'
import json, sys, urllib.request, urllib.error
base = f"http://localhost:{sys.argv[1]}"

def call(method, path, token=None, body=None):
    req = urllib.request.Request(base + path, method=method, headers={"Content-Type": "application/json"})
    if token:
        req.add_header("Authorization", "Bearer " + token)
    data = json.dumps(body).encode() if body is not None else None
    try:
        with urllib.request.urlopen(req, data) as resp:
            return resp.status, resp.read()
    except urllib.error.HTTPError as err:
        return err.code, err.read()

st, body = call("POST", "/api/auth/login", body={"email": "admin@example.com", "password": "admin"})
token = json.loads(body).get("token") if st == 200 else None
if not token:
    sys.exit("login failed")
for i in range(50):
    st, _ = call("POST", "/api/resource/ToDo", token=token,
                 body={"description": f"memory probe {i}"})
    if st != 200:
        sys.exit(f"create failed: {st}")
st, _ = call("GET", "/api/resource/ToDo?limit_page_length=20", token=token)
if st != 200:
    sys.exit(f"list failed: {st}")
PY
workload=$?
if [ $workload -ne 0 ]; then
  echo "FAIL memory | workload failed (see $db/server.log)"
  exit 1
fi

sleep 1
warm=$(rss_kb)
idle_budget_kb=$((IDLE_BUDGET_MB * 1024))
warm_budget_kb=$((WARM_BUDGET_MB * 1024))
check() {
  local name=$1 kb=$2 budget_kb=$3 budget_mb=$4
  if [ "$kb" -le "$budget_kb" ]; then
    echo "ok   $name $(mb "$kb") MB <= ${budget_mb} MB"
  else
    echo "FAIL $name $(mb "$kb") MB > ${budget_mb} MB"
    status=1
  fi
}
check "idle rss" "$idle" "$idle_budget_kb" "$IDLE_BUDGET_MB"
check "warm rss" "$warm" "$warm_budget_kb" "$WARM_BUDGET_MB"

if [ $status -ne 0 ]; then
  echo "memory: FAILED"
  exit 1
fi
echo "memory: all checks passed"
