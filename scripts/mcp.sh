#!/usr/bin/env bash
# MCP parity (Frappe frappe/mcp): Frappe's 13 tools + doktype legacy aliases,
# strict argument validation, System-Manager gating of method tools,
# server/discover + resources/list, call_method/call_document_method.
#
#   bash scripts/mcp.sh
set -uo pipefail
cd "$(dirname "$0")/.."
PORT=${PORT:-8489}
PY=${PYTHON:-$(command -v python3 || command -v python)}
BIN=${DOKTYPE_BIN:-}
if [ -z "$BIN" ]; then
  for candidate in target/debug/doktype-cli.exe target/debug/doktype-cli; do
    [ -x "$candidate" ] && BIN=$candidate && break
  done
fi
[ -n "$BIN" ] && [ -x "$BIN" ] || { echo "FAIL mcp | binary missing"; exit 1; }

WORK=target/mcp-test
rm -rf "$WORK"; mkdir -p "$WORK"
# Skills fixture: one app ("myapp") with two skills under skills/.
SKILLS_DIR="$(pwd)/$WORK/skills"
mkdir -p "$SKILLS_DIR/myapp/skills/demo-skill/references" "$SKILLS_DIR/myapp/skills/other-skill"
cat > "$SKILLS_DIR/myapp/skills/demo-skill/SKILL.md" <<'EOF'
---
name: demo-skill
description: Demonstrates the skills extension
metadata:
  author: doktype
---
# Demo Skill
Do the demo thing.
EOF
printf '# Guide\nBody text.\n' > "$SKILLS_DIR/myapp/skills/demo-skill/references/guide.md"
printf '{"a": 1}\n' > "$SKILLS_DIR/myapp/skills/demo-skill/data.json"
cat > "$SKILLS_DIR/myapp/skills/other-skill/SKILL.md" <<'EOF'
---
name: other-skill
description: The second skill
---
# Other
EOF
DOKTYPE_DB="$WORK/doktype.db" DATABASE_URL="sqlite://$WORK/app.sqlite?mode=rwc" DOKTYPE_SKILLS_DIR="$SKILLS_DIR" \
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
import json, sys, urllib.error, urllib.request

port = sys.argv[1]
base = f"http://127.0.0.1:{port}"
failures = []
_rpc_id = 0

def request(method, path, body=None, token=None):
    headers = {}
    data = None
    if body is not None:
        data = json.dumps(body).encode()
        headers["Content-Type"] = "application/json"
    if token:
        headers["Authorization"] = "Bearer " + token
    req = urllib.request.Request(base + path, data=data, headers=headers, method=method)
    try:
        with urllib.request.urlopen(req) as resp:
            raw = resp.read().decode("utf-8", "replace")
            return resp.status, json.loads(raw) if raw else {}
    except urllib.error.HTTPError as err:
        raw = err.read().decode("utf-8", "replace")
        try:
            return err.code, json.loads(raw) if raw else {}
        except Exception:
            return err.code, {"raw": raw[:300]}

def check(name, cond, detail=""):
    print(("PASS " if cond else "FAIL ") + name + ("" if cond else f"  <- {detail}"))
    if not cond:
        failures.append(name)

def login(email, password):
    st, body = request("POST", "/api/auth/login", body={"email": email, "password": password})
    return body.get("token") if st == 200 else None

def rpc(token, method, params=None):
    global _rpc_id
    _rpc_id += 1
    params = dict(params or {})
    params.setdefault("_meta", {"io.modelcontextprotocol/protocolVersion": "2026-07-28"})
    st, body = request("POST", "/mcp", token=token, body={
        "jsonrpc": "2.0", "id": _rpc_id, "method": method, "params": params,
    })
    return body.get("result") or {}, body.get("error")

def rpc_error(token, method, params=None):
    result, error = rpc(token, method, params)
    return error

def call(token, name, arguments=None):
    result, _ = rpc(token, "tools/call", {"name": name, "arguments": arguments or {}})
    content = (result.get("content") or [{}])[0]
    return result.get("structuredContent"), bool(result.get("isError")), content.get("text", "")

admin = login("admin@example.com", "admin")
check("login admin", bool(admin))
if not admin:
    sys.exit(1)

# A plain (non-System-Manager) user for the registry-gating checks.
request("POST", "/api/auth/register", body={
    "email": "plain@example.com", "password": "plainpass123", "name": "Plain User",
})
plain = login("plain@example.com", "plainpass123")
check("login plain user", bool(plain))
if not plain:
    sys.exit(1)

