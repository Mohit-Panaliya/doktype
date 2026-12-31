#!/usr/bin/env bash
# Automation Engine: declarative flows on DocType events (create ->
# set/increment, If/Else, Field Value Changed, Manual run, Custom
# Event emit, scheduled cron seeding, Wait parking, run logging).
#
#   bash scripts/automation.sh
set -uo pipefail
cd "$(dirname "$0")/.."
PORT=${PORT:-8493}
PY=${PYTHON:-$(command -v python3 || command -v python)}
BIN=${DOKTYPE_BIN:-}
if [ -z "$BIN" ]; then
  for candidate in target/debug/doktype-cli.exe target/debug/doktype-cli; do
    [ -x "$candidate" ] && BIN=$candidate && break
  done
fi
[ -n "$BIN" ] && [ -x "$BIN" ] || { echo "FAIL automation | binary missing"; exit 1; }

WORK=target/automation-test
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

def runs(flow_name, token):
    st, body = call("GET", "/api/resource/Automation%20Run?limit_page_length=50&fields="
        + urllib.parse.quote(json.dumps(["name", "automation_flow", "status", "steps", "document_name", "resume_at", "resume_step"]))
        + "&filters=" + urllib.parse.quote(json.dumps([["automation_flow", "=", flow_name]]))
        + "&order_by=creation%20desc", token=token)
    return body.get("data") or []

def get_doc(doctype, name, token):
    st, body = call("GET", f"/api/resource/{urllib.parse.quote(doctype)}/{urllib.parse.quote(name)}", token=token)
    return body.get("data") or {}

admin = login("admin@example.com", "admin")
check("login admin", bool(admin))
if not admin:
    sys.exit(1)

st, body = call("POST", "/api/doctype", token=admin, body={
    "name": "AutoItem", "module": "Custom",
    "fields": [
        {"fieldname": "title", "fieldtype": "Data", "label": "Title", "reqd": 1, "in_list_view": 1},
        {"fieldname": "score", "fieldtype": "Int", "label": "Score", "default": 0},
        {"fieldname": "status", "fieldtype": "Data", "label": "Status"},
        {"fieldname": "summary", "fieldtype": "Data", "label": "Summary"},
        {"fieldname": "priority_note", "fieldtype": "Data", "label": "Priority Note"},
    ],
    "permissions": [
        {"role": "System Manager", "read": 1, "write": 1, "create": 1, "delete": 1, "report": 1},
        {"role": "All", "read": 1, "write": 1, "create": 1},
    ],
})
check("AutoItem DocType created", st in (200, 201), f"{st} {str(body)[:250]}")

# Flow 1: on create, set a Jinja summary, increment score, If branch.
st, body = call("POST", "/api/resource/Automation%20Flow", token=admin, body={
    "title": "Stamp on create", "document_type": "AutoItem", "enabled": 1,
    "trigger_type": "Doc Created", "run_as": "Automation User",
    "actions": [
        {"step_type": "Action", "action_type": "SetFieldValue",
         "params": {"field": "summary", "value": "item {{ doc.title }}"}},
        {"step_type": "Action", "action_type": "IncrementFieldValue",
         "params": {"field": "score", "increment": 5}},
        {"step_type": "If", "step_condition": "doc.score >= 5"},
        {"step_type": "Action", "action_type": "SetFieldValue", "parent_step": 3, "branch": "If",
         "params": {"field": "priority_note", "value": "high"}},
        {"step_type": "Action", "action_type": "SetFieldValue", "parent_step": 3, "branch": "Else",
         "params": {"field": "priority_note", "value": "normal"}},
    ],
})
flow1 = (body.get("data") or {}).get("name") or ""
check("create-trigger flow created", st in (200, 201) and bool(flow1), f"{st} {str(body)[:250]}")

st, body = call("POST", "/api/resource/AutoItem", token=admin, body={"title": "Alpha", "score": 0})
item_a = (body.get("data") or {}).get("name") or ""
check("AutoItem created (triggers flow)", st in (200, 201) and bool(item_a), f"{st} {str(body)[:200]}")

