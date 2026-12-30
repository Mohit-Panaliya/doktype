import os
import json
import time
import threading
import urllib.request
import urllib.error
import uuid
from urllib.parse import quote

BASE = os.environ.get("DOKTYPE_BASE", "http://localhost:8455")
results = []


def call(method, path, body=None, token=None, raw=False):
    url = BASE + path
    data = None
    headers = {}
    if body is not None:
        data = json.dumps(body).encode()
        headers["Content-Type"] = "application/json"
    if token:
        headers["Authorization"] = "Bearer " + token
    req = urllib.request.Request(url, data=data, headers=headers, method=method)
    try:
        with urllib.request.urlopen(req, timeout=60) as resp:
            payload = resp.read()
            return resp.status, (payload if raw else json.loads(payload or b"{}"))
    except urllib.error.HTTPError as e:
        payload = e.read()
        try:
            parsed = payload if raw else json.loads(payload or b"{}")
        except json.JSONDecodeError:
            parsed = payload
        return e.code, parsed


def call_h(method, path, body=None, headers=None):
    """Like call(), but accepts arbitrary headers and returns response headers."""
    url = BASE + path
    data = None
    hdrs = dict(headers or {})
    if body is not None:
        data = json.dumps(body).encode()
        hdrs["Content-Type"] = "application/json"
    req = urllib.request.Request(url, data=data, headers=hdrs, method=method)
    try:
        with urllib.request.urlopen(req, timeout=60) as resp:
            payload = resp.read()
            try:
                parsed = json.loads(payload or b"{}")
            except json.JSONDecodeError:
                parsed = payload
            return resp.status, parsed, resp.headers
    except urllib.error.HTTPError as e:
        payload = e.read()
        try:
            parsed = json.loads(payload or b"{}")
        except json.JSONDecodeError:
            parsed = payload
        return e.code, parsed, e.headers


def upload(token, filename, data, private=False, doctype=None, docname=None):
    """POSTs a multipart form to /api/method/upload_file like Frappe's uploader."""
    boundary = "----doktype" + uuid.uuid4().hex
    parts = []

    def field(name, value):
        parts.append(
            ("--" + boundary + "\r\n"
             f'Content-Disposition: form-data; name="{name}"\r\n\r\n'
             f"{value}\r\n").encode()
        )

    parts.append(
        ("--" + boundary + "\r\n"
         f'Content-Disposition: form-data; name="file"; filename="{filename}"\r\n'
         "Content-Type: application/octet-stream\r\n\r\n").encode() + data + b"\r\n"
    )
    if private:
        field("is_private", "1")
    if doctype:
        field("doctype", doctype)
    if docname:
        field("docname", docname)
    parts.append(("--" + boundary + "--\r\n").encode())
    body = b"".join(parts)
    req = urllib.request.Request(
        BASE + "/api/method/upload_file",
        data=body,
        method="POST",
        headers={
            "Authorization": "Bearer " + token,
            "Content-Type": "multipart/form-data; boundary=" + boundary,
        },
    )
    try:
        with urllib.request.urlopen(req, timeout=60) as resp:
            return resp.status, json.loads(resp.read() or b"{}")
    except urllib.error.HTTPError as e:
        payload = e.read()
        try:
            return e.code, json.loads(payload or b"{}")
        except json.JSONDecodeError:
            return e.code, payload


def cookies_of(headers):
    """Set-Cookie map: name -> (value, lowercased attribute string)."""
    jar = {}
    for raw in headers.get_all("Set-Cookie") or []:
        first, _, attrs = raw.partition(";")
        name, _, value = first.partition("=")
        jar[name.strip()] = (value.strip(), attrs.lower())
    return jar


def check(name, cond, detail=""):
    results.append((name, bool(cond), detail))
    print(("PASS " if cond else "FAIL ") + name + ("" if cond else "  <- " + str(detail)[:300]))


def wait_up():
    for _ in range(60):
        try:
            with urllib.request.urlopen(BASE + "/api/health", timeout=2) as r:
                if r.status == 200:
                    return True
        except Exception:
            time.sleep(0.5)
    return False


if not wait_up():
    print("server did not boot")
    raise SystemExit(1)

# ---------------- Health ----------------
st, h = call("GET", "/api/health")
check("health 200", st == 200, st)
check("health fields", all(k in h for k in
      ["status", "version", "pid", "uptime_seconds", "db", "requests", "processes"]), h)
check("health mvcc", h["db"]["journal_mode"].lower() == "mvcc", h["db"])
check("health doctype count", h["db"]["doctypes"] >= 5, h["db"]["doctypes"])
r0 = h["requests"]["total"]
call("GET", "/api/health")
st, h2 = call("GET", "/api/health")
check("health counters increment", h2["requests"]["total"] >= r0 + 2, (r0, h2["requests"]))

# ---------------- Auth ----------------
st, login = call("POST", "/api/auth/login", {"email": "admin@example.com", "password": "admin"})
check("login admin", st == 200 and "token" in login, (st, login))
token = login.get("token")

st, me = call("GET", "/api/auth/me", token=token)
check("me returns email", st == 200 and me.get("email") == "admin@example.com", me)
check(
    "me exposes edition and feature switches",
    st == 200
    and me.get("edition") in ("full", "lite", "web")
    and isinstance(me.get("features"), dict)
    and "dev" in me["features"],
    me.get("edition"),
)

st, bad = call("POST", "/api/auth/login", {"email": "admin@example.com", "password": "nope"})
check("bad password rejected", st >= 400, (st, bad))
check("bad password envelope", isinstance(bad, dict) and "exc_type" in bad, bad)

st, noauth = call("GET", "/api/resource/Note")
check("no token -> 401", st == 401, st)

st, reg = call("POST", "/api/auth/register",
               {"email": "low@example.com", "password": "lowpass123", "name": "Low User"})
check("register user", st in (200, 201), (st, reg))

st, fl = call("POST", "/api/auth/forgot", {"email": "low@example.com"})
check("forgot mail accepted", st == 200, (st, fl))
st, ml = call("POST", "/api/auth/magic-link", {"email": "low@example.com"})
check("magic-link request accepted", st == 200, (st, ml))

st, lite = call("POST", "/api/auth/login", {"email": "low@example.com", "password": "lowpass123"})
check("low user login", st == 200 and "token" in lite, (st, lite))
low = lite.get("token")

# Module Def records are required before DocType creation (Frappe parity).
call("POST", "/api/resource/Module%20Def", {"module_name": "Test", "app_name": "parity"}, token=token)

# ---------------- DocType engine ----------------
note = {
    "name": "Note",
    "module": "Test",
    "allow_import": 1,
    "autoname": "field:title",
    "fields": [
        {"fieldname": "title", "fieldtype": "Data", "label": "Title", "reqd": 1, "in_list_view": 1},
        {"fieldname": "amount", "fieldtype": "Currency", "label": "Amount", "in_list_view": 1},
        {"fieldname": "ratio", "fieldtype": "Float", "label": "Ratio"},
        {"fieldname": "qty", "fieldtype": "Int", "label": "Qty"},
        {"fieldname": "active", "fieldtype": "Check", "label": "Active"},
        {"fieldname": "status", "fieldtype": "Select", "label": "Status", "options": "Open\nClosed"},
        {"fieldname": "due", "fieldtype": "Date", "label": "Due"},
    ],
    "permissions": [
        {"role": "System Manager", "read": 1, "write": 1, "create": 1, "delete": 1},
    ],
}
st, r = call("POST", "/api/doctype", note, token=token)
check("create DocType", st == 200, (st, r))

st, r = call("GET", "/api/doctype", token=token)
items = r if isinstance(r, list) else (r.get("data") or [])
names = [d.get("name") for d in items]
check("list DocTypes includes Note", "Note" in names, names)

st, r = call("GET", "/api/doctype/Note", token=token)
check("read DocType fields", st == 200 and len(r["fields"]) == 7, (st, str(r)[:200]))

# alter: add a field
note2 = json.loads(json.dumps(note))
note2["fields"].append({"fieldname": "remarks", "fieldtype": "Small Text", "label": "Remarks"})
st, r = call("POST", "/api/doctype", note2, token=token)
check("alter DocType adds field", st == 200, (st, str(r)[:200]))
st, r = call("GET", "/api/doctype/Note", token=token)
check("altered field persisted", any(f["fieldname"] == "remarks" for f in r["fields"]), r)

# naming series doctype
inv = {
    "name": "Invoice",
    "module": "Test",
    "allow_import": 1,
    "autoname": "format:INV-{YYYY}-{#####}",
    "is_submittable": 1,
    "fields": [
        {"fieldname": "customer", "fieldtype": "Data", "label": "Customer", "in_list_view": 1},
        {"fieldname": "total", "fieldtype": "Currency", "label": "Total", "in_list_view": 1},
        {"fieldname": "memo", "fieldtype": "Data", "label": "Memo", "allow_on_submit": 1},
    ],
    "permissions": [
        {"role": "System Manager", "read": 1, "write": 1, "create": 1, "delete": 1,
         "submit": 1, "cancel": 1, "amend": 1},
    ],
}
st, r = call("POST", "/api/doctype", inv, token=token)
check("create submittable DocType", st == 200, (st, r))

# ---------------- Documents ----------------
st, r = call("POST", "/api/resource/Note",
             {"title": "Hello", "amount": 12.5, "ratio": 0.30000000000000004,
              "qty": 3, "active": 1, "status": "Open", "due": "2026-12-31"}, token=token)
check("create doc with field: autoname", st == 200 and r["data"]["name"] == "Hello", (st, str(r)[:300]))
check("create defaults docstatus", r["data"].get("docstatus") == 0, r["data"])

st, dup = call("POST", "/api/resource/Note", {"title": "Hello", "amount": 1}, token=token)
check("duplicate autoname -> 409", st == 409, (st, str(dup)[:200]))
check("duplicate envelope type", isinstance(dup, dict) and dup.get("exc_type") == "DuplicateEntryError", dup)

st, r = call("GET", "/api/resource/Note/Hello", token=token)
check("read doc", st == 200 and r["data"]["amount"] == 12.5, (st, str(r)[:200]))
check("read has audit columns",
      all(k in r["data"] for k in ["owner", "creation", "modified", "modified_by", "idx"]), r["data"])

st, r = call("PUT", "/api/resource/Note/Hello", {"title": "Hello", "amount": 20.25, "qty": 4}, token=token)
check("update doc", st == 200 and r["data"]["amount"] == 20.25, (st, str(r)[:200]))
st, r = call("PATCH", "/api/resource/Note/Hello", {"qty": 5}, token=token)
check("patch doc", st == 200 and r["data"]["qty"] == 5, (st, str(r)[:200]))

st, r = call("GET", "/api/resource/Note/Hello/versions", token=token)
check("versions exist", st == 200 and len(r["data"]) >= 1, (st, str(r)[:300]))

st, r = call("POST", "/api/resource/Note/Hello/rename", {"new_name": "Hello Renamed"}, token=token)
check("rename doc", st == 200 and r["data"]["name"] == "Hello Renamed", (st, str(r)[:200]))
st, r = call("GET", "/api/resource/Note/Hello", token=token)
check("old name gone after rename", st == 404, st)

