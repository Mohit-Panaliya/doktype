#!/usr/bin/env bash
# Flow harness subset: agent/model/provider docs, session + transcript,
# tool-call loop against a fake OpenAI-compatible endpoint.
#
#   bash scripts/flow.sh
set -uo pipefail
cd "$(dirname "$0")/.."
PORT=${PORT:-8495}
PY=${PYTHON:-$(command -v python3 || command -v python)}
BIN=${DOKTYPE_BIN:-}
if [ -z "$BIN" ]; then
  for candidate in target/debug/doktype-cli.exe target/debug/doktype-cli; do
    [ -x "$candidate" ] && BIN=$candidate && break
  done
fi
[ -n "$BIN" ] && [ -x "$BIN" ] || { echo "FAIL flow | binary missing"; exit 1; }

WORK=target/flow-test
rm -rf "$WORK"; mkdir -p "$WORK"

# Fake model endpoint: first call requests a tool, second answers.
"$PY" - <<'PY' &
import http.server, json
calls = {"n": 0}
class H(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        n = int(self.headers.get("Content-Length", 0))
        body = json.loads(self.rfile.read(n) or b"{}")
        calls["n"] += 1
        msgs = body.get("messages") or []
        system_text = " ".join(m.get("content") or "" for m in msgs if m.get("role") == "system")
        has_tool_result = any(m.get("role") == "tool" for m in msgs)
        if "delegate test" in system_text and not has_tool_result:
            msg = {"role": "assistant", "content": None, "tool_calls": [{
                "id": "call_d", "type": "function",
                "function": {"name": "delegate_to_helper_bot",
                             "arguments": json.dumps({"task": "say the secret word"})},
            }]}
        elif "secret word" in system_text and not has_tool_result:
            msg = {"role": "assistant", "content": "The secret word is pumice."}
        elif not has_tool_result:
            msg = {"role": "assistant", "content": None, "tool_calls": [{
                "id": "call_1", "type": "function",
                "function": {"name": "create_document",
                             "arguments": json.dumps({"doctype": "ToDo", "data": {"description": "flow made this"}})},
            }]}
        else:
            last_tool = ""
            for m in body.get("messages") or []:
                if m.get("role") == "tool":
                    last_tool = m.get("content") or ""
            msg = {"role": "assistant", "content": f"Created from tool result: {last_tool[:60]}"}
        payload = json.dumps({"choices": [{"message": msg}]}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers(); self.wfile.write(payload)
    def log_message(self, *a):
        pass
http.server.HTTPServer(("127.0.0.1", 8796), H).serve_forever()
PY
MPID=$!
trap 'kill $MPID 2>/dev/null || true; [ -n "${pid:-}" ] && kill "$pid" 2>/dev/null || true' EXIT

DOKTYPE_DB="$WORK/doktype.db" DATABASE_URL="sqlite://$WORK/app.sqlite?mode=rwc" \
  PORT="$PORT" BINDING=127.0.0.1 LOG_LEVEL=warn \
  "./$BIN" start > "$WORK/server.log" 2>&1 &
pid=$!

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

st, body = method(admin, "doktype.flow.enabled")
check("enabled endpoint answers", st == 200 and "enabled" in (body.get("message") or {}), f"{st} {str(body)[:150]}")

st, body = call("POST", "/api/resource/Flow%20Provider", token=admin, body={
    "provider": "FakeLocal", "enabled": 1, "base_url": "http://127.0.0.1:8796/v1", "api_key": "fake-key"})
check("Flow Provider created", st in (200, 201), f"{st} {str(body)[:250]}")

st, body = call("POST", "/api/resource/Flow%20Model", token=admin, body={
    "title": "Fake Chat", "enabled": 1, "provider": "FakeLocal",
    "model_id": "fake-chat-1", "context_window": 8192})
check("Flow Model created", st in (200, 201), f"{st} {str(body)[:250]}")

st, body = call("POST", "/api/resource/Flow%20Tool", token=admin, body={
    "title": "Create Document", "slug": "create_document", "type": "MCP Tool", "enabled": 1})
check("Flow Tool created", st in (200, 201), f"{st} {str(body)[:250]}")

st, body = call("POST", "/api/resource/Flow%20Agent", token=admin, body={
    "title": "Test Assistant", "enabled": 1, "model": "Fake Chat",
    "max_iterations": 5, "instructions": "You are a test assistant. Create todos when asked.",
    "tools": [{"tool": "FT-00001"}],
})
check("Flow Agent created", st in (200, 201), f"{st} {str(body)[:300]}")

st, body = method(admin, "doktype.flow.new_session", {"agent": "Test Assistant", "title": "Todo please"})
session = body.get("message") or {}
session_name = session.get("name") if isinstance(session, dict) else ""
check("new_session creates a session", st == 200 and bool(session_name), f"{st} {str(body)[:250]}")

st, body = method(admin, "doktype.flow.chat", {
    "session": session_name, "message": "Please create a todo"})
msg = body.get("message") or {}
check("chat completes with a reply", st == 200 and "Created from tool result" in str(msg.get("reply") or ""),
      f"{st} {str(body)[:400]}")
check("chat used 2 iterations (tool + answer)", msg.get("iterations") == 2, msg.get("iterations"))

st, body = call("GET", f"/api/resource/Flow%20Session/{urllib.parse.quote(session_name)}", token=admin)
rows = (body.get("data") or {}).get("messages") or []
roles = [r.get("role") for r in rows]
check("transcript records user/assistant/tool/assistant",
      roles == ["user", "assistant", "tool", "assistant"], roles)
check("tool result recorded in transcript",
      rows and "flow made this" in str(rows[2].get("content") or ""), rows[2:3])

st, body = call("GET", "/api/resource/ToDo?limit_page_length=20&fields=" + urllib.parse.quote(json.dumps(["description"])), token=admin)
descs = {d.get("description") for d in (body.get("data") or [])}
check("tool call created the ToDo", "flow made this" in descs, descs)

st, body = call("GET", "/api/resource/Flow%20Run?limit_page_length=5&order_by=creation%20desc", token=admin)
run = (body.get("data") or [{}])[0]
check("Flow Run logged Success with iterations",
      run.get("status") == "Success" and run.get("iterations") == 2, run)

# Disabled agent refused at session creation.
call("PUT", "/api/resource/Flow%20Agent/Test%20Assistant", token=admin, body={"enabled": 0})
st, body = method(admin, "doktype.flow.new_session", {"agent": "Test Assistant"})
check("disabled agent session refused", st == 400, f"{st} {str(body)[:200]}")

# Guest chat: public agent + token; non-public agent refused; bad token refused.
call("PUT", "/api/resource/Flow%20Agent/Test%20Assistant", token=admin, body={"enabled": 1, "public": 1})
st, body = method(None, "doktype.flow.guest_session", {"agent": "Test Assistant"})
guest = body.get("message") or {}
guest_token = guest.get("guest_token") if isinstance(guest, dict) else ""
guest_session = guest.get("name") if isinstance(guest, dict) else ""
check("guest_session issues a token for a public agent",
      st == 200 and bool(guest_token) and bool(guest_session), f"{st} {str(body)[:250]}")

st, body = method(None, "doktype.flow.chat", {"session": guest_session, "message": "hi from guest"})
check("guest chat without token refused", st == 400, f"{st} {str(body)[:200]}")

st, body = method(None, "doktype.flow.chat", {"session": guest_session, "message": "hi from guest", "guest_token": "wrong-token"})
check("guest chat with wrong token refused", st == 400, f"{st} {str(body)[:200]}")

st, body = method(None, "doktype.flow.chat", {"session": guest_session, "message": "make it so", "guest_token": guest_token})
check("guest chat with valid token completes", st == 200, f"{st} {str(body)[:300]}")

st, body = call("POST", "/api/resource/Flow%20Agent", token=admin, body={
    "title": "Private Agent", "enabled": 1, "model": "Fake Chat"})
st, body = method(None, "doktype.flow.guest_session", {"agent": "Private Agent"})
check("non-public agent guest session refused", st == 400, f"{st} {str(body)[:200]}")

# Sub-agent delegation: parent hands a task to Helper Bot.
st, body = call("POST", "/api/resource/Flow%20Agent", token=admin, body={
    "title": "Helper Bot", "enabled": 1, "model": "Fake Chat",
    "instructions": "You know the secret word. The task will ask for it.",
})
check("Helper Bot agent created", st in (200, 201), f"{st} {str(body)[:250]}")

st, body = call("POST", "/api/resource/Flow%20Agent", token=admin, body={
    "title": "Parent Bot", "enabled": 1, "model": "Fake Chat",
    "instructions": "delegate test: always delegate first",
    "sub_agents": [{"sub_agent": "Helper Bot"}],
})
check("Parent Bot with sub-agent created", st in (200, 201), f"{st} {str(body)[:300]}")

st, body = method(admin, "doktype.flow.new_session", {"agent": "Parent Bot", "title": "Delegate please"})
parent_session = (body.get("message") or {}).get("name") if isinstance(body.get("message"), dict) else ""
st, body = method(admin, "doktype.flow.chat", {"session": parent_session, "message": "ask the helper"})
msg = body.get("message") or {}
check("delegation completes with the sub-agent reply inlined",
      st == 200 and "pumice" in str(msg.get("reply") or ""), f"{st} {str(body)[:400]}")

# Approval gating: Confirm-mode session parks the run before executing
# the tool call; approve executes it, reject leaves it unexecuted.
def made_todo_count():
    st, body = call("GET", "/api/resource/ToDo?limit_page_length=50&fields=" + urllib.parse.quote(json.dumps(["description"])), token=admin)
    return sum(1 for d in (body.get("data") or []) if d.get("description") == "flow made this")

before = made_todo_count()
st, body = method(admin, "doktype.flow.new_session", {"agent": "Parent Bot", "title": "Needs approval"})
appr_session = (body.get("message") or {}).get("name") if isinstance(body.get("message"), dict) else ""
call("PUT", f"/api/resource/Flow%20Session/{urllib.parse.quote(appr_session)}", token=admin,
     body={"approval_mode": "Confirm"})
st, body = method(admin, "doktype.flow.chat", {"session": appr_session, "message": "do the thing"})
msg = body.get("message") or {}
check("Confirm mode parks with waiting_approval",
      st == 200 and msg.get("waiting_approval") is True
      and (msg.get("pending_tool") or {}).get("name") == "delegate_to_helper_bot",
      f"{st} {str(body)[:400]}")
check("parked tool call not yet executed", made_todo_count() == before, made_todo_count())
st, body = call("GET", f"/api/resource/Flow%20Run/{urllib.parse.quote(msg.get('run') or 'x')}", token=admin)
run = body.get("data") or {}
check("parked Flow Run is Waiting with pending calls recorded",
      run.get("status") == "Waiting" and "pending_calls" in str(run.get("output") or ""), str(run)[:260])

st, body = method(admin, "doktype.flow.approve", {"session": appr_session, "approved": True})
msg = body.get("message") or {}
check("approve resumes and completes with the delegated reply",
      st == 200 and "pumice" in str(msg.get("reply") or ""), f"{st} {str(body)[:400]}")
st, body = call("GET", f"/api/resource/Flow%20Run/{urllib.parse.quote(msg.get('run') or 'x')}", token=admin)
check("resumed run ends Success", (body.get("data") or {}).get("status") == "Success", str(body.get("data"))[:200])

# Reject path: a fresh Confirm session whose pending create_document is
# rejected must not create the ToDo.
st, body = method(admin, "doktype.flow.new_session", {"agent": "Test Assistant", "title": "Reject me"})
rej_session = (body.get("message") or {}).get("name") if isinstance(body.get("message"), dict) else ""
call("PUT", f"/api/resource/Flow%20Session/{urllib.parse.quote(rej_session)}", token=admin,
     body={"approval_mode": "Confirm"})
before = made_todo_count()
st, body = method(admin, "doktype.flow.chat", {"session": rej_session, "message": "create it"})
msg = body.get("message") or {}
check("reject scenario parks create_document",
      st == 200 and msg.get("waiting_approval") is True
      and (msg.get("pending_tool") or {}).get("name") == "create_document",
      f"{st} {str(body)[:400]}")
st, body = method(admin, "doktype.flow.approve", {"session": rej_session, "approved": False})
msg = body.get("message") or {}
check("reject completes without executing the tool",
      st == 200 and made_todo_count() == before, f"{st} {str(body)[:320]}")
check("rejection reason reaches the model transcript",
      "Rejected by user" in str(msg.get("reply") or ""), str(msg.get("reply"))[:200])
st, body = method(admin, "doktype.flow.approve", {"session": rej_session, "approved": True})
check("approve with nothing waiting fails cleanly", st == 400, f"{st} {str(body)[:200]}")

print(f"flow: {len(failures)} failure(s)")
sys.exit(1 if failures else 0)
PY
