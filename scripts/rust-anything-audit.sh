#!/usr/bin/env bash
# Rust Anything cross-check for docs/parity-matrix.md (dev tool only —
# never a runtime dependency). Prints obligation family counts and
# analyze unit groups for a Frappe clone; compare against the matrix.
#
#   bash scripts/rust-anything-audit.sh [path-to-frappe-clone]
#
# Requires: rust-anything on PATH (cargo install rust-anything).
# Detector limits are documented in docs/parity-matrix.md
# ("Cross-check: Rust Anything inventory vs this matrix").
set -euo pipefail

FRAPPE="${1:-$HOME/frappe/frappe-framework}"
if ! command -v rust-anything >/dev/null 2>&1; then
  echo "rust-anything not on PATH — cargo install rust-anything" >&2
  exit 1
fi

echo "== doctor (agent registration) =="
rust-anything doctor 2>&1 | grep -E "mcp server|OpenCode|test environment" || true

echo "== obligations families (Frappe clone) =="
rust-anything obligations "$FRAPPE" --json --detail summary 2>/dev/null | python3 -c '
import json, sys
d = json.load(sys.stdin)
for f in d.get("families", []):
    fam = f.get("family", "?")
    comp = f.get("completeness", "?")
    cnt = f.get("count")
    print("%-12s %-8s count=%s" % (fam, comp, cnt))
'

echo "== analyze units by area (Frappe clone) =="
OUT="$(mktemp -d)/analyze.json"
rust-anything analyze "$FRAPPE" --whole-app --json --detail complete -o "$OUT" 2>/dev/null
python3 - "$OUT" << "PY"
import json, sys, pathlib
from collections import Counter
d = json.loads(pathlib.Path(sys.argv[1]).read_text())
print("summary:", d.get("summary"))
groups = Counter()
for u in d.get("units", []):
    parts = u["id"].split("/")
    groups[parts[1] if len(parts) > 2 and parts[0] == "frappe" else parts[0]] += 1
print("unit groups:", dict(groups.most_common()))
PY

echo "Full ledgers: rerun with --detail complete and inspect the JSON."
