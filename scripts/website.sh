#!/usr/bin/env bash
# Website engine: bare DocType web-view routes (guest only when
# allow_guest_to_view, else login + read permission), published Web Pages
# at /webpages/<route>, and Website Theme CSS injection.
#
#   bash scripts/website.sh
set -uo pipefail
cd "$(dirname "$0")/.."
PORT=${PORT:-8478}
PY=${PYTHON:-$(command -v python3 || command -v python)}
BIN=${DOKTYPE_BIN:-}
if [ -z "$BIN" ]; then
  for candidate in target/debug/doktype-cli.exe target/debug/doktype-cli; do
    [ -x "$candidate" ] && BIN=$candidate && break
  done
fi
[ -n "$BIN" ] && [ -x "$BIN" ] || { echo "FAIL website | binary missing"; exit 1; }

WORK=target/website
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
            return resp.status, json.loads(resp.read() or b"{}")
    except urllib.error.HTTPError as err:
        raw = err.read()
        try:
            return err.code, json.loads(raw) if raw else {}
        except Exception:
            return err.code, {"raw": str(raw)[:300]}

def get_page(path, token=None):
    req = urllib.request.Request(base + path, method="GET")
    if token:
        req.add_header("Authorization", "Bearer " + token)
    try:
        with no_redirect.open(req) as resp:
            return resp.status, dict(resp.headers), resp.read().decode("utf-8", "replace")
    except urllib.error.HTTPError as err:
        return err.code, dict(err.headers), err.read().decode("utf-8", "replace")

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

st, body = call("POST", "/api/auth/login", body={"email": "admin@example.com", "password": "admin"})
token = body.get("token") if st == 200 else None
check("login admin", bool(token), f"{st} {str(body)[:160]}")
if not token:
    sys.exit(1)

call("POST", "/api/resource/Module%20Def", token, {"module_name": "Test", "app_name": "website"})
def make_doctype(name, extra):
    st, body = call("POST", "/api/doctype", token, {
        "name": name, "module": "Test",
        "fields": [
            {"fieldname": "title", "fieldtype": "Data", "label": "Title", "reqd": 1, "in_list_view": 1},
            {"fieldname": "secret", "fieldtype": "Data", "label": "Secret"},
        ],
        "permissions": [
            {"role": "System Manager", "read": 1, "write": 1, "create": 1, "delete": 1, "report": 1},
            {"role": "All", "read": 1, "write": 1, "create": 1},
        ],
        **extra,
    })
    return st, body

st, body = make_doctype("PublicItem", {"has_web_view": 1, "route": "public-items", "allow_guest_to_view": 1})
check("PublicItem (guest-allowed) created", st in (200, 201), f"{st} {str(body)[:200]}")
st, body = make_doctype("PrivateItem", {"has_web_view": 1, "route": "private-items"})
check("PrivateItem (login-required) created", st in (200, 201), f"{st} {str(body)[:200]}")
st, body = make_doctype("PlainItem", {})
check("PlainItem (no web view) created", st in (200, 201), f"{st} {str(body)[:200]}")

st, body = call("POST", "/api/resource/PublicItem", token, {"title": "Open Item", "secret": "visible-note"})
pub = unwrap(body).get("name") if isinstance(unwrap(body), dict) else None
st, body = call("POST", "/api/resource/PrivateItem", token, {"title": "Vault Item", "secret": "vault-note"})
priv = unwrap(body).get("name") if isinstance(unwrap(body), dict) else None
check("items created", bool(pub) and bool(priv), f"{pub}/{priv}")

st, _, page = get_page("/public-items")
check("guest can list allow_guest_to_view docs", st == 200 and "Open Item" in page, f"{st} {page[:200]}")
st, _, page = get_page(f"/public-items/{urllib.parse.quote(pub)}")
check("guest can read detail", st == 200 and "visible-note" in page, f"{st} {page[:200]}")

st, headers, _ = get_page("/private-items")
check("guest redirected to login for private list", st == 302 and headers.get("location", "").startswith("/admin/login"),
      f"{st} {headers.get('location')}")
