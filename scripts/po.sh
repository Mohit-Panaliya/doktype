#!/usr/bin/env bash
# Translations .po import/export: msgctxt -> context, plurals, multiline
# strings, header/obsolete handling, upsert on re-import, export round-trip,
# dict keys, admin gating.
#
#   bash scripts/po.sh
set -uo pipefail
cd "$(dirname "$0")/.."
PORT=${PORT:-8491}
PY=${PYTHON:-$(command -v python3 || command -v python)}
BIN=${DOKTYPE_BIN:-}
if [ -z "$BIN" ]; then
  for candidate in target/debug/doktype-cli.exe target/debug/doktype-cli; do
    [ -x "$candidate" ] && BIN=$candidate && break
  done
fi
[ -n "$BIN" ] && [ -x "$BIN" ] || { echo "FAIL po | binary missing"; exit 1; }

WORK=target/po-test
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

def check(name, cond, detail=""):
    print(("PASS " if cond else "FAIL ") + name + ("" if cond else f"  <- {detail}"))
    if not cond:
        failures.append(name)

def login(email, password):
    st, body = call("POST", "/api/auth/login", body={"email": email, "password": password})
    return body.get("token") if st == 200 else None

def method(token, name, args=None):
    return call("POST", f"/api/method/{name}", token=token, body=args or {})

admin = login("admin@example.com", "admin")
check("login admin", bool(admin))
if not admin:
    sys.exit(1)

for code, name in [("de", "German"), ("fr", "French")]:
    st, body = call("POST", "/api/resource/Language", token=admin,
        body={"language_code": code, "language_name": name, "enabled": 1})
    check(f"Language {code} created", st in (200, 201), f"{st} {str(body)[:200]}")

PO = r'''msgid ""
msgstr "Project-Id-Version: doktype\nLanguage: de\nPlural-Forms: nplurals=2; plural=(n != 1);\n"

msgctxt "button"
msgid "Save"
msgstr "Speichern"

msgid "Save"
msgstr "Speichern (allgemein)"

msgid "One task"
msgid_plural "%d tasks"
msgstr[0] "%d Aufgabe"
msgstr[1] "%d Aufgaben"

msgid "Multi "
"line "
"source"
msgstr "Mehrzeilig"

msgid "Untranslated"
msgstr ""

#~ msgid "Old"
#~ msgstr "Alt"
'''

st, body = method(admin, "doktype.translate.import_po", {"language": "de", "po": PO})
msg = body.get("message") or {}
check("import creates 4, skips empty (header/obsolete ignored)",
      st == 200 and msg.get("imported") == 4 and msg.get("skipped") == 1, f"{st} {str(body)[:250]}")

st, body = call("GET", "/api/resource/Translation?limit_page_length=50&fields="
    + urllib.parse.quote(json.dumps(["source_text", "translated_text", "context",
                                     "source_text_plural", "translated_text_plural"]))
    + "&filters=" + urllib.parse.quote(json.dumps([["language", "=", "de"]])), token=admin)
rows = body.get("data") or []
check("4 Translation rows stored for de", len(rows) == 4, rows)
by_src = {(r.get("source_text"), r.get("context") or ""): r for r in rows}
check("context row stored", by_src.get(("Save", "button"), {}).get("translated_text") == "Speichern", by_src.get(("Save", "button")))
check("plain row stored separately", by_src.get(("Save", ""), {}).get("translated_text") == "Speichern (allgemein)", by_src.get(("Save", "")))
plural = by_src.get(("One task", ""), {})
check("plural source + forms stored",
      plural.get("source_text_plural") == "%d tasks"
      and '"%d Aufgaben"' in str(plural.get("translated_text_plural") or ""), plural)
check("multiline msgid joined", by_src.get(("Multi line source", ""), {}).get("translated_text") == "Mehrzeilig", list(by_src))

st, body = method(admin, "frappe.translate.get_translation_dict", {"language": "de"})
d = ((body.get("message") or {}).get("dict") or {})
check("dict carries plain + context keys",
      d.get("Save") == "Speichern (allgemein)" and d.get("Save:button") == "Speichern", d)

st, body = method(admin, "doktype.translate.import_po",
                 {"language": "de", "po": PO.replace("Speichern (allgemein)", "Sichern")})
msg = body.get("message") or {}
check("re-import updates in place", st == 200 and msg.get("updated") == 4 and msg.get("imported") == 0,
      f"{st} {str(body)[:250]}")

st, body = method(admin, "doktype.translate.export_po", {"language": "de"})
po = ((body.get("message") or {}).get("po") or "")
check("export renders header/context/plural forms",
      "Plural-Forms:" in po and 'msgctxt "button"' in po
      and 'msgid_plural "%d tasks"' in po and 'msgstr[1] "%d Aufgaben"' in po, po[:400])

st, body = method(admin, "doktype.translate.import_po", {"language": "fr", "po": po})
msg = body.get("message") or {}
check("exported PO re-imports cleanly (round-trip)", st == 200 and msg.get("imported") == 4,
      f"{st} {str(body)[:250]}")

st, body = method(admin, "doktype.translate.import_po", {"language": "de", "po": 'msgid "unterminated\n'})
check("malformed PO refused", st == 400, f"{st} {str(body)[:200]}")

call("POST", "/api/auth/register", body={
    "email": "plain@example.com", "password": "plainpass123", "name": "Plain User"})
plain = login("plain@example.com", "plainpass123")
st, body = method(plain, "doktype.translate.import_po", {"language": "de", "po": PO})
check("non-admin import refused", st != 200, f"{st} {str(body)[:200]}")
st, body = method(plain, "doktype.translate.export_po", {"language": "de"})
check("non-admin export refused", st != 200, f"{st} {str(body)[:200]}")

print(f"po: {len(failures)} failure(s)")
sys.exit(1 if failures else 0)
PY
