#!/usr/bin/env bash
# Chrome sidecar printing (full edition): with DOKTYPE_CHROME_BIN pointing
# at a Chromium binary, Jinja/HTML print formats render server-side PDF
# via --headless --print-to-pdf. Without any Chromium this script SKIPs
# (exit 0) — the shipped binary embeds no browser; Typst stays default.
#
#   bash scripts/printchrome.sh
set -uo pipefail
cd "$(dirname "$0")/.."
PORT=${PORT:-8472}
PY=${PYTHON:-$(command -v python3 || command -v python)}
BIN=${DOKTYPE_BIN:-}
if [ -z "$BIN" ]; then
  for candidate in target/debug/doktype-cli.exe target/debug/doktype-cli; do
    [ -x "$candidate" ] && BIN=$candidate && break
  done
fi
[ -n "$BIN" ] && [ -x "$BIN" ] || { echo "FAIL printchrome | binary missing"; exit 1; }

CHROME="${DOKTYPE_CHROME_BIN:-}"
if [ -z "$CHROME" ]; then
  for candidate in \
    "$HOME"/.cache/ms-playwright/chromium-*/chrome-linux64/chrome \
    "$HOME"/.cache/ms-playwright/chromium_headless_shell-*/chrome-linux/headless_shell; do
    [ -x "$candidate" ] && { CHROME="$candidate"; break; }
  done
fi
if [ -z "$CHROME" ]; then
  for candidate in chromium chromium-browser google-chrome google-chrome-stable; do
    command -v "$candidate" >/dev/null 2>&1 && { CHROME="$(command -v "$candidate")"; break; }
  done
fi
if [ -z "$CHROME" ] || [ ! -x "$CHROME" ]; then
  echo "SKIP printchrome | no Chromium sidecar found (set DOKTYPE_CHROME_BIN)"
  exit 0
fi
echo "printchrome: using sidecar $CHROME"
if [ -d /tmp/opencode/chromelibs/usr/lib/x86_64-linux-gnu ]; then
  export LD_LIBRARY_PATH="/tmp/opencode/chromelibs/usr/lib/x86_64-linux-gnu${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
fi

WORK=target/printchrome
rm -rf "$WORK"; mkdir -p "$WORK"
DOKTYPE_DB="$WORK/doktype.db" DATABASE_URL="sqlite://$WORK/app.sqlite?mode=rwc" \
  PORT="$PORT" BINDING=127.0.0.1 LOG_LEVEL=warn DOKTYPE_CHROME_BIN="$CHROME" \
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
        with urllib.request.urlopen(req, data, timeout=120) as resp:
            payload = resp.read()
            return resp.status, (payload if raw else (json.loads(payload) if payload else {})), dict(resp.headers)
    except urllib.error.HTTPError as err:
        rawb = err.read()
        try:
            return err.code, json.loads(rawb) if rawb else {}, {}
        except Exception:
            return err.code, {"raw": str(rawb)[:300]}, {}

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

st, body, _ = call("POST", "/api/auth/login", body={"email": "admin@example.com", "password": "admin"})
token = body.get("token") if st == 200 else None
check("login admin", bool(token), f"{st} {str(body)[:160]}")
if not token:
    sys.exit(1)

st, body, _ = call("POST", "/api/resource/ToDo", token, {"description": "Chrome Print Me", "status": "Open"})
note = unwrap(body).get("name") if isinstance(unwrap(body), dict) else None
check("todo created", st in (200, 201) and note, f"{st} {str(body)[:200]}")
if not note:
    sys.exit(1)

st, body, _ = call("POST", "/api/resource/Print%20Format", token, {
    "format_name": "ToDo Chrome HTML",
    "doc_type": "ToDo",
    "print_format_type": "Jinja",
    "html": "<h1>{{ doc.description }}</h1><p>status {{ doc.status }}</p>",
    "css": "h1 { color: #111; }",
})
check("Jinja format created", st in (200, 201), f"{st} {str(body)[:250]}")

url = (f"/api/method/frappe.utils.print_format.download_pdf?doctype=ToDo"
       f"&name={urllib.parse.quote(note)}&print_format={urllib.parse.quote('ToDo Chrome HTML')}")
st, body, headers = call("GET", url, token, raw=True)
check("Jinja format renders server PDF via Chrome sidecar",
      st == 200 and isinstance(body, (bytes, bytearray)) and body[:5] == b"%PDF-",
      f"{st} {str(body)[:160]}")
disp = next((v for k, v in headers.items() if k.lower() == "content-disposition"), "")
check("PDF content-disposition present", ".pdf" in disp, str(headers)[:200])

st, body, _ = call("GET", f"/api/method/frappe.utils.print_format.download_pdf?doctype=ToDo&name={urllib.parse.quote(note)}",
                   token, raw=True)
check("default Typst PDF still works", st == 200 and body[:5] == b"%PDF-", f"{st} {str(body)[:80]}")

print(f"printchrome: {len(failures)} failure(s)")
sys.exit(1 if failures else 0)
PY
