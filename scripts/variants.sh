#!/usr/bin/env bash
# Verify every edition serves its UI and reports the right feature switches:
#   lite / full  - doktype-cli Desk (Dev page is on only in full)
#   web          - doktype-web static host serving the same Desk bundle
#
#   bash scripts/variants.sh
#
# Expects:
#   cargo xtask build-lite        (copies to target/variants/doktype-lite)
#   cargo build --bin doktype-cli
#     && cp target/debug/doktype-cli target/variants/doktype-full   (or .exe on Windows)
#   cargo build -p doktype-web --profile tiny   (built on demand below)
set -uo pipefail
cd "$(dirname "$0")/.."
PORT=${PORT:-8457}
PY=${PYTHON:-$(command -v python3 || command -v python)}
BIN_DIR=target/variants
EXE=""
case "$(uname -s)" in MINGW*|MSYS*|CYGWIN*) EXE=".exe" ;; esac
mkdir -p "$BIN_DIR"
fail=0

for ed in lite full; do
  exe="$BIN_DIR/doktype-$ed$EXE"
  if [ ! -x "$exe" ]; then
    echo "FAIL $ed | binary missing: $exe"
    fail=1
    continue
  fi
  db="$BIN_DIR/db-$ed.db"
  # Turso keeps a logical log next to the db; a stale one blocks a fresh boot.
  rm -f "$BIN_DIR"/db-$ed.db*
  DOKTYPE_DB="$db" DATABASE_URL="sqlite://$BIN_DIR/app-$ed.sqlite?mode=rwc" PORT="$PORT" \
    LOG_LEVEL=warn "./$exe" start > "$BIN_DIR/$ed.log" 2>&1 &
  pid=$!
  for _ in $(seq 1 180); do
    curl -sf "http://localhost:$PORT/api/health" >/dev/null && break
    sleep 0.5
  done
  "$PY" - "$ed" "$PORT" <<'PY'
import json, sys, urllib.request, urllib.error, urllib.parse
ed, port = sys.argv[1], sys.argv[2]
base = f"http://localhost:{port}"
checks = []

def call(method, path, token=None, body=None):
    req = urllib.request.Request(base + path, method=method, headers={"Content-Type": "application/json"})
    if token:
        req.add_header("Authorization", "Bearer " + token)
    data = json.dumps(body).encode() if body is not None else None
    try:
        with urllib.request.urlopen(req, data) as resp:
            return resp.status, resp.read()
    except urllib.error.HTTPError as err:
        return err.code, err.read()

def check(name, cond, detail=""):
    checks.append((name, bool(cond), detail))
    print(("PASS " if cond else "FAIL ") + f"[{ed}] " + name + ("" if cond else "  <- " + str(detail)[:200]))

st, body = call("GET", "/admin/")
check("desk serves html", st == 200 and b'<div id="app"' in body, st)

st, body = call("POST", "/api/auth/login", body={"email": "admin@example.com", "password": "admin"})
token = json.loads(body).get("token") if st == 200 else None
check("login admin", st == 200 and token, (st, body[:120]))

st, body = call("GET", "/api/auth/me", token=token)
me = json.loads(body) if st == 200 else {}
check("edition reported", me.get("edition") == ed, me.get("edition"))
feats = me.get("features") or {}
want = ed == "full"
check("dev switch matches edition", feats.get("dev") is want, feats)
check("shared features on everywhere", all(feats.get(k) is True for k in ("pdf", "scripts", "realtime")), feats)

st, _ = call("GET", "/api/doctype", token=token)
check("doctype list works", st == 200, st)

st, _ = call("GET", "/api/dev/processes", token=token)
check("dev api " + ("on" if want else "off"), st == 200 if want else st in (403, 404), st)

st, body = call("POST", "/api/method/frappe.desk.reportview.export_query", token=token,
                body={"doctype": "User", "fields": json.dumps(["name", "email"])})
msg = json.loads(body).get("message", {}) if st == 200 else {}
check("csv export works",
      st == 200 and str(msg.get("file_url", "")).startswith("/private/files/")
      and msg.get("rows", 0) >= 1, (st, body[:160]))

st, body = call("GET", "/api/resource/Access%20Log?fields=" + urllib.parse.quote(json.dumps(["name", "login_status"])), token=token)
rows = json.loads(body).get("data", []) if st == 200 else []
check("access log records login", st == 200 and any(
    r.get("login_status") == "Success" for r in rows), (st, str(body)[:160]))

