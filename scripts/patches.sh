#!/usr/bin/env bash
# Patches runner: patches.txt (INI pre/post, execute: JS snippets, dotted
# Patch Server Scripts, finally: deferral) executed by `patches:run` and
# at boot, tracked in Patch Log (executed once, failures skipped only
# under skip-failing or aborted otherwise).
#
#   bash scripts/patches.sh
set -uo pipefail
cd "$(dirname "$0")/.."
PORT=${PORT:-8487}
export PORT
PY=${PYTHON:-$(command -v python3 || command -v python)}
BIN=${DOKTYPE_BIN:-}
if [ -z "$BIN" ]; then
  for candidate in target/debug/doktype-cli.exe target/debug/doktype-cli; do
    [ -x "$candidate" ] && BIN=$candidate && break
  done
fi
[ -n "$BIN" ] && [ -x "$BIN" ] || { echo "FAIL patches | binary missing"; exit 1; }

WORK=target/patches-test
rm -rf "$WORK"; mkdir -p "$WORK"
export DOKTYPE_DB="$WORK/doktype.db"
export DATABASE_URL="sqlite://$WORK/app.sqlite?mode=rwc"
export LOG_LEVEL=warn

fail=0
note() { echo "$1"; }

start_server() {
  local extra_env="$1" log="$2"
  eval "$extra_env \"./$BIN\" start > \"$WORK/$log\" 2>&1 &"
  pid=$!
  for _ in $(seq 1 120); do
    curl -fsS -m 2 "http://127.0.0.1:$PORT/api/health" >/dev/null 2>&1 && return 0
    sleep 0.5
  done
  note "FAIL patches | server did not come up ($log)"
  fail=$((fail+1)); return 1
}

stop_server() {
  kill "$pid" 2>/dev/null || true
  sleep 2
}

cleanup() {
  rm -rf patches.d
  [ -n "${pid:-}" ] && kill "$pid" 2>/dev/null || true
  case "$(uname -s)" in MINGW*|MSYS*|CYGWIN*) [ -n "${pid:-}" ] && taskkill //PID "$pid" //T //F >/dev/null 2>&1 || true ;; esac
}
trap cleanup EXIT

api_check() { # $1 = python source (uses PORT, run with token via env file)
  "$PY" - "$PORT" "$WORK/token.txt" <<PYEOF
import json, sys, urllib.error, urllib.parse, urllib.request
port = sys.argv[1]
token = open(sys.argv[2]).read().strip()
base = f"http://127.0.0.1:{port}"
$1
PYEOF
}

write_token() {
  "$PY" - "$PORT" > "$WORK/token.txt" <<'PY'
import json, sys, urllib.request
port = sys.argv[1]
req = urllib.request.Request(f"http://127.0.0.1:{port}/api/auth/login",
    data=json.dumps({"email": "admin@example.com", "password": "admin"}).encode(),
    headers={"Content-Type": "application/json"}, method="POST")
with urllib.request.urlopen(req) as resp:
    print(json.loads(resp.read()).get("token", ""))
PY
}

# --- boot 1: register the patch bodies as Patch Server Scripts ----------
start_server "" boot1.log || exit 1
write_token
[ -s "$WORK/token.txt" ] && note "PASS login admin" || { note "FAIL patches | login"; exit 1; }

"$PY" - "$PORT" "$WORK/token.txt" <<'PY'
import json, sys, urllib.error, urllib.request
port, token = sys.argv[1], open(sys.argv[2]).read().strip()
base = f"http://127.0.0.1:{port}"
def call(method, path, body=None):
    req = urllib.request.Request(base + path, method=method,
        headers={"Content-Type": "application/json", "Authorization": "Bearer " + token},
        data=json.dumps(body).encode() if body is not None else None)
    try:
        with urllib.request.urlopen(req) as resp:
            return resp.status, json.loads(resp.read() or b"{}")
    except urllib.error.HTTPError as e:
        return e.code, json.loads(e.read() or b"{}")
