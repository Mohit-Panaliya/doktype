#!/usr/bin/env bash
# Fixtures sync: declared fixture specs export matching records into a
# bundle; importing that bundle into a fresh database creates them
# (ignore_mandatory), a second import updates in place by name, and `skip`
# leaves them alone. DocType/Page are refused, missing DocTypes skipped.
#
#   bash scripts/fixtures.sh
set -uo pipefail
cd "$(dirname "$0")/.."
PORT1=${PORT1:-8476}
PORT2=${PORT2:-8477}
PY=${PYTHON:-$(command -v python3 || command -v python)}
BIN=${DOKTYPE_BIN:-}
if [ -z "$BIN" ]; then
  for candidate in target/debug/doktype-cli.exe target/debug/doktype-cli; do
    [ -x "$candidate" ] && BIN=$candidate && break
  done
fi
[ -n "$BIN" ] && [ -x "$BIN" ] || { echo "FAIL fixtures | binary missing"; exit 1; }

WORK=target/fixtures
rm -rf "$WORK"; mkdir -p "$WORK"
pids=""
cleanup() {
  for p in $pids; do kill "$p" 2>/dev/null || true; done
  case "$(uname -s)" in MINGW*|MSYS*|CYGWIN*) taskkill //IM "$(basename "$BIN")" >/dev/null 2>&1 || true ;; esac
}
trap cleanup EXIT

boot() {
  local port=$1 dir=$2
  mkdir -p "$WORK/$dir"
  DOKTYPE_DB="$WORK/$dir/doktype.db" DATABASE_URL="sqlite://$WORK/$dir/app.sqlite?mode=rwc" \
    PORT="$port" BINDING=127.0.0.1 LOG_LEVEL=warn \
    "./$BIN" start > "$WORK/$dir/server.log" 2>&1 &
  pids="$pids $!"
  for _ in $(seq 1 120); do
    curl -fsS -m 2 "http://127.0.0.1:$port/api/health" >/dev/null 2>&1 && return 0
    sleep 0.5
  done
  return 1
}

boot "$PORT1" src || { echo "FAIL fixtures | source server did not start"; exit 1; }
boot "$PORT2" dst || { echo "FAIL fixtures | target server did not start"; exit 1; }

"$PY" - "$PORT1" "$PORT2" <<'PY'
import json, sys, urllib.error, urllib.parse, urllib.request

port1, port2 = sys.argv[1], sys.argv[2]
failures = []

def call(base, method, path, token=None, body=None):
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

b1, b2 = f"http://127.0.0.1:{port1}", f"http://127.0.0.1:{port2}"
st, body = call(b1, "POST", "/api/auth/login", body={"email": "admin@example.com", "password": "admin"})
t1 = body.get("token") if st == 200 else None
st, body = call(b2, "POST", "/api/auth/login", body={"email": "admin@example.com", "password": "admin"})
t2 = body.get("token") if st == 200 else None
check("logins", bool(t1) and bool(t2), f"{t1 is not None}/{t2 is not None}")
if not (t1 and t2):
    sys.exit(1)

# Source-side seed data (all are one filtered set + one unfiltered).
for desc in ("fixture alpha", "fixture beta", "unrelated row"):
    call(b1, "POST", "/api/resource/ToDo", t1, {"description": desc, "status": "Open"})

specs = [
    {"doctype": "ToDo", "filters": [["description", "like", "fixture%"]]},
    {"doctype": "No Such DocType"},
]
st, body = call(b1, "POST", "/api/app-bundle/export", t1, {"name": "fx-app", "version": "1.0.0", "fixtures": specs})
bundle = unwrap(body)
sets = bundle.get("fixtures", []) if isinstance(bundle, dict) else []
records = (sets[0].get("records") or []) if sets else []
check("export resolves filtered fixture records",
      st == 200 and len(sets) == 1 and sets[0].get("doctype") == "ToDo" and len(records) == 2
      and {r.get("description") for r in records} == {"fixture alpha", "fixture beta"}
      and all("modified" not in r for r in records),
      f"{st} sets={len(sets)} records={len(records)}")
check("unknown fixture doctype is skipped (not fatal)", all(s.get("doctype") != "No Such DocType" for s in sets), str(sets)[:200])

# Disallowed DocTypes fail the export.
st, body = call(b1, "POST", "/api/app-bundle/export", t1, {"fixtures": [{"doctype": "DocType"}]})
check("DocType fixtures are refused", st == 400, f"{st} {str(body)[:200]}")

# Import into the fresh target.
st, body = call(b2, "POST", "/api/app-bundle/import", t2, {"bundle": bundle, "conflict": "overwrite"})
rep = unwrap(body)
fx = rep.get("fixtures", {}) if isinstance(rep, dict) else {}
check("import creates fixture rows", st == 200 and len(fx.get("imported", [])) == 2, f"{st} {str(rep)[:300]}")

st, body = call(b2, "GET", "/api/resource/ToDo?limit_page_length=20&fields=" + urllib.parse.quote(json.dumps(["description"])), t2)
descs = {d.get("description") for d in unwrap(body) if isinstance(d, dict)}
check("target holds the fixture rows", descs == {"fixture alpha", "fixture beta"}, str(descs))

# Re-import updates in place (same names), and skip leaves them alone.
st, body = call(b2, "POST", "/api/app-bundle/import", t2, {"bundle": bundle, "conflict": "overwrite"})
fx = unwrap(body).get("fixtures", {})
check("re-import overwrites by name", len(fx.get("overwritten", [])) == 2 and not fx.get("imported"), str(fx)[:250])
st, body = call(b2, "POST", "/api/app-bundle/import", t2, {"bundle": bundle, "conflict": "skip"})
fx = unwrap(body).get("fixtures", {})
check("skip conflict skips existing rows", len(fx.get("skipped", [])) == 2, str(fx)[:250])

print(f"fixtures: {len(failures)} failure(s)")
sys.exit(1 if failures else 0)
PY