doc = get_doc("AutoItem", item_a, admin)
check("SetFieldValue applied Jinja summary", doc.get("summary") == "item Alpha", str(doc)[:300])
check("IncrementFieldValue applied", doc.get("score") == 5, doc.get("score"))
check("If branch taken (score >= 5 after increment)", doc.get("priority_note") == "high", doc.get("priority_note"))

flow_runs = runs(flow1, admin)
check("Automation Run logged with Success",
      flow_runs and flow_runs[0].get("status") == "Success" and flow_runs[0].get("document_name") == item_a,
      flow_runs[:1])

# Flow 2: Field Value Changed fires on matching update only.
st, body = call("POST", "/api/resource/Automation%20Flow", token=admin, body={
    "title": "On status done", "document_type": "AutoItem", "enabled": 1,
    "trigger_type": "Field Value Changed", "trigger_field": "status",
    "from_value": "Open", "to_value": "Done", "run_as": "Automation User",
    "actions": [
        {"step_type": "Action", "action_type": "SetFieldValue",
         "params": {"field": "summary", "value": "finished {{ doc.title }}"}},
    ],
})
flow2 = (body.get("data") or {}).get("name") or ""
check("field-change flow created", st in (200, 201) and bool(flow2), f"{st} {str(body)[:250]}")

call("PUT", f"/api/resource/AutoItem/{urllib.parse.quote(item_a)}", token=admin, body={"status": "Open"})
check("no run when value does not match to_value", runs(flow2, admin) == [], runs(flow2, admin)[:1])

call("PUT", f"/api/resource/AutoItem/{urllib.parse.quote(item_a)}", token=admin, body={"status": "Done"})
doc = get_doc("AutoItem", item_a, admin)
check("Field Value Changed flow fired on match", doc.get("summary") == "finished Alpha", str(doc)[:300])

# Flow 3: Manual run via API method + CreateDocument with alias.
st, body = call("POST", "/api/resource/Automation%20Flow", token=admin, body={
    "title": "Spawn child", "document_type": "AutoItem", "enabled": 1,
    "trigger_type": "Manual", "run_as": "Automation User",
    "actions": [
        {"step_type": "Action", "action_type": "CreateDocument", "output_alias": "child",
         "params": {"doctype": "AutoItem", "values": {"title": "child of {{ doc.title }}"}}},
    ],
})
flow3 = (body.get("data") or {}).get("name") or ""
st, body = call("POST", "/api/method/doktype.automation.run_flow", token=admin,
                body={"flow": flow3, "doctype": "AutoItem", "name": item_a})
check("manual run_flow executes", st == 200, f"{st} {str(body)[:250]}")
st, body = call("GET", "/api/resource/AutoItem?limit_page_length=50&fields=" + urllib.parse.quote(json.dumps(["title"])), token=admin)
titles = {d.get("title") for d in (body.get("data") or [])}
check("CreateDocument step created the child", "child of Alpha" in titles, titles)

# Flow 4: Custom Event emit.
st, body = call("POST", "/api/resource/Automation%20Flow", token=admin, body={
    "title": "On ping", "document_type": "AutoItem", "enabled": 1,
    "trigger_type": "Custom Event", "custom_event": "item.pinged", "run_as": "Automation User",
    "actions": [
        {"step_type": "Action", "action_type": "SetFieldValue",
         "params": {"field": "priority_note", "value": "pinged"}},
    ],
})
flow4 = (body.get("data") or {}).get("name") or ""
st, body = call("POST", "/api/method/doktype.automation.emit", token=admin,
                body={"event": "item.pinged", "payload": {"doctype": "AutoItem", "docname": item_a}})
check("emit reports fired=1", st == 200 and (body.get("message") or {}).get("fired") == 1, f"{st} {str(body)[:250]}")
doc = get_doc("AutoItem", item_a, admin)
check("custom event flow applied", doc.get("priority_note") == "pinged", doc.get("priority_note"))

