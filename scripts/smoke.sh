#!/usr/bin/env bash
# End-to-end smoke test: boots doktype on a throwaway DB and exercises the
# Frappe-compatible API surface. Exits non-zero on the first failed check.
#
#   DOKTYPE_BIN=./target/debug/doktype-cli.exe scripts/smoke.sh
set -u

cd "$(dirname "$0")/.."

PORT="${PORT:-8399}"
PY=${PYTHON:-$(command -v python3 || command -v python)}
BASE="http://localhost:${PORT}"
BIN="${DOKTYPE_BIN:-}"
if [ -z "$BIN" ]; then
  for candidate in ./target/debug/doktype-cli.exe ./target/debug/doktype-cli ./target/release/doktype-cli.exe ./target/release/doktype-cli; do
    if [ -x "$candidate" ]; then BIN="$candidate"; break; fi
  done
fi
if [ -z "$BIN" ] || [ ! -x "$BIN" ]; then
  echo "smoke: doktype binary not found; build it or set DOKTYPE_BIN" >&2
  exit 1
fi

# Relative paths: sqlx and Turso both take them on every platform this repo
# targets (absolute POSIX paths break the sqlite:// URL on Windows).
WORK="target/smoke"
rm -rf "$WORK"
mkdir -p "$WORK"
TURSO_DB="$WORK/smoke.db"
APP_DB="$WORK/app.sqlite"
LOG="$WORK/server.log"
PID=""

cleanup() {
  if [ -n "$PID" ] && kill -0 "$PID" 2>/dev/null; then
    kill "$PID" 2>/dev/null || true
    case "$(uname -s)" in
      MINGW*|MSYS*|CYGWIN*)
        taskkill //PID "$PID" //T //F >/dev/null 2>&1 || true ;;
    esac
  fi
  rm -rf "$WORK"
}
trap cleanup EXIT

FAILS=0
pass() { printf 'ok   %s\n' "$1"; }
fail() { printf 'FAIL %s\n' "$1"; FAILS=$((FAILS + 1)); }

# assert <name> <expected> <actual>
assert() {
  if [ "$2" = "$3" ]; then pass "$1"; else fail "$1 (expected '$2', got '$3')"; fi
}

json() { "$PY" -c "import sys,json;d=json.load(sys.stdin);print(eval(sys.argv[1],{'d':d}))" "$1"; }

DOKTYPE_DB="$TURSO_DB" \
DATABASE_URL="sqlite://$APP_DB?mode=rwc" \
PORT="$PORT" LOG_LEVEL=warn \
"$BIN" start >"$LOG" 2>&1 &
PID=$!

ready=""
for _ in $(seq 1 180); do
  if curl -fsS -m 2 "$BASE/api/health" >/dev/null 2>&1; then ready=1; break; fi
  sleep 0.5
done
if [ -z "$ready" ]; then
  echo "smoke: server did not start; log follows" >&2
  cat "$LOG" >&2
  exit 1
fi
pass "server boots"

assert "health" "ok" "$(curl -s "$BASE/api/health" | json "d['status']")"
assert "frappe.ping" "pong" "$(curl -s "$BASE/api/method/frappe.ping" | json "d['message']")"

GUEST_STATUS="$(curl -s -o "$WORK/guest.json" -w '%{http_code}' "$BASE/api/method/frappe.auth.get_logged_user")"
assert "guest method is 401" "401" "$GUEST_STATUS"

TOKEN="$(curl -s -X POST "$BASE/api/auth/login" -H 'Content-Type: application/json' \
  -d '{"email":"admin@example.com","password":"admin"}' | json "d['token']")"
if [ -n "$TOKEN" ] && [ "$TOKEN" != "None" ]; then pass "login returns token"; else fail "login returns token"; fi
AUTH="Authorization: Bearer $TOKEN"

assert "get_logged_user" "admin@example.com" \
  "$(curl -s -H "$AUTH" "$BASE/api/method/frappe.auth.get_logged_user" | json "d['message']")"

# --- runtime DocType + CRUD through /api/method -----------------------------
DT_STATUS="$(curl -s -o "$WORK/dt.json" -w '%{http_code}' -X POST "$BASE/api/doctype" -H "$AUTH" \
  -H 'Content-Type: application/json' \
  -d '{"name":"Smoke Note","module":"Core","fields":[{"fieldname":"title","label":"Title","fieldtype":"Data","reqd":1},{"fieldname":"body","label":"Body","fieldtype":"Text"}],"permissions":[{"role":"System Manager","read":1,"write":1,"create":1,"delete":1}]}')"