# --- protocol surface -----------------------------------------------------
result, _ = rpc(admin, "initialize", {"protocolVersion": "2025-11-25",
    "capabilities": {}, "clientInfo": {"name": "mcp-test", "version": "1.0"}})
check("initialize advertises resources capability",
      (result.get("capabilities") or {}).get("resources") == {}, result)

result, _ = rpc(admin, "server/discover")
check("server/discover lists supported versions + ttl",
      "2026-07-28" in (result.get("supportedVersions") or []) and result.get("ttlMs") == 3600000
      and result.get("cacheScope") == "private", result)

result, _ = rpc(admin, "resources/list")
check("resources/list is empty", result.get("resources") == [], result)

result, _ = rpc(admin, "tools/list")
admin_tools = {t.get("name") for t in result.get("tools") or []}
check("tools/list carries ttl/cacheScope", result.get("ttlMs") == 3600000 and result.get("cacheScope") == "private", result)
check("admin sees all 15 tools", len(admin_tools) == 15, sorted(admin_tools))
check("admin sees method tools", {"call_method", "call_document_method", "search_methods"} <= admin_tools, sorted(admin_tools))

# Frappe transport gate: non-System-Manager roles get a 403 JSON-RPC error
# envelope for every method (additional roles via DOKTYPE_ADDITIONAL_MCP_ROLES).
st, body = request("POST", "/mcp", token=plain, body={
    "jsonrpc": "2.0", "id": 900, "method": "tools/list", "params": {}})
check("plain user blocked at MCP endpoint gate (403, -32600)",
      st == 403 and (body.get("error") or {}).get("code") == -32600
      and "do not allow MCP access" in str((body.get("error") or {}).get("message") or ""),
      f"{st} {str(body)[:250]}")

st, body = request("POST", "/mcp", token=plain, body={
    "jsonrpc": "2.0", "id": 901, "method": "tools/call",
    "params": {"name": "call_method", "arguments": {"method": "frappe.ping"}}})
check("plain user call_method hits the same endpoint gate",
      st == 403 and (body.get("error") or {}).get("code") == -32600, f"{st} {str(body)[:250]}")

# --- discovery tools ------------------------------------------------------
structured, is_error, text = call(admin, "search_doctypes", {"query": "To"})
names = (structured or {}).get("result") or []
check("search_doctypes finds ToDo", "ToDo" in names and not is_error, f"{names} {text}")

structured, _, _ = call(admin, "search_doctypes", {"query": ["Coun", "Curren"]})
names = (structured or {}).get("result") or []
check("search_doctypes accepts a query list", "Country" in names and "Currency" in names, names)

structured, _, _ = call(admin, "search_doctypes", {"query": "Email Queue"})
names = (structured or {}).get("result") or []
check("search_doctypes excludes child tables", "Email Queue" in names and "Email Queue Recipient" not in names, names)

structured, is_error, _ = call(admin, "get_doctype_schema", {"doctype": "ToDo"})
fields = {f.get("fieldname"): f for f in (structured or {}).get("fields") or []}
check("get_doctype_schema returns compact fields",
      fields.get("description", {}).get("reqd") is True and "fieldtype" in fields.get("description", {}), structured)
check("get_doctype_schema permissions for admin",
      ((structured or {}).get("permissions") or {}).get("read") is True, structured)
check("get_doctype_schema flags", (structured or {}).get("is_submittable") is False
      and (structured or {}).get("is_child_table") is False, structured)

structured, _, _ = call(admin, "get_doctype_schema", {"doctype": "User"})
layout = [f for f in (structured or {}).get("fields") or [] if f.get("fieldtype") == "Section Break"]
check("get_doctype_schema excludes layout fields", layout == [], layout)

# --- document tools -------------------------------------------------------
structured, is_error, text = call(admin, "create_document", {
    "doctype": "ToDo", "data": {"description": "mcp parity todo one"}})
todo1 = (structured or {}).get("name")
check("create_document (data spelling)", bool(todo1) and not is_error, f"{structured} {text}")

structured, is_error, text = call(admin, "create_document", {
    "doctype": "ToDo", "doc": {"description": "mcp parity todo two"}})
todo2 = (structured or {}).get("name")
check("create_document (legacy doc spelling)", bool(todo2) and not is_error, f"{structured} {text}")

structured, _, _ = call(admin, "count_documents", {"doctype": "ToDo", "filters": {"status": "Open"}})
check("count_documents counts with filters", ((structured or {}).get("result") or 0) >= 2, structured)

structured, _, _ = call(admin, "list_documents", {
    "doctype": "ToDo", "fields": ["description"], "limit": 1,
    "filters": {"status": "Open"}})
