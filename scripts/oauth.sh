#!/usr/bin/env bash
# OAuth2 provider: authorization_code (authorize -> code -> token),
# client_credentials, refresh rotation + revocation, userinfo.
#
#   bash scripts/oauth.sh
set -uo pipefail
cd "$(dirname "$0")/.."
PORT=${PORT:-8484}
PY=${PYTHON:-$(command -v python3 || command -v python)}
BIN=${DOKTYPE_BIN:-}
if [ -z "$BIN" ]; then
  for candidate in target/debug/doktype-cli.exe target/debug/doktype-cli; do
    [ -x "$candidate" ] && BIN=$candidate && break
  done
fi
[ -n "$BIN" ] && [ -x "$BIN" ] || { echo "FAIL oauth | binary missing"; exit 1; }

WORK=target/oauth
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
import base64, json, sys, urllib.error, urllib.parse, urllib.request

port = sys.argv[1]
base = f"http://127.0.0.1:{port}"
failures = []

class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None

def request(method, path, body=None, token=None, basic=None, form=None, follow=False):
    headers = {}
    data = None
    if form is not None:
        data = urllib.parse.urlencode(form).encode()
        headers["Content-Type"] = "application/x-www-form-urlencoded"
    elif body is not None:
        data = json.dumps(body).encode()
        headers["Content-Type"] = "application/json"
    if token:
        headers["Authorization"] = "Bearer " + token
    if basic:
        headers["Authorization"] = "Basic " + base64.b64encode(basic.encode()).decode()
    req = urllib.request.Request(base + path, data=data, headers=headers, method=method)
    opener = urllib.request.build_opener() if follow else urllib.request.build_opener(NoRedirect)
    try:
        with opener.open(req) as resp:
            raw = resp.read().decode("utf-8", "replace")
            try:
                return resp.status, dict(resp.headers), json.loads(raw) if raw else {}
            except Exception:
                return resp.status, dict(resp.headers), {"raw": raw[:200]}
    except urllib.error.HTTPError as err:
        raw = err.read().decode("utf-8", "replace")
        try:
            return err.code, dict(err.headers), json.loads(raw) if raw else {}
        except Exception:
            return err.code, dict(err.headers), {"raw": raw[:300]}

def check(name, cond, detail=""):
    print(("PASS " if cond else "FAIL ") + name + ("" if cond else f"  <- {detail}"))
    if not cond:
        failures.append(name)

st, _, body = request("POST", "/api/auth/login", body={"email": "admin@example.com", "password": "admin"})
token = body.get("token") if st == 200 else None
check("login admin", bool(token), f"{st} {str(body)[:160]}")
if not token:
    sys.exit(1)

st, _, body = request("POST", "/api/resource/OAuth%20Client", token=token, body={
    "app_name": "Test App", "client_id": "test-client", "client_secret": "s3cr3t-value",
    "user": "admin@example.com", "redirect_uris": "http://localhost:9999/callback",
    "default_redirect_uri": "http://localhost:9999/callback", "scopes": "all",
})
check("OAuth Client created", st in (200, 201), f"{st} {str(body)[:250]}")

# authorize (signed-in session bearer) -> redirect with code
qs = urllib.parse.urlencode({
    "client_id": "test-client", "response_type": "code",
    "redirect_uri": "http://localhost:9999/callback", "state": "xyz",
})
st, headers, body = request("GET", f"/oauth2/authorize?{qs}", token=token)
loc = headers.get("location", "")
code = urllib.parse.parse_qs(urllib.parse.urlparse(loc).query).get("code", [""])[0]
check("authorize redirects with a code", st == 302 and code and "state=xyz" in loc, f"{st} {loc}")

# exchange code (form-encoded, Basic client auth)
basic = "test-client:s3cr3t-value"
st, _, body = request("POST", "/oauth2/token", basic=basic, form={
    "grant_type": "authorization_code", "code": code,
    "redirect_uri": "http://localhost:9999/callback",
})
access, refresh = body.get("access_token", ""), body.get("refresh_token", "")
check("code exchange issues tokens", st == 200 and access and refresh, f"{st} {str(body)[:250]}")

# code is single-use
st, _, body = request("POST", "/oauth2/token", basic=basic, form={
    "grant_type": "authorization_code", "code": code,
    "redirect_uri": "http://localhost:9999/callback",
})
check("code cannot be reused", st == 400, f"{st} {str(body)[:200]}")