patches = {
  "testapp.patches.v1_seed.seed_todo":
    'function execute() { frappe.insert({doctype: "ToDo", description: "patch seeded"}); }',
  "testapp.patches.v1_seed.failer":
    'function execute() { frappe.throw("boom from patch"); }',
  "testapp.patches.v1_seed.after":
    'function execute() { frappe.insert({doctype: "ToDo", description: "after failure patch ran"}); }',
}
for name, script in patches.items():
    st, body = call("POST", "/api/resource/Server%20Script",
        {"script_type": "Patch", "method_name": name, "script": script, "disabled": 0})
    assert st in (200, 201), f"create patch script {name}: {st} {str(body)[:200]}"
print("PASS Patch Server Scripts created")
PY
[ $? -eq 0 ] || fail=$((fail+1))
stop_server

# --- fail-fast: without skip-failing a missing patch aborts, unlogged ----
printf 'missing.module.patch\n' > "$WORK/patches_fail.txt"
"$BIN" task patches:run file:"$WORK/patches_fail.txt" > "$WORK/failfast.log" 2>&1
rc=$?
if [ $rc -ne 0 ]; then note "PASS missing patch aborts without skip-failing"; else note "FAIL patches | fail-fast task exited 0"; fail=$((fail+1)); fi

# --- main run with skip-failing ------------------------------------------
cat > "$WORK/patches.txt" <<'EOF'
[pre_model_sync]
execute:frappe.insert({doctype: "ToDo", description: "execute snippet ran"})
testapp.patches.v1_seed.seed_todo

[post_model_sync]
testapp.patches.v1_seed.failer
testapp.patches.v1_seed.after #rerun-marker
missing.module.patch
finally:execute:frappe.insert({doctype: "ToDo", description: "finally patch ran"})
EOF
"$BIN" task patches:run file:"$WORK/patches.txt" skip_failing:1 > "$WORK/run1.json" 2>&1
rc=$?
[ $rc -eq 0 ] && note "PASS patches:run skip-failing exits 0" || { note "FAIL patches | run1 rc=$rc: $(cat $WORK/run1.json)"; fail=$((fail+1)); }

"$PY" - "$WORK/run1.json" <<'PY'
import json, sys
raw = open(sys.argv[1]).read()
report = json.loads(raw[raw.index("{"):])
executed = set(report.get("executed") or [])
skipped = set(report.get("skipped_failed") or [])
def check(name, cond, detail=""):
    print(("PASS " if cond else "FAIL ") + name + ("" if cond else f"  <- {detail}"))
    return cond
ok = True
ok &= check("execute: snippet executed", 'execute:frappe.insert({doctype: "ToDo", description: "execute snippet ran"})' in executed, executed)
ok &= check("pre dotted patch executed", "testapp.patches.v1_seed.seed_todo" in executed, executed)
ok &= check("post patch after failure executed (rerun-marker identity)", "testapp.patches.v1_seed.after #rerun-marker" in executed, executed)
ok &= check("finally: patch executed", 'execute:frappe.insert({doctype: "ToDo", description: "finally patch ran"})' in executed, executed)
ok &= check("failing patch skipped", "testapp.patches.v1_seed.failer" in skipped, skipped)
ok &= check("missing patch skipped", "missing.module.patch" in skipped, skipped)
sys.exit(0 if ok else 1)
PY
[ $? -eq 0 ] || fail=$((fail+1))

# --- boot 2: verify Patch Log + side effects through the API -------------
start_server "" boot2.log || exit 1
write_token
api_check '
def call(method, path, body=None):
    req = urllib.request.Request(base + path, method=method,
        headers={"Content-Type": "application/json", "Authorization": "Bearer " + token},
        data=json.dumps(body).encode() if body is not None else None)
    try:
        with urllib.request.urlopen(req) as resp:
            return resp.status, json.loads(resp.read() or b"{}")
    except urllib.error.HTTPError as e:
        return e.code, json.loads(e.read() or b"{}")
