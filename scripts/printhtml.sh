#!/usr/bin/env bash
# HTML/Jinja print formats: rendered for preview + browser print by
# doktype.print.render_html (MiniJinja with doc context, CSS, letterhead);
# server-side PDF stays Typst and refuses Jinja formats with a clear message.
#
#   bash scripts/printhtml.sh
set -uo pipefail
cd "$(dirname "$0")/.."
PORT=${PORT:-8468}
PY=${PYTHON:-$(command -v python3 || command -v python)}
BIN=${DOKTYPE_BIN:-}
if [ -z "$BIN" ]; then
  for candidate in target/debug/doktype-cli.exe target/debug/doktype-cli; do
    [ -x "$candidate" ] && BIN=$candidate && break
  done
fi
[ -n "$BIN" ] && [ -x "$BIN" ] || { echo "FAIL printhtml | binary missing"; exit 1; }

WORK=target/printhtml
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

def call(method, path, token=None, body=None, raw=False):
    req = urllib.request.Request(base + path, method=method, headers={"Content-Type": "application/json"})
    if token:
        req.add_header("Authorization", "Bearer " + token)
    data = json.dumps(body).encode() if body is not None else None
    try:
        with urllib.request.urlopen(req, data) as resp:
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

st, body = call("POST", "/api/resource/ToDo", token, {"description": "Print Me", "status": "Open"})
note = unwrap(body).get("name") if isinstance(unwrap(body), dict) else None
check("todo created", st in (200, 201) and note, f"{st} {str(body)[:200]}")
if not note:
    sys.exit(1)

st, body = call("POST", "/api/resource/Print%20Format", token, {
    "format_name": "ToDo HTML",
    "doc_type": "ToDo",
    "print_format_type": "Jinja",
    "html": "<h1 class='head'>{{ doc.description }}</h1><div>{{ doc.status }}</div><p>by {{ frappe.session.user }}</p>",
    "css": "h1.head { color: rgb(0, 128, 0); }",
})
check("Jinja print format created", st in (200, 201), f"{st} {str(body)[:250]}")

st, body = call("POST", "/api/method/doktype.print.render_html", token,
                {"doctype": "ToDo", "name": note, "print_format": "ToDo HTML"})
page = unwrap(body).get("html", "") if isinstance(unwrap(body), dict) else ""
check("render_html returns a page", st == 200 and page.startswith("<!doctype html>"), f"{st} {str(body)[:200]}")
check("doc field rendered", "Print Me" in page and ">Open<" in page, page[:300])
check("script user exposed", "admin@example.com" in page, page[:300])
check("css applied", "h1.head { color: rgb(0, 128, 0); }" in page, page[:300])

# Without print_format the first enabled Jinja format for the doctype is used.
st, body = call("POST", "/api/method/doktype.print.render_html", token, {"doctype": "ToDo", "name": note})
page2 = unwrap(body).get("html", "") if isinstance(unwrap(body), dict) else ""
check("default Jinja format picked", st == 200 and "Print Me" in page2, f"{st} {page2[:200]}")

# Server-side PDF refuses Jinja formats with a clear message.
st, body = call("GET", f"/api/method/frappe.utils.print_format.download_pdf?doctype=ToDo&name={urllib.parse.quote(note)}&print_format={urllib.parse.quote('ToDo HTML')}",
                token, raw=True)
check("PDF refuses a Jinja format", st == 400 and "HTML/Jinja format" in str(body), f"{st} {str(body)[:200]}")

# Typst format still renders a PDF.
st, body = call("GET", f"/api/method/frappe.utils.print_format.download_pdf?doctype=ToDo&name={urllib.parse.quote(note)}", token, raw=True)
check("default Typst PDF still works", st == 200 and body[:5] == b"%PDF-", f"{st} {str(body)[:80]}")

# Validation: Jinja without html; Typst without template; wrong doctype; disabled.
st, body = call("POST", "/api/resource/Print%20Format", token,
                {"format_name": "Bad Jinja", "doc_type": "ToDo", "print_format_type": "Jinja"})
check("Jinja format needs HTML", st == 400, f"{st} {str(body)[:180]}")
st, body = call("POST", "/api/resource/Print%20Format", token,
                {"format_name": "Bad Typst", "doc_type": "ToDo", "print_format_type": "Typst"})
check("Typst format needs a template", st == 400, f"{st} {str(body)[:180]}")
st, body = call("POST", "/api/method/doktype.print.render_html", token,
                {"doctype": "ToDo", "name": note, "print_format": "Missing Format"})
check("unknown format rejected", st in (400, 404), f"{st} {str(body)[:180]}")
call("PUT", "/api/resource/Print%20Format/ToDo%20HTML", token, {"disabled": 1})
st, body = call("POST", "/api/method/doktype.print.render_html", token,
                {"doctype": "ToDo", "name": note, "print_format": "ToDo HTML"})
check("disabled format rejected", st == 400, f"{st} {str(body)[:180]}")

print(f"printhtml: {len(failures)} failure(s)")
sys.exit(1 if failures else 0)
PY