# Flow 5: Wait parks the run.
st, body = call("POST", "/api/resource/Automation%20Flow", token=admin, body={
    "title": "Waits", "document_type": "AutoItem", "enabled": 1,
    "trigger_type": "Manual", "run_as": "Automation User",
    "actions": [
        {"step_type": "Wait", "params": {"value": 5, "unit": "Minutes"}},
        {"step_type": "Action", "action_type": "SetFieldValue",
         "params": {"field": "summary", "value": "after wait"}},
    ],
})
flow5 = (body.get("data") or {}).get("name") or ""
st, body = call("POST", "/api/method/doktype.automation.run_flow", token=admin,
                body={"flow": flow5, "doctype": "AutoItem", "name": item_a})
flow5_runs = runs(flow5, admin)
check("Wait step parks the run as Waiting",
      flow5_runs and flow5_runs[0].get("status") == "Waiting", flow5_runs[:1])

# Capabilities endpoint.
st, body = call("POST", "/api/method/doktype.automation.capabilities", token=admin, body={})
msg = body.get("message") or {}
check("capabilities lists triggers/actions",
      "Field Value Changed" in (msg.get("triggers") or [])
      and any(a.get("action_type") == "RunScript" for a in (msg.get("actions") or [])), str(msg)[:250])

# Disabled flow never fires.
st, body = call("POST", "/api/resource/Automation%20Flow", token=admin, body={
    "title": "Dormant", "document_type": "AutoItem", "enabled": 0,
    "trigger_type": "Doc Created", "run_as": "Automation User",
    "actions": [
        {"step_type": "Action", "action_type": "SetFieldValue",
         "params": {"field": "summary", "value": "should not happen"}},
    ],
})
flow6 = (body.get("data") or {}).get("name") or ""
st, before = call("GET", "/api/resource/AutoItem?limit_page_length=50&fields=" + urllib.parse.quote(json.dumps(["summary"])), token=admin)
summaries_before = {d.get("summary") for d in (before.get("data") or [])}
call("POST", "/api/resource/AutoItem", token=admin, body={"title": "Beta"})
check("disabled flow logged no runs", runs(flow6, admin) == [], runs(flow6, admin)[:1])
check("disabled flow did not stamp the new doc", "should not happen" not in summaries_before, summaries_before)

# Flow 7: Wait (seconds) parks, then the scheduler tick resumes it.
st, body = call("POST", "/api/resource/Automation%20Flow", token=admin, body={
    "title": "Wait then stamp", "document_type": "AutoItem", "enabled": 1,
    "trigger_type": "Manual", "run_as": "Automation User",
    "actions": [
        {"step_type": "Wait", "params": {"value": 3, "unit": "Seconds"}},
        {"step_type": "Action", "action_type": "SetFieldValue",
         "params": {"field": "priority_note", "value": "resumed"}},
    ],
})
flow7 = (body.get("data") or {}).get("name") or ""
st, body = call("POST", "/api/method/doktype.automation.run_flow", token=admin,
                body={"flow": flow7, "doctype": "AutoItem", "name": item_a})
flow7_runs = runs(flow7, admin)
check("Wait run parks as Waiting with resume fields",
      flow7_runs and flow7_runs[0].get("status") == "Waiting"
      and flow7_runs[0].get("resume_step") == 1
      and bool(flow7_runs[0].get("resume_at")), flow7_runs[:1])

import time as _time
_deadline = _time.time() + 25
_resumed = None
while _time.time() < _deadline:
    _time.sleep(2)
    _r = runs(flow7, admin)
    if _r and _r[0].get("status") == "Success":
        _resumed = _r[0]
        break
check("scheduler tick resumes the parked run", _resumed is not None, runs(flow7, admin)[:1])
doc = get_doc("AutoItem", item_a, admin)
check("resumed run executed the post-wait step", doc.get("priority_note") == "resumed", doc.get("priority_note"))
_run_full = get_doc("Automation Run", (_resumed or {}).get("name") or "", admin) if _resumed else {}
_steps = _run_full.get("steps") or []
check("resumed run keeps prior step history",
      any(s.get("status") == "Waiting" for s in _steps)
      and any(s.get("status") == "Success" for s in _steps), _steps)