# userinfo with the access token
st, _, body = request("GET", "/oauth2/userinfo", token=access)
check("userinfo returns the user", st == 200 and body.get("email") == "admin@example.com", f"{st} {str(body)[:200]}")

# refresh rotation: old refresh dies, new one works
st, _, body = request("POST", "/oauth2/token", basic=basic, form={
    "grant_type": "refresh_token", "refresh_token": refresh,
})
access2, refresh2 = body.get("access_token", ""), body.get("refresh_token", "")
check("refresh rotates", st == 200 and access2 and refresh2 and refresh2 != refresh, f"{st} {str(body)[:200]}")
st, _, body = request("POST", "/oauth2/token", basic=basic, form={
    "grant_type": "refresh_token", "refresh_token": refresh,
})
check("old refresh token is dead", st == 400, f"{st} {str(body)[:200]}")

# client_credentials against the client's user
st, _, body = request("POST", "/oauth2/token", basic=basic, form={"grant_type": "client_credentials"})
check("client_credentials issues a token", st == 200 and bool(body.get("access_token")), f"{st} {str(body)[:200]}")

# wrong secret rejected
st, _, body = request("POST", "/oauth2/token", basic="test-client:wrong", form={"grant_type": "client_credentials"})
check("wrong client secret rejected", st == 401, f"{st} {str(body)[:200]}")

# revoke the rotated refresh token, then it must fail
st, _, _ = request("POST", "/oauth2/revoke", basic=basic, form={"token": refresh2})
check("revoke accepted", st == 200, st)
st, _, body = request("POST", "/oauth2/token", basic=basic, form={
    "grant_type": "refresh_token", "refresh_token": refresh2,
})
check("revoked refresh token fails", st == 400, f"{st} {str(body)[:200]}")

# unregistered redirect_uri refused at authorize time
qs = urllib.parse.urlencode({
    "client_id": "test-client", "response_type": "code",
    "redirect_uri": "http://evil.example/cb",
})
st, _, body = request("GET", f"/oauth2/authorize?{qs}", token=token)
check("unregistered redirect_uri refused", st == 400, f"{st} {str(body)[:200]}")

# --- PKCE (S256) ------------------------------------------------------------
import hashlib
verifier = "test-verifier-0123456789-abcdefghijklmnopqrstuvwxyz"
challenge = base64.urlsafe_b64encode(hashlib.sha256(verifier.encode()).digest()).decode().rstrip("=")
qs = urllib.parse.urlencode({
    "client_id": "test-client", "response_type": "code",
    "redirect_uri": "http://localhost:9999/callback",
    "code_challenge": challenge, "code_challenge_method": "S256",
})
st, headers, _ = request("GET", f"/oauth2/authorize?{qs}", token=token)
pkce_code = urllib.parse.parse_qs(urllib.parse.urlparse(headers.get("location", "")).query).get("code", [""])[0]
check("PKCE authorize issues a code", st == 302 and bool(pkce_code), f"{st} {headers.get('location','')}")

st, _, body = request("POST", "/oauth2/token", basic=basic, form={
    "grant_type": "authorization_code", "code": pkce_code,
    "redirect_uri": "http://localhost:9999/callback"})
check("token without code_verifier refused", st == 400, f"{st} {str(body)[:200]}")

st, _, body = request("POST", "/oauth2/token", basic=basic, form={
    "grant_type": "authorization_code", "code": pkce_code,
    "redirect_uri": "http://localhost:9999/callback", "code_verifier": "wrong-verifier"})
check("token with wrong code_verifier refused", st == 400, f"{st} {str(body)[:200]}")

st, _, body = request("POST", "/oauth2/token", basic=basic, form={
    "grant_type": "authorization_code", "code": pkce_code,
    "redirect_uri": "http://localhost:9999/callback", "code_verifier": verifier})
check("token with correct S256 verifier succeeds", st == 200 and bool(body.get("access_token")), f"{st} {str(body)[:200]}")

# --- implicit grant ---------------------------------------------------------
st, _, body = request("POST", "/api/resource/OAuth%20Client", token=token, body={
    "app_name": "Implicit App", "client_id": "implicit-client", "client_secret": "imp-secret",
    "grant_type": "Implicit", "response_type": "Token",
    "redirect_uris": "http://localhost:9999/implicit", "scopes": "all"})
check("implicit OAuth Client created", st in (200, 201), f"{st} {str(body)[:250]}")