def check(name, cond, detail=""):
    print(("PASS " if cond else "FAIL ") + name + ("" if cond else f"  <- {detail}"))
    global failures
    if not cond: failures.append(name)
failures = []
st, body = call("GET", "/api/resource/Patch%20Log?limit_page_length=100&fields=" + urllib.parse.quote(json.dumps(["patch", "skipped", "traceback"])))
rows = body.get("data") or []
by_patch = {}
for r in rows: by_patch.setdefault(r.get("patch"), []).append(r)
check("fail-fast left no Patch Log row for missing patch before main run", len(by_patch.get("missing.module.patch", [])) == 1, by_patch.get("missing.module.patch"))
seed_rows = by_patch.get("testapp.patches.v1_seed.seed_todo", [])
check("seed patch logged once, not skipped", len(seed_rows) == 1 and not seed_rows[0].get("skipped"), seed_rows)
fail_rows = by_patch.get("testapp.patches.v1_seed.failer", [])
check("failing patch logged skipped with traceback", len(fail_rows) >= 1 and fail_rows[0].get("skipped") in (1, "1", True) and "boom from patch" in str(fail_rows[0].get("traceback") or ""), fail_rows[:1])
st, body = call("GET", "/api/resource/ToDo?limit_page_length=100&fields=" + urllib.parse.quote(json.dumps(["description"])))
descs = [d.get("description") for d in (body.get("data") or [])]
for want in ["execute snippet ran", "patch seeded", "after failure patch ran", "finally patch ran"]:
    check(f"ToDo side effect once: {want}", descs.count(want) == 1, descs)
sys.exit(1 if failures else 0)
'
[ $? -eq 0 ] || fail=$((fail+1))
stop_server

# --- rerun: executed patches do not re-run, skipped ones retry -----------
"$BIN" task patches:run file:"$WORK/patches.txt" skip_failing:1 > "$WORK/run2.json" 2>&1
"$PY" - "$WORK/run2.json" <<'PY'
import json, sys
raw = open(sys.argv[1]).read()
report = json.loads(raw[raw.index("{"):])
def check(name, cond, detail=""):
    print(("PASS " if cond else "FAIL ") + name + ("" if cond else f"  <- {detail}"))
    return cond
ok = True
ok &= check("rerun executes nothing new", report.get("executed") == [], report.get("executed"))
ok &= check("rerun counts already-executed", (report.get("already_executed") or 0) >= 4, report)
ok &= check("skipped patches retry on rerun", set(report.get("skipped_failed") or []) == {"testapp.patches.v1_seed.failer", "missing.module.patch"}, report.get("skipped_failed"))
sys.exit(0 if ok else 1)
PY
[ $? -eq 0 ] || fail=$((fail+1))

# --- boot 3: a newly appended patch runs at boot --------------------------
printf 'execute:frappe.insert({doctype: "ToDo", description: "boot patch ran"})\n' >> "$WORK/patches.txt"
start_server "DOKTYPE_PATCHES_FILE=$WORK/patches.txt DOKTYPE_PATCHES_SKIP_FAILING=1" boot3.log || exit 1
write_token
api_check '
def call(method, path, body=None):
    req = urllib.request.Request(base + path, method=method,
        headers={"Content-Type": "application/json", "Authorization": "Bearer " + token},
        data=json.dumps(body).encode() if body is not None else None)
    try:
        with urllib.request.urlopen(req) as resp:
            return resp.status, json.loads(resp.read() or b"{}")
    except urllib.error.HTTPError as e:
        return e.code, json.loads(e.read() or b"{}")
def check(name, cond, detail=""):
    print(("PASS " if cond else "FAIL ") + name + ("" if cond else f"  <- {detail}"))
    global failures
    if not cond: failures.append(name)