# validation: missing reqd
st, r = call("POST", "/api/resource/Note", {"amount": 1}, token=token)
check("reqd validation 400", st == 400, (st, str(r)[:200]))
check("validation envelope exc_type", isinstance(r, dict) and r.get("exc_type") == "ValidationError", r)

# unknown doctype
st, r = call("GET", "/api/resource/NoSuchType", token=token)
check("unknown doctype 404", st == 404, st)

# list/filters/count
for i in range(7):
    call("POST", "/api/resource/Note",
         {"title": f"Row {i}", "amount": float(i * 10), "status": "Open" if i % 2 else "Closed"}, token=token)
count_filter = quote('[["title","like","Row %"],["amount",">",20]]')
st, r = call("GET", ('/api/resource/Note?filters=' + count_filter + '&limit=3&order_by=' + quote('amount desc')), token=token)
check("filters+order+limit", st == 200 and len(r["data"]) == 3, (st, str(r)[:300]))
check("filtered total count", r["total"] == 4, r["total"])

st, r = call("GET", ('/api/resource/Note?filters=' + count_filter + '&limit_start=1&limit=2&order_by=' + quote('amount desc')), token=token)
check("offset paging", st == 200 and len(r["data"]) == 2, (st, str(r)[:300]))

st, r = call("GET", ('/api/resource/Note?filters=' + quote('[["status","=","Closed"]]') + '&order_by=' + quote('amount desc')), token=token)
check("equality filter", st == 200 and all(d["status"] == "Closed" for d in r["data"]), str(r)[:200])

# lifecycle: submit -> immutable -> allow_on_submit -> cancel -> amend
st, r = call("POST", "/api/resource/Invoice", {"customer": "ACME", "total": 99.5}, token=token)
check("naming series format", st == 200 and r["data"]["name"].startswith("INV-2026-"), (st, str(r)[:200]))
inv_name = r["data"]["name"]
st, r = call("POST", f"/api/resource/Invoice/{inv_name}/submit", token=token)
check("submit doc", st == 200 and r["data"]["docstatus"] == 1, (st, str(r)[:200]))
st, r = call("PUT", f"/api/resource/Invoice/{inv_name}", {"customer": "CHANGED"}, token=token)
check("submitted doc rejects non-allowed edit", st == 400, (st, str(r)[:200]))
st, r = call("PUT", f"/api/resource/Invoice/{inv_name}", {"memo": "allowed"}, token=token)
check("allow_on_submit edit ok", st == 200, (st, str(r)[:200]))
st, r = call("POST", f"/api/resource/Invoice/{inv_name}/cancel", token=token)
check("cancel doc", st == 200 and r["data"]["docstatus"] == 2, (st, str(r)[:200]))
st, r = call("POST", f"/api/resource/Invoice/{inv_name}/amend", token=token)
check("amend creates draft", st == 200 and r["data"]["docstatus"] == 0 and r["data"]["name"] != inv_name,
      (st, str(r)[:200]))

# delete (soft)
renamed = quote("Hello Renamed", safe="")
st, r = call("DELETE", f"/api/resource/Note/{renamed}", token=token)
check("delete doc", st == 200, (st, r))
st, r = call("GET", f"/api/resource/Note/{renamed}", token=token)
check("deleted doc 404", st == 404, st)

# ---------------- Whitelisted methods ----------------
st, r = call("GET", "/api/method/frappe.ping")
check("frappe.ping no auth", st == 200 and r.get("message") == "pong", (st, r))

st, r = call("GET", "/api/method/frappe.auth.get_logged_user", token=token)
check("get_logged_user", st == 200 and r.get("message") == "admin@example.com", (st, r))

st, r = call("GET", "/api/method/frappe.utils.now", token=token)
check("frappe.utils.now", st == 200 and len(str(r.get("message"))) >= 19, (st, r))

st, r = call("GET", "/api/method/frappe.client.get_list?doctype=Note&fields=" + quote('["name","amount"]') + "&limit_page_length=2", token=token)
check("client.get_list", st == 200 and isinstance(r.get("message"), list) and len(r["message"]) <= 2, (st, str(r)[:200]))

st, r = call("GET", '/api/method/frappe.client.get_count?doctype=Note&filters=' + quote('[["amount",">",0]]'), token=token)
check("client.get_count", st == 200 and isinstance(r.get("message"), int), (st, r))

st, r = call("POST", "/api/method/frappe.client.insert",
             {"doc": {"doctype": "Note", "title": "ViaMethod", "amount": 5}}, token=token)
check("client.insert", st == 200 and r["message"]["name"] == "ViaMethod", (st, str(r)[:200]))

st, r = call("POST", "/api/method/frappe.client.get",
             {"doctype": "Note", "name": "ViaMethod"}, token=token)
check("client.get", st == 200 and r["message"]["amount"] == 5, (st, str(r)[:200]))

st, r = call("POST", "/api/method/frappe.client.set_value",
             {"doctype": "Note", "name": "ViaMethod", "fieldname": "amount", "value": 15.5}, token=token)
check("client.set_value single", st == 200 and r["message"]["amount"] == 15.5, (st, str(r)[:200]))

st, r = call("POST", "/api/method/frappe.client.set_value",
             {"doctype": "Note", "name": "ViaMethod",
              "values": {"qty": 9, "status": "Closed"}}, token=token)
check("client.set_value multi", st == 200 and r["message"]["qty"] == 9, (st, str(r)[:200]))

st, r = call("POST", "/api/method/frappe.client.rename_doc",
             {"doctype": "Note", "old_name": "ViaMethod", "new_name": "ViaMethod 2"}, token=token)
check("client.rename_doc", st == 200 and r["message"] == "ViaMethod 2", (st, str(r)[:200]))

st, r = call("POST", "/api/method/frappe.client.delete",
             {"doctype": "Note", "name": "ViaMethod 2"}, token=token)
check("client.delete", st == 200, (st, r))

st, r = call("POST", "/api/method/frappe.client.submit",
             {"doctype": "Invoice", "name": inv_name}, token=token)
check("client.submit on cancelled 400/404", st >= 400, (st, r))

st, r = call("GET", "/api/method/no.such.method", token=token)
check("unknown method 404", st == 404, st)
st, r = call("GET", "/api/method/frappe.client.get", token=token)
check("missing args 400", st == 400, (st, str(r)[:200]))

# ---------------- Permissions ----------------
st, r = call("GET", "/api/resource/Note", token=low)
check("low user denied list (403)", st == 403, (st, str(r)[:200]))
st, r = call("GET", "/api/resource/Note", token=token)
check("admin bypasses perms", st == 200, st)

# ---------------- Sessions & CSRF ----------------
st, sess, sh = call_h("POST", "/api/auth/login", {"email": "admin@example.com", "password": "admin"})
jar = cookies_of(sh)
check("login sets sid + csrf cookies", st == 200 and "sid" in jar and "csrf_token" in jar, (st, list(jar)))
check("login body has csrf_token", st == 200 and bool(sess.get("csrf_token")), str(sess)[:200])
check("sid cookie is HttpOnly", "httponly" in jar.get("sid", ("", ""))[1], jar.get("sid"))
sid_jwt = jar.get("sid", ("", ""))[0]
csrf = jar.get("csrf_token", ("", ""))[0]

st, r, _ = call_h("GET", "/api/auth/me", headers={"Cookie": "sid=" + sid_jwt})
check("cookie session authenticates", st == 200 and r.get("email") == "admin@example.com", (st, r))

st, r, _ = call_h("POST", "/api/auth/logout", headers={"Cookie": "sid=" + sid_jwt})
check("unsafe cookie POST without CSRF -> 403", st == 403, (st, r))
st, r, _ = call_h("POST", "/api/auth/logout",
                  headers={"Cookie": "sid=" + sid_jwt, "X-Frappe-CSRF-Token": "wrong"})
check("unsafe cookie POST with wrong CSRF -> 403", st == 403, (st, r))

st, r, sh2 = call_h("POST", "/api/auth/logout",
                    headers={"Cookie": "sid=" + sid_jwt, "X-Frappe-CSRF-Token": csrf})
check("logout with valid CSRF", st == 200 and r.get("message") == "Logged Out", (st, r))
check("logout clears sid cookie", cookies_of(sh2).get("sid", ("", ""))[0] == "", cookies_of(sh2))
st, r, _ = call_h("GET", "/api/auth/me", headers={"Cookie": "sid=" + sid_jwt})
check("logged out session -> 401", st == 401, st)

st, s2, _ = call_h("POST", "/api/auth/login", {"email": "admin@example.com", "password": "admin"})
tok2 = s2.get("token")
st, r, _ = call_h("GET", "/api/auth/sessions", headers={"Authorization": "Bearer " + tok2})
sid2 = (r or {}).get("current")
check("session list marks current", st == 200 and sid2 in [s.get("sid") for s in r.get("data", [])], (st, str(r)[:200]))
st, r, _ = call_h("DELETE", "/api/auth/sessions/" + quote(sid2 or "", safe=""),
                  headers={"Authorization": "Bearer " + tok2})
check("revoke session", st == 200, (st, str(r)[:200]))
st, r, _ = call_h("GET", "/api/auth/me", headers={"Authorization": "Bearer " + tok2})
check("revoked session -> 401", st == 401, st)

st, keys, _ = call_h("GET", "/api/auth/api-keys", headers={"Authorization": "Bearer " + token})
check("api key/secret issued", st == 200 and keys.get("api_key") and keys.get("api_secret"), (st, str(keys)[:200]))
st, r, _ = call_h("GET", "/api/resource/Note", headers={
    "Authorization": "token %s:%s" % (keys.get("api_key"), keys.get("api_secret"))})
check("token key:secret authenticates", st == 200, (st, str(r)[:200]))
st, r, _ = call_h("GET", "/api/resource/Note", headers={
    "Authorization": "token %s:badsecret" % keys.get("api_key")})
check("bad api secret -> 401", st == 401, (st, str(r)[:200]))

# Password change: endpoint (cookie + CSRF), then restore via Frappe method.
st, low2, lh = call_h("POST", "/api/auth/login", {"email": "low@example.com", "password": "lowpass123"})
lj = cookies_of(lh)
check("low login sets cookies", st == 200 and "sid" in lj, (st, list(lj)))
low_sid = lj.get("sid", ("", ""))[0]
low_csrf = lj.get("csrf_token", ("", ""))[0]

st, r, _ = call_h("GET", "/api/auth/sessions", headers={"Cookie": "sid=" + low_sid})
check("cookie session lists sessions", st == 200 and isinstance(r.get("data"), list), (st, str(r)[:200]))

body = {"old_password": "lowpass123", "new_password": "lowpass456"}
st, r, _ = call_h("POST", "/api/auth/change-password", body, headers={"Cookie": "sid=" + low_sid})
check("change-password requires CSRF", st == 403, (st, r))
st, r, _ = call_h("POST", "/api/auth/change-password", body,
                  headers={"Cookie": "sid=" + low_sid, "X-Frappe-CSRF-Token": low_csrf})
