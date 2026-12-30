#!/usr/bin/env bash
# doktype one-command installer.
#
#   curl -fsSL https://raw.githubusercontent.com/Mohit-Panaliya/doktype/main/scripts/install.sh | bash
#   scripts/install.sh [--service] [--domain example.com] [--variant full]
#
# Downloads the matching release tarball from GitHub, verifies its SHA-256
# sidecar (and signature when cosign + a .sig sidecar are present),
# installs the binary, and prints the next steps. With --service it also
# installs the systemd unit; --domain prints the Caddy reverse-proxy
# snippet for automatic HTTPS. No build toolchain required.
set -euo pipefail

REPO="Mohit-Panaliya/doktype"
VERSION="${DOKTYPE_VERSION:-latest}"
INSTALL_DIR="${DOKTYPE_INSTALL_DIR:-$HOME/.local/bin}"
DATA_DIR="${DOKTYPE_DATA_DIR:-$HOME/.local/share/doktype}"
VARIANT="full"
SERVICE=0
DOMAIN=""

while [ $# -gt 0 ]; do
  case "$1" in
    --service) SERVICE=1 ;;
    --domain) DOMAIN="${2:?--domain needs a value}"; shift ;;
    --variant) VARIANT="${2:?--variant needs a value}"; shift ;;
    --version) VERSION="${2:?--version needs a value}"; shift ;;
    -h|--help) sed -n '2,12p' "$0"; exit 0 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
  shift
done

case "$VARIANT" in
  full) ;;
  lite|tiny)
    echo "note: release tarballs ship the 'full' binary; the '$VARIANT' build is a from-source build:"
    if [ "$VARIANT" = lite ]; then
      echo "  cargo build --release --no-default-features --features lite --bin doktype-cli"
    else
      echo "  cargo build -p doktype-web --release --profile tiny"
    fi
    echo "installing the full binary anyway (identical CLI, extra services gated by feature flags)"
    ;;
  *) echo "unknown variant: $VARIANT (full|lite|tiny)" >&2; exit 2 ;;
esac

OS="$(uname -s)"
ARCH="$(uname -m)"
case "$OS-$ARCH" in
  Linux-x86_64) ASSET="doktype-linux-x64-musl.tar.gz" ;;
  Darwin-arm64) ASSET="doktype-macos-arm64.tar.gz" ;;
  Darwin-x86_64) ASSET="doktype-macos-arm64.tar.gz"; echo "note: Apple silicon build under Rosetta" ;;
  *)
    echo "no prebuilt release for $OS-$ARCH yet; build from source: git clone https://github.com/$REPO && cargo build --release --bin doktype-cli" >&2
    exit 1
    ;;
esac

BASE="https://github.com/$REPO/releases"
if [ "$VERSION" = "latest" ]; then
  URL="$BASE/latest/download/$ASSET"
else
  URL="$BASE/download/$VERSION/$ASSET"
fi

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
echo "doktype installer: downloading $ASSET ($VERSION)…"
curl -fsSL -o "$TMP/$ASSET" "$URL"
curl -fsSL -o "$TMP/$ASSET.sha256" "$URL.sha256" 2>/dev/null || echo "note: no .sha256 sidecar published for this release"

verify_sha256() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum -c "$ASSET.sha256" >/dev/null
  elif command -v shasum >/dev/null 2>&1; then shasum -a 256 -c "$ASSET.sha256" >/dev/null
  else echo "WARN: no sha256 tool available; skipping checksum verification" >&2; return 0; fi
}
if [ -f "$TMP/$ASSET.sha256" ]; then
  (cd "$TMP" && verify_sha256) && echo "ok: sha256 verified" || { echo "FAIL: checksum mismatch" >&2; exit 1; }
fi
if command -v cosign >/dev/null 2>&1 && curl -fsSL -o "$TMP/$ASSET.sig" "$URL.sig" 2>/dev/null && curl -fsSL -o "$TMP/$ASSET.pem" "$URL.pem" 2>/dev/null; then
  if cosign verify-blob --certificate "$TMP/$ASSET.pem" --signature "$TMP/$ASSET.sig" "$TMP/$ASSET" >/dev/null 2>&1; then
    echo "ok: signature verified (cosign keyless)"
  else
    echo "FAIL: signature verification failed" >&2; exit 1
  fi
fi

mkdir -p "$INSTALL_DIR" "$DATA_DIR"
tar -xzf "$TMP/$ASSET" -C "$TMP"
SRC="$(find "$TMP" -name doktype-cli -type f | head -1)"
[ -n "$SRC" ] || { echo "FAIL: binary not found in tarball" >&2; exit 1; }
cp "$SRC" "$INSTALL_DIR/doktype-cli"
chmod +x "$INSTALL_DIR/doktype-cli"
echo "installed: $INSTALL_DIR/doktype-cli"

export_env() {
  cat <<EOF

Run doktype now:
  export DOKTYPE_DB="$DATA_DIR/doktype.db"
  export DATABASE_URL="sqlite://$DATA_DIR/app.sqlite?mode=rwc"
  export PORT=5150 BINDING=127.0.0.1
  doktype-cli start
Then open http://127.0.0.1:5150/admin (first boot seeds admin@example.com / admin — change it).
EOF
}

if [ "$SERVICE" = 1 ]; then
  UNIT_SRC="$(cd "$(dirname "$0")/.." && pwd)/deploy/doktype.service"
  if [ -f "$UNIT_SRC" ]; then
    SUDO=""; [ "$(id -u)" -ne 0 ] && SUDO="sudo"
    $SUDO cp "$UNIT_SRC" /etc/systemd/system/doktype.service
    $SUDO sed -i "s|/usr/local/bin/doktype-cli|$INSTALL_DIR/doktype-cli|g; s|/var/lib/doktype|$DATA_DIR|g" /etc/systemd/system/doktype.service
    $SUDO systemctl daemon-reload && $SUDO systemctl enable --now doktype.service && echo "ok: doktype.service installed and started"
  else
    echo "WARN: deploy/doktype.service not found next to this script; generate it with: doktype-cli task deploy:stack domain:example.com"
  fi
fi

if [ -n "$DOMAIN" ]; then
  cat <<EOF

Reverse proxy + automatic HTTPS (Caddy) for $DOMAIN — add to /etc/caddy/Caddyfile:
  $DOMAIN {
      encode gzip
      reverse_proxy 127.0.0.1:5150
  }
Point the DNS A/AAAA record for $DOMAIN at this host first; Caddy issues
and renews the Let's Encrypt certificate automatically. Full stack
instead: doktype-cli task deploy:stack domain:$DOMAIN
EOF
fi

export_env
