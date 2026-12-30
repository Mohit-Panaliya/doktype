#!/usr/bin/env bash
# Integrations: settings singles saved, outbound fetch logged as
# Integration Request with masked secrets, geocode provider call.
#
#   bash scripts/integrations.sh
set -uo pipefail
cd "$(dirname "$0")/.."
PORT=${PORT:-8494}
PY=${PYTHON:-$(command -v python3 || command -v python)}
BIN=${DOKTYPE_BIN:-}
if [ -z "$BIN" ]; then
  for candidate in target/debug/doktype-cli.exe target/debug/doktype-cli; do
    [ -x "$candidate" ] && BIN=$candidate && break
  done
fi
[ -n "$BIN" ] && [ -x "$BIN" ] || { echo "FAIL integrations | binary missing"; exit 1; }

WORK=target/integrations-test
rm -rf "$WORK"; mkdir -p "$WORK"

# Local sink that also impersonates a Nominatim geocoder.
SINK="$WORK/sink.jsonl"; : > "$SINK"
"$PY" - "$SINK" <<'PY' &
import http.server, json, sys
sink = sys.argv[1]
class H(http.server.BaseHTTPRequestHandler):
    def _reply(self):
        n = int(self.headers.get("Content-Length", 0))
        body = self.rfile.read(n) if n else b""
        rec = {"method": self.command, "path": self.path,
               "headers": dict(self.headers), "body": body.decode("utf-8", "replace")}
        with open(sink, "a") as f:
            f.write(json.dumps(rec) + "\n")
        if self.path.startswith("/search"):
            payload = json.dumps([{
                "lat": "28.6139", "lon": "77.2090",
                "display_name": "New Delhi, India",
            }]).encode()
            ctype = "application/json"
        elif self.path.startswith("/fail"):
            payload = b"nope"; ctype = "text/plain"
            self.send_response(500)
            self.send_header("Content-Type", ctype)
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers(); self.wfile.write(payload); return
        else:
            payload = json.dumps({"echo": True, "path": self.path}).encode()
            ctype = "application/json"
        self.send_response(200)
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers(); self.wfile.write(payload)
    do_GET = _reply
    do_POST = _reply
    def log_message(self, *a):
        pass
http.server.HTTPServer(("127.0.0.1", 8798), H).serve_forever()
PY
SPID=$!
trap 'kill $SPID 2>/dev/null || true; [ -n "${pid:-}" ] && kill "$pid" 2>/dev/null || true' EXIT

DOKTYPE_DB="$WORK/doktype.db" DATABASE_URL="sqlite://$WORK/app.sqlite?mode=rwc" \
  PORT="$PORT" BINDING=127.0.0.1 LOG_LEVEL=warn \
  "./$BIN" start > "$WORK/server.log" 2>&1 &
pid=$!

for _ in $(seq 1 120); do
  curl -fsS -m 2 "http://127.0.0.1:$PORT/api/health" >/dev/null 2>&1 && break
  sleep 0.5
done

"$PY" - "$PORT" "$SINK" <<'PY'
import json, sys, urllib.error, urllib.parse, urllib.request

port, sink_path = sys.argv[1], sys.argv[2]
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

def sink_records():
    try:
        return [json.loads(line) for line in open(sink_path) if line.strip()]
    except FileNotFoundError:
        return []

admin = login("admin@example.com", "admin")
check("login admin", bool(admin))
if not admin:
    sys.exit(1)

# Settings singles save + read back.
st, body = call("PUT", "/api/resource/Google%20Settings/Google%20Settings", token=admin, body={
    "enable": 1, "client_id": "g-client", "client_secret": "g-secret-value",
})
check("Google Settings saved", st == 200, f"{st} {str(body)[:200]}")
st, body = call("PUT", "/api/resource/LDAP%20Settings/LDAP%20Settings", token=admin, body={
    "enabled": 1, "ldap_server_url": "ldap://dir.example.com", "base_dn": "dc=example,dc=com",
    "password": "ldap-secret-value", "default_role": "All",
})
check("LDAP Settings saved", st == 200, f"{st} {str(body)[:200]}")
st, body = call("PUT", "/api/resource/Geolocation%20Settings/Geolocation%20Settings", token=admin, body={
    "provider": "Nominatim", "enable_address_autocompletion": 1,
    "base_url": "http://127.0.0.1:8798",
})
check("Geolocation Settings saved", st == 200, f"{st} {str(body)[:200]}")

st, body = call("POST", "/api/method/doktype.integrations.capabilities", token=admin, body={})
msg = body.get("message") or {}
check("capabilities lists providers + log doctype",
      "Nominatim" in (msg.get("providers") or [])
      and msg.get("log_doctype") == "Integration Request", str(msg)[:250])

# Outbound fetch: POST with a secret header; sink sees the real secret,
# the Integration Request log must mask it.
st, body = call("POST", "/api/method/doktype.integrations.fetch", token=admin, body={
    "service": "EchoService", "method": "POST", "url": "http://127.0.0.1:8798/echo",
    "headers": {"Authorization": "Bearer topsecret", "X-Trace": "t-1"},
    "data": {"hello": "world", "client_secret": "bodysecret"},
    "description": "echo test",
})
msg = body.get("message") or {}
check("fetch returns sink response", st == 200 and msg.get("status") == 200
      and (msg.get("data") or {}).get("echo") is True, f"{st} {str(body)[:250]}")