check("change-password with CSRF", st == 200, (st, str(r)[:200]))

st, r = call("POST", "/api/auth/login", {"email": "low@example.com", "password": "lowpass456"})
check("login with new password", st == 200 and "token" in r, (st, r))
low_tok = r.get("token")
st, r = call("POST", "/api/auth/login", {"email": "low@example.com", "password": "lowpass123"})
check("old password rejected", st >= 400, st)

st, r = call("POST", "/api/method/frappe.core.doctype.user.user.update_password",
             {"new_password": "short"}, token=token)
check("method update_password enforces min length", st == 400, (st, str(r)[:200]))
st, r = call("POST", "/api/method/frappe.core.doctype.user.user.update_password",
             {"new_password": "lowpass123"}, token=low_tok)
check("method update_password restores password", st == 200 and r.get("message") == "Password updated", (st, str(r)[:200]))
st, r = call("POST", "/api/auth/login", {"email": "low@example.com", "password": "lowpass123"})
check("restored password works", st == 200, st)
# change-password revoked the original session token.
st, r = call("POST", "/api/auth/login", {"email": "low@example.com", "password": "lowpass123"})
low = r.get("token")

# ---------------- Users, permissions & shares ----------------
perm_email = "perm@example.com"
quoted_perm = quote(perm_email, safe="")
# Idempotency: clear artifacts from a previous run on the same database.
for dt, name in [("Ticket", "T-Acme"), ("Ticket", "T-Globex"), ("Ticket", "T-Ok"),
                 ("Ticket", "T-Bad"), ("Note", "Shared Note"),
                 ("Customer", "Acme"), ("Customer", "Globex")]:
    call("DELETE", "/api/resource/%s/%s" % (dt, quote(name, safe="")), token=token)
call("DELETE", "/api/resource/User/" + quoted_perm, token=token)
for who in (perm_email, "low@example.com"):
    call("POST", "/api/method/frappe.share.remove",
         {"doctype": "Note", "name": "Shared Note", "user": who}, token=token)
call("POST", "/api/method/frappe.remove_user_permission",
     {"allow": "Customer", "for_value": "Acme", "user": perm_email}, token=token)

st, r = call("POST", "/api/resource/User", {"doctype": "User", "email": perm_email,
             "first_name": "Perm", "last_name": "User", "new_password": "permpass123"},
             token=token)
check("create User via resource", st == 200 and r["data"]["name"] == perm_email,
      (st, str(r)[:300]))
st, r = call("POST", "/api/resource/User", {"email": perm_email, "new_password": "permpass123"},
             token=token)
check("duplicate User email -> 409", st == 409, (st, str(r)[:200]))
st, r = call("POST", "/api/resource/User", {"email": "nopass@example.com", "first_name": "No"},
             token=token)
check("User without password -> 400", st == 400, (st, str(r)[:200]))

st, r = call("POST", "/api/auth/login", {"email": perm_email, "password": "permpass123"})
check("created User can log in", st == 200 and "token" in r, (st, str(r)[:200]))
perm_tok = r.get("token")

st, r = call("GET", "/api/resource/User/" + quoted_perm, token=perm_tok)
check("user can read own User doc", st == 200 and r["data"].get("email") == perm_email,
      (st, str(r)[:200]))
st, r = call("GET", "/api/resource/User/" + quoted_perm, token=low)
check("other user cannot read User doc", st == 403, (st, str(r)[:200]))

st, r = call("POST", "/api/auth/users/%s/password" % quoted_perm,
             {"new_password": "permpass999"}, token=low)
check("non-admin password reset -> 403", st == 403, (st, str(r)[:200]))
st, r = call("POST", "/api/auth/users/%s/password" % quoted_perm,
             {"new_password": "permpass999"}, token=token)
check("admin password reset", st == 200, (st, str(r)[:200]))
st, r = call("POST", "/api/auth/login", {"email": perm_email, "password": "permpass999"})
check("reset password logs in", st == 200, st)

st, r = call("PATCH", "/api/resource/User/" + quoted_perm, {"enabled": 0}, token=token)
check("disable user", st == 200, (st, str(r)[:200]))
st, r = call("POST", "/api/auth/login", {"email": perm_email, "password": "permpass999"})
check("disabled user cannot log in", st == 401, (st, str(r)[:200]))
st, r = call("PATCH", "/api/resource/User/" + quoted_perm, {"enabled": 1}, token=token)
check("re-enable user", st == 200, (st, str(r)[:200]))
st, r = call("POST", "/api/auth/login", {"email": perm_email, "password": "permpass999"})
check("re-enabled user logs in", st == 200 and "token" in r, (st, str(r)[:200]))
perm_tok = r.get("token")

# User permissions restrict rows by link value.
for customer in ("Acme", "Globex"):
    st, r = call("POST", "/api/resource/Customer",
                 {"name": customer, "customer_name": customer}, token=token)
    check("create Customer " + customer, st == 200 and r["data"]["name"] == customer,
          (st, str(r)[:200]))

ticket = {
    "name": "Ticket",
    "module": "Test",
    "allow_import": 1,
    "autoname": "field:subject",
    "fields": [
        {"fieldname": "subject", "fieldtype": "Data", "label": "Subject", "reqd": 1},
        {"fieldname": "customer", "fieldtype": "Link", "label": "Customer", "options": "Customer"},
        {"fieldname": "secret", "fieldtype": "Data", "label": "Secret", "permlevel": 1},
    ],
    "permissions": [
        {"role": "System Manager", "read": 1, "write": 1, "create": 1, "delete": 1},
        {"role": "All", "read": 1, "create": 1},
    ],
}
st, r = call("POST", "/api/doctype", ticket, token=token)
check("create link+permlevel DocType", st == 200, (st, str(r)[:200]))
for subject, customer in (("T-Acme", "Acme"), ("T-Globex", "Globex")):
    st, r = call("POST", "/api/resource/Ticket",
                 {"subject": subject, "customer": customer, "secret": "top"}, token=token)
    check("create Ticket " + subject, st == 200, (st, str(r)[:200]))

st, r = call("GET", "/api/resource/Ticket", token=perm_tok)
check("unrestricted list sees all tickets", st == 200 and len(r["data"]) == 2,
      (st, str(r)[:300]))

st, r = call("POST", "/api/method/frappe.add_user_permission",
             {"allow": "Customer", "for_value": "Acme"}, token=perm_tok)
check("add user permission (self)", st == 200, (st, str(r)[:200]))
st, r = call("GET", "/api/resource/Ticket", token=perm_tok)
check("user permission filters list", st == 200 and [d["name"] for d in r["data"]] == ["T-Acme"],
      (st, str(r)[:300]))
st, r = call("GET", "/api/resource/Ticket?filters=" + quote('[["customer","=","Globex"]]'),
             token=perm_tok)
check("user permission filters query", st == 200 and r["total"] == 0, (st, str(r)[:300]))
st, r = call("GET", "/api/resource/Ticket/T-Globex", token=perm_tok)
check("outside user permission -> 403", st == 403, (st, str(r)[:200]))
st, r = call("POST", "/api/resource/Ticket", {"subject": "T-Bad", "customer": "Globex"},
             token=perm_tok)
check("create outside user permission -> 403", st == 403, (st, str(r)[:200]))
st, r = call("POST", "/api/resource/Ticket", {"subject": "T-Ok", "customer": "Acme"},
             token=perm_tok)
check("create inside user permission", st == 200, (st, str(r)[:200]))
st, r = call("POST", "/api/method/frappe.get_user_permissions", token=perm_tok)
check("get_user_permissions groups by link doctype",
      st == 200 and r.get("message", {}).get("user_permissions", {}).get("Customer") == ["Acme"],
      (st, str(r)[:300]))
st, r = call("POST", "/api/method/frappe.remove_user_permission",
             {"allow": "Customer", "for_value": "Acme"}, token=perm_tok)
check("remove user permission", st == 200, (st, str(r)[:200]))
st, r = call("GET", "/api/resource/Ticket", token=perm_tok)
check("list unrestricted after removal", st == 200 and len(r["data"]) == 3,
      (st, str(r)[:300]))

# Permlevel masking.
st, r = call("GET", "/api/resource/Ticket/T-Acme", token=token)
check("admin reads permlevel field", st == 200 and r["data"].get("secret") == "top",
      (st, str(r)[:300]))
st, r = call("GET", "/api/resource/Ticket/T-Acme", token=perm_tok)
check("permlevel field masked", st == 200 and "secret" not in r["data"], (st, str(r)[:300]))

# Doc shares grant read to a specific user.
st, r = call("POST", "/api/resource/Note", {"title": "Shared Note", "amount": 1}, token=token)
check("create shared Note", st == 200, (st, str(r)[:200]))
shared_name = quote("Shared Note", safe="")
st, r = call("GET", "/api/resource/Note/" + shared_name, token=perm_tok)
check("unshared Note denied", st == 403, (st, str(r)[:200]))
st, r = call("POST", "/api/method/frappe.share.add",
             {"doctype": "Note", "name": "Shared Note", "user": perm_email, "read": 1},
             token=token)
check("frappe.share.add", st == 200, (st, str(r)[:200]))
st, r = call("GET", "/api/resource/Note/" + shared_name, token=perm_tok)
check("share grants read", st == 200 and r["data"].get("title") == "Shared Note",
      (st, str(r)[:200]))
st, r = call("GET", "/api/method/frappe.share.get_users?doctype=Note&name=" + shared_name,
             token=token)
check("share.get_users lists grant",
      st == 200 and any(u.get("user") == perm_email for u in r.get("message", [])),
      (st, str(r)[:300]))
st, r = call("POST", "/api/method/frappe.share.add",
             {"doctype": "Note", "name": "Shared Note", "user": "x@example.com"},
             token=perm_tok)
check("recipient cannot re-share", st == 403, (st, str(r)[:200]))

st, r = call("GET", "/api/resource/Note/" + shared_name + "/share", token=token)
check("resource lists shares",
      st == 200 and any(s.get("user") == perm_email for s in r.get("data", [])),
      (st, str(r)[:300]))
st, r = call("POST", "/api/resource/Note/" + shared_name + "/share",
             {"user": "low@example.com", "read": 1}, token=token)
check("resource adds share", st == 200, (st, str(r)[:200]))
st, r = call("GET", "/api/resource/Note/" + shared_name, token=low_tok)
check("second user sees shared Note", st == 200, (st, str(r)[:200]))
st, r = call("DELETE", "/api/resource/Note/" + shared_name + "/share/low%40example.com",
             token=token)
check("resource removes share", st == 200, (st, str(r)[:200]))
st, r = call("GET", "/api/resource/Note/" + shared_name, token=low_tok)
check("revoked share hides Note", st == 403, (st, str(r)[:200]))
st, r = call("POST", "/api/method/frappe.share.remove",
             {"doctype": "Note", "name": "Shared Note", "user": perm_email}, token=token)
check("frappe.share.remove", st == 200, (st, str(r)[:200]))
st, r = call("GET", "/api/resource/Note/" + shared_name, token=perm_tok)
check("removed share hides Note", st == 403, (st, str(r)[:200]))