st, body = call("POST", "/api/resource/ToDo", token=token, body={"description": "edition audit"})
note = json.loads(body).get("data", {}).get("name") if st == 200 else None
check("todo created", st == 200 and bool(note), (st, str(body)[:160]))
if note:
    st, body = call("GET", "/api/resource/Activity%20Log?fields="
                    + urllib.parse.quote(json.dumps(["name", "action", "reference_name"]))
                    + "&filters=" + urllib.parse.quote(json.dumps([["reference_name", "=", note]])), token=token)
    rows = json.loads(body).get("data", []) if st == 200 else []
    check("activity log records create", st == 200 and any(
        r.get("action") == "Create" for r in rows), (st, str(body)[:160]))
    call("DELETE", "/api/resource/ToDo/" + urllib.parse.quote(note), token=token)

st, _ = call("GET", "/api/resource/Error%20Log?limit_page_length=1", token=token)
check("error log readable", st == 200, st)

st, _ = call("GET", "/api/events")
check("sse endpoint requires auth", st == 401, st)
st, _ = call("GET", "/admin/api/events")
check("sse admin alias requires auth", st == 401, st)

failed = [c for c in checks if not c[1]]
print(f"[{ed}] {len(checks) - len(failed)}/{len(checks)} checks passed")
sys.exit(1 if failed else 0)
PY
  rc=$?
  [ $rc -ne 0 ] && fail=1
  kill "$pid" 2>/dev/null || true
  case "$(uname -s)" in MINGW*|MSYS*|CYGWIN*) taskkill //IM "doktype-$ed$EXE" //T //F >/dev/null 2>&1 || true ;; esac
  sleep 1
done

# ---------------- web: static host serving the Desk bundle ----------------
WEB_BIN=target/tiny/doktype-web$EXE
if [ ! -x "$WEB_BIN" ]; then
  cargo build -p doktype-web --profile tiny >/dev/null 2>&1 || true
fi
if [ ! -x "$WEB_BIN" ]; then
  echo "FAIL web | binary missing: $WEB_BIN"
  fail=1
else
  # The Desk bundle uses the `/admin` base; mirror a deployment layout:
  #   webroot/index.html  + webroot/admin/{index.html,assets/...}
  WEBROOT="$BIN_DIR/webroot"
  rm -rf "$WEBROOT"
  mkdir -p "$WEBROOT/admin"
  cp -r web/dist/. "$WEBROOT/admin/"
  cp web/dist/index.html "$WEBROOT/index.html"
  PORT="$PORT" DOKTYPE_WEB_ROOT="$WEBROOT" DOKTYPE_WEB_SPA=1 "$WEB_BIN" > "$BIN_DIR/web.log" 2>&1 &
  webpid=$!
  for _ in $(seq 1 40); do
    curl -sf "http://localhost:$PORT/" >/dev/null && break
    sleep 0.25
  done
  "$PY" - "$PORT" <<'PY'
import re, sys, urllib.request, urllib.error
port = sys.argv[1]
base = f"http://localhost:{port}"
checks = []

def get(path):
    try:
        with urllib.request.urlopen(base + path) as resp:
            return resp.status, resp.read()
    except urllib.error.HTTPError as err:
        return err.code, err.read()

def check(name, cond, detail=""):
    checks.append((name, bool(cond), detail))
    print(("PASS " if cond else "FAIL ") + "[web] " + name + ("" if cond else "  <- " + str(detail)[:200]))

st, body = get("/admin/")
check("desk shell served", st == 200 and b'<div id="app"' in body, st)

m = re.search(rb'src="(/admin/assets/[^"]+\.js)"', body) or re.search(rb'src="([^"]+\.js)"', body)
check("bundle referenced", m is not None, body[:120])
if m:
    asset = m.group(1).decode()
    st2, js = get(asset)
    check("bundle asset served", st2 == 200 and len(js) > 1000, (st2, len(js)))

st, body = get("/admin/doctypes")
check("spa fallback serves shell", st == 200 and b'<div id="app"' in body, st)

failed = [c for c in checks if not c[1]]
print(f"[web] {len(checks) - len(failed)}/{len(checks)} checks passed")
sys.exit(1 if failed else 0)
PY
  [ $? -ne 0 ] && fail=1
  kill "$webpid" 2>/dev/null || true
  case "$(uname -s)" in MINGW*|MSYS*|CYGWIN*) taskkill //IM "doktype-web$EXE" //T //F >/dev/null 2>&1 || true ;; esac
fi

if [ $fail -ne 0 ]; then
  echo "variants: FAILED"
  exit 1
fi
echo "variants: all editions passed"
