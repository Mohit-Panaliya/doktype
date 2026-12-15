#!/usr/bin/env bash
# Bench-parity CLI checks: db:console, db:backup/restore, checkpoint,
# config:get/set and logs. Runs the same binary that serves the API.
#
#   bash scripts/cli.sh
set -u
cd "$(dirname "$0")/.."

WORK="target/cli"
rm -rf "$WORK"
mkdir -p "$WORK"

BIN="${DOKTYPE_BIN:-}"
if [ -z "$BIN" ]; then
  for candidate in ./target/debug/doktype-cli.exe ./target/debug/doktype-cli ./target/release/doktype-cli.exe ./target/release/doktype-cli; do
    if [ -x "$candidate" ]; then BIN="$candidate"; break; fi
  done
fi
if [ -z "$BIN" ] || [ ! -x "$BIN" ]; then
  echo "cli: doktype binary not found; build it or set DOKTYPE_BIN" >&2
  exit 1
fi

export DOKTYPE_DB="$WORK/cli.db"
export DATABASE_URL="sqlite://$WORK/app.sqlite?mode=rwc"
export LOG_LEVEL=warn

FAILS=0
pass() { printf 'ok   %s\n' "$1"; }
fail() { printf 'FAIL %s\n' "$1"; FAILS=$((FAILS + 1)); }
assert() { if [ "$2" = "$3" ]; then pass "$1"; else fail "$1 (expected '$2', got '$3')"; fi; }

OUT="$WORK/out.txt"

# --- db:console: one-shot SELECT -------------------------------------------
"$BIN" task db:console sql:"SELECT 1 AS one" >"$OUT" 2>&1
assert "console select exits 0" "0" "$?"
if grep -qE '(^|[[:space:]])one([[:space:]]|$)' "$OUT"; then pass "console prints column"; else fail "console prints column"; fi
if grep -qE '(^|[[:space:]])1([[:space:]]|$)' "$OUT"; then pass "console prints value"; else fail "console prints value"; fi

# --- db:console: piped DDL + DML + query ------------------------------------
printf 'CREATE TABLE cli_probe (id INTEGER, label TEXT);\nINSERT INTO cli_probe (id, label) VALUES (7, %s);\nSELECT label FROM cli_probe;\n' "'seven'" \
  | "$BIN" task db:console >"$OUT" 2>&1
assert "console stdin exits 0" "0" "$?"
if grep -q "seven" "$OUT"; then pass "console reads stdin"; else fail "console reads stdin"; fi
if grep -q "2 rows affected\|1 rows affected" "$OUT"; then pass "console reports DML"; else fail "console reports DML"; fi

# --- db:backup -> db:restore ------------------------------------------------
"$BIN" task db:backup to:"$WORK/snap.db" >"$OUT" 2>&1
assert "backup exits 0" "0" "$?"
if [ -f "$WORK/snap.db" ]; then pass "backup file created"; else fail "backup file created"; fi

"$BIN" task db:restore from:"$WORK/snap.db" to:"$WORK/restored.db" >"$OUT" 2>&1
assert "restore exits 0" "0" "$?"
if cmp -s "$WORK/snap.db" "$WORK/restored.db"; then pass "restore matches snapshot"; else fail "restore matches snapshot"; fi

"$BIN" task db:restore from:"$WORK/snap.db" to:"$WORK/restored.db" >"$OUT" 2>&1
RC=$?
if [ "$RC" -ne 0 ] && grep -qi "refusing" "$OUT"; then pass "restore refuses overwrite"; else fail "restore refuses overwrite (rc=$RC)"; fi

"$BIN" task db:restore from:"$WORK/snap.db" to:"$WORK/restored.db" force:1 >"$OUT" 2>&1
assert "restore force overwrites" "0" "$?"

# --- checkpoint -------------------------------------------------------------
"$BIN" task db:checkpoint >"$OUT" 2>&1
assert "checkpoint exits 0" "0" "$?"
if grep -qi "journal_mode" "$OUT"; then pass "checkpoint reports journal mode"; else fail "checkpoint reports journal mode"; fi

# --- config:get / config:set -----------------------------------------------
if [ -f config/development.yaml ]; then
  cp config/development.yaml "$WORK/dev.yaml"
  "$BIN" task config:set key:logger.level value:debug file:"$WORK/dev.yaml" >"$OUT" 2>&1
  assert "config:set exits 0" "0" "$?"
  if grep -q "level: debug" "$WORK/dev.yaml"; then pass "config:set writes yaml"; else fail "config:set writes yaml"; fi
  "$BIN" task config:get key:logger.level file:"$WORK/dev.yaml" >"$OUT" 2>&1
  assert "config:get exits 0" "0" "$?"
  if grep -q "debug" "$OUT"; then pass "config:get reads back"; else fail "config:get reads back"; fi
  "$BIN" task config:get key:logger.nope file:"$WORK/dev.yaml" >"$OUT" 2>&1
  RC=$?
  if [ "$RC" -ne 0 ]; then pass "config:get missing key fails"; else fail "config:get missing key fails"; fi
else
  echo "skip config tasks: config/development.yaml not found"
fi

# --- logs -------------------------------------------------------------------
printf 'alpha\nbeta\ngamma\n' >"$WORK/app.log"
"$BIN" task logs file:"$WORK/app.log" lines:2 >"$OUT" 2>&1
assert "logs exits 0" "0" "$?"
if grep -q "beta" "$OUT" && grep -q "gamma" "$OUT" && ! grep -q "alpha" "$OUT"; then
  pass "logs tails last lines"
else
  fail "logs tails last lines"
fi
"$BIN" task logs file:"$WORK/app.log" grep:gamma >"$OUT" 2>&1
if grep -q "gamma" "$OUT" && ! grep -q "beta" "$OUT"; then pass "logs filters by grep"; else fail "logs filters by grep"; fi
"$BIN" task logs file:"$WORK/missing.log" >"$OUT" 2>&1
RC=$?
if [ "$RC" -ne 0 ]; then pass "logs missing file fails"; else fail "logs missing file fails"; fi

echo
if [ "$FAILS" -eq 0 ]; then
  echo "cli: all checks passed"
  exit 0
fi
echo "cli: $FAILS check(s) failed"
exit 1