# ---------------- Files & attachments ----------------
payload = b"hello doktype attachments\n"
st, r = upload(token, "hello.txt", payload)
file_msg = (r or {}).get("message") or {}
public_url = file_msg.get("file_url", "")
check("upload returns File doc",
      st == 200 and file_msg.get("name") and public_url.startswith("/files/"),
      (st, str(r)[:300]))
st, body = call("GET", public_url, raw=True)
check("public file downloads", st == 200 and body == payload, (st, str(body)[:80]))
st, r = call("GET", "/api/resource/File/" + quote(file_msg.get("name", "")), token=token)
check("File record readable",
      st == 200 and r.get("data", {}).get("file_url") == public_url, (st, str(r)[:300]))

st, r = upload(token, "secret.txt", b"top secret", private=True)
private_msg = (r or {}).get("message") or {}
private_url = private_msg.get("file_url", "")
check("private upload uses /private/files",
      st == 200 and private_url.startswith("/private/files/"), (st, str(r)[:300]))
st, body = call("GET", private_url, raw=True)
check("anonymous cannot read private file", st == 401, st)
st, body = call("GET", private_url, token=low_tok, raw=True)
check("unrelated user cannot read private file", st == 403, st)
st, body = call("GET", private_url, token=token, raw=True)
check("owner reads private file", st == 200 and body == b"top secret", (st, str(body)[:80]))

st, r = call("POST", "/api/resource/Note",
             {"title": "Attachment Note " + uuid.uuid4().hex[:8]}, token=token)
attach_note = r.get("data", {}).get("name", "")
st, r = upload(token, "linked.txt", b"linked file", private=True,
               doctype="Note", docname=attach_note)
linked_msg = (r or {}).get("message") or {}
linked_url = linked_msg.get("file_url", "")
check("private file attaches to doc",
      st == 200 and linked_msg.get("attached_to_name") == attach_note, (st, str(r)[:300]))
st, body = call("GET", linked_url, token=low_tok, raw=True)
check("linked private file hidden before share", st == 403, st)
call("POST", "/api/method/frappe.share.add",
     {"doctype": "Note", "name": attach_note, "user": "low@example.com", "read": 1},
     token=token)
st, body = call("GET", linked_url, token=low_tok, raw=True)
check("linked private file readable via shared doc", st == 200 and body == b"linked file",
      (st, str(body)[:80]))

st, r = call("POST", "/api/method/frappe.delete_file",
             {"file_name": file_msg.get("name", "")}, token=token)
check("frappe.delete_file", st == 200, (st, str(r)[:200]))
st, body = call("GET", public_url, raw=True)
check("deleted file stops serving", st == 404, st)
st, r = call("GET", "/api/resource/File/" + quote(file_msg.get("name", "")), token=token)
check("deleted File record is gone", st == 404, (st, str(r)[:200]))

# ---------------- Zero-downtime schema migration ----------------
call("DELETE", "/api/doctype/Mig?drop=true", token=token)

mig_dt = {
    "name": "Mig",
    "module": "Core",
    "allow_import": 1,
    "autoname": "format:MIG-{#####}",
    "fields": [
        {"fieldname": "title", "fieldtype": "Data", "label": "Title", "in_list_view": 1},
        {"fieldname": "qty", "fieldtype": "Data", "label": "Qty", "in_list_view": 1},
    ],
    "permissions": [
        {"role": "System Manager", "read": 1, "write": 1, "create": 1, "delete": 1,
         "submit": 1, "cancel": 1, "share": 1, "print": 1, "email": 1, "report": 1, "export": 1},
        {"role": "All", "read": 1, "create": 1, "write": 1},
    ],
}
st, r = call("POST", "/api/doctype", mig_dt, token=token)
check("create DocType for migration", st == 200, (st, str(r)[:200]))

mig_names = []
for i in range(5):
    st, r = call("POST", "/api/resource/Mig", {"title": f"row {i}", "qty": f"{10 + i}.5"}, token=token)
    if st in (200, 201):
        mig_names.append(r["data"]["name"])
check("migration fixture docs", len(mig_names) == 5, mig_names)


def migration_rows(doctype="Mig", fieldname="qty"):
    st, r = call("GET", "/api/method/frappe.schema.migration_status", token=token)
    rows = r.get("message", []) if st == 200 else []
    return [m for m in rows if m.get("doctype") == doctype and m.get("fieldname") == fieldname]


baseline_ids = [m["id"] for m in migration_rows()]

# Flip the column type Data -> Int and immediately keep using the DocType.
mig_dt["fields"][1]["fieldtype"] = "Int"
st, r = call("POST", "/api/doctype", mig_dt, token=token)
check("re-save DocType with new column type", st == 200, (st, str(r)[:200]))
st, r = call("GET", "/api/resource/Mig", token=token)
check("DocType stays readable while migrating", st == 200 and len(r.get("data", [])) >= 5,
      (st, str(r)[:200]))

converted = None
for _ in range(80):
    fresh = [m for m in migration_rows() if m["id"] not in baseline_ids]
    if fresh and fresh[0].get("status") == "done":
        converted = fresh[0]
        break
    time.sleep(0.25)
check("migration job recorded", converted is not None, migration_rows())
check("migration completes",
      converted and converted.get("status") == "done"
      and converted.get("rows_done", 0) >= 5
      and converted.get("rows_total", 0) >= 5
      and converted.get("to_type") == "INTEGER",
      converted)

st, r = call("GET", "/api/resource/Mig/" + quote(mig_names[0]), token=token)
qty = r.get("data", {}).get("qty") if st == 200 else None
check("column values cast to integers", st == 200 and isinstance(qty, int) and qty == 10,
      (st, qty))

st, r = call("GET", "/api/method/frappe.schema.migration_status", token=low_tok)
check("migration status is admin-only", st == 403, (st, str(r)[:200]))

# Re-saving the same definition must not enqueue another migration.
if converted:
    st, _ = call("POST", "/api/doctype", mig_dt, token=token)
    time.sleep(0.4)
    again = [m for m in migration_rows() if m["id"] > converted["id"]]
    check("re-save does not duplicate migration", st == 200 and not again, again)

# ---------------- Typst print / PDF ----------------
st, r = call("POST", "/api/resource/Note",
             {"title": "PDF Note " + uuid.uuid4().hex[:8]}, token=token)
pdf_note = r.get("data", {}).get("name", "")
pdf_path = ("/api/method/frappe.utils.print_format.download_pdf?doctype=Note&name="
            + quote(pdf_note))
st, body = call("GET", pdf_path, token=token, raw=True)
check("print pdf renders", st == 200 and isinstance(body, bytes) and body[:5] == b"%PDF-",
      (st, str(body)[:80]))
st, r = call("GET", pdf_path)
check("print pdf requires auth", st == 401, st)
st, r = call("GET", pdf_path, token=low_tok)
check("print pdf respects read permissions", st == 403, (st, str(r)[:200]))
st, r = call("GET",
             "/api/method/frappe.utils.print_format.download_pdf?doctype=Note&name=missing-"
             + uuid.uuid4().hex[:6], token=token)
check("print pdf unknown doc is 404", st == 404, (st, str(r)[:200]))
st, r = call("GET", "/api/method/frappe.utils.print_format.download_pdf?doctype=Nope&name=x",
             token=token)
check("print pdf unknown doctype is 400", st == 400, (st, str(r)[:200]))

# ---------------- Embedded QuickJS server scripts ----------------
js_dt = {
    "name": "JsNote",
    "module": "Core",
    "allow_import": 1,
    "fields": [{"fieldname": "title", "fieldtype": "Data", "label": "Title"}],
}
st, r = call("POST", "/api/doctype", js_dt, token=token)
check("create JsNote DocType", st == 200, (st, str(r)[:200]))

script_dt = "/api/resource/Server%20Script"


def new_script(payload):
    return call("POST", script_dt, payload, token=token)


st, r = new_script({
    "script_type": "DocType Event",
    "reference_doctype": "JsNote",
    "doctype_event": "before_save",
    "script": "doc.title = String(doc.title || '').toUpperCase();",
})
check("create before_save hook script", st == 200, (st, str(r)[:200]))
st, r = new_script({
    "script_type": "DocType Event",
    "reference_doctype": "JsNote",
    "doctype_event": "before_insert",
    "script": "if (String(doc.title || '').indexOf('forbidden') >= 0) { frappe.throw('title is forbidden'); }",
})
check("create veto hook script", st == 200, (st, str(r)[:200]))

st, r = call("POST", "/api/resource/JsNote", {"title": "js hook abc"}, token=token)
check("hook mutates document on insert", st == 200 and r.get("data", {}).get("title") == "JS HOOK ABC",
      (st, str(r)[:200]))
js_name = r.get("data", {}).get("name", "")
st, r = call("GET", "/api/resource/JsNote/" + quote(js_name), token=token)
check("mutated value persisted", st == 200 and r.get("data", {}).get("title") == "JS HOOK ABC",
      (st, str(r)[:200]))

st, r = call("PUT", "/api/resource/JsNote/" + quote(js_name), {"title": "second pass"}, token=token)
check("hook runs on update", st == 200 and r.get("data", {}).get("title") == "SECOND PASS",
      (st, str(r)[:200]))

forbidden = "forbidden " + uuid.uuid4().hex[:6]
st, r = call("POST", "/api/resource/JsNote", {"title": forbidden}, token=token)
check("frappe.throw vetoes insert", st == 400 and "forbidden" in str(r).lower(), (st, str(r)[:200]))
st, r = call("GET", "/api/resource/JsNote?filters=" + quote(json.dumps([["title", "like", "%" + forbidden + "%"]])),
             token=token)
check("vetoed document not stored", st == 200 and r.get("total", r.get("data") and len(r["data"])) == 0,
      (st, str(r)[:200]))

st, r = new_script({
    "script_type": "API",
    "method_name": "js_hello",
    "script": "function run(args) { return { greeting: 'hi ' + (args.name || 'world'), total: 2 + 3 }; }",
})
check("create API script", st == 200, (st, str(r)[:200]))
st, r = call("POST", "/api/method/script.js_hello", {"name": "mohit"}, token=token)
msg = r.get("message", {}) if isinstance(r, dict) else {}
check("script method returns result", st == 200 and msg.get("greeting") == "hi mohit" and msg.get("total") == 5,
      (st, str(r)[:200]))
st, r = call("POST", "/api/method/script.js_hello", {"name": "mohit"})
check("script method requires auth", st == 401, st)
st, r = call("GET", "/api/method/script.missing_" + uuid.uuid4().hex[:6], token=token)
check("unknown script method is 404", st == 404, (st, str(r)[:200]))

st, r = new_script({
    "script_type": "API",
    "method_name": "js_spin",
    "script": "function run() { while (true) {} }",
})
check("create runaway script", st == 200, (st, str(r)[:200]))
started = time.time()
st, r = call("GET", "/api/method/script.js_spin", token=token)
check("sandbox interrupts runaway script",
      st == 400 and (time.time() - started) < 10, (st, str(r)[:200], round(time.time() - started, 1)))