qs = urllib.parse.urlencode({
    "client_id": "implicit-client", "response_type": "token",
    "redirect_uri": "http://localhost:9999/implicit", "state": "imp1"})
st, headers, _ = request("GET", f"/oauth2/authorize?{qs}", token=token)
fragment = urllib.parse.urlparse(headers.get("location", "")).fragment
frag = urllib.parse.parse_qs(fragment)
implicit_token = frag.get("access_token", [""])[0]
check("implicit authorize returns token in fragment",
      st == 302 and bool(implicit_token) and "state=imp1" in headers.get("location", ""),
      f"{st} {headers.get('location','')}")
st, _, body = request("GET", "/oauth2/userinfo", token=implicit_token)
check("implicit token works at userinfo", st == 200 and body.get("email") == "admin@example.com", f"{st} {str(body)[:200]}")

qs = urllib.parse.urlencode({
    "client_id": "test-client", "response_type": "token",
    "redirect_uri": "http://localhost:9999/callback"})
st, _, body = request("GET", f"/oauth2/authorize?{qs}", token=token)
check("token response refused for code client", st == 400, f"{st} {str(body)[:200]}")

# --- role gating --------------------------------------------------------------
request("POST", "/api/auth/register", body={
    "email": "plain@example.com", "password": "plainpass123", "name": "Plain User"})
st, _, body = request("POST", "/api/auth/login", body={"email": "plain@example.com", "password": "plainpass123"})
plain = body.get("token") if st == 200 else None
check("login plain user", bool(plain), f"{st} {str(body)[:160]}")

qs = urllib.parse.urlencode({
    "client_id": "test-client", "response_type": "code",
    "redirect_uri": "http://localhost:9999/callback"})
st, _, body = request("GET", f"/oauth2/authorize?{qs}", token=plain)
check("plain user refused by default System Manager role gate",
      st == 400 and "not allowed" in str(body), f"{st} {str(body)[:250]}")

st, _, body = request("POST", "/api/resource/OAuth%20Client", token=token, body={
    "app_name": "Role App", "client_id": "role-client", "client_secret": "role-secret",
    "allowed_roles": [{"role": "System Manager"}],
    "redirect_uris": "http://localhost:9999/role", "scopes": "all"})
check("role-gated OAuth Client created", st in (200, 201), f"{st} {str(body)[:250]}")
qs = urllib.parse.urlencode({
    "client_id": "role-client", "response_type": "code",
    "redirect_uri": "http://localhost:9999/role"})
st, headers, _ = request("GET", f"/oauth2/authorize?{qs}", token=token)
check("System Manager passes explicit role gate", st == 302, f"{st} {headers.get('location','')}")
st, _, body = request("GET", f"/oauth2/authorize?{qs}", token=plain)
check("plain user fails explicit role gate", st == 400, f"{st} {str(body)[:200]}")

# --- public client (no secret, PKCE plain) ------------------------------------
st, _, body = request("POST", "/api/resource/OAuth%20Client", token=token, body={
    "app_name": "Public App", "client_id": "public-client", "client_secret": "",
    "token_endpoint_auth_method": "None", "user": "admin@example.com",
    "redirect_uris": "http://localhost:9999/public", "scopes": "all"})
check("public OAuth Client created", st in (200, 201), f"{st} {str(body)[:250]}")

qs = urllib.parse.urlencode({
    "client_id": "public-client", "response_type": "code",
    "redirect_uri": "http://localhost:9999/public",
    "code_challenge": "plain-verifier-123", "code_challenge_method": "plain"})
st, headers, _ = request("GET", f"/oauth2/authorize?{qs}", token=token)
pub_code = urllib.parse.parse_qs(urllib.parse.urlparse(headers.get("location", "")).query).get("code", [""])[0]
check("public client authorize issues code", st == 302 and bool(pub_code), f"{st} {headers.get('location','')}")

st, _, body = request("POST", "/oauth2/token", form={
    "grant_type": "authorization_code", "code": pub_code, "client_id": "public-client",
    "redirect_uri": "http://localhost:9999/public", "code_verifier": "plain-verifier-123"})
check("public client exchanges code without secret (PKCE plain)",
      st == 200 and bool(body.get("access_token")), f"{st} {str(body)[:250]}")

print(f"oauth: {len(failures)} failure(s)")
sys.exit(1 if failures else 0)
PY
