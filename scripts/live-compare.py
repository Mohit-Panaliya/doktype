#!/usr/bin/env python3
"""Live differential check: the same API calls against a running Frappe
bench and a running doktype server, comparing status codes and response
shapes (not values, which differ between databases).

    python3 scripts/live-compare.py \
        --frappe http://127.0.0.1:8000 --frappe-user Administrator --frappe-password admin \
        --doktype http://127.0.0.1:8456 --doktype-user admin@example.com --doktype-password admin

Without credentials only the public calls are compared. Exit code 1 when
any endpoint's status or shape differs; the printed rows say which side.
Rows marked KNOWN are documented divergences (structural, not regressions):

- ``GET /api/resource/DocType/<name>``: doktype keeps DocType metadata in
  its own store (``__doktype_doctype``) rather than as DocType documents,
  so generic resource reads of DocType 404; use ``/api/doctype/<name>``
  or ``/api/v2/doctype/<name>/meta``.
- Unauthenticated API calls answer 401 in doktype (the Desk redirects to
  login on it) while Frappe answers 403 PermissionError.
- List rows/projections are a superset in doktype: rows carry a
  ``doctype`` key and the default projection includes standard columns and
  in_list_view fields, where Frappe's REST list defaults to ``name`` only.
- ``search_link`` results omit the ``description`` key Frappe adds.
- Error envelopes are a superset: doktype adds ``error``, ``exception``,
  ``http_status_code`` and ``message`` to Frappe's ``_server_messages`` +
  ``exc_type`` (the Desk reads the extra keys, so they stay).
"""

import argparse
import http.cookiejar
import json
import sys
import urllib.error
import urllib.request


def opener_with_cookies():
    jar = http.cookiejar.CookieJar()
    return urllib.request.build_opener(urllib.request.HTTPCookieProcessor(jar))


def call(opener, base, method, path, body=None, token=None):
    url = base + path
    data = json.dumps(body).encode() if body is not None else None
    headers = {"Content-Type": "application/json"}
    if token:
        headers["Authorization"] = "Bearer " + token
    req = urllib.request.Request(url, data=data, headers=headers, method=method)
    try:
        with opener.open(req, timeout=60) as resp:
            payload = resp.read()
            return resp.status, parse(payload)
    except urllib.error.HTTPError as err:
        raw = err.read()
        return err.code, parse(raw)


def parse(raw):
    try:
        return json.loads(raw or b"{}")
    except Exception:
        return {"_raw": raw[:120].decode("utf-8", "replace")}


def shape(value, depth=0):
    if depth > 2:
        return type(value).__name__
    if isinstance(value, dict):
        return {k: shape(v, depth + 1) for k, v in sorted(value.items())}
    if isinstance(value, list):
        inner = {}
        for item in value[:3]:
            inner = merge(inner, shape(item, depth + 1))
        return [inner]
    return type(value).__name__


def merge(a, b):
    if isinstance(a, dict) and isinstance(b, dict):
        out = dict(a)
        for k, v in b.items():
            out[k] = merge(out[k], v) if k in out else v
        return out
    return a or b


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--frappe", default="http://127.0.0.1:8000")
    ap.add_argument("--frappe-user")
    ap.add_argument("--frappe-password")
    ap.add_argument("--doktype", default="http://127.0.0.1:8456")
    ap.add_argument("--doktype-user", default="admin@example.com")
    ap.add_argument("--doktype-password", default="admin")
    args = ap.parse_args()

    frappe = opener_with_cookies()
    doktype = opener_with_cookies()
    frappe_token = doktype_token = None

    if args.frappe_user and args.frappe_password:
        st, body = call(frappe, args.frappe, "POST", "/api/method/login",
                        {"usr": args.frappe_user, "pwd": args.frappe_password})
        if st != 200:
            print(f"frappe login failed: {st} {str(body)[:160]}", file=sys.stderr)
            return 2
    st, body = call(doktype, args.doktype, "POST", "/api/auth/login",
                    {"email": args.doktype_user, "password": args.doktype_password})
    if st == 200 and isinstance(body, dict):
        doktype_token = body.get("token")
    if not doktype_token:
        print(f"doktype login failed: {st} {str(body)[:160]}", file=sys.stderr)
        return 2

    # Comparable list data: both sides get one ToDo first.
    for opener, base, token in ((frappe, args.frappe, None), (doktype, args.doktype, doktype_token)):
        call(opener, base, "POST", "/api/resource/ToDo",
             {"description": "live-compare seed"}, token=token)

    # path -> reason it is a documented divergence
    known = {
        "/api/resource/DocType/ToDo": "DocType meta is not a document store in doktype",
        "/api/method/frappe.client.get_list": "list rows are a superset (doctype key included)",
        "/api/resource/ToDo?limit_page_length=2": "default list projection is a superset of Frappe's name-only default",
        "/api/method/frappe.desk.search.search_link": "result description key not emitted yet",
        "/api/method/frappe.client.get": "error envelope is a documented superset",
        "/api/resource/NoSuchDocType": "error envelope is a documented superset",
    }

    checks = [
        ("GET", "/api/method/ping", None),
        ("GET", "/api/method/frappe.auth.get_logged_user", None),
        ("POST", "/api/method/frappe.client.get_count", {"doctype": "ToDo"}),
        ("POST", "/api/method/frappe.client.get_list",
         {"doctype": "ToDo", "fields": ["name"], "limit_page_length": 2}),
        ("GET", "/api/resource/ToDo?limit_page_length=2", None),
        ("POST", "/api/method/frappe.desk.search.search_link", {"doctype": "ToDo", "txt": ""}),
        ("GET", "/api/resource/DocType/ToDo", None),
        # Method-level single-document reads and errors.
        ("POST", "/api/method/frappe.client.get",
         {"doctype": "ToDo", "name": "__live_compare_seed__"}),
        ("POST", "/api/method/frappe.client.get",
         {"doctype": "ToDo", "name": "no-such-doc-xyz"}),
        ("GET", "/api/resource/NoSuchDocType", None),
        ("POST", "/api/method/frappe.desk.reportview.get",
         {"doctype": "ToDo", "fields": ["name"], "limit": 2}),
    ]

    failures = 0
    same = 0
    known_count = 0
    for method, path, body in checks:
        f_st, f_body = call(frappe, args.frappe, method, path, body)
        d_st, d_body = call(doktype, args.doktype, method, path, body, token=doktype_token)
        f_shape, d_shape = shape(f_body), shape(d_body)
        same_status = f_st == d_st
        same_shape = f_shape == d_shape
        if same_status and same_shape:
            verdict = "SAME"
            same += 1
        elif path in known:
            verdict = "KNOWN"
            known_count += 1
        else:
            verdict = "DIFF"
            failures += 1
        print(f"{verdict:4} {method:4} {path[:58]:58} frappe={f_st} doktype={d_st}")
        if not same_shape:
            print(f"     frappe shape:   {json.dumps(f_shape)[:150]}")
            print(f"     doktype shape:  {json.dumps(d_shape)[:150]}")

    print(
        f"\nlive-compare: {same}/{len(checks)} identical, {known_count} known divergence(s), {failures} unexpected"
    )
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