st, r = call("GET", "/api/method/frappe.scripts.reload", token=low_tok)
check("script reload is admin-only", st == 403, (st, str(r)[:200]))
st, r = call("GET", "/api/method/frappe.scripts.reload", token=token)
check("admin reloads scripts", st == 200, (st, str(r)[:200]))

# ---------------- Cache subsystem ----------------
def cache_set(payload, tok=None):
    return call("POST", "/api/method/frappe.cache.set_value", payload, token=tok or token)


def cache_get(key, tok=None):
    return call("POST", "/api/method/frappe.cache.get_value", {"key": key}, token=tok or token)


st, r = cache_set({"key": "answer", "value": {"n": 42}})
check("cache set_value", st == 200 and r.get("message") is True, (st, str(r)[:200]))
st, r = cache_get("answer")
check("cache get_value roundtrip", st == 200 and r.get("message", {}).get("n") == 42,
      (st, str(r)[:200]))
st, r = cache_set({"key": "ephemeral", "value": "soon", "expires_in_sec": 0.6})
st, r = cache_get("ephemeral")
check("cache ttl value readable before expiry", st == 200 and r.get("message") == "soon",
      (st, str(r)[:200]))
time.sleep(0.9)
st, r = cache_get("ephemeral")
check("cache ttl expires", st == 200 and r.get("message") is None, (st, str(r)[:200]))
st, r = call("POST", "/api/method/frappe.cache.delete_value", {"key": "answer"}, token=token)
check("cache delete_value", st == 200 and r.get("message") is True, (st, str(r)[:200]))
st, r = cache_get("answer")
check("cache deleted key is gone", st == 200 and r.get("message") is None, (st, str(r)[:200]))

st, r = cache_set({"key": "isolated", "value": "low-value"}, tok=low_tok)
st, r = cache_get("isolated")
check("cache is namespaced per user", st == 200 and r.get("message") is None, (st, str(r)[:200]))
st, r = cache_get("isolated", tok=low_tok)
check("user sees own cache key", st == 200 and r.get("message") == "low-value", (st, str(r)[:200]))

st, r = call("POST", "/api/resource/Note", {"title": "Cache Note " + uuid.uuid4().hex[:8]}, token=token)
cache_note = r.get("data", {}).get("name", "")
cache_set({"key": "tagged", "value": {"x": 1}, "doctype": "Note", "docname": cache_note})
cache_set({"key": "calm", "value": "kept"})
st, _ = call("PUT", "/api/resource/Note/" + quote(cache_note), {"title": "Cache Note updated"}, token=token)
check("note update succeeds", st == 200, st)
st, r = cache_get("tagged")
check("doc write invalidates tagged cache", st == 200 and r.get("message") is None, (st, str(r)[:200]))
st, r = cache_get("calm")
check("untagged cache survives writes", st == 200 and r.get("message") == "kept", (st, str(r)[:200]))

st, r = call("GET", "/api/method/frappe.cache.stats", token=token)
check("cache stats report hits", st == 200 and r.get("message", {}).get("hits", 0) >= 1,
      (st, str(r)[:200]))
st, r = call("GET", "/api/method/frappe.cache.stats", token=low_tok)
check("cache stats are admin-only", st == 403, (st, str(r)[:200]))

cache_set({"key": "tag2", "value": 2, "doctype": "Note"})
st, r = call("POST", "/api/method/frappe.cache.invalidate", {"doctype": "Note"}, token=token)
check("cache invalidate by doctype", st == 200 and r.get("message", 0) >= 1, (st, str(r)[:200]))
st, r = cache_get("tag2")
check("doctype invalidation clears key", st == 200 and r.get("message") is None, (st, str(r)[:200]))

st, r = call("POST", "/api/method/frappe.cache.clear", {}, token=token)
check("cache clear returns count", st == 200 and isinstance(r.get("message"), int), (st, str(r)[:200]))
st, r = cache_get("calm")
check("clear flushes cache", st == 200 and r.get("message") is None, (st, str(r)[:200]))

# ---------------- Comments & timeline ----------------
st, r = call("POST", "/api/resource/Comment", {
    "comment_type": "Comment",
    "content": "hello timeline",
    "reference_doctype": "Note",
    "reference_name": cache_note,
    "comment_email": "spoof@example.com",
}, token=token)
comment_doc = r.get("data", {}) if isinstance(r, dict) else {}
check("create comment", st == 200 and comment_doc.get("name"), (st, str(r)[:200]))
check("comment author forced to caller",
      comment_doc.get("comment_email") == "admin@example.com", comment_doc.get("comment_email"))

st, r = call("GET",
             "/api/method/frappe.desk.form.load.get_docinfo?doctype=Note&name=" + quote(cache_note),
             token=token)
info = r.get("message", {}) if isinstance(r, dict) else {}
comments = info.get("comments", [])
check("timeline lists comments", st == 200 and any(c.get("content") == "hello timeline" for c in comments),
      (st, str(r)[:200]))
check("timeline includes versions array", st == 200 and isinstance(info.get("versions"), list),
      (st, str(r)[:200]))
st, r = call("GET", "/api/method/frappe.desk.form.load.get_docinfo?doctype=Note&name="
             + quote(cache_note))
check("timeline requires auth", st == 401, st)
st, r = call("GET", "/api/method/frappe.desk.form.load.get_docinfo?doctype=Note&name="
             + quote(cache_note), token=low_tok)
check("timeline respects read permissions", st == 403, (st, str(r)[:200]))
st, r = call("POST", "/api/resource/Comment", {
    "content": "sneaky",
    "reference_doctype": "Note",
    "reference_name": cache_note,
}, token=low_tok)
check("cannot comment on unreadable doc", st == 403, (st, str(r)[:200]))
st, r = call("PUT", "/api/resource/Comment/" + quote(comment_doc.get("name", "")),
             {"content": "hello timeline edited"}, token=token)
check("author edits own comment", st == 200 and r.get("data", {}).get("content") == "hello timeline edited",
      (st, str(r)[:200]))
st, r = call("GET", "/api/method/frappe.desk.form.load.get_docinfo?doctype=Note&name=missing-"
             + uuid.uuid4().hex[:6], token=token)
check("timeline unknown doc is 404", st == 404, (st, str(r)[:200]))

# ---------------- Assignments & tags ----------------
st, r = call("POST", "/api/method/frappe.desk.form.assign_to.add", {
    "doctype": "Note",
    "name": cache_note,
    "assign_to": ["admin@example.com"],
    "description": "parity assignment",
}, token=token)
todo_names = r.get("message", []) if isinstance(r, dict) else []
check("assign_to.add creates todo", st == 200 and isinstance(todo_names, list) and len(todo_names) == 1,
      (st, str(r)[:200]))

st, r = call("GET",
             "/api/method/frappe.desk.form.load.get_docinfo?doctype=Note&name=" + quote(cache_note),
             token=token)
info = r.get("message", {}) if isinstance(r, dict) else {}
assignments = info.get("assignments", [])
check("timeline lists assignment",
      st == 200 and any(a.get("allocated_to") == "admin@example.com" for a in assignments),
      (st, str(assignments)[:200]))
check("timeline logs assignment comment",
      any(c.get("comment_type") == "Assignment" for c in info.get("comments", [])),
      str(info.get("comments", []))[:200])

st, r = call("POST", "/api/method/frappe.desk.form.assign_to.add", {
    "doctype": "Note", "name": cache_note,
}, token=token)
check("assign_to.add requires assign_to", st == 400, st)

st, r = call("POST", "/api/method/frappe.client.add_tag", {
    "tag": "parity-tag", "dt": "Note", "dn": cache_note,
}, token=token)
check("add_tag returns tags", st == 200 and "parity-tag" in (r.get("message") or []),
      (st, str(r)[:200]))
st, r = call("GET",
             "/api/method/frappe.desk.form.load.get_docinfo?doctype=Note&name=" + quote(cache_note),
             token=token)
check("timeline lists tag", st == 200 and "parity-tag" in (r.get("message", {}).get("tags") or []),
      (st, str(r)[:200]))

st, r = call("POST", "/api/method/frappe.desk.form.assign_to.remove", {
    "doctype": "Note",
    "name": cache_note,
    "assign_to": ["admin@example.com"],
}, token=token)
check("assign_to.remove deletes todo", st == 200 and len(r.get("message", [])) == 1,
      (st, str(r)[:200]))
st, r = call("POST", "/api/method/frappe.client.remove_tag", {
    "tag": "parity-tag", "dt": "Note", "dn": cache_note,
}, token=token)
check("remove_tag drops tag", st == 200 and "parity-tag" not in (r.get("message") or []),
      (st, str(r)[:200]))

# ---------------- CSV export / import ----------------
st, r = call("POST", "/api/method/frappe.desk.reportview.export_query", {"doctype": "Note"})
check("export_query requires auth", st == 401, (st, str(r)[:120]))

st, r = call("POST", "/api/method/frappe.desk.reportview.export_query", {
    "doctype": "Note",
    "fields": json.dumps(["name", "title", "amount"]),
    "filters": json.dumps([["name", "=", cache_note]]),
    "limit_page_length": 10000,
}, token=token)
export_msg = r.get("message", {}) if isinstance(r, dict) else {}
export_url = export_msg.get("file_url", "") if isinstance(export_msg, dict) else ""
check("export_query returns private file",
      st == 200 and export_url.startswith("/private/files/"), (st, str(r)[:200]))
check("export_query reports row count", export_msg.get("rows") == 1, export_msg)

if export_url:
    req = urllib.request.Request(BASE + export_url,
                                 headers={"Authorization": "Bearer " + token})
    with urllib.request.urlopen(req) as resp:
        csv_text = resp.read().decode()
        csv_type = resp.headers.get("Content-Type", "")
    check("export file is CSV",
          "csv" in csv_type.lower() and csv_text.startswith("name,title,amount\n"),
          (csv_type, csv_text[:80]))
    check("export file contains the row", cache_note in csv_text, csv_text[:200])
else:
    check("export file is CSV", False, "no file_url")
    check("export file contains the row", False, "no file_url")

st, r = call("POST", "/api/method/frappe.desk.reportview.export_query",
             {"doctype": "Note"}, token=low)
check("export_query respects permissions", st == 403, (st, str(r)[:200]))

st, r = call("POST", "/api/method/frappe.core.doctype.data_import.data_import.import_file",
             {"doctype": "Note"}, token=token)
check("import_file requires content", st == 400, st)

csv_tag = uuid.uuid4().hex[:6]
st, r = call("POST", "/api/method/frappe.core.doctype.data_import.data_import.import_file", {
    "doctype": "Note",
    "content": (
        "title,amount,status,bogus\n"
        f"CSV Parity {csv_tag} A,10.5,Open,x\n"
        f"CSV Parity {csv_tag} B,7,Closed,y\n"
        f"CSV Parity {csv_tag} A,1,Open,z\n"
    ),
}, token=token)
import_msg = r.get("message", {}) if isinstance(r, dict) else {}
check("import_file inserts CSV rows",
      st == 200 and import_msg.get("success") == 2 and import_msg.get("failed") == 1,
      (st, str(r)[:300]))
check("import_file reports ignored column",
      "bogus" in (import_msg.get("ignored_columns") or []), import_msg)