st, _, page = get_page("/private-items", token)
check("logged-in user lists private docs", st == 200 and "Vault Item" in page, f"{st} {page[:200]}")
st, _, page = get_page(f"/private-items/{urllib.parse.quote(priv)}", token)
check("logged-in user reads private detail", st == 200 and "vault-note" in page, f"{st} {page[:200]}")

st, _, _ = get_page("/plainitems")
check("DocType without has_web_view 404s", st == 404, st)

call("POST", "/api/resource/Website%20Theme", token, {
    "theme": "Test Theme", "custom_css": "body { background: rgb(1, 2, 3); }", "is_default": 1,
})
st, _, page = get_page("/plainitems", token)
# (404 route expected; theme check runs through a web page next)

st, body = call("POST", "/api/resource/Web%20Page", token, {
    "title": "About Us", "route": "about", "published": 1,
    "main_section": "<p>Welcome to {{ frappe.session.user }}</p>",
    "css": ".lead { color: rgb(9, 9, 9); }",
})
check("Web Page created", st in (200, 201), f"{st} {str(body)[:250]}")

st, _, page = get_page("/webpages/about")
check("published Web Page renders for guests", st == 200 and "Welcome to Guest" in page, f"{st} {page[:300]}")
check("Web Page CSS applied", ".lead { color: rgb(9, 9, 9); }" in page, page[:400])
check("default Website Theme CSS injected", "rgb(1, 2, 3)" in page, page[:400])

call("PUT", "/api/resource/Web%20Page/" + urllib.parse.quote((unwrap(body) or {}).get("name", "x")), token, {"published": 0})
st, _, _ = get_page("/webpages/about")
check("unpublished Web Page 404s", st == 404, st)

# --- dynamic routes: <category> placeholder in the DocType route -------
st, body = call("POST", "/api/doctype", token, {
    "name": "Dynote", "module": "Test", "has_web_view": 1,
    "route": "dynotes/<category>", "allow_guest_to_view": 1,
    "fields": [
        {"fieldname": "title", "fieldtype": "Data", "label": "Title", "reqd": 1, "in_list_view": 1},
        {"fieldname": "category", "fieldtype": "Data", "label": "Category", "reqd": 1, "in_list_view": 1},
    ],
    "permissions": [
        {"role": "System Manager", "read": 1, "write": 1, "create": 1, "delete": 1, "report": 1},
        {"role": "All", "read": 1},
    ],
})
check("Dynote (dynamic route) created", st in (200, 201), f"{st} {str(body)[:200]}")

st, work_body = call("POST", "/api/resource/Dynote", token, {"title": "Work note", "category": "work"})
work_name = (unwrap(work_body) or {}).get("name", "") if isinstance(unwrap(work_body), dict) else ""
st, play_body = call("POST", "/api/resource/Dynote", token, {"title": "Play note", "category": "play"})
play_name = (unwrap(play_body) or {}).get("name", "") if isinstance(unwrap(play_body), dict) else ""
check("Dynote documents created", bool(work_name) and bool(play_name), f"{work_name} {play_name}")

st, _, page = get_page("/dynotes/work")
check("dynamic list filters by captured category",
      st == 200 and "Work note" in page and "Play note" not in page, f"{st} {page[:300]}")
check("dynamic list links keep the captured segment",
      f'href="/dynotes/work/{work_name}"' in page, page[:600])

st, _, page = get_page(f"/dynotes/work/{play_name}")
check("detail under wrong captured category 404s", st == 404, st)

st, _, page = get_page(f"/dynotes/play/{play_name}")
check("detail under matching category renders", st == 200 and "Play note" in page, f"{st} {page[:300]}")

# --- slideshow content type -------------------------------------------------
st, body = call("POST", "/api/resource/Website%20Slideshow", token, {
    "slideshow_name": "Home Hero",
    "slideshow_items": [{"image": "/files/hero.png", "heading": "Hello Hero",
                         "description": "Welcome text", "url": "https://example.com/hero"}],
})
check("Website Slideshow created", st in (200, 201), f"{st} {str(body)[:250]}")

