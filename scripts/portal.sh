#!/usr/bin/env bash
# Website portal: /me lists Portal Settings menu items with counts,
# /portal/<route> lists readable documents (search + pager),
# /portal/<route>/<name> shows a document with its timeline; anonymous
# visitors are redirected to the Desk login.
#
#   bash scripts/portal.sh
set -uo pipefail
cd "$(dirname "$0")/.."
PORT=${PORT:-8474}
PY=${PYTHON:-$(command -v python3 || command -v python)}
BIN=${DOKTYPE_BIN:-}
if [ -z "$BIN" ]; then
  for candidate in target/debug/doktype-cli.exe target/debug/doktype-cli; do
    [ -x "$candidate" ] && BIN=$candidate && break
  done
fi
[ -n "$BIN" ] && [ -x "$BIN" ] || { echo "FAIL portal | binary missing"; exit 1; }

WORK=target/portal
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
import json, sys, urllib.error, urllib.parse, urllib.request

port = sys.argv[1]
base = f"http://127.0.0.1:{port}"
failures = []

class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None

no_redirect = urllib.request.build_opener(NoRedirect)

def call(method, path, token=None, body=None):
    req = urllib.request.Request(base + path, method=method, headers={"Content-Type": "application/json"})
    if token:
        req.add_header("Authorization", "Bearer " + token)
    data = json.dumps(body).encode() if body is not None else None
    try:
        with urllib.request.urlopen(req, data) as resp:
            payload = resp.read()
            return resp.status, dict(resp.headers), payload.decode("utf-8", "replace")
    except urllib.error.HTTPError as err:
        raw = err.read().decode("utf-8", "replace")
        return err.code, dict(err.headers), raw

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

st, _, body = call("POST", "/api/auth/login", body={"email": "admin@example.com", "password": "admin"})
token = json.loads(body).get("token") if st == 200 else None
check("login admin", bool(token), f"{st} {body[:160]}")
if not token:
    sys.exit(1)

# Portal Settings is a Single with a child table: save the menu through the
# resource API and confirm the child rows persist.
st, _, body = call("PUT", "/api/resource/Portal%20Settings/Portal%20Settings", token, {
    "portal_menu_items": [
        {"title": "My ToDos", "route": "todos", "reference_doctype": "ToDo"},
    ],
})
check("portal settings saved", st == 200, f"{st} {body[:250]}")
st, _, body = call("GET", "/api/resource/Portal%20Settings/Portal%20Settings", token)
items = (json.loads(body).get("data") or {}).get("portal_menu_items") or []
check("menu item persisted on the Single", len(items) == 1
      and items[0].get("reference_doctype") == "ToDo", str(items)[:250])

todos = []
for text in ("First portal todo", "Second portal todo"):
    st, _, body = call("POST", "/api/resource/ToDo", token, {"description": text})
    todos.append((json.loads(body).get("data") or {}).get("name"))
check("todos created", all(todos), str(todos))

st, headers, page = get_page("/me", token)
check("/me renders", st == 200 and "My ToDos" in page and "text/html" in headers.get("content-type", ""),
      f"{st} {page[:200]}")
check("/me shows the count", ">2<" in page or "2 documents" in page, page[:400])

st, _, page = get_page("/portal/todos", token)
check("list page shows documents", st == 200 and all(n in page for n in todos), f"{st} {page[:300]}")

st, _, page = get_page("/portal/todos?q=Second", token)
# the list table shows document names; q matches the primary text field
check("search filters the list", st == 200 and todos[1] in page and todos[0] not in page,
      f"{st} {page[:300]}")

call("POST", "/api/resource/Comment", token, {
    "comment_type": "Comment", "content": "portal note",
    "reference_doctype": "ToDo", "reference_name": todos[0],
})
st, _, page = get_page(f"/portal/todos/{urllib.parse.quote(todos[0])}", token)
check("detail page shows fields + timeline", st == 200 and "First portal todo" in page
      and "portal note" in page and "Timeline" in page, f"{st} {page[:300]}")

st, headers, _ = get_page("/me")
check("anonymous visitors redirect to login", st == 302
      and headers.get("location", "").startswith("/admin/login"), f"{st} {headers.get('location')}")

st, _, _ = get_page("/portal/unknown-route", token)
check("unknown portal route 404s", st == 404, st)

# --- account pages: profile, password, connected apps ---------------------
def post_form(path, data, token=None, opener=None):
    req = urllib.request.Request(base + path,
        data=urllib.parse.urlencode(data).encode(), method="POST")
    req.add_header("Content-Type", "application/x-www-form-urlencoded")
    if token:
        req.add_header("Authorization", "Bearer " + token)
    open_fn = (opener or no_redirect).open
    try:
        with open_fn(req) as resp:
            return resp.status, dict(resp.headers), resp.read().decode("utf-8", "replace")
    except urllib.error.HTTPError as err:
        return err.code, dict(err.headers), err.read().decode("utf-8", "replace")

st, _, page = get_page("/me/profile", token)
check("profile page renders the account form",
      st == 200 and 'name="first_name"' in page and "Edit Profile" in page, f"{st} {page[:300]}")

st, headers, _ = post_form("/me/profile", {
    "first_name": "Portal", "last_name": "Tester",
    "user_image": "/files/me.png", "language": "en"}, token=token)