check("import_file reports row error",
      len(import_msg.get("errors") or []) == 1
      and import_msg["errors"][0].get("row") == 4, import_msg.get("errors"))

st, r = call("GET", "/api/resource/Note/" + quote(f"CSV Parity {csv_tag} A"), token=token)
check("imported row readable",
      st == 200 and r["data"]["amount"] == 10.5 and r["data"]["status"] == "Open",
      (st, str(r)[:300]))

st, r = call("POST", "/api/method/frappe.core.doctype.data_import.data_import.import_file",
             {"doctype": "Note", "content": "nonsense\nx\n"}, token=token)
check("import_file rejects unknown header", st == 400, (st, str(r)[:160]))

# ---------------- Workflow & bulk edit ----------------
st, r = call("GET", "/api/doctype/Invoice", token=token)
inv_def = r if isinstance(r, dict) else {}
if not any(f.get("fieldname") == "workflow_state" for f in inv_def.get("fields", [])):
    inv_def.setdefault("fields", []).append(
        {"fieldname": "workflow_state", "fieldtype": "Data", "label": "Workflow State"}
    )
    st, r = call("POST", "/api/doctype", inv_def, token=token)
    check("Invoice gains workflow_state field", st == 200, (st, str(r)[:200]))

for state_name in ("Draft WF", "Reviewed", "Approved"):
    call("POST", "/api/resource/" + quote("Workflow State"),
         {"workflow_state_name": state_name}, token=token)
for action_name in ("Review", "Approve"):
    call("POST", "/api/resource/" + quote("Workflow Action Master"),
         {"workflow_action_name": action_name}, token=token)

call("DELETE", "/api/resource/Workflow/Invoice%20Flow", token=token)
st, r = call("POST", "/api/resource/Workflow", {
    "workflow_name": "Invoice Flow",
    "document_type": "Invoice",
    "is_active": 1,
    "workflow_state_field": "workflow_state",
    "states": [
        {"state": "Draft WF", "doc_status": 0},
        {"state": "Reviewed", "doc_status": 0},
        {"state": "Approved", "doc_status": 1},
    ],
    "transitions": [
        {"state": "Draft WF", "action": "Review", "next_state": "Reviewed"},
        {"state": "Reviewed", "action": "Approve", "next_state": "Approved"},
    ],
}, token=token)
check("create workflow with transitions", st == 200, (st, str(r)[:300]))

st, r = call("POST", "/api/resource/Invoice", {"customer": "WF Co", "total": 10}, token=token)
wf_invoice = r.get("data", {}).get("name") if st == 200 else None
check("create workflow invoice", st == 200 and bool(wf_invoice), (st, str(r)[:200]))

st, r = call("GET", "/api/method/frappe.model.workflow.get_transitions?doctype=Invoice&docname="
             + quote(wf_invoice or ""), token=token)
wf_info = r.get("message", {}) if isinstance(r, dict) else {}
check("workflow starts in initial state",
      st == 200 and wf_info.get("state") == "Draft WF", (st, str(r)[:200]))
check("workflow offers Review",
      [a.get("action") for a in wf_info.get("actions", [])] == ["Review"], wf_info)

st, r = call("POST", "/api/method/frappe.model.workflow.apply_workflow", {
    "doctype": "Invoice", "docname": wf_invoice, "action": "Review",
}, token=token)
check("apply_workflow Review moves state",
      st == 200 and r.get("message", {}).get("workflow_state") == "Reviewed",
      (st, str(r)[:200]))

st, r = call("POST", "/api/method/frappe.model.workflow.apply_workflow", {
    "doctype": "Invoice", "docname": wf_invoice, "action": "Approve",
}, token=token)
check("apply_workflow Approve submits",
      st == 200 and r.get("message", {}).get("workflow_state") == "Approved"
      and r.get("message", {}).get("docstatus") == 1, (st, str(r)[:200]))

st, r = call("POST", "/api/method/frappe.model.workflow.apply_workflow", {
    "doctype": "Invoice", "docname": wf_invoice, "action": "Review",
}, token=token)
check("invalid workflow action is rejected", st == 400, (st, str(r)[:200]))

st, r = call("GET", "/api/method/frappe.model.workflow.get_transitions?doctype=Invoice&docname="
             + quote(wf_invoice or ""), token=low)
check("workflow transitions respect read permission", st == 403, (st, str(r)[:200]))

bulk_tag = uuid.uuid4().hex[:6]
bulk_names = []
for suffix in ("A", "B"):
    title = f"Bulk Note {bulk_tag} {suffix}"
    st, r = call("POST", "/api/resource/Note", {"title": title, "amount": 1}, token=token)
    if st == 200:
        bulk_names.append(title)
st, r = call("POST", "/api/method/frappe.client.bulk_update", {
    "doctype": "Note", "docnames": bulk_names, "fieldname": "amount", "value": 7,
}, token=token)
bulk = r.get("message", {}) if isinstance(r, dict) else {}
check("bulk_update reports updated rows",
      st == 200 and bulk.get("updated") == 2 and bulk.get("failed") == 0,
      (st, str(r)[:200]))
st, r = call("GET", "/api/resource/Note/" + quote(bulk_names[0]) if bulk_names else "/x",
             token=token)
check("bulk_update applied the value",
      bulk_names and st == 200 and float(r["data"]["amount"]) == 7, (st, str(r)[:200]))

st, r = call("POST", "/api/method/frappe.client.bulk_update", {
    "doctype": "Note", "docnames": ["missing-" + bulk_tag], "fieldname": "amount", "value": 1,
}, token=token)
check("bulk_update reports per-row errors",
      st == 200 and r.get("message", {}).get("failed") == 1, (st, str(r)[:200]))

# ---------------- Global search ----------------
st, r = call("GET", "/api/method/frappe.utils.global_search.search?text=" + quote("admin"), raw=False)
check("global search requires auth", st == 401, (st, str(r)[:200]))

st, r = call("GET", "/api/method/frappe.utils.global_search.search?text=", token=token)
check("global search empty text returns none", st == 200 and r.get("message") == [], (st, str(r)[:200]))

st, r = call("GET", "/api/method/frappe.utils.global_search.search?text=" + quote(cache_note), token=token)
hits = r.get("message") if isinstance(r.get("message"), list) else []
note_hit = next((h for h in hits if h.get("doctype") == "Note" and h.get("name") == cache_note), None)
check("global search finds record by name", st == 200 and note_hit is not None, (st, str(r)[:300]))
check("global search hit carries title/modified",
      bool(note_hit) and note_hit.get("title") == cache_note and bool(note_hit.get("modified")),
      note_hit)

st, r = call("GET", "/api/method/frappe.utils.global_search.search?text=" + quote(cache_note) + "&limit=1", token=token)
hits = r.get("message") if isinstance(r.get("message"), list) else []
check("global search honours limit", st == 200 and len(hits) <= 1, (st, len(hits)))

st, r = call("GET", "/api/method/frappe.utils.global_search.search?text=" + quote(cache_note), token=low)
hits = r.get("message") if isinstance(r.get("message"), list) else []
check("global search respects permissions",
      st == 200 and not any(h.get("doctype") == "Note" for h in hits), (st, str(r)[:300]))

search_name = "Parity Search Co " + uuid.uuid4().hex[:8]
st, r = call("POST", "/api/resource/Customer", {"customer_name": search_name}, token=token)
check("create customer for search", st == 200, (st, str(r)[:200]))
st, r = call("GET", "/api/method/frappe.utils.global_search.search?text=" + quote("Parity Search Co"), token=token)
hits = r.get("message") if isinstance(r.get("message"), list) else []
check("global search matches title field",
      st == 200 and any(h.get("doctype") == "Customer" and h.get("title") == search_name for h in hits),
      (st, str(r)[:300]))

# ---------------- Realtime SSE ----------------
st, r = call("GET", "/api/events", raw=True)
check("events endpoint requires auth", st == 401, (st, str(r)[:120]))

sse_events = []


def sse_listen():
    req = urllib.request.Request(
        BASE + "/api/events",
        headers={"Authorization": "Bearer " + token, "Accept": "text/event-stream"},
    )
    try:
        with urllib.request.urlopen(req, timeout=10) as resp:
            for raw in resp:
                line = raw.decode().strip()
                if line.startswith("data:"):
                    sse_events.append(line[5:].strip())
                    if len(sse_events) >= 30:
                        return
    except Exception as err:  # noqa: BLE001 - surfaced in the check detail
        sse_events.append("ERR:" + repr(err))


listener = threading.Thread(target=sse_listen, daemon=True)
listener.start()
time.sleep(0.8)
st, r = call(
    "PUT",
    "/api/resource/Note/" + quote(cache_note),
    {"title": "Cache Note realtime " + uuid.uuid4().hex[:6]},
    token=token,
)
check("note update for sse succeeds", st == 200, st)
listener.join(timeout=6)
payloads = [json.loads(raw) for raw in sse_events if raw.startswith("{")]
match = next(
    (
        p
        for p in payloads
        if p.get("doctype") == "Note"
        and p.get("name") == cache_note
        and p.get("action") == "update"
    ),
    None,
)
check("SSE delivers doc_update for mutation", match is not None, sse_events[:2])

# ---------------- Scheduler ----------------
sched_tag = uuid.uuid4().hex[:6]
sched_method = "script.sched_" + sched_tag
call("DELETE", "/api/resource/" + quote("Scheduled Job Type") + "/" + quote(sched_method), token=token)
st, r = call("POST", "/api/resource/" + quote("Server Script"), {
    "script_type": "API",
    "method_name": "sched_" + sched_tag,
    "script": f"function run(args) {{ return {{ ok: true, tag: '{sched_tag}' }}; }}",
    "disabled": 0,
}, token=token)
check("create script for scheduled job", st == 200, (st, str(r)[:200]))

st, r = call("POST", "/api/resource/" + quote("Scheduled Job Type"), {
    "method": sched_method, "cron_format": "*/5 * * * *", "stopped": 0,
}, token=token)
check("create scheduled job type", st == 200, (st, str(r)[:250]))

st, r = call("GET", "/api/resource/" + quote("Scheduled Job Type") + "?limit=1", token=low)
check("scheduled jobs are admin-only", st == 403, (st, str(r)[:150]))

st, r = call("POST", "/api/method/doktype.scheduler.run_job",
             {"scheduled_job_type": sched_method}, token=token)
run_msg = r.get("message", {}) if isinstance(r, dict) else {}
check("run_job succeeds",
      st == 200 and run_msg.get("status") == "Success" and bool(run_msg.get("next_execution")),
      (st, str(r)[:300]))

st, r = call("GET", "/api/resource/" + quote("Scheduled Job Log")
             + "?filters=" + quote(json.dumps([["scheduled_job_type", "=", sched_method]]))
             + "&limit=5", token=token)
logs = r.get("data", []) if st == 200 else []
check("job log recorded",
      st == 200 and len(logs) >= 1 and logs[0].get("status") == "Success",
      (st, str(r)[:250]))

st, r = call("POST", "/api/method/doktype.scheduler.run_job",
             {"scheduled_job_type": sched_method}, token=low)