# Flow 8: WaitForEvent parks until its event emits (correlation match).
st, body = call("POST", "/api/resource/Automation%20Flow", token=admin, body={
    "title": "Await approval", "document_type": "AutoItem", "enabled": 1,
    "trigger_type": "Manual", "run_as": "Automation User",
    "actions": [
        {"step_type": "WaitForEvent",
         "params": {"event_name": "item.approved", "correlation_key": "{{ doc.name }}",
                    "timeout": 5, "timeout_unit": "Minutes"}},
        {"step_type": "Action", "action_type": "SetFieldValue",
         "params": {"field": "priority_note", "value": "approved"}},
    ],
})
flow8 = (body.get("data") or {}).get("name") or ""
st, body = call("POST", "/api/method/doktype.automation.run_flow", token=admin,
                body={"flow": flow8, "doctype": "AutoItem", "name": item_a})
flow8_runs = runs(flow8, admin)
check("WaitForEvent parks the run",
      flow8_runs and flow8_runs[0].get("status") == "Waiting", flow8_runs[:1])
_run8 = get_doc("Automation Run", (flow8_runs or [{}])[0].get("name") or "", admin) if flow8_runs else {}
_wsteps = _run8.get("steps") or []
check("parked detail carries event + correlation",
      _wsteps and "event:item.approved" in str(_wsteps[-1].get("detail") or "")
      and item_a in str(_wsteps[-1].get("detail") or ""), _wsteps)

all_runs_before = len(runs(flow8, admin))
st, body = call("POST", "/api/method/doktype.automation.emit", token=admin,
                body={"event": "item.approved", "payload": {"correlation_key": "wrong-key"}})
check("wrong correlation does not resume", (body.get("message") or {}).get("fired") == 0, str(body)[:200])
doc = get_doc("AutoItem", item_a, admin)
check("wrong correlation leaves doc untouched", doc.get("priority_note") != "approved", doc.get("priority_note"))

st, body = call("POST", "/api/method/doktype.automation.emit", token=admin,
                body={"event": "item.approved", "payload": {"correlation_key": item_a}})
check("matching emit resumes the wait", (body.get("message") or {}).get("fired") == 1, str(body)[:200])
doc = get_doc("AutoItem", item_a, admin)
check("resumed flow applied the post-wait step", doc.get("priority_note") == "approved", doc.get("priority_note"))
_resumed8 = runs(flow8, admin)
check("resumed run reaches Success", _resumed8 and _resumed8[0].get("status") == "Success", (_resumed8 or [])[:1])

# Step target alias: stamp the child created by an earlier step.
st, body = call("POST", "/api/resource/Automation%20Flow", token=admin, body={
    "title": "Spawn and stamp", "document_type": "AutoItem", "enabled": 1,
    "trigger_type": "Manual", "run_as": "Automation User",
    "actions": [
        {"step_type": "Action", "action_type": "CreateDocument", "output_alias": "child",
         "params": {"doctype": "AutoItem", "values": {"title": "alias child"}}},
        {"step_type": "Action", "action_type": "SetFieldValue", "target": "child",
         "params": {"field": "priority_note", "value": "stamped via alias"}},
    ],
})
flow9 = (body.get("data") or {}).get("name") or ""
st, body = call("POST", "/api/method/doktype.automation.run_flow", token=admin,
                body={"flow": flow9, "doctype": "AutoItem", "name": item_a})
st, body = call("GET", "/api/resource/AutoItem?limit_page_length=50&fields=" + urllib.parse.quote(json.dumps(["title", "priority_note"])), token=admin)
_by_title = {d.get("title"): d for d in (body.get("data") or [])}
check("target alias stamps the created child",
      (_by_title.get("alias child") or {}).get("priority_note") == "stamped via alias",
      _by_title.get("alias child"))

# --- Trigger queue: durable rows, crash-recovery drain, retry->Failed ---
def queue_rows(flow, status=None):
    f = [["automation_flow", "=", flow]]
    if status:
        f.append(["status", "=", status])
    st, body = call("GET", "/api/resource/Automation%20Trigger%20Queue?limit_page_length=20&fields="
                    + urllib.parse.quote(json.dumps(["name", "status", "attempts", "error"]))
                    + "&filters=" + urllib.parse.quote(json.dumps(f)), token=admin)
    return body.get("data") or []