failures = []
st, body = call("GET", "/api/resource/Patch%20Log?limit_page_length=100&fields=" + urllib.parse.quote(json.dumps(["patch", "skipped"])))
rows = body.get("data") or []
boot_id = "execute:frappe.insert({doctype: \"ToDo\", description: \"boot patch ran\"})"
match = [r for r in rows if r.get("patch") == boot_id and not r.get("skipped")]
check("boot ran the appended patch (Patch Log row)", len(match) == 1, [r for r in rows if "boot patch" in str(r.get("patch"))])
executed_ids = [r.get("patch") for r in rows if not r.get("skipped")]
check("each executed patch logged exactly once", len(executed_ids) == len(set(executed_ids)), executed_ids)
st, body = call("GET", "/api/resource/ToDo?limit_page_length=100&fields=" + urllib.parse.quote(json.dumps(["description"])))
descs = [d.get("description") for d in (body.get("data") or [])]
check("boot patch side effect ran once", descs.count("boot patch ran") == 1, descs)
check("earlier patches did not re-run at boot", descs.count("patch seeded") == 1 and descs.count("execute snippet ran") == 1, descs)
sys.exit(1 if failures else 0)
'
[ $? -eq 0 ] || fail=$((fail+1))
stop_server

# --- aggregation: ./patches.d/*.txt picked up at boot, in filename order -
mkdir -p patches.d
printf 'execute:frappe.insert({doctype: "ToDo", description: "agg one"})\n' > patches.d/agg-a.txt
printf '[post_model_sync]\nexecute:frappe.insert({doctype: "ToDo", description: "agg two"})\n' > patches.d/agg-b.txt
start_server "" boot4.log || exit 1
write_token
api_check '
def call(method, path, body=None):
    req = urllib.request.Request(base + path, method=method,
        headers={"Content-Type": "application/json", "Authorization": "Bearer " + token},
        data=json.dumps(body).encode() if body is not None else None)
    try:
        with urllib.request.urlopen(req) as resp:
            return resp.status, json.loads(resp.read() or b"{}")
    except urllib.error.HTTPError as e:
        return e.code, json.loads(e.read() or b"{}")
def check(name, cond, detail=""):
    print(("PASS " if cond else "FAIL ") + name + ("" if cond else f"  <- {detail}"))
    global failures
    if not cond: failures.append(name)
failures = []
st, body = call("GET", "/api/resource/ToDo?limit_page_length=100&fields=" + urllib.parse.quote(json.dumps(["description"])))
descs = [d.get("description") for d in (body.get("data") or [])]
check("patches.d first file ran at boot", descs.count("agg one") == 1, descs)
check("patches.d second file ran at boot", descs.count("agg two") == 1, descs)
st, body = call("GET", "/api/resource/Patch%20Log?limit_page_length=100&fields=" + urllib.parse.quote(json.dumps(["patch", "skipped"])))
patches_seen = {r.get("patch") for r in (body.get("data") or []) if not r.get("skipped")}
check("aggregated patches logged", "execute:frappe.insert({doctype: \"ToDo\", description: \"agg one\"})" in patches_seen and "execute:frappe.insert({doctype: \"ToDo\", description: \"agg two\"})" in patches_seen, patches_seen)
sys.exit(1 if failures else 0)
'
[ $? -eq 0 ] || fail=$((fail+1))
stop_server
rm -rf patches.d

# --- rollback: a failing run restores the pre-run snapshot ------------------
cat > "$WORK/patches_rb.txt" <<'EOF'
execute:frappe.insert({doctype: "ToDo", description: "rollback me"})
missing.module.patch
EOF
"$BIN" task patches:run file:"$WORK/patches_rb.txt" rollback:1 > "$WORK/rb.log" 2>&1
rc=$?
if [ $rc -ne 0 ] && grep -q "rolled back" "$WORK/rb.log"; then
  note "PASS rollback run fails loudly and reports restore"
else
  note "FAIL rollback run | rc=$rc: $(cat $WORK/rb.log)"; fail=$((fail+1))
fi
start_server "" boot5.log || exit 1
write_token
api_check '
def call(method, path, body=None):
    req = urllib.request.Request(base + path, method=method,
        headers={"Content-Type": "application/json", "Authorization": "Bearer " + token},
        data=json.dumps(body).encode() if body is not None else None)
    try:
        with urllib.request.urlopen(req) as resp:
            return resp.status, json.loads(resp.read() or b"{}")
    except urllib.error.HTTPError as e:
        return e.code, json.loads(e.read() or b"{}")
