#!/usr/bin/env bash
# Email parity: structured queue (recipients/CC/BCC/reply-to/threading),
# SMTP send against a local capture server (STARTTLS-less plain + AUTH),
# outbox fallback without an account, retry, connection probe, and the
# legacy subject/retry_count mirror fields.
#
#   bash scripts/email.sh
set -uo pipefail
cd "$(dirname "$0")/.."
PORT=${PORT:-8497}
PY=${PYTHON:-$(command -v python3 || command -v python)}
BIN=${DOKTYPE_BIN:-}
if [ -z "$BIN" ]; then
  for candidate in target/debug/doktype-cli.exe target/debug/doktype-cli; do
    [ -x "$candidate" ] && BIN=$candidate && break
  done
fi
[ -n "$BIN" ] && [ -x "$BIN" ] || { echo "FAIL email | binary missing"; exit 1; }

WORK=target/email-test
rm -rf "$WORK"; mkdir -p "$WORK/outbox"
export DOKTYPE_MAIL_DIR="$WORK/outbox"

# Minimal SMTP capture server (plain, AUTH LOGIN accepted).
SMTP_LOG="$WORK/smtp.jsonl"; : > "$SMTP_LOG"
"$PY" - "$SMTP_LOG" <<'PY' &
import json, socketserver, sys, threading

log_path = sys.argv[1]
lock = threading.Lock()

def log(rec):
    with lock:
        with open(log_path, "a") as f:
            f.write(json.dumps(rec) + "\n")

class Handler(socketserver.StreamRequestHandler):
    def handle(self):
        self.wfile.write(b"220 capture.local ESMTP ready\r\n")
        mail_from = None
        rcpts = []
        data_lines = []
        in_data = False
        auth_user_step = False
        for raw in self.rfile:
            line = raw.decode("utf-8", "replace").rstrip("\r\n")
            if in_data:
                if line == ".":
                    in_data = False
                    log({"type": "message", "from": mail_from, "rcpts": rcpts,
                         "data": "\r\n".join(data_lines)})
                    mail_from = None
                    rcpts = []
                    data_lines = []
                    self.wfile.write(b"250 OK queued\r\n")
                else:
                    data_lines.append(line[1:] if line.startswith("..") else line)
                continue
            upper = line.upper()
            if upper.startswith("EHLO") or upper.startswith("HELO"):
                self.wfile.write(
                    b"250-capture.local\r\n250-AUTH LOGIN\r\n250 STARTTLS\r\n")
            elif upper.startswith("AUTH LOGIN"):
                parts = line.split()
                if len(parts) >= 3:
                    self.wfile.write(b"235 Authentication successful\r\n")
                else:
                    self.wfile.write(b"334 UGFzc3dvcmQ6\r\n")
                    auth_user_step = True
            elif auth_user_step:
                auth_user_step = False
                self.wfile.write(b"235 Authentication successful\r\n")
            elif upper.startswith("MAIL FROM:"):
                mail_from = line.split(":", 1)[1].strip()
                rcpts = []
                self.wfile.write(b"250 OK\r\n")
            elif upper.startswith("RCPT TO:"):
                rcpts.append(line.split(":", 1)[1].strip())
                self.wfile.write(b"250 OK\r\n")
            elif upper == "DATA":
                in_data = True
                data_lines = []
                self.wfile.write(b"354 End data with <CR><LF>.<CR><LF>\r\n")
            elif upper == "QUIT":
                self.wfile.write(b"221 Bye\r\n")
                return
            elif upper == "RSET":
                mail_from = None
                rcpts = []
                self.wfile.write(b"250 OK\r\n")
            else:
                self.wfile.write(b"250 OK\r\n")