st, body = call("POST", "/api/resource/Web%20Page", token, {
    "title": "Landing", "route": "landing", "published": 1,
    "content_type": "Slideshow", "slideshow": "Home Hero",
})
check("Slideshow Web Page created", st in (200, 201), f"{st} {str(body)[:250]}")

st, _, page = get_page("/webpages/landing")
check("slideshow page renders slide heading/image/link",
      st == 200 and "Hello Hero" in page and "/files/hero.png" in page and "https://example.com/hero" in page,
      f"{st} {page[:500]}")

# --- context script + custom javascript --------------------------------------
st, body = call("POST", "/api/resource/Web%20Page", token, {
    "title": "Contextual", "route": "contextual", "published": 1,
    "main_section": "Headline: {{ headline }}",
    "context_script": "function run(args) { return { headline: 'from context script' }; }",
    "javascript": "window.__landing = true;",
})
check("context-script Web Page created", st in (200, 201), f"{st} {str(body)[:250]}")

st, _, page = get_page("/webpages/contextual")
check("context_script merges into template context", st == 200 and "from context script" in page, f"{st} {page[:400]}")
check("custom javascript included on the page", "window.__landing = true;" in page, page[:400])

# --- SCSS theme compilation ---------------------------------------------------
st, body = call("PUT", "/api/resource/Website%20Theme/Test%20Theme", token, {
    "custom_scss": "$brand: rgb(9, 9, 9);\n.hero { color: $brand; .title { color: $primary-color; } &:hover { color: red; } }",
    "primary_color": "rgb(7, 7, 7)",
})
check("theme custom_scss saved", st == 200, f"{st} {str(body)[:200]}")

st, body = call("POST", "/api/resource/Web%20Page", token, {
    "title": "Scss Page", "route": "scsspage", "published": 1,
    "main_section": "<p>scss</p>",
})
check("SCSS test Web Page created", st in (200, 201), f"{st} {str(body)[:200]}")

st, _, page = get_page("/webpages/scsspage")
check("theme SCSS compiled into pages (vars, nesting, &, theme color)",
      st == 200 and ".hero { color: rgb(9, 9, 9); }" in page
      and ".hero .title { color: rgb(7, 7, 7); }" in page
      and ".hero:hover { color: red; }" in page, f"{st} {page[:600]}")

st, body = call("PUT", "/api/resource/Website%20Theme/Test%20Theme", token, {
    "custom_scss": "@mixin chip($bg) { background: lighten($bg, 20%); }\n.chip { @include chip(#000000); }",
})
check("theme SCSS v2 saved", st == 200, f"{st} {str(body)[:200]}")

st, _, page = get_page("/webpages/scsspage")
check("SCSS mixin + lighten() compiled", st == 200 and ".chip { background: #333333; }" in page, f"{st} {page[:600]}")

# --- dynamic Web Page routes --------------------------------------------------
st, body = call("POST", "/api/resource/Web%20Page", token, {
    "title": "Blog Post", "route": "blog/<slug>", "published": 1, "dynamic_route": 1,
    "main_section": "Post: {{ slug }} ({{ params.slug }})",
})
check("dynamic-route Web Page created", st in (200, 201), f"{st} {str(body)[:250]}")

st, _, page = get_page("/webpages/blog/hello-world")
check("dynamic Web Page captures the slug param",
      st == 200 and "Post: hello-world (hello-world)" in page, f"{st} {page[:400]}")

st, _, _ = get_page("/webpages/blog")
check("incomplete dynamic path 404s", st == 404, st)

st, body = call("POST", "/api/resource/Web%20Page", token, {
    "title": "Draft Template", "route": "drafts/<x>", "published": 0, "dynamic_route": 1,
    "main_section": "secret {{ x }}",
})
st, _, _ = get_page("/webpages/drafts/abc")
check("unpublished dynamic template 404s", st == 404, st)

print(f"website: {len(failures)} failure(s)")
sys.exit(1 if failures else 0)
PY