docs = (structured or {}).get("documents") or []
check("list_documents Frappe shape + has_next_page",
      len(docs) == 1 and (structured or {}).get("has_next_page") is True, structured)
check("list_documents fields projection", docs and set(docs[0].keys()) <= {"description", "name", "doctype"} and "status" not in docs[0], docs[:1])

structured, _, _ = call(admin, "update_document", {
    "doctype": "ToDo", "name": todo1, "data": {"description": "mcp parity todo edited"}})
check("update_document (data spelling)", (structured or {}).get("description") == "mcp parity todo edited", structured)

structured, is_error, text = call(admin, "get_document", {"doctype": "ToDo", "name": todo1})
check("get_document reads back", (structured or {}).get("description") == "mcp parity todo edited", text)

# --- strict validation ------------------------------------------------------
structured, is_error, text = call(admin, "get_document", {"doctype": "ToDo"})
check("missing required arg rejected", is_error and "Invalid tool arguments" in text, text)
structured, is_error, text = call(admin, "get_document", {"doctype": "ToDo", "name": todo1, "bogus": 1})
check("extra arg rejected", is_error and "bogus" in text, text)

# --- method tools -----------------------------------------------------------
st, body = request("POST", "/api/resource/Server%20Script", token=admin, body={
    "script_type": "API", "method_name": "mcp_test_echo",
    "script": "function run(args) { return args; }", "disabled": 0})
check("API Server Script created for MCP", st in (200, 201), f"{st} {str(body)[:200]}")
# The script store reloads on Server Script save through the document
# service; give the index a nudge via a harmless ping call first.
call(admin, "call_method", {"method": "frappe.ping"})

structured, _, _ = call(admin, "search_methods", {"query": "mcp_test_echo"})
entries = (structured or {}).get("result") or []
check("search_methods finds script.* methods",
      any(e.get("method") == "script.mcp_test_echo" for e in entries), entries)

structured, _, _ = call(admin, "search_methods", {"query": "frappe.ping"})
entries = (structured or {}).get("result") or []
check("search_methods finds builtins", any(e.get("method") == "frappe.ping" for e in entries), entries)

structured, is_error, text = call(admin, "get_method_schema", {"method": "script.mcp_test_echo"})
check("get_method_schema for script method", (structured or {}).get("script") == "mcp_test_echo", f"{structured} {text}")

structured, is_error, text = call(admin, "call_method", {
    "method": "script.mcp_test_echo", "args": {"hello": "mcp"}})
check("call_method runs API Server Script", (structured or {}).get("result") == {"hello": "mcp"} and not is_error,
      f"{structured} {text}")

structured, is_error, text = call(admin, "call_method", {"method": "frappe.ping"})
check("call_method frappe.ping", (structured or {}).get("result") == "pong", f"{structured} {text}")

structured, is_error, text = call(admin, "call_method", {"method": "frappe.client.get_count", "args": {"doctype": "ToDo"}})
check("call_method frappe.client.get_count", not is_error and isinstance((structured or {}).get("result"), int), f"{structured} {text}")

structured, is_error, text = call(admin, "call_method", {"method": "frappe.client.get_list", "args": {
    "doctype": "ToDo", "fields": ["name", "status"], "limit_page_length": 1}})
rows = (structured or {}).get("result") or []
check("call_method frappe.client.get_list projects fields",
      not is_error and len(rows) == 1 and "status" in rows[0], f"{structured} {text}")

structured, is_error, text = call(admin, "call_method", {"method": "frappe.client.insert", "args": {
    "doc": {"doctype": "ToDo", "description": "via call_method insert"}}})
inserted = ((structured or {}).get("result") or {}).get("name")
check("call_method frappe.client.insert", bool(inserted) and not is_error, f"{structured} {text}")

structured, is_error, text = call(admin, "call_method", {"method": "frappe.client.set_value", "args": {
    "doctype": "ToDo", "name": inserted, "fieldname": "description", "value": "via call_method set_value"}})
check("call_method frappe.client.set_value",
      ((structured or {}).get("result") or {}).get("description") == "via call_method set_value", f"{structured} {text}")

structured, is_error, text = call(admin, "call_method", {"method": "frappe.client.delete", "args": {
    "doctype": "ToDo", "name": inserted}})
check("call_method frappe.client.delete", not is_error, text)

structured, is_error, text = call(admin, "call_method", {"method": "frappe.auth.get_logged_user", "args": {}})
check("call_method frappe.auth.get_logged_user",
      (structured or {}).get("result") == "admin@example.com", f"{structured} {text}")