assert "create DocType" "200" "$DT_STATUS"

NAME="$(curl -s -X POST "$BASE/api/method/frappe.client.insert" -H "$AUTH" \
  -H 'Content-Type: application/json' \
  -d '{"doc":{"doctype":"Smoke Note","title":"hello"}}' | json "d['message']['name']")"
if [ -n "$NAME" ] && [ "$NAME" != "None" ]; then pass "insert"; else fail "insert"; fi

assert "get" "hello" \
  "$(curl -s -H "$AUTH" "$BASE/api/method/frappe.client.get?doctype=Smoke%20Note&name=$NAME" | json "d['message']['title']")"

assert "set_value" "updated" \
  "$(curl -s -X POST "$BASE/api/method/frappe.client.set_value" -H "$AUTH" -H 'Content-Type: application/json' \
     -d "{\"doctype\":\"Smoke Note\",\"name\":\"$NAME\",\"fieldname\":\"title\",\"value\":\"updated\"}" \
     | json "d['message']['title']")"

assert "set_value multi" "body2" \
  "$(curl -s -X POST "$BASE/api/method/frappe.client.set_value" -H "$AUTH" -H 'Content-Type: application/json' \
     -d "{\"doctype\":\"Smoke Note\",\"name\":\"$NAME\",\"fieldname\":{\"body\":\"body2\"}}" \
     | json "d['message']['body']")"

assert "update alias" "alias" \
  "$(curl -s -X POST "$BASE/api/method/frappe.client.update" -H "$AUTH" -H 'Content-Type: application/json' \
     -d "{\"doc\":{\"doctype\":\"Smoke Note\",\"name\":\"$NAME\",\"title\":\"alias\"}}" \
     | json "d['message']['title']")"

assert "get_count" "1" \
  "$(curl -s -H "$AUTH" "$BASE/api/method/frappe.client.get_count?doctype=Smoke%20Note" | json "d['message']")"

assert "get_list" "1" \
  "$(curl -s -H "$AUTH" "$BASE/api/method/frappe.client.get_list?doctype=Smoke%20Note&fields=%5B%22name%22%5D" | json "len(d['message'])")"

# --- error envelope ---------------------------------------------------------
UNKNOWN_STATUS="$(curl -s -o "$WORK/unknown.json" -w '%{http_code}' -H "$AUTH" "$BASE/api/method/nope.nope")"
assert "unknown method is 404" "404" "$UNKNOWN_STATUS"
assert "error has exc_type" "True" "$(json "'exc_type' in d and 'exception' in d and '_server_messages' in d" < "$WORK/unknown.json")"

assert "delete" "None" \
  "$(curl -s -X POST "$BASE/api/method/frappe.client.delete" -H "$AUTH" -H 'Content-Type: application/json' \
     -d "{\"doctype\":\"Smoke Note\",\"name\":\"$NAME\"}" | json "d['message']")"

# --- concurrent writers (MVCC + retry path) ---------------------------------
JOBS=20
CURL_PIDS=""
for i in $(seq 1 "$JOBS"); do
  curl -s --max-time 30 -o "$WORK/ins-$i.json" -w '%{http_code}' -X POST "$BASE/api/method/frappe.client.insert" \
    -H "$AUTH" -H 'Content-Type: application/json' \
    -d "{\"doc\":{\"doctype\":\"Smoke Note\",\"title\":\"c$i\"}}" >"$WORK/ins-$i.code" &
  CURL_PIDS="$CURL_PIDS $!"
done
# Wait only for the curl jobs — a bare `wait` would also block on the server.
wait $CURL_PIDS
OK=0
for f in "$WORK"/ins-*.code; do
  [ "$(cat "$f")" = "200" ] && OK=$((OK + 1))
done
assert "$JOBS concurrent inserts" "$JOBS" "$OK"
assert "concurrent count" "$JOBS" \
  "$(curl -s -H "$AUTH" "$BASE/api/method/frappe.client.get_count?doctype=Smoke%20Note" | json "d['message']")"

echo
if [ "$FAILS" -eq 0 ]; then
  echo "smoke: all checks passed"
  exit 0
fi
echo "smoke: $FAILS check(s) failed; server log: $LOG"
sed -n '1,80p' "$LOG"
exit 1
