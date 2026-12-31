#!/usr/bin/env bash
# Website template gallery: Tailwind starter templates applied as
# published Web Pages go live instantly at /webpages/<route>.
#
#   bash scripts/templates.sh
set -uo pipefail
cd "$(dirname "$0")/.."
PORT=${PORT:-8475}
PY=${PYTHON:-$(command -v python3 || command -v python)}
BIN=${DOKTYPE_BIN:-}
if [ -z "$BIN" ]; then
  for candidate in target/debug/doktype-cli.exe target/debug/doktype-cli; do
    [ -x "$candidate" ] && BIN=$candidate && break
  done
fi
[ -n "$BIN" ] && [ -x "$BIN" ] || { echo "FAIL templates | binary missing"; exit 1; }

WORK=target/templates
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

for _ in $(seq 1 180); do
  curl -fsS -m 2 "http://127.0.0.1:$PORT/api/health" >/dev/null 2>&1 && break
  sleep 0.5
done

"$PY" - "$PORT" <<'PY'
import json, sys, urllib.error, urllib.parse, urllib.request

port = sys.argv[1]
base = f"http://127.0.0.1:{port}"
failures = []

def call(method, path, token=None, body=None, raw=False):
    req = urllib.request.Request(base + path, method=method, headers={"Content-Type": "application/json"})
    if token:
        req.add_header("Authorization", "Bearer " + token)
    data = json.dumps(body).encode() if body is not None else None
    try:
        with urllib.request.urlopen(req, data, timeout=120) as resp:
            payload = resp.read()
            return resp.status, (payload if raw else (json.loads(payload) if payload else {}))
    except urllib.error.HTTPError as err:
        rawb = err.read()
        try:
            return err.code, json.loads(rawb) if rawb else {}
        except Exception:
            return err.code, {"raw": str(rawb)[:300]}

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

st, body = call("POST", "/api/method/doktype.website.templates", token, {})
templates = unwrap(body) if st == 200 else []
names = {t.get("name") for t in templates if isinstance(t, dict)}
check("template catalog lists landing/pricing/contact/article",
      st == 200 and {"landing", "pricing", "contact", "article"} <= names,
      f"{st} {str(body)[:260]}")

st, body = call("POST", "/api/method/doktype.website.apply_template", token,
                {"template": "landing", "route": "Acme Home", "title": "Acme Co"})
out = unwrap(body) if st == 200 else {}
check("landing applied (route normalized)", st == 200 and out.get("url") == "/webpages/acme-home",
      f"{st} {str(body)[:260]}")
check("applied returns a Web Page name", bool(out.get("name")), str(out)[:160])

st, page = call("GET", "/webpages/acme-home", raw=True)
page_text = page.decode("utf-8", "replace") if isinstance(page, (bytes, bytearray)) else str(page)
check("landing page is live with Tailwind + title",
      st == 200 and "cdn.tailwindcss.com" in page_text and "Acme Co" in page_text
      and "bg-indigo-600" in page_text and "Everything" not in page_text,
      f"{st} {page_text[:240]}")
check("landing hero + features rendered",
      "Software that gets out of your way" in page_text and "Fast to launch" in page_text,
      page_text[:200])

st, body = call("POST", "/api/method/doktype.website.apply_template", token,
                {"template": "pricing", "route": "acme-home"})
check("duplicate route rejected", st == 400, f"{st} {str(body)[:220]}")

st, body = call("POST", "/api/method/doktype.website.apply_template", token,
                {"template": "nope", "route": "whatever"})
check("unknown template rejected", st == 400, f"{st} {str(body)[:220]}")

st, body = call("POST", "/api/method/doktype.website.apply_template", token,
                {"template": "pricing", "route": "plans", "title": "Plans"})
check("pricing applied", st == 200, f"{st} {str(body)[:220]}")
st, page = call("GET", "/webpages/plans", raw=True)
page_text = page.decode("utf-8", "replace") if isinstance(page, (bytes, bytearray)) else str(page)
check("pricing page live with highlighted tier",
      st == 200 and "Most popular" in page_text and "cdn.tailwindcss.com" in page_text,
      f"{st} {page_text[:200]}")

st, body = call("POST", "/api/method/doktype.website.apply_template", token,
                {"template": "contact", "route": "reach-us", "title": "Contact"})
check("contact applied", st == 200, f"{st} {str(body)[:220]}")
st, page = call("GET", "/webpages/reach-us", raw=True)
page_text = page.decode("utf-8", "replace") if isinstance(page, (bytes, bytearray)) else str(page)
check("contact page carries form + submit handler",
      st == 200 and "contact-form" in page_text and "addEventListener" in page_text,
      f"{st} {page_text[:200]}")

st, body = call("POST", "/api/method/doktype.website.apply_template", token,
                {"template": "article", "route": "story", "title": "Our Story"})
check("article applied", st == 200, f"{st} {str(body)[:220]}")
st, page = call("GET", "/webpages/story", raw=True)
page_text = page.decode("utf-8", "replace") if isinstance(page, (bytes, bytearray)) else str(page)
check("article page live", st == 200 and "Our Story" in page_text and "max-w-3xl" in page_text,
      f"{st} {page_text[:200]}")

# Non-admins are refused both methods.
call("POST", "/api/auth/register", body={"name": "tpl outsider", "email": "tpl-outsider@example.com", "password": "12341234"})
st, body = call("POST", "/api/auth/login", body={"email": "tpl-outsider@example.com", "password": "12341234"})
outsider = body.get("token") if st == 200 else None
if outsider:
    st, body = call("POST", "/api/method/doktype.website.templates", outsider, {})
    check("templates list rejects non-admins", st == 403, f"{st} {str(body)[:180]}")
    st, body = call("POST", "/api/method/doktype.website.apply_template", outsider,
                    {"template": "landing", "route": "evil"})
    check("apply_template rejects non-admins", st == 403, f"{st} {str(body)[:180]}")
else:
    check("templates list rejects non-admins", False, "outsider login failed")
    check("apply_template rejects non-admins", False, "outsider login failed")

print(f"templates: {len(failures)} failure(s)")
sys.exit(1 if failures else 0)
PY