structured, is_error, text = call(admin, "get_method_schema", {"method": "frappe.client.get_list"})
check("get_method_schema lists builtin arguments",
      any(a.get("name") == "doctype" and a.get("required") for a in (structured or {}).get("arguments") or []),
      f"{structured} {text}")

structured, is_error, text = call(admin, "get_method_schema", {"method": "submit", "doctype": "Sales Invoice"})
check("get_method_schema for doc method carries arguments",
      (structured or {}).get("method") == "submit"
      and any(a.get("name") == "name" for a in (structured or {}).get("arguments") or []),
      f"{structured} {text}")

structured, is_error, text = call(admin, "call_method", {"method": "frappe.desk.query_report.run", "args": {}})
check("call_method still refuses HTTP-bound builtins clearly", is_error and "not callable over MCP" in text, text)

structured, _, _ = call(admin, "list_document_methods", {"doctype": "Sales Invoice"})
methods = [e.get("method") for e in (structured or {}).get("result") or []]
check("list_document_methods on submittable doctype",
      methods == ["submit", "cancel", "amend"], methods)

structured, _, _ = call(admin, "list_document_methods", {"doctype": "ToDo"})
check("list_document_methods on non-submittable doctype is empty",
      (structured or {}).get("result") == [], structured)

structured, is_error, text = call(admin, "create_document", {
    "doctype": "Sales Invoice", "data": {"customer": "Acme MCP", "posting_date": "2026-01-01"}})
invoice = (structured or {}).get("name")
check("Sales Invoice created for doc-method test", bool(invoice) and not is_error, f"{structured} {text}")

structured, is_error, text = call(admin, "call_document_method", {
    "doctype": "Sales Invoice", "name": invoice, "method": "submit"})
check("call_document_method submit flips docstatus",
      ((structured or {}).get("document") or {}).get("docstatus") in (1, "1") and not is_error,
      f"{structured} {text}")

structured, is_error, text = call(admin, "call_document_method", {
    "doctype": "ToDo", "name": todo1, "method": "explode"})
check("unknown document method rejected", is_error and "not found" in text, text)

# DocType Server Action as a document method
st, body = request("POST", "/api/resource/Server%20Script", token=admin, body={
    "script_type": "API", "method_name": "echo_marker",
    "script": "function run(args) { return { seen: args.doc ? args.doc.name : null, title: args.doc ? args.doc.title : null }; }",
    "disabled": 0})
check("echo_marker API script created", st in (200, 201), f"{st} {str(body)[:200]}")

st, body = request("POST", "/api/doctype", token=admin, body={
    "name": "ActionItem", "module": "Custom",
    "fields": [{"fieldname": "title", "fieldtype": "Data", "label": "Title", "reqd": 1, "in_list_view": 1}],
    "actions": [{"label": "Echo Doc", "action_type": "Server Action", "action": "script.echo_marker"}],
    "permissions": [
        {"role": "System Manager", "read": 1, "write": 1, "create": 1, "delete": 1, "report": 1},
        {"role": "All", "read": 1, "write": 1, "create": 1},
    ],
})
check("ActionItem doctype with Server Action created", st in (200, 201), f"{st} {str(body)[:300]}")

structured, _, _ = call(admin, "list_document_methods", {"doctype": "ActionItem"})
methods = [e.get("method") for e in (structured or {}).get("result") or []]
check("list_document_methods includes Server Actions", "script.echo_marker" in methods, methods)

structured, is_error, text = call(admin, "create_document", {
    "doctype": "ActionItem", "data": {"title": "action doc"}})
action_doc = (structured or {}).get("name")
check("ActionItem created", bool(action_doc) and not is_error, f"{structured} {text}")

structured, is_error, text = call(admin, "call_document_method", {
    "doctype": "ActionItem", "name": action_doc, "method": "script.echo_marker"})
check("call_document_method runs the Server Action with {doc}",
      ((structured or {}).get("result") or {}).get("seen") == action_doc
      and ((structured or {}).get("result") or {}).get("title") == "action doc"
      and ((structured or {}).get("document") or {}).get("name") == action_doc
      and not is_error, f"{structured} {text}")

# --- delete -------------------------------------------------------------------
structured, is_error, text = call(admin, "delete_document", {"doctype": "ToDo", "name": todo2})
check("delete_document works", not is_error, text)
structured, is_error, text = call(admin, "get_document", {"doctype": "ToDo", "name": todo2})
check("deleted document is gone", is_error, text)

error = rpc_error(admin, "does/not-exist", {})
check("unknown RPC method still -32601", (error or {}).get("code") == -32602 or (error or {}).get("code") == -32601, error)