def check(name, cond, detail=""):
    print(("PASS " if cond else "FAIL ") + name + ("" if cond else f"  <- {detail}"))
    global failures
    if not cond: failures.append(name)
failures = []
st, body = call("GET", "/api/resource/ToDo?limit_page_length=100&fields=" + urllib.parse.quote(json.dumps(["description"])))
descs = [d.get("description") for d in (body.get("data") or [])]
check("rolled-back insert is gone", "rollback me" not in descs, descs)
check("earlier state survived the rollback", descs.count("agg one") == 1 and descs.count("boot patch ran") == 1, descs)
st, body = call("GET", "/api/resource/Patch%20Log?limit_page_length=100&fields=" + urllib.parse.quote(json.dumps(["patch"])))
seen = {r.get("patch") for r in (body.get("data") or [])}
check("rolled-back patch log row is gone", not any("rollback me" in str(x) for x in seen), seen)
sys.exit(1 if failures else 0)
'
[ $? -eq 0 ] || fail=$((fail+1))
stop_server

# --- boot rollback: failing boot patch restores the snapshot ---------------
cat > "$WORK/patches_boot_rb.txt" <<'EOF'
execute:frappe.insert({doctype: "ToDo", description: "boot rollback me"})
missing.module.patch
EOF
DOKTYPE_PATCHES_FILE="$WORK/patches_boot_rb.txt" DOKTYPE_PATCHES_ROLLBACK=1 \
  "./$BIN" start > "$WORK/boot_rb.log" 2>&1 &
rbpid=$!
booted=0
for _ in $(seq 1 40); do
  curl -fsS -m 2 "http://127.0.0.1:$PORT/api/health" >/dev/null 2>&1 && { booted=1; break; }
  kill -0 "$rbpid" 2>/dev/null || break
  sleep 0.5
done
if [ "$booted" -eq 0 ]; then
  wait "$rbpid" 2>/dev/null; rbrc=$?
  if [ "$rbrc" -ne 0 ] && grep -q "rolled back" "$WORK/boot_rb.log"; then
    note "PASS failing boot patch aborts boot and rolls back"
  else
    note "FAIL boot rollback | rc=$rbrc: $(tail -n 3 $WORK/boot_rb.log)"; fail=$((fail+1))
  fi
else
  note "FAIL boot rollback | server booted despite failing patch"; fail=$((fail+1))
  kill "$rbpid" 2>/dev/null || true; sleep 2
fi

start_server "" boot7.log || exit 1
write_token
api_check '
def call(method, path, body=None):
    req = urllib.request.Request(base + path, method=method,
        headers={"Content-Type": "application/json", "Authorization": "Bearer " + token},
        data=json.dumps(body).encode() if body is not None else None)
    try:
        with urllib.request.urlopen(req) as resp:
            return resp.status, json.loads(resp.read() or b"{}")
    except urllib.error.HTTPError as e:
        return e.code, json.loads(e.read() or b"{}")
def check(name, cond, detail=""):
    print(("PASS " if cond else "FAIL ") + name + ("" if cond else f"  <- {detail}"))
    global failures
    if not cond: failures.append(name)
failures = []
st, body = call("GET", "/api/resource/ToDo?limit_page_length=100&fields=" + urllib.parse.quote(json.dumps(["description"])))
descs = [d.get("description") for d in (body.get("data") or [])]
check("boot-rolled-back insert is gone", "boot rollback me" not in descs, descs)
check("pre-boot state intact after rollback", descs.count("agg one") == 1 and descs.count("rollback me") == 0, descs)
sys.exit(1 if failures else 0)
'
[ $? -eq 0 ] || fail=$((fail+1))
stop_server

echo "patches: $fail failure(s)"
[ "$fail" -eq 0 ]
