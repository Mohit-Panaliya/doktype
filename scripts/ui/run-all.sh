#!/usr/bin/env bash
# Full browser e2e suite for the doktype Desk (/admin): every smoke under
# scripts/ui/ boots its own throwaway server (distinct ports 8495-8505) and
# drives the real UI in headless Chromium via playwright-core. Deterministic
# scripts — no LLM browser agent.
#
# Setup (once):
#   mkdir -p /tmp/opencode/uitest && cd /tmp/opencode/uitest
#   npm init -y && npm i playwright-core
#   # headless-shell system libs on Debian/Ubuntu-containers without them:
#   mkdir -p /tmp/opencode/chromelibs && cd /tmp/opencode/chromelibs
#   apt-get download libnspr4 libnss3 libasound2t64 && for f in *.deb; do dpkg -x "$f" .; done
# Chromium itself comes from the playwright cache (~/.cache/ms-playwright).
#
# Run:  bash scripts/ui/run-all.sh [smoke-name ...]   (default: all)
# The main Desk smoke (scripts/ui-smoke.mjs) is included last.
#
# Obscura (optional real-engine check, not part of this deterministic
# suite): the Rust headless browser registered as an MCP server in
# ~/.config/opencode/opencode.json (obscura mcp --allow-private-network).
# Drive it from the agent with the obscura tools: navigate, snapshot,
# fill by ref, click, screenshot. Install: download obscura-x86_64-linux
# from github.com/h4ckf0r0day/obscura releases into /tmp/opencode/obscura.
set -uo pipefail
cd "$(dirname "$0")/../.."
export PATH="$HOME/.cargo/bin:$PATH"

if [ -d /tmp/opencode/chromelibs/usr/lib/x86_64-linux-gnu ]; then
  export LD_LIBRARY_PATH="/tmp/opencode/chromelibs/usr/lib/x86_64-linux-gnu${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
fi

cargo build --locked --bin doktype-cli >/dev/null 2>&1 || cargo build --bin doktype-cli >/dev/null 2>&1

# The smokes resolve the repo from their own location; exporting these keeps
# every child on the same binary even when the repo is not under $HOME (CI).
export DOKTYPE_REPO="$PWD"
export DOKTYPE_BIN="${DOKTYPE_BIN:-$PWD/target/debug/doktype-cli}"

ALL=(preview files views kanban quickentry linkcreate linkimage customizer chart console-tour dbconsole templates studio flow client-script list-script translation webform main)
if [ "$#" -gt 0 ]; then
  SELECTED=("$@")
else
  SELECTED=("${ALL[@]}")
fi

pass=0
fail=0
failed_names=()
for name in "${SELECTED[@]}"; do
  script="scripts/ui/${name}-smoke.mjs"
  if [ "$name" = "main" ]; then
    script="scripts/ui-smoke.mjs"
  fi
  if [ ! -f "$script" ]; then
    echo "SKIP $name (missing $script)"
    continue
  fi
  echo "===== $name ====="
  if [ "$name" = "main" ]; then
    UI_SMOKE_BIN="$DOKTYPE_BIN" node "$script"
  else
    node "$script"
  fi
  if [ $? -eq 0 ]; then
    pass=$((pass + 1))
  else
    fail=$((fail + 1))
    failed_names+=("$name")
  fi
done

echo
echo "ui e2e: $pass passed, $fail failed"
if [ "$fail" -gt 0 ]; then
  echo "failed: ${failed_names[*]}"
  exit 1
fi
