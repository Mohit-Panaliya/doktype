#!/usr/bin/env bash
# Translations: Language + Translation dictionary, frappe.translate.translate
# exact lookup with source fallback, and get_translation_dict following the
# user's language.
#
#   bash scripts/translations.sh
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
[ -n "$BIN" ] && [ -x "$BIN" ] || { echo "FAIL translations | binary missing"; exit 1; }

WORK=target/translations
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

def call(method, path, token=None, body=None):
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

st, body = call("POST", "/api/auth/login", body={"email": "admin@example.com", "password": "admin"})
token = body.get("token") if st == 200 else None
check("login admin", bool(token), f"{st} {str(body)[:160]}")
if not token:
    sys.exit(1)

st, body = call("POST", "/api/resource/Language", token, {"language_code": "hi", "language_name": "Hindi"})
check("Language hi created", st in (200, 201), f"{st} {str(body)[:200]}")

for src, dst in [("Save", "सहेजें"), ("Delete", "हटाएं")]:
    st, body = call("POST", "/api/resource/Translation", token, {
        "language": "hi", "source_text": src, "translated_text": dst,
    })
    check(f"Translation {src} created", st in (200, 201), f"{st} {str(body)[:200]}")

st, body = call("POST", "/api/method/frappe.translate.translate", token, {"text": "Save", "language": "hi"})
check("translate returns the translation", st == 200 and unwrap(body) == "सहेजें", f"{st} {str(body)[:200]}")

st, body = call("POST", "/api/method/frappe.translate.translate", token, {"text": "Unknown String", "language": "hi"})
check("translate falls back to the source", st == 200 and unwrap(body) == "Unknown String", f"{st} {str(body)[:200]}")

st, body = call("POST", "/api/method/frappe.translate.translate", token, {"text": "Save"})
check("default language is English (identity)", st == 200 and unwrap(body) == "Save", f"{st} {str(body)[:200]}")

st, body = call("POST", "/api/method/frappe.translate.get_translation_dict", token, {})
out = unwrap(body) if st == 200 else {}
check("dict defaults to the user language (en)", st == 200 and out.get("language") == "en" and out.get("dict") == {}, str(out)[:250])

call("PUT", "/api/resource/User/admin%40example.com", token, {"language": "hi"})
st, body = call("POST", "/api/method/frappe.translate.get_translation_dict", token, {})
out = unwrap(body) if st == 200 else {}
check("dict follows the user language", st == 200 and out.get("language") == "hi"
      and out.get("dict", {}).get("Save") == "सहेजें", str(out)[:300])

print(f"translations: {len(failures)} failure(s)")
sys.exit(1 if failures else 0)
PY