check("run_job requires admin", st == 403, (st, str(r)[:150]))

bad_method = "doktype.unknown_" + sched_tag
call("DELETE", "/api/resource/" + quote("Scheduled Job Type") + "/" + quote(bad_method), token=token)
st, _ = call("POST", "/api/resource/" + quote("Scheduled Job Type"), {
    "method": bad_method, "cron_format": "0 0 1 1 *", "stopped": 0,
}, token=token)
st, r = call("POST", "/api/method/doktype.scheduler.run_job",
             {"scheduled_job_type": bad_method}, token=token)
check("unsupported job method is logged as error",
      st == 200 and r.get("message", {}).get("status") == "Error", (st, str(r)[:250]))

for job in (sched_method, bad_method):
    call("DELETE", "/api/resource/" + quote("Scheduled Job Type") + "/" + quote(job), token=token)
st, r = call("GET", "/api/resource/" + quote("Server Script") + "?filters="
             + quote(json.dumps([["method_name", "=", "sched_" + sched_tag]]))
             + "&limit=5", token=token)
for row in r.get("data", []) if st == 200 else []:
    call("DELETE", "/api/resource/" + quote("Server Script") + "/" + quote(row.get("name")), token=token)

# ---------------- Persistent queue ----------------
queue_tag = uuid.uuid4().hex[:6]
qscript = "qecho_" + queue_tag
st, r = call("POST", "/api/resource/" + quote("Server Script"), {
    "script_type": "API",
    "method_name": qscript,
    "script": "function run(args) { return { echo: args.ping || null }; }",
    "disabled": 0,
}, token=token)
st, r = call("POST", "/api/method/doktype.queue.enqueue", {
    "method": "script." + qscript, "args": {"ping": "pong"}, "max_retries": 2, "delay": 3600,
}, token=token)
qjob = r.get("message", {}).get("name") if isinstance(r, dict) else None
check("enqueue creates a queued job",
      st == 200 and r.get("message", {}).get("status") == "queued" and bool(qjob),
      (st, str(r)[:250]))

st, r = call("GET", "/api/resource/" + quote("RQ Job") + "?limit=1", token=low)
check("queue jobs are admin-only", st == 403, (st, str(r)[:150]))

st, r = call("POST", "/api/method/doktype.queue.run_job", {"job": qjob}, token=token)
qmsg = r.get("message", {}) if isinstance(r, dict) else {}
check("queue job runs with args",
      st == 200 and qmsg.get("status") == "finished"
      and (qmsg.get("result") or {}).get("echo") == "pong", (st, str(r)[:300]))

st, r = call("POST", "/api/method/doktype.queue.run_job", {"job": qjob}, token=low)
check("run queue job requires admin", st == 403, (st, str(r)[:150]))

st, r = call("POST", "/api/method/doktype.queue.enqueue", {
    "method": "doktype.nope_" + queue_tag, "max_retries": 2, "delay": 3600,
}, token=token)
qbad = r.get("message", {}).get("name") if isinstance(r, dict) else None
st, r = call("POST", "/api/method/doktype.queue.run_job", {"job": qbad}, token=token)
first = r.get("message", {}) if isinstance(r, dict) else {}
check("failed queue job schedules a retry",
      st == 200 and first.get("status") == "queued" and first.get("retry_count") == 1
      and bool(first.get("next_run")), (st, str(r)[:300]))
st, r = call("POST", "/api/method/doktype.queue.run_job", {"job": qbad}, token=token)
second = r.get("message", {}) if isinstance(r, dict) else {}
check("queue job fails after max retries",
      st == 200 and second.get("status") == "failed" and second.get("retry_count") == 2,
      (st, str(r)[:300]))
st, r = call("GET", "/api/resource/" + quote("RQ Job") + "/" + quote(qbad or "x"), token=token)
check("failed queue job keeps the error",
      st == 200 and "Unsupported" in (r.get("data", {}).get("last_error") or ""),
      (st, str(r)[:250]))

for job in (qjob, qbad):
    if job:
        call("DELETE", "/api/resource/" + quote("RQ Job") + "/" + quote(job), token=token)
st, r = call("GET", "/api/resource/" + quote("Server Script") + "?filters="
             + quote(json.dumps([["method_name", "=", qscript]])) + "&limit=5", token=token)
for row in r.get("data", []) if st == 200 else []:
    call("DELETE", "/api/resource/" + quote("Server Script") + "/" + quote(row.get("name")), token=token)

# ---------------- Email queue ----------------
email_tag = uuid.uuid4().hex[:6]
st, r = call("POST", "/api/method/doktype.email.enqueue", {
    "recipients": "ops@example.com",
    "subject": "Parity " + email_tag,
    "message": "Hello " + email_tag,
    "send_after": "2099-01-01 00:00:00",
}, token=token)
mail = r.get("message", {}).get("name") if isinstance(r, dict) else None
check("email enqueue creates a queued email",
      st == 200 and r.get("message", {}).get("status") == "Not Sent" and bool(mail),
      (st, str(r)[:250]))

st, r = call("GET", "/api/resource/" + quote("Email Queue") + "?limit=1", token=low)
check("email queue is admin-only", st == 403, (st, str(r)[:150]))

st, r = call("POST", "/api/method/doktype.email.send", {"name": mail}, token=token)
check("email send marks it Sent",
      st == 200 and r.get("message", {}).get("status") == "Sent", (st, str(r)[:250]))

outbox_dir = os.environ.get("DOKTYPE_MAIL_DIR", "mail-outbox")
eml = os.path.join(outbox_dir, f"{mail}.eml")
if not os.path.isfile(eml):
    # The email-parity slice names outbox files
    # "<queue-name>-<sanitized-recipient>.eml" (per-recipient sends).
    import glob as _glob
    _matches = sorted(_glob.glob(os.path.join(outbox_dir, f"{mail}*.eml")))
    eml = _matches[0] if _matches else eml
note = open(eml, encoding="utf-8").read() if os.path.isfile(eml) else ""
check("email written to the outbox",
      "Parity " + email_tag in note and "To: ops@example.com" in note, eml)

st, r = call("POST", "/api/method/doktype.email.enqueue", {
    "recipients": "batch@example.com",
    "subject": "Batch " + email_tag,
    "message": "Due now " + email_tag,
}, token=token)
mail2 = r.get("message", {}).get("name") if isinstance(r, dict) else None
st, r = call("POST", "/api/method/frappe.email.queue.flush", token=token)
flush_msg = r.get("message", {}) if isinstance(r, dict) else {}
st2, r2 = call("GET", "/api/resource/" + quote("Email Queue") + "/" + quote(mail2 or "x"), token=token)
mail2_sent = st2 == 200 and r2.get("data", {}).get("status") == "Sent"
check("email flush sends due mail",
      st == 200 and (flush_msg.get("sent", 0) >= 1 or mail2_sent), (st, str(r)[:250]))
check("flushed email is Sent", mail2_sent, (st2, str(r2)[:250]))

for doc in (mail, mail2):
    if doc:
        call("DELETE", "/api/resource/" + quote("Email Queue") + "/" + quote(doc), token=token)

# ---------------- Notification emails ----------------
st, r = call("POST", "/api/resource/Note", {
    "title": "Notify " + email_tag,
    "content": "assignment target",
}, token=token)
note_name = r.get("data", {}).get("name") if isinstance(r, dict) else None
st, r = call("POST", "/api/method/frappe.desk.form.assign_to.add", {
    "doctype": "Note",
    "name": note_name,
    "assign_to": "low@example.com",
    "description": "Please review " + email_tag,
}, token=token)
assign_ok = st == 200 and bool(r.get("message"))
st, r = call("POST", "/api/resource/Comment", {
    "reference_doctype": "Note",
    "reference_name": note_name,
    "content": "ping @low@example.com about " + email_tag,
}, token=token)
mention_ok = st == 200
st, r = call("GET", "/api/resource/" + quote("Email Queue") + "?limit=200", token=token)
rows = r.get("data", []) if isinstance(r, dict) else []


def _recipients_of(row):
    # Structured Email Queue Recipient child rows (email-parity shape):
    # list projections omit child tables, so resolve via a single GET.
    if isinstance(row.get("recipients"), list):
        return [c.get("recipient") for c in row["recipients"] if isinstance(c, dict)]
    if isinstance(row.get("recipients"), str):
        return [row["recipients"]]
    st2, r2 = call("GET", "/api/resource/" + quote("Email Queue") + "/" + quote(row.get("name") or "x"), token=token)
    doc = r2.get("data", {}) if isinstance(r2, dict) else {}
    if isinstance(doc.get("recipients"), list):
        return [c.get("recipient") for c in doc["recipients"] if isinstance(c, dict)]
    if isinstance(doc.get("recipients_text"), str):
        return doc["recipients_text"].split(",")
    return []


assign_mail = [row for row in rows
               if "low@example.com" in _recipients_of(row)
               and "Assignment: Note " + (note_name or "") == (row.get("subject") or "")]
mention_mail = [row for row in rows
                if "low@example.com" in _recipients_of(row)
                and "Mentioned in Note " + (note_name or "") == (row.get("subject") or "")]
check("assignment enqueues a notification email",
      assign_ok and len(assign_mail) == 1, (st, str(r)[:250]))
check("mention enqueues a notification email",
      mention_ok and len(mention_mail) == 1, (st, str(r)[:250]))
check("notification email references the document",
      bool(assign_mail) and assign_mail[0].get("reference_name") == note_name,
      str(assign_mail)[:250])

st, r = call("GET", "/api/resource/" + quote("ToDo") +
             "?filters=" + quote(json.dumps([["reference_name", "=", note_name]])) +
             "&limit=20", token=token)
todos = r.get("data", []) if isinstance(r, dict) else []
for row in todos:
    call("DELETE", "/api/resource/" + quote("ToDo") + "/" + quote(row["name"]), token=token)
for row in rows:
    if row.get("reference_name") == note_name:
        call("DELETE", "/api/resource/" + quote("Email Queue") + "/" + quote(row["name"]), token=token)
st, r = call("GET", "/api/resource/" + quote("Comment") +
             "?filters=" + quote(json.dumps([["reference_name", "=", note_name]])) +
             "&limit=50", token=token)
for row in (r.get("data", []) if isinstance(r, dict) else []):
    call("DELETE", "/api/resource/" + quote("Comment") + "/" + quote(row["name"]), token=token)
if note_name:
    call("DELETE", "/api/resource/Note/" + quote(note_name), token=token)

# ---------------- Query reports ----------------
st, r = call("POST", "/api/resource/Note", {
    "title": "Report seed " + email_tag,
}, token=token)
seed_note = r.get("data", {}).get("name") if isinstance(r, dict) else None
report_name = "Parity Notes " + email_tag
st, r = call("POST", "/api/resource/Report", {
    "report_name": report_name,
    "ref_doctype": "Note",
    "query": 'SELECT name, title FROM "tabNote" ORDER BY creation DESC LIMIT 5',
}, token=token)
check("query report created", st == 200 and r.get("data", {}).get("name") == report_name,
      (st, str(r)[:200]))

