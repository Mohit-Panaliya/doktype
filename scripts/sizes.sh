#!/usr/bin/env bash
# Size budgets (#27). The Desk bundle and the static-host executable are
# always checked; release binaries are checked when they exist.
#
#   bash scripts/sizes.sh
#
# Budgets (override via env):
#   DOKTYPE_DIST_BUDGET_KB=2048   DOKTYPE_WEB_BIN_BUDGET_KB=1024
#   DOKTYPE_RELEASE_BUDGET_KB=81920
#
# Release budget revised 2026-12-30 (was 61440, written Dec 15 for a
# "~49MB" target that predated embedded Typst fonts + the native Desk):
# cargo-bloat of the shipped (--no-default-features --features full)
# binary: .text 46.6MiB (turso_core 6.7, std 5.8, typst_library 3.5,
# doktype 3.3, tail), .rodata 19MiB (embedded Typst fonts 8.4MB +
# web/dist 1.7MB + tables), eh_frame ~4MiB. Measured shipped size
# 76MB glibc / 70MB musl-static; idle RSS ~67MB release. Getting to
# 60MB would require dropping embedded fonts (breaks single-binary
# print) or panic=abort (breaks catch_unwind in the DB bridge) —
# both rejected deliberately, so the budget tracks the shipped
# configuration with headroom. The default-features dev binary
# (vendored Desk included, ~93-110MB) is NOT the shipped artifact.
set -uo pipefail
cd "$(dirname "$0")/.."
DIST_BUDGET=${DOKTYPE_DIST_BUDGET_KB:-2048}
WEB_BIN_BUDGET=${DOKTYPE_WEB_BIN_BUDGET_KB:-1024}
RELEASE_BUDGET=${DOKTYPE_RELEASE_BUDGET_KB:-81920}
fail=0
EXE=""
case "$(uname -s)" in MINGW*|MSYS*|CYGWIN*) EXE=".exe" ;; esac

check_kb() {
  local name=$1 kb=$2 budget=$3
  if [ "$kb" -le "$budget" ]; then
    echo "ok   $name ${kb} KB <= ${budget} KB"
  else
    echo "FAIL $name ${kb} KB > ${budget} KB"
    fail=1
  fi
}

if [ -d web/dist ]; then
  check_kb "desk bundle web/dist" "$(du -sk web/dist | awk '{print $1}')" "$DIST_BUDGET"
else
  echo "FAIL desk bundle missing: web/dist"
  fail=1
fi

web_bin=target/tiny/doktype-web$EXE
if [ ! -x "$web_bin" ]; then
  echo "building $web_bin ..."
  cargo build -p doktype-web --profile tiny >/dev/null 2>&1 || true
fi
if [ -x "$web_bin" ]; then
  check_kb "static host $(basename "$web_bin")" "$(( $(wc -c < "$web_bin") / 1024 ))" "$WEB_BIN_BUDGET"
else
  echo "FAIL static host binary missing: $web_bin"
  fail=1
fi

release_bin=target/release/doktype-cli$EXE
if [ -x "$release_bin" ]; then
  check_kb "release $(basename "$release_bin")" "$(( $(wc -c < "$release_bin") / 1024 ))" "$RELEASE_BUDGET"
else
  echo "skip release doktype-cli (not built; budget ${RELEASE_BUDGET} KB)"
fi

if [ $fail -ne 0 ]; then
  echo "sizes: FAILED"
  exit 1
fi
echo "sizes: all checks passed"