class Server(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    daemon_threads = True

Server(("127.0.0.1", 8799), Handler).serve_forever()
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

"$PY" - "$PORT" "$SMTP_LOG" "$WORK/outbox" <<'PY'
import json, os, sys, urllib.error, urllib.parse, urllib.request

port, smtp_log, outbox_dir = sys.argv[1], sys.argv[2], sys.argv[3]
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

def msg_of(body):
    m = body.get("message") if isinstance(body, dict) else None
    return m if isinstance(m, dict) else {}

def smtp_messages():
    try:
        return [json.loads(l) for l in open(smtp_log) if l.strip()]
    except FileNotFoundError:
        return []

admin = login("admin@example.com", "admin")
check("login admin", bool(admin))
if not admin:
    sys.exit(1)

# 1) Outbox fallback: no account yet -> file outbox, queue Sent.
st, body = method(admin, "doktype.email.enqueue", {
    "recipients": "outbox@example.com", "subject": "Outbox Subject",
    "message": "hello outbox", "reference_doctype": "ToDo", "reference_name": "x",
})
msg = msg_of(body)
q1 = msg.get("name") or ""
check("enqueue structured (recipients rows + subject mirror + retry_count)",
      st == 200 and bool(q1) and msg.get("subject") == "Outbox Subject"
      and msg.get("retry_count") == 0
      and any(r.get("recipient") == "outbox@example.com" for r in (msg.get("recipients") or [])),
      f"{st} {str(body)[:400]}")

st, body = method(admin, "doktype.email.send", {"name": q1})
check("outbox send marks Sent", st == 200 and (body.get("message") or {}).get("status") == "Sent",
      f"{st} {str(body)[:250]}")

emls = [f for f in os.listdir(outbox_dir) if f.endswith(".eml")] if os.path.isdir(outbox_dir) else []
check("outbox .eml written with subject", bool(emls) and "Outbox Subject" in open(os.path.join(outbox_dir, emls[0])).read(), emls)

# 2) SMTP account against the capture server.
st, body = call("POST", "/api/resource/Email%20Account", token=admin, body={
    "email_account_name": "Capture Relay", "email_id": "relay@capture.local",
    "login_id": "relay-user", "password": "relay-pass",
    "smtp_server": "127.0.0.1", "smtp_port": "8799",
    "enable_outgoing": 1, "default_outgoing": 1, "use_tls": 0, "use_ssl_for_outgoing": 0,
    "always_bcc": "audit@capture.local",
    "signature": "Sent by Capture Relay",
    "add_signature": 1,
})
check("SMTP Email Account created", st in (200, 201), f"{st} {str(body)[:300]}")

st, body = method(admin, "doktype.email.test_connection", {"email_account": "Capture Relay"})
msg = msg_of(body)
check("test_connection resolves target",
      st == 200 and msg.get("server") == "127.0.0.1" and msg.get("port") == 8799 and msg.get("auth") is True,
      f"{st} {str(body)[:250]}")

# 3) Full send: TO + CC + BCC + reply-to/threading + HTML + attachment.
st, body = method(admin, "frappe.sendmail", {
    "recipients": ["one@example.com", "two@example.com"],
    "cc": ["copy@example.com"], "bcc": ["hidden@example.com"],
    "sender": "relay@capture.local",
    "subject": "Capture Subject",
    "message": "plain body",
    "message_html": "<p>html body</p>",
    "reply_to": "replies@capture.local",
    "in_reply_to": "<parent@capture.local>",
    "message_id": "<capture-1@capture.local>",
    "reference_doctype": "ToDo", "reference_name": "capture-ref",
    "attachments": [{"fname": "note.txt", "fcontent": "attachment hello"}],
})
msg = msg_of(body)
q2 = msg.get("name") or ""
check("frappe.sendmail enqueues structured", st == 200 and bool(q2), f"{st} {str(body)[:300]}")
check("queue keeps cc/bcc/threading fields",
      msg.get("cc") == "copy@example.com" and "hidden@example.com" in str(msg.get("bcc") or "")
      and msg.get("reply_to") == "replies@capture.local"
      and msg.get("message_id") == "<capture-1@capture.local>", str(msg)[:400])

st, body = method(admin, "doktype.email.send", {"name": q2})
sent_msg = msg_of(body)
check("smtp send marks Sent", st == 200 and sent_msg.get("status") == "Sent", f"{st} {str(body)[:300]}")

captured = smtp_messages()
check("capture server saw both recipients", len(captured) >= 2, captured)
def env_rcpts(rec):
    return {r.strip("<>").lower() for r in rec.get("rcpts") or []}
check("envelope includes TO",
      any(env_rcpts(r) >= {"one@example.com"} for r in captured), captured)
check("envelope includes CC+BCC+always-bcc audit",
      any(env_rcpts(r) >= {"copy@example.com", "hidden@example.com", "audit@capture.local"} for r in captured),
      [r.get("rcpts") for r in captured])
first_data = captured[0].get("data", "") if captured else ""
check("MIME carries subject/threading headers",
      "Subject: Capture Subject" in first_data
      and "Reply-To: replies@capture.local" in first_data
      and "Message-ID: <capture-1@capture.local>" in first_data
      and "In-Reply-To: <parent@capture.local>" in first_data, first_data[:400])
check("signature applied", "Sent by Capture Relay" in first_data, first_data[:300])
check("attachment present in MIME", "note.txt" in first_data and "attachment hello" not in first_data
      and "YXR0YWNobWVudCBoZWxsbw==" in first_data.replace("\r", ""), first_data[:400])
check("no BCC header leaked in MIME", "\nBcc:" not in first_data and "hidden@example.com" not in first_data.split("\r\n\r\n")[0] if "\r\n\r\n" in first_data else False, first_data[:300])

st, body = call("GET", f"/api/resource/Email%20Queue/{urllib.parse.quote(q2)}", token=admin)
qdoc = body.get("data") or {}
check("queue row Sent with recipient rows Sent",
      qdoc.get("status") == "Sent"
      and all(r.get("status") == "Sent" for r in (qdoc.get("recipients") or [])),
      str(qdoc)[:400])
check("sent mail linked a Communication",
      bool(qdoc.get("communication")), qdoc.get("communication"))

# 4) Retry: break the account port, send fails+retries, fix, retry succeeds.
call("PUT", "/api/resource/Email%20Account/Capture%20Relay", token=admin,
     body={"smtp_port": "8797"})
st, body = method(admin, "doktype.email.enqueue", {
    "recipients": "retry@example.com", "subject": "Retry Subject", "message": "retry body"})
q3 = (body.get("message") or {}).get("name") or ""
st, body = method(admin, "doktype.email.send", {"name": q3})
check("failing send is an error", st == 400, f"{st} {str(body)[:200]}")
st, body2 = call("GET", f"/api/resource/Email%20Queue/{urllib.parse.quote(q3)}", token=admin)
qdoc3 = body2.get("data") or {}
check("failed row keeps Not Sent + retry incremented",
      qdoc3.get("status") == "Not Sent" and (qdoc3.get("retry") == 1 or qdoc3.get("retry_count") == 1),
      str(qdoc3)[:300])
call("PUT", "/api/resource/Email%20Account/Capture%20Relay", token=admin, body={"smtp_port": "8799"})
st, body = method(admin, "doktype.email.retry", {"name": q3})
check("retry resets the row", st == 200 and bool(msg_of(body).get("retried")), f"{st} {str(body)[:200]}")
st, body = method(admin, "doktype.email.send", {"name": q3})
check("retried row sends", st == 200 and (body.get("message") or {}).get("status") == "Sent", f"{st} {str(body)[:200]}")

# 5) Non-admin refused.
call("POST", "/api/auth/register", body={
    "email": "plain@example.com", "password": "plainpass123", "name": "Plain User"})
plain = login("plain@example.com", "plainpass123")
st, body = method(plain, "doktype.email.enqueue", {"recipients": "x@y.z", "subject": "s", "message": "m"})
check("plain user enqueue refused", st == 403, f"{st} {str(body)[:150]}")

print(f"email: {len(failures)} failure(s)")
sys.exit(1 if failures else 0)
PY