st, r = call("POST", "/api/method/frappe.desk.query_report.run",
             {"report_name": report_name}, token=token)
msg = r.get("message", {}) if isinstance(r, dict) else {}
cols = [c.get("fieldname") for c in msg.get("columns", [])]
rows = msg.get("result", [])
hit = [row for row in rows if row.get("name") == seed_note]
check("query report runs",
      st == 200 and cols == ["name", "title"] and bool(hit), (st, str(r)[:250]))
check("query report returns typed rows",
      bool(hit) and hit[0].get("title") == "Report seed " + email_tag, str(hit)[:200])

st, r = call("POST", "/api/method/frappe.desk.query_report.run",
             {"report_name": report_name}, token=low)
denied_st = st
# Frappe gate: the report DocPerm bit on ref_doctype is required (no read
# fallback) — grant it, then the same low user can run the report.
st, r = call("GET", "/api/doctype/Note", token=token)
note_dt = r.get("data", r) if isinstance(r, dict) else {}
note_dt["permissions"] = (note_dt.get("permissions") or []) + [{"role": "All", "read": 1, "report": 1}]
call("POST", "/api/doctype", note_dt, token=token)
st, r = call("POST", "/api/method/frappe.desk.query_report.run",
             {"report_name": report_name}, token=low)
check("query report readable by low user", denied_st == 403 and st == 200, (denied_st, st, str(r)[:150]))

st, _ = call("POST", "/api/resource/Report", {
    "report_name": "Bad " + email_tag,
    "query": "DELETE FROM \"tabNote\"",
}, token=token)
bad_name = "Bad " + email_tag
st, r = call("POST", "/api/method/frappe.desk.query_report.run",
             {"report_name": bad_name}, token=token)
check("non-select report rejected", st == 400, (st, str(r)[:150]))

st, r = call("POST", "/api/resource/Report", {
    "report_name": "Off " + email_tag,
    "query": "SELECT 1 AS one",
    "disabled": 1,
}, token=token)
st, r = call("POST", "/api/method/frappe.desk.query_report.run",
             {"report_name": "Off " + email_tag}, token=token)
check("disabled report rejected", st == 400, (st, str(r)[:150]))

st, r = call("POST", "/api/resource/Report", {
    "report_name": "Low " + email_tag,
    "query": "SELECT 1 AS one",
}, token=low)
check("report creation is admin-only", st == 403, (st, str(r)[:150]))

for name in (report_name, bad_name, "Off " + email_tag):
    call("DELETE", "/api/resource/Report/" + quote(name), token=token)
if seed_note:
    call("DELETE", "/api/resource/Note/" + quote(seed_note), token=token)

# ---------------- Print Format builder ----------------
pf_name = "PF " + email_tag
st, r = call("POST", "/api/resource/" + quote("Print Format"), {
    "format_name": pf_name,
    "doc_type": "Note",
    "template": "#text(size: 14pt)[Custom format for #field_title]",
}, token=token)
check("print format created", st == 200 and r.get("data", {}).get("name") == pf_name,
      (st, str(r)[:200]))

st, body = call("GET",
                "/api/method/frappe.utils.print_format.download_pdf?doctype=Note&name="
                + quote(pdf_note) + "&print_format=" + quote(pf_name),
                token=token, raw=True)
check("print format renders pdf", st == 200 and body[:5] == b"%PDF-", (st, str(body)[:80]))

st, body = call("GET",
                "/api/method/frappe.utils.print_format.download_pdf?doctype=Note&name="
                + quote(pdf_note) + "&format=" + quote(pf_name),
                token=token, raw=True)
check("print format accepts frappe 'format' arg", st == 200 and body[:5] == b"%PDF-",
      (st, str(body)[:80]))

st, r = call("PUT", "/api/resource/" + quote("Print Format") + "/" + quote(pf_name),
             {"disabled": 1}, token=token)
st, r = call("GET",
             "/api/method/frappe.utils.print_format.download_pdf?doctype=Note&name="
             + quote(pdf_note) + "&print_format=" + quote(pf_name), token=token)
check("disabled print format rejected", st == 400, (st, str(r)[:150]))

st, r = call("POST", "/api/resource/" + quote("Print Format"), {
    "format_name": "PF Mismatch " + email_tag,
    "doc_type": "ToDo",
    "template": "#text[Mismatch]",
}, token=token)
st, r = call("GET",
             "/api/method/frappe.utils.print_format.download_pdf?doctype=Note&name="
             + quote(pdf_note) + "&print_format=" + quote("PF Mismatch " + email_tag),
             token=token)
check("mismatched print format rejected", st == 400, (st, str(r)[:150]))

st, r = call("GET",
             "/api/method/frappe.utils.print_format.download_pdf?doctype=Note&name="
             + quote(pdf_note) + "&print_format=" + quote("Missing " + email_tag),
             token=token)
check("unknown print format is 404", st == 404, (st, str(r)[:150]))

st, r = call("POST", "/api/resource/" + quote("Print Format"), {
    "format_name": "PF Low " + email_tag,
    "doc_type": "Note",
    "template": "#text[Low]",
}, token=low)
check("print format creation is admin-only", st == 403, (st, str(r)[:150]))

for name in (pf_name, "PF Mismatch " + email_tag):
    call("DELETE", "/api/resource/" + quote("Print Format") + "/" + quote(name), token=token)
if pdf_note:
    call("DELETE", "/api/resource/Note/" + quote(pdf_note), token=token)

# ---------------- Saved list filters ----------------
filter_note_a = "SavedFilter A " + email_tag
filter_note_b = "SavedFilter B " + email_tag
for title in (filter_note_a, filter_note_b):
    call("POST", "/api/resource/Note", {"title": title}, token=token)

one_filter = [["title", "=", filter_note_a]]
st, r = call("POST", "/api/method/frappe.desk.listview.save_filter",
             {"doctype": "Note", "filters": json.dumps(one_filter), "filter_name": "Only A"},
             token=token)
admin_filter = r.get("message", {}).get("name", "") if isinstance(r, dict) else ""
check("saved filter created", st == 200 and admin_filter
      and r["message"].get("filter_name") == "Only A", (st, str(r)[:200]))

st, r = call("GET", "/api/method/frappe.desk.listview.get_saved_filters?doctype="
             + quote("Note"), token=token)
names = [f.get("name") for f in r.get("message", [])] if isinstance(r, dict) else []
check("saved filter listed for owner", st == 200 and admin_filter in names, (st, str(r)[:200]))

st, r = call("GET", "/api/method/frappe.desk.listview.get_saved_filters?doctype="
             + quote("Note"), token=low_tok)
names_low = [f.get("name") for f in r.get("message", [])] if isinstance(r, dict) else []
check("saved filters are owner-scoped", st == 200 and admin_filter not in names_low,
      (st, str(r)[:200]))

st, r = call("GET", "/api/resource/Note?filters=" + quote(json.dumps(one_filter)), token=token)
rows = r.get("data", []) if isinstance(r, dict) else []
check("saved filter applies to list query",
      st == 200 and [row.get("name") for row in rows] and all(row.get("title") == filter_note_a for row in rows),
      (st, str(r)[:250]))

st, r = call("POST", "/api/method/frappe.desk.listview.save_filter",
             {"doctype": "Note", "filters": json.dumps(one_filter), "filter_name": "Low A"},
             token=low_tok)
low_filter = r.get("message", {}).get("name", "") if isinstance(r, dict) else ""
check("low user saves own filter", st == 200 and bool(low_filter), (st, str(r)[:200]))

st, r = call("POST", "/api/method/frappe.desk.listview.save_filter",
             {"doctype": "Nope", "filters": json.dumps([])}, token=token)
check("saved filter rejects unknown doctype", st == 400, (st, str(r)[:150]))

st, r = call("POST", "/api/method/frappe.desk.listview.save_filter",
             {"doctype": "Note", "filters": json.dumps({"bad": True})}, token=token)
check("saved filter rejects non-array filters", st == 400, (st, str(r)[:150]))

st, r = call("POST", "/api/method/frappe.desk.listview.delete_filter",
             {"name": admin_filter}, token=low_tok)
check("low user cannot delete another user's filter", st in (403, 404), (st, str(r)[:150]))

st, r = call("POST", "/api/method/frappe.desk.listview.delete_filter",
             {"name": low_filter}, token=low_tok)
check("owner deletes own filter", st == 200, (st, str(r)[:150]))

if admin_filter:
    call("POST", "/api/method/frappe.desk.listview.delete_filter",
         {"name": admin_filter}, token=token)
for title in (filter_note_a, filter_note_b):
    call("DELETE", "/api/resource/Note/" + quote(title), token=token)

# ---------------- Activity / Access / Error logs ----------------
st, r = call("GET", "/api/resource/" + quote("Access Log") + "?fields="
             + quote(json.dumps(["name", "login_status"])), token=token)
access_rows = r.get("data", []) if isinstance(r, dict) else []
check("access log records login", st == 200 and any(
    row.get("login_status") == "Success" for row in access_rows), (st, str(r)[:200]))

st, r = call("POST", "/api/resource/Note", {"title": "Audit note"}, token=token)
audit_note = r.get("data", {}).get("name", "") if isinstance(r, dict) else ""
check("note created for audit trail", st == 200 and bool(audit_note), (st, str(r)[:160]))

st, r = call("GET", "/api/resource/" + quote("Activity Log") + "?fields="
             + quote(json.dumps(["name", "action", "reference_name"]))
             + "&filters=" + quote(json.dumps([["reference_name", "=", audit_note]])), token=token)
activity_rows = r.get("data", []) if isinstance(r, dict) else []
check("activity log records create", st == 200 and any(
    row.get("action") == "Create" for row in activity_rows), (st, str(r)[:220]))

st, r = call("POST", "/api/method/frappe.utils.log_error",
             {"message": "parity boom", "method": "parity"}, token=token)
check("log_error method succeeds", st == 200, (st, str(r)[:150]))

st, r = call("GET", "/api/resource/" + quote("Error Log") + "?fields="
             + quote(json.dumps(["name", "method", "error"]))
             + "&filters=" + quote(json.dumps([["method", "=", "parity"]])), token=token)
error_rows = r.get("data", []) if isinstance(r, dict) else []
check("error log recorded", st == 200 and any(
    row.get("error") == "parity boom" for row in error_rows), (st, str(r)[:220]))

if audit_note:
    call("DELETE", "/api/resource/Note/" + quote(audit_note), token=token)

# ---------------- Desk static ----------------
st, body = call("GET", "/admin/", raw=True)
check("desk serves html", st == 200 and b"<div id=\"app\"" in body, st)
st, r = call("GET", "/admin/api/resource/Note?limit=1", token=token)
check("desk api alias works", st == 200, (st, str(r)[:200]))
st, r = call("GET", "/admin/api/events", raw=True)
check("desk events alias requires auth", st == 401, (st, str(r)[:120]))

failures = [r for r in results if not r[1]]
print()
print(f"{len(results) - len(failures)}/{len(results)} checks passed")
if failures:
    print("FAILED:")
    for name, _, detail in failures:
        print(" -", name, "|", detail)
    raise SystemExit(1)
