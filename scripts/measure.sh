#!/usr/bin/env bash
# Idle-memory and boot-time probe for a running doktype binary.
# Usage: scripts/measure.sh <binary> <port> [extra env assignments...]
# Prints: time-to-health, RSS (working set) idle and after a burst, handler errors.
set -u

BIN="${1:?usage: measure.sh <binary> <port> [ENV=VAL...]}"
PORT="${2:?usage: measure.sh <binary> <port> [ENV=VAL...]}"
shift 2

WORK="target/measure-$PORT"
rm -rf "$WORK"
mkdir -p "$WORK"

env "$@" \
  DOKTYPE_DB="$WORK/doktype.db" \
  DATABASE_URL="sqlite://$WORK/app.db?mode=rwc" \
  PORT="$PORT" LOG_LEVEL=warn \
  "$BIN" start >"$WORK/server.log" 2>&1 &
PID=$!

cleanup() {
  kill "$PID" 2>/dev/null || true
  case "$(uname -s)" in MINGW*|MSYS*|CYGWIN*) taskkill //PID "$PID" //T //F >/dev/null 2>&1 || true ;; esac
  # MSYS pids can be stubs; if the port still answers, fall back to image name.
  if curl -sf -m 1 -o /dev/null "http://localhost:$PORT/api/health"; then
    taskkill //IM doktype-cli.exe //F >/dev/null 2>&1 || true
  fi
}
trap cleanup EXIT

START=$(date +%s%3N)
until curl -sf -o /dev/null "http://localhost:$PORT/api/health"; do
  if ! kill -0 "$PID" 2>/dev/null; then echo "server exited; see $WORK/server.log" >&2; exit 1; fi
  if [ $(( $(date +%s%3N) - START )) -gt 60000 ]; then echo "health timeout" >&2; exit 1; fi
done
BOOT=$(( $(date +%s%3N) - START ))

ws() {
  # In Git Bash the script's $! is an MSYS stub pid, so look the native
  # process up by image name instead. Run with no other doktype-cli instances.
  if command -v powershell >/dev/null 2>&1; then
    powershell -NoProfile -Command "(Get-Process doktype-cli -ErrorAction SilentlyContinue | Sort-Object StartTime -Descending | Select-Object -First 1).WorkingSet64" 2>/dev/null | tr -d '\r'
  else
    awk '/VmRSS/{print $2*1024}' "/proc/$PID/status" 2>/dev/null
  fi
}

sleep 3
IDLE=$(ws)
PIDS=()
for _ in $(seq 1 50); do
  curl -sf -o /dev/null "http://localhost:$PORT/api/health" & PIDS+=($!)
  curl -sf -o /dev/null "http://localhost:$PORT/admin/" & PIDS+=($!)
done
wait "${PIDS[@]}"
sleep 2
LOADED=$(ws)

echo "boot_ms=$BOOT idle_bytes=$IDLE loaded_bytes=$LOADED"
echo "server_log=$WORK/server.log"