recs = sink_records()
check("sink received the real Authorization header",
      recs and {k.lower(): v for k, v in recs[-1].get("headers", {}).items()}.get("authorization") == "Bearer topsecret", recs[-1:] )

st, body = call("GET", "/api/resource/Integration%20Request?limit_page_length=10&order_by=creation%20desc", token=admin)
rows = body.get("data") or []
latest = rows[0] if rows else {}
check("Integration Request logged Completed",
      latest.get("status") == "Completed" and latest.get("integration_request_service") == "EchoService",
      str(latest)[:300])
check("secret header masked in log",
      "topsecret" not in str(latest.get("request_headers") or "")
      and "********" in str(latest.get("request_headers") or ""), latest.get("request_headers"))
check("secret body value masked in log",
      "bodysecret" not in str(latest.get("data") or "")
      and "world" in str(latest.get("data") or ""), latest.get("data"))

# Failing upstream: logged Failed with the HTTP status error, still 200 to caller.
st, body = call("POST", "/api/method/doktype.integrations.fetch", token=admin, body={
    "service": "FailService", "method": "GET", "url": "http://127.0.0.1:8798/fail",
})
msg = body.get("message") or {}
check("fetch surfaces upstream 500 as data", st == 200 and msg.get("status") == 500, f"{st} {str(body)[:200]}")
st, body = call("GET", "/api/resource/Integration%20Request?limit_page_length=10&order_by=creation%20desc", token=admin)
latest = (body.get("data") or [{}])[0]
check("failed fetch logged Failed", latest.get("status") == "Failed" and "500" in str(latest.get("error") or ""),
      str(latest)[:300])

# Transport failure: refused URL still logged (status Failed), method errors.
st, body = call("POST", "/api/method/doktype.integrations.fetch", token=admin, body={
    "service": "DownService", "method": "GET", "url": "http://127.0.0.1:8797/nope",
})
check("transport failure is a method error", st == 400, f"{st} {str(body)[:200]}")

# Geocode through the configured Nominatim base (the sink).
st, body = call("POST", "/api/method/doktype.integrations.geocode", token=admin,
                body={"query": "New Delhi"})
msg = body.get("message") or {}
results = msg.get("results") or []
check("geocode normalizes provider results",
      results and results[0].get("lat") == "28.6139" and results[0].get("display_name") == "New Delhi, India",
      f"{st} {str(body)[:300]}")
check("geocode call also logged",
      any(r.get("integration_request_service", "").startswith("Geocoding:")
          for r in (call("GET", "/api/resource/Integration%20Request?limit_page_length=20", token=admin)[1].get("data") or [])),
      "no geocoding log row")

# Non-admin refused.
call("POST", "/api/auth/register", body={
    "email": "plain@example.com", "password": "plainpass123", "name": "Plain User"})
plain = login("plain@example.com", "plainpass123")
st, body = call("POST", "/api/method/doktype.integrations.fetch", token=plain,
                body={"url": "http://127.0.0.1:8798/echo"})
check("plain user fetch refused", st == 403, f"{st} {str(body)[:200]}")

# Slack webhook: named URL row posts to the sink, logged like fetch.
st, body = call("POST", "/api/resource/Slack%20Webhook%20URL", token=admin, body={
    "webhook_name": "ops-alerts", "webhook_url": "http://127.0.0.1:8798/slack",
    "show_document_link": 1})
check("Slack Webhook URL created", st in (200, 201), f"{st} {str(body)[:250]}")

st, body = call("POST", "/api/method/doktype.integrations.slack", token=admin, body={
    "webhook": "ops-alerts", "text": "deploy done",
    "fields": {"Environment": "prod", "Version": "1.2.3"}})
msg = body.get("message") or {}
check("slack notify posts", st == 200 and msg.get("status") == 200, f"{st} {str(body)[:250]}")

recs = sink_records()
slack_recs = [r for r in recs if r.get("path", "").startswith("/slack")]
check("sink received the slack payload",
      slack_recs and "deploy done" in slack_recs[-1].get("body", "")
      and "prod" in slack_recs[-1].get("body", ""), slack_recs[-1:] if slack_recs else recs[-1:])

st, body = call("GET", "/api/resource/Integration%20Request?limit_page_length=20&order_by=creation%20desc", token=admin)
check("slack call logged as Integration Request",
      any(str(r.get("integration_request_service") or "").startswith("Slack:")
          for r in (body.get("data") or [])), str(body)[:200])

st, body = call("POST", "/api/method/doktype.integrations.slack", token=plain,
                body={"webhook": "ops-alerts", "text": "hi"})
check("plain user slack refused", st == 403, f"{st} {str(body)[:200]}")

print(f"integrations: {len(failures)} failure(s)")
sys.exit(1 if failures else 0)
PY
