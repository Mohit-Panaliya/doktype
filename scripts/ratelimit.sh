#!/usr/bin/env bash
# Rate-limit checks: boots a throwaway server with DOKTYPE_RATE_LIMIT=3 and
# verifies the 429 envelope, retry-after header and the health exemption.
#
#   bash scripts/ratelimit.sh
set -u
cd "$(dirname "$0")/.."

PORT="${PORT:-8460}"
PY=${PYTHON:-$(command -v python3 || command -v python)}
BASE="http://localhost:${PORT}"
BIN="${DOKTYPE_BIN:-}"
if [ -z "$BIN" ]; then
  for candidate in ./target/debug/doktype-cli.exe ./target/debug/doktype-cli ./target/release/doktype-cli.exe ./target/release/doktype-cli; do
    if [ -x "$candidate" ]; then BIN="$candidate"; break; fi
  done
fi
if [ -z "$BIN" ] || [ ! -x "$BIN" ]; then
  echo "ratelimit: doktype binary not found; build it or set DOKTYPE_BIN" >&2
  exit 1
fi

WORK="target/ratelimit"
rm -rf "$WORK"
mkdir -p "$WORK"
PID=""
cleanup() {
  if [ -n "$PID" ] && kill -0 "$PID" 2>/dev/null; then
    kill "$PID" 2>/dev/null || true
    case "$(uname -s)" in
      MINGW*|MSYS*|CYGWIN*) taskkill //PID "$PID" //T //F >/dev/null 2>&1 || true ;;
    esac
  fi
  rm -rf "$WORK"
}
trap cleanup EXIT

DOKTYPE_DB="$WORK/rl.db" \
DATABASE_URL="sqlite://$WORK/app.sqlite?mode=rwc" \
PORT="$PORT" LOG_LEVEL=warn \
DOKTYPE_RATE_LIMIT=3 DOKTYPE_RATE_LIMIT_WINDOW=60 \
"$BIN" start >"$WORK/server.log" 2>&1 &
PID=$!

ready=""
for _ in $(seq 1 180); do
  if curl -fsS -m 2 "$BASE/api/health" >/dev/null 2>&1; then ready=1; break; fi
  sleep 0.5
done
if [ -z "$ready" ]; then
  echo "ratelimit: server did not start; log follows" >&2
  cat "$WORK/server.log" >&2
  exit 1
fi

FAILS=0
pass() { printf 'ok   %s\n' "$1"; }
fail() { printf 'FAIL %s\n' "$1"; FAILS=$((FAILS + 1)); }

OK=0
for _ in 1 2 3; do
  CODE="$(curl -s -o /dev/null -w '%{http_code}' "$BASE/api/method/frappe.ping")"
  [ "$CODE" = "200" ] && OK=$((OK + 1))
done
if [ "$OK" = "3" ]; then pass "requests under the limit pass"; else fail "requests under the limit pass (only $OK/3)"; fi

CODE="$(curl -s -o "$WORK/limited.json" -w '%{http_code}' "$BASE/api/method/frappe.ping")"
[ "$CODE" = "429" ] && pass "fourth request is 429" || fail "fourth request is 429 (got $CODE)"

if "$PY" - "$WORK/limited.json" <<'PY'
import json, sys
data = json.load(open(sys.argv[1], encoding="utf-8"))
sys.exit(0 if data.get("exc_type") == "RateLimitExceededError" and data.get("retry_after") else 1)
PY
then pass "429 carries the frappe envelope"; else fail "429 carries the frappe envelope"; fi

RETRY="$(curl -s -o /dev/null -D - "$BASE/api/method/frappe.ping" | tr -d '\r' | awk -F': ' 'tolower($1)=="retry-after"{print $2}')"
if [ -n "$RETRY" ]; then pass "retry-after header present"; else fail "retry-after header present"; fi

CODE="$(curl -s -o /dev/null -w '%{http_code}' "$BASE/api/health")"
[ "$CODE" = "200" ] && pass "health is exempt" || fail "health is exempt (got $CODE)"

echo
if [ "$FAILS" -eq 0 ]; then
  echo "ratelimit: all checks passed"
  exit 0
fi
echo "ratelimit: $FAILS check(s) failed; server log: $WORK/server.log"
sed -n '1,40p' "$WORK/server.log"
exit 1