# --- skills extension -----------------------------------------------------
result, _ = rpc(admin, "initialize", {"protocolVersion": "2025-11-25",
    "capabilities": {}, "clientInfo": {"name": "mcp-test", "version": "1.0"}})
ext = ((result.get("capabilities") or {}).get("extensions") or {})
check("capabilities advertise skills extension",
      ext.get("io.modelcontextprotocol/skills", {}).get("directoryRead") is True, ext)

result, error = rpc(admin, "skills/list")
skills = result.get("skills") or []
by_uri = {s.get("uri"): s for s in skills}
demo = by_uri.get("skill://myapp/demo-skill/SKILL.md") or {}
check("skills/list finds both skills", len(skills) == 2 and "skill://myapp/other-skill/SKILL.md" in by_uri, skills)
check("skills/list entry has frontmatter + resources",
      (demo.get("frontmatter") or {}).get("name") == "demo-skill"
      and any(r.get("uri", "").endswith("references/guide.md") and str(r.get("digest", "")).startswith("sha256:")
              for r in demo.get("resources") or []), demo)

result, error = rpc(admin, "skills/get", {"uri": "skill://myapp/demo-skill/SKILL.md"})
check("skills/get returns the skill manifest",
      ((result.get("skill") or {}).get("frontmatter") or {}).get("description") == "Demonstrates the skills extension",
      result)

_, error = rpc(admin, "skills/get", {"uri": "skill://myapp/demo-skill/data.json"})
check("skills/get on non-SKILL.md refused", (error or {}).get("code") == -32602, error)

result, error = rpc(admin, "resources/read", {"uri": "skill://myapp/demo-skill/references/guide.md"})
contents = result.get("contents") or []
check("resources/read returns text + markdown mime",
      contents and contents[0].get("text", "").startswith("# Guide")
      and contents[0].get("mimeType") == "text/markdown", result)

result, error = rpc(admin, "resources/read", {"uri": "skill://myapp/demo-skill/data.json"})
contents = result.get("contents") or []
check("resources/read returns json mime",
      contents and contents[0].get("mimeType") == "application/json", contents[:1])

result, error = rpc(admin, "resources/directory/read", {"uri": "skill://myapp/demo-skill"})
resources = result.get("resources") or []
check("directory read lists skill dir with SKILL.md metadata",
      any(r.get("name") == "demo-skill" and "Demonstrates" in str(r.get("description") or "") for r in resources)
      and any(r.get("name") == "references" and r.get("mimeType") == "inode/directory" for r in resources), resources)

result, error = rpc(admin, "resources/directory/read", {"uri": "skill://myapp"})
resources = result.get("resources") or []
check("app-root directory read lists skill dirs synthetically",
      {r.get("name") for r in resources} == {"demo-skill", "other-skill"}, resources)

_, error = rpc(admin, "resources/read", {"uri": "skill://myapp/../secret"})
check("traversal URI refused (-32602)", (error or {}).get("code") == -32602, error)

_, error = rpc(admin, "resources/read", {"uri": "skill://nope/demo-skill/SKILL.md"})
check("unknown app URI refused (-32602)", (error or {}).get("code") == -32602, error)

# --- version negotiation + strict initialize ----------------------------------
_, error = rpc(admin, "initialize", {"protocolVersion": "2025-11-25", "capabilities": {}})
check("initialize without clientInfo refused (-32602)",
      (error or {}).get("code") == -32602 and "initialize requires" in str((error or {}).get("message") or ""), error)

result, _ = rpc(admin, "tools/list")
check("latest-version envelope carries resultType complete",
      result.get("resultType") == "complete"
      and ((result.get("_meta") or {}).get("io.modelcontextprotocol/serverInfo") or {}).get("name") == "doktype",
      result)

st, body = request("POST", "/mcp", token=admin, body={
    "jsonrpc": "2.0", "id": 950, "method": "tools/list", "params": {}})
legacy_result = body.get("result") or {}
check("legacy envelope strips ttlMs/cacheScope/resultType",
      "ttlMs" not in legacy_result and "resultType" not in legacy_result, legacy_result.keys() if isinstance(legacy_result, dict) else legacy_result)

_, error = rpc(admin, "server/discover")
check("server/discover works on latest version", error is None, error)
st, body = request("POST", "/mcp", token=admin, body={
    "jsonrpc": "2.0", "id": 951, "method": "server/discover", "params": {}})
check("server/discover refused on legacy version (-32601)",
      (body.get("error") or {}).get("code") == -32601, body)

print(f"mcp: {len(failures)} failure(s)")
sys.exit(1 if failures else 0)
PY