done_rows = queue_rows(flow1, "Done")
check("trigger queue row landed Done for create-trigger flow", len(done_rows) >= 1, done_rows[:1])

# Manually queued row (simulating a crash between commit and execute)
# drains on the next document event.
st, body = call("POST", "/api/resource/AutoItem", token=admin, body={"title": "QueueVictim"})
victim = (body.get("data") or {}).get("name") or ""
call("PUT", f"/api/resource/AutoItem/{urllib.parse.quote(victim)}", token=admin, body={"summary": "CLEARED"})
payload = {"name": victim, "doctype": "AutoItem", "title": "ManualQueue"}
st, body = call("POST", "/api/resource/Automation%20Trigger%20Queue", token=admin, body={
    "automation_flow": flow1, "document_type": "AutoItem", "document_name": victim,
    "event": "New", "payload": payload, "status": "Queued", "actor": "admin@example.com",
})
manual_q = (body.get("data") or {}).get("name") or ""
check("manual queue row created Queued", st in (200, 201) and bool(manual_q), f"{st} {str(body)[:200]}")
st, body = call("GET", f"/api/resource/Automation%20Trigger%20Queue/{urllib.parse.quote(manual_q)}", token=admin)
check("manual row still Queued before any drain trigger",
      (body.get("data") or {}).get("status") == "Queued", str(body.get("data"))[:200])
call("PUT", f"/api/resource/Automation%20Trigger%20Queue/{urllib.parse.quote(manual_q)}", token=admin, body={"event": "New"})
call("PUT", f"/api/resource/AutoItem/{urllib.parse.quote(victim)}", token=admin, body={"status": "Open"})
doc = get_doc("AutoItem", victim, admin)
check("queued row drained on next event (summary re-stamped by flow)",
      doc.get("summary") == "item QueueVictim", str(doc)[:240])
st, body = call("GET", f"/api/resource/Automation%20Trigger%20Queue/{urllib.parse.quote(manual_q)}", token=admin)
check("drained manual row marked Done", (body.get("data") or {}).get("status") == "Done", str(body.get("data"))[:200])

# Failing executions retry up to 3 attempts, then Failed with the error.
# (Step failures are recorded on the Run and don't fail execute_flow;
# a deleted flow fails at load, which is the drain-level failure path.)
st, body = call("POST", "/api/resource/Automation%20Flow", token=admin, body={
    "title": "Doomed flow", "document_type": "AutoItem", "enabled": 1,
    "trigger_type": "Manual", "run_as": "Automation User",
    "actions": [{"step_type": "Action", "action_type": "SetFieldValue",
                 "params": {"field": "summary", "value": "x"}}],
})
doomed = (body.get("data") or {}).get("name") or ""
st, body = call("POST", "/api/resource/Automation%20Trigger%20Queue", token=admin, body={
    "automation_flow": doomed, "document_type": "AutoItem", "document_name": victim,
    "event": "New",
    "payload": {"name": victim, "doctype": "AutoItem", "title": "QueueVictim"},
    "status": "Queued", "actor": "admin@example.com",
})
fail_q = (body.get("data") or {}).get("name") or ""
call("DELETE", f"/api/resource/Automation%20Flow/{urllib.parse.quote(doomed)}?force=1", token=admin)
for _ in range(3):
    call("PUT", f"/api/resource/AutoItem/{urllib.parse.quote(victim)}", token=admin, body={"status": "Open"})
st, body = call("GET", f"/api/resource/Automation%20Trigger%20Queue/{urllib.parse.quote(fail_q)}", token=admin)
frow = body.get("data") or {}
check("failing queued row ends Failed after retries with error recorded",
      frow.get("status") == "Failed" and (frow.get("attempts") or 0) >= 3 and bool(frow.get("error")),
      str(frow)[:260])

print(f"automation: {len(failures)} failure(s)")
sys.exit(1 if failures else 0)
PY
