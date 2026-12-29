#!/usr/bin/env bash
# Studio subset: Studio App/Page/Component docs, published page
# rendering at /studio/<route> (blocks, variables, components),
# guest gating, publish toggle, app boot payload.
#
#   bash scripts/studio.sh
set -uo pipefail
cd "$(dirname "$0")/.."
PORT=${PORT:-8496}
PY=${PYTHON:-$(command -v python3 || command -v python)}
BIN=${DOKTYPE_BIN:-}
if [ -z "$BIN" ]; then
  for candidate in target/debug/doktype-cli.exe target/debug/doktype-cli; do
    [ -x "$candidate" ] && BIN=$candidate && break
  done
fi
[ -n "$BIN" ] && [ -x "$BIN" ] || { echo "FAIL studio | binary missing"; exit 1; }

WORK=target/studio-test
rm -rf "$WORK"; mkdir -p "$WORK"
DOKTYPE_DB="$WORK/doktype.db" DATABASE_URL="sqlite://$WORK/app.sqlite?mode=rwc" \
  PORT="$PORT" BINDING=127.0.0.1 LOG_LEVEL=warn \
  "./$BIN" start > "$WORK/server.log" 2>&1 &
pid=$!
cleanup() {
  kill "$pid" 2>/dev/null || true
  case "$(uname -s)" in MINGW*|MSYS*|CYGWIN*) taskkill //PID "$pid" //T //F >/dev/null 2>&1 || true ;; esac
}
trap cleanup EXIT

for _ in $(seq 1 120); do
  curl -fsS -m 2 "http://127.0.0.1:$PORT/api/health" >/dev/null 2>&1 && break
  sleep 0.5
done

"$PY" - "$PORT" <<'PY'
import json, sys, urllib.error, urllib.request

port = sys.argv[1]
base = f"http://127.0.0.1:{port}"
failures = []

class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None

no_redirect = urllib.request.build_opener(NoRedirect)

def call(method, path, body=None, token=None):
    req = urllib.request.Request(base + path, method=method,
        headers={"Content-Type": "application/json",
                 **({"Authorization": "Bearer " + token} if token else {})},
        data=json.dumps(body).encode() if body is not None else None)
    try:
        with urllib.request.urlopen(req) as resp:
            return resp.status, json.loads(resp.read() or b"{}")
    except urllib.error.HTTPError as e:
        return e.code, json.loads(e.read() or b"{}")

def get_page(path, token=None):
    req = urllib.request.Request(base + path, method="GET")
    if token:
        req.add_header("Authorization", "Bearer " + token)
    try:
        with no_redirect.open(req) as resp:
            return resp.status, dict(resp.headers), resp.read().decode("utf-8", "replace")
    except urllib.error.HTTPError as err:
        return err.code, dict(err.headers), err.read().decode("utf-8", "replace")

def check(name, cond, detail=""):
    print(("PASS " if cond else "FAIL ") + name + ("" if cond else f"  <- {detail}"))
    if not cond:
        failures.append(name)

def login(email, password):
    st, body = call("POST", "/api/auth/login", body={"email": email, "password": password})
    return body.get("token") if st == 200 else None

admin = login("admin@example.com", "admin")
check("login admin", bool(admin))
if not admin:
    sys.exit(1)

st, body = call("POST", "/api/resource/Studio%20App", token=admin, body={
    "app_name": "demo-app", "app_title": "Demo App", "show_on_desktop": 1})
check("Studio App created", st in (200, 201), f"{st} {str(body)[:250]}")

st, body = call("POST", "/api/resource/Studio%20Component", token=admin, body={
    "component_name": "Greeting", "component_id": "greeting-block",
    "studio_app": "demo-app",
    "inputs": [{"key": "who", "value": "World"}],
    "block": "<p>Hello {{ who }} from {{ frappe.session.user }}</p>",
})
check("Studio Component created", st in (200, 201), f"{st} {str(body)[:250]}")

blocks = [
    {"type": "heading1", "text": "Welcome to {{ app_name }}"},
    {"type": "text", "text": "Count is {{ count }}."},
    {"type": "greeting-block"},
    {"type": "html", "html": "<strong>raw</strong>"},
]
st, body = call("POST", "/api/resource/Studio%20Page", token=admin, body={
    "page_name": "home", "page_title": "Demo Home", "route": "demo-home",
    "studio_app": "demo-app", "published": 1, "allow_guest": 1,
    "blocks": json.dumps(blocks),
    "variables": [
        {"key": "app_name", "value": "Demo", "type": "String"},
        {"key": "count", "value": "3", "type": "Number"},
    ],
})
check("Studio Page created", st in (200, 201), f"{st} {str(body)[:250]}")

st, _, page = get_page("/studio/demo-home")
check("published page renders for guests with variables",
      st == 200 and "Welcome to Demo" in page and "Count is 3." in page, f"{st} {page[:400]}")
check("component block rendered with inputs + session",
      "Hello World from Guest" in page, page[:600])
check("html block rendered raw", "<strong>raw</strong>" in page, page[:600])

st, _, page = get_page("/studio/demo-home", token=admin)
check("logged-in render sees the real user", "Hello World from admin@example.com" in page, page[:400])

st, _, page = get_page("/studio")
check("studio index lists apps", st == 200 and "Demo App" in page, f"{st} {page[:300]}")

# Private page: guests bounce to login; publish toggle hides it.
st, body = call("POST", "/api/resource/Studio%20Page", token=admin, body={
    "page_name": "secret", "page_title": "Secret", "route": "demo-secret",
    "studio_app": "demo-app", "published": 1, "allow_guest": 0,
    "blocks": json.dumps([{"type": "text", "text": "hidden words"}]),
})
check("private Studio Page created", st in (200, 201), f"{st} {str(body)[:200]}")
st, headers, _ = get_page("/studio/demo-secret")
check("guest redirected to login for private page",
      st == 302 and headers.get("location", "").startswith("/admin/login"), f"{st} {headers.get('location')}")
st, _, page = get_page("/studio/demo-secret", token=admin)
check("logged-in user sees private page", st == 200 and "hidden words" in page, f"{st} {page[:300]}")

st, body = call("POST", "/api/method/doktype.studio.publish_page", token=admin,
                body={"page": "secret", "published": 0})
check("publish_page toggles off", st == 200, f"{st} {str(body)[:200]}")
st, _, _ = get_page("/studio/demo-secret", token=admin)
check("unpublished page 404s", st == 404, st)

st, body = call("POST", "/api/method/doktype.studio.app_boot", token=admin, body={"app": "demo-app"})
boot = body.get("message") or {}
check("app_boot returns app + pages",
      (boot.get("app") or {}).get("app_name") == "demo-app"
      and any(p.get("page_name") == "home" for p in (boot.get("pages") or [])), str(boot)[:300])

print(f"studio: {len(failures)} failure(s)")
sys.exit(1 if failures else 0)
PY