check("profile POST saves and redirects", st == 302 and "saved=1" in headers.get("location", ""),
      f"{st} {headers.get('location')}")

st, _, body = call("GET", "/api/resource/User/admin%40example.com", token)
user_doc = json.loads(body).get("data") or {}
check("profile fields persisted on the User doc",
      user_doc.get("first_name") == "Portal" and user_doc.get("user_image") == "/files/me.png", str(user_doc)[:300])

st, _, page = get_page("/me", token)
check("/me shows account section with name + links",
      "Portal Tester" in page and "/me/profile" in page and "/me/password" in page and "/me/apps" in page,
      page[:400])

# Connected apps: OAuth client + code flow, then revoke from /me/apps.
st, _, body = call("POST", "/api/resource/OAuth%20Client", token, {
    "app_name": "Portal App", "client_id": "portal-app", "client_secret": "portal-secret",
    "user": "admin@example.com", "redirect_uris": "http://localhost:9999/portal-cb", "scopes": "all"})
check("OAuth client for apps test created", st in (200, 201), f"{st} {body[:250]}")

qs = urllib.parse.urlencode({"client_id": "portal-app", "response_type": "code",
                             "redirect_uri": "http://localhost:9999/portal-cb"})
st, headers, _ = get_page(f"/oauth2/authorize?{qs}", token)
app_code = urllib.parse.parse_qs(urllib.parse.urlparse(headers.get("location", "")).query).get("code", [""])[0]
check("authorize issued a code for the app", st == 302 and bool(app_code), f"{st} {headers.get('location','')}")

import base64 as _b64
basic = _b64.b64encode(b"portal-app:portal-secret").decode()
req = urllib.request.Request(base + "/oauth2/token",
    data=urllib.parse.urlencode({"grant_type": "authorization_code", "code": app_code,
                                  "redirect_uri": "http://localhost:9999/portal-cb"}).encode(),
    method="POST", headers={"Authorization": "Basic " + basic,
                            "Content-Type": "application/x-www-form-urlencoded"})
try:
    with urllib.request.urlopen(req) as resp:
        token_body = json.loads(resp.read())
except urllib.error.HTTPError as err:
    token_body = json.loads(err.read() or b"{}")
app_refresh = token_body.get("refresh_token") or ""
check("code exchange issued a refresh token", bool(app_refresh), str(token_body)[:250])

st, _, page = get_page("/me/apps", token)
check("connected apps lists the authorized app", st == 200 and "Portal App" in page, f"{st} {page[:300]}")

st, headers, _ = post_form("/me/apps/revoke", {"client_id": "portal-app"}, token=token)
check("revoke redirects back to apps", st == 302 and headers.get("location", "").endswith("/me/apps"),
      f"{st} {headers.get('location')}")

req = urllib.request.Request(base + "/oauth2/token",
    data=urllib.parse.urlencode({"grant_type": "refresh_token", "refresh_token": app_refresh}).encode(),
    method="POST", headers={"Authorization": "Basic " + basic,
                            "Content-Type": "application/x-www-form-urlencoded"})
try:
    with urllib.request.urlopen(req) as resp:
        refresh_st = resp.status
except urllib.error.HTTPError as err:
    refresh_st = err.code
check("revoked app refresh token now fails", refresh_st == 400, refresh_st)

# CSRF: cookie-session form posts need the double-submit token.
import http.cookiejar, re
jar = http.cookiejar.CookieJar()
cookie_opener = urllib.request.build_opener(
    urllib.request.HTTPCookieProcessor(jar), NoRedirect)
login_req = urllib.request.Request(base + "/api/auth/login",
    data=json.dumps({"email": "admin@example.com", "password": "admin"}).encode(),
    headers={"Content-Type": "application/json"}, method="POST")
with cookie_opener.open(login_req) as resp:
    resp.read()
st, _, _ = post_form("/me/profile", {"first_name": "NoCsrf"}, opener=cookie_opener)
check("profile POST without CSRF token refused (403)", st == 403, st)
st, _, page = (lambda: (lambda r: (r.status, dict(r.headers), r.read().decode("utf-8", "replace")))(cookie_opener.open(base + "/me/profile")))()
csrf_value = (re.search(r'name="csrf_token" value="([^"]+)"', page) or [None, ""])[1]
st, headers, _ = post_form("/me/profile", {"first_name": "Portal", "csrf_token": csrf_value}, opener=cookie_opener)
check("profile POST with CSRF token succeeds", st == 302, f"{st} {headers.get('location')}")

# Password change: wrong current refused, correct rotates the password.
st, _, body = post_form("/me/password", {
    "current_password": "wrong", "new_password": "newpass123", "confirm_password": "newpass123"}, token=token)
check("password change with wrong current refused", st == 400, f"{st} {body[:200]}")

st, headers, _ = post_form("/me/password", {
    "current_password": "admin", "new_password": "newpass123", "confirm_password": "newpass123"}, token=token)
check("password change succeeds", st == 302 and "password=changed" in headers.get("location", ""),
      f"{st} {headers.get('location')}")

st, _, body = call("POST", "/api/auth/login", body={"email": "admin@example.com", "password": "newpass123"})
check("login works with the new password", st == 200 and bool(json.loads(body).get("token")), f"{st} {body[:160]}")

print(f"portal: {len(failures)} failure(s)")
sys.exit(1 if failures else 0)
PY
