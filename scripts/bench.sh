#!/usr/bin/env bash
# Bench harness (#26): boot time, DocType (schema) create, insert throughput,
# and list latency against a throwaway instance.
#
#   bash scripts/bench.sh
#
# Env overrides: PORT=8466 DOKTYPE_BIN=target/debug/doktype-cli N_INSERTS=50
#
# Prints a compact table and writes target/bench/results.json (git-ignored).
set -uo pipefail
cd "$(dirname "$0")/.."
PORT=${PORT:-8466}
PY=${PYTHON:-$(command -v python3 || command -v python)}
BIN=${DOKTYPE_BIN:-}
if [ -z "$BIN" ]; then
  for candidate in target/debug/doktype-cli.exe target/debug/doktype-cli; do
    [ -x "$candidate" ] && BIN=$candidate && break
  done
fi
N_INSERTS=${N_INSERTS:-50}
[ -n "$BIN" ] && [ -x "$BIN" ] || { echo "FAIL bench | binary missing: ${BIN:-target/debug/doktype-cli}"; exit 1; }

WORK=target/bench
rm -rf "$WORK"
mkdir -p "$WORK"

DOKTYPE_DB="$WORK/doktype.db" DATABASE_URL="sqlite://$WORK/app.sqlite?mode=rwc" \
  PORT="$PORT" LOG_LEVEL=warn "./$BIN" start > "$WORK/server.log" 2>&1 &
pid=$!

cleanup() {
  kill "$pid" 2>/dev/null || true
  case "$(uname -s)" in MINGW*|MSYS*|CYGWIN*) taskkill //PID "$pid" //T //F >/dev/null 2>&1 || true ;; esac
  if curl -sf -m 1 -o /dev/null "http://localhost:$PORT/api/health"; then
    case "$(uname -s)" in MINGW*|MSYS*|CYGWIN*) taskkill //IM "$(basename "$BIN")" //F >/dev/null 2>&1 || true ;; esac
  fi
}
trap cleanup EXIT

start=$(date +%s%3N)
until curl -sf -o /dev/null "http://localhost:$PORT/api/health"; do
  if ! kill -0 "$pid" 2>/dev/null; then
    echo "FAIL bench | server exited; see $WORK/server.log" >&2
    exit 1
  fi
  if [ $(( $(date +%s%3N) - start )) -gt 60000 ]; then
    echo "FAIL bench | health timeout" >&2
    exit 1
  fi
  sleep 0.05
done
boot_ms=$(( $(date +%s%3N) - start ))

"$PY" - "$PORT" "$WORK" "$boot_ms" "$N_INSERTS" <<'PY'
import json, statistics, sys, threading, time, urllib.error, urllib.request, urllib.parse

port, work, boot_ms, n_inserts = sys.argv[1], sys.argv[2], int(sys.argv[3]), int(sys.argv[4])
base = f"http://localhost:{port}"
fail = 0

def call(method, path, token=None, body=None):
    req = urllib.request.Request(base + path, method=method, headers={"Content-Type": "application/json"})
    if token:
        req.add_header("Authorization", "Bearer " + token)
    data = json.dumps(body).encode() if body is not None else None
    start = time.perf_counter()
    try:
        with urllib.request.urlopen(req, data) as resp:
            payload = resp.read()
            return resp.status, json.loads(payload) if payload else {}, (time.perf_counter() - start) * 1000
    except urllib.error.HTTPError as err:
        return err.code, err.read(), (time.perf_counter() - start) * 1000

def row(name, value, detail=""):
    print(f"ok   {name:<22} {value:>10}  {detail}")
    return {"name": name, "value": value, "detail": detail}

results = [row("boot to health", boot_ms, "ms")]

st, body, _ = call("POST", "/api/auth/login", body={"email": "admin@example.com", "password": "admin"})
token = body.get("token") if st == 200 else None
if not token:
    print(f"FAIL bench | login failed: {st} {str(body)[:200]}", file=sys.stderr)
    sys.exit(1)

# Module Def records are required before DocType creation (Frappe parity).
call("POST", "/api/resource/Module%20Def", token=token, body={"module_name": "Test", "app_name": "bench"})

dt = {
    "name": "Bench Entry",
    "module": "Test",
    "fields": [
        {"fieldname": "title", "fieldtype": "Data", "label": "Title", "reqd": 1, "in_list_view": 1},
        {"fieldname": "qty", "fieldtype": "Int", "label": "Qty", "in_list_view": 1},
        {"fieldname": "amount", "fieldtype": "Currency", "label": "Amount"},
        {"fieldname": "notes", "fieldtype": "Small Text", "label": "Notes"},
    ],
    "permissions": [{"role": "System Manager", "read": 1, "write": 1, "create": 1, "delete": 1}],
}
st, body, ms = call("POST", "/api/doctype", token=token, body=dt)
if st != 200:
    print(f"FAIL bench | schema create failed: {st} {str(body)[:200]}", file=sys.stderr)
    sys.exit(1)
results.append(row("schema create", round(ms, 1), "ms"))

seq_start = time.perf_counter()
for i in range(n_inserts):
    st, body, _ = call("POST", "/api/resource/Bench%20Entry",
                       token=token, body={"title": f"row {i}", "qty": i, "amount": i * 1.5})
    if st != 200:
        print(f"FAIL bench | insert {i} failed: {st} {str(body)[:160]}", file=sys.stderr)
        fail = 1
        break
seq_elapsed = time.perf_counter() - seq_start
seq_rate = n_inserts / seq_elapsed if seq_elapsed else 0
results.append(row("insert sequential", int(round(seq_rate)), f"docs/s ({n_inserts} docs)"))

errors = []
def worker(i):
    st, body, _ = call("POST", "/api/resource/Bench%20Entry",
                       token=token, body={"title": f"burst {i}", "qty": i})
    if st != 200:
        errors.append((i, st))

threads = [threading.Thread(target=worker, args=(i,)) for i in range(20)]
conc_start = time.perf_counter()
for t in threads:
    t.start()
for t in threads:
    t.join()
conc_elapsed = time.perf_counter() - conc_start
if errors:
    print(f"FAIL bench | concurrent inserts: {errors[:3]}", file=sys.stderr)
    fail = 1
conc_rate = 20 / conc_elapsed if conc_elapsed else 0
results.append(row("insert concurrent", int(round(conc_rate)), "docs/s (20 parallel)"))

lat = []
for _ in range(20):
    st, body, ms = call("GET", "/api/resource/Bench%20Entry?limit_page_length=20&fields="
                        + urllib.parse.quote(json.dumps(["name", "title", "qty"])), token=token)
    if st != 200:
        print(f"FAIL bench | list failed: {st}", file=sys.stderr)
        fail = 1
        break
    lat.append(ms)
if lat:
    lat.sort()
    p50 = lat[len(lat) // 2]
    p95 = lat[min(len(lat) - 1, int(len(lat) * 0.95))]
    results.append(row("list p50 / p95", f"{p50:.1f} / {p95:.1f}", "ms (20 rows, 20 calls)"))

with open(work + "/results.json", "w") as fh:
    json.dump({"boot_ms": boot_ms, "results": results}, fh, indent=2)

sys.exit(1 if fail else 0)
PY
rc=$?
if [ $rc -ne 0 ]; then
  echo "bench: FAILED" >&2
  exit 1
fi
echo "bench: baselines written to $WORK/results.json"
