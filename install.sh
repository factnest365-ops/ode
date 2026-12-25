#!/bin/sh
set -eu

REPO="factnest365-ops/ode"
INSTALL_DIR="${ODE_INSTALL_DIR:-$HOME/.local/bin}"

OS="$(uname -s)"
ARCH="$(uname -m)"

case "$OS" in
  Darwin) ;;
  *)
    echo "error: ode prebuilt releases currently target macOS (detected: $OS)." >&2
    echo "Try building from source: cargo install --git https://github.com/${REPO}.git" >&2
    exit 1
    ;;
esac

case "$ARCH" in
  arm64|aarch64) TARGET="aarch64-apple-darwin" ;;
  x86_64) TARGET="x86_64-apple-darwin" ;;
  *)
    echo "error: unsupported architecture: $ARCH" >&2
    exit 1
    ;;
esac

if [ -n "${ODE_VERSION:-}" ]; then
  TAG="$ODE_VERSION"
else
  HTTP_CODE="$(curl -sSL -o /tmp/ode-release.json -w '%{http_code}' "https://api.github.com/repos/${REPO}/releases/latest" || true)"
  if [ "$HTTP_CODE" = "404" ]; then
    rm -f /tmp/ode-release.json
    echo "error: no published GitHub Release found yet for ${REPO}." >&2
    echo "Build from source instead:" >&2
    echo "  cargo install --git https://github.com/${REPO}.git" >&2
    exit 1
  elif [ "$HTTP_CODE" -lt 200 ] || [ "$HTTP_CODE" -ge 300 ]; then
    rm -f /tmp/ode-release.json
    echo "error: GitHub API returned HTTP ${HTTP_CODE} while checking latest release." >&2
    exit 1
  fi
  TAG="$(sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' /tmp/ode-release.json | head -n 1)"
  rm -f /tmp/ode-release.json
  if [ -z "$TAG" ]; then
    echo "error: could not determine latest release tag from GitHub." >&2
    echo "Build from source instead:" >&2
    echo "  cargo install --git https://github.com/${REPO}.git" >&2
    exit 1
  fi
fi

ARCHIVE="ode-${TAG}-${TARGET}.tar.gz"
BASE_URL="https://github.com/${REPO}/releases/download/${TAG}"
TMPDIR="$(mktemp -d)"
trap 'rm -rf "$TMPDIR"' EXIT

echo "Downloading ${ARCHIVE} (${TAG})..."
curl -fsSL "${BASE_URL}/${ARCHIVE}" -o "${TMPDIR}/${ARCHIVE}"
curl -fsSL "${BASE_URL}/${ARCHIVE}.sha256" -o "${TMPDIR}/${ARCHIVE}.sha256"

echo "Verifying SHA-256 checksum..."
(cd "$TMPDIR" && shasum -a 256 -c "${ARCHIVE}.sha256")

mkdir -p "$INSTALL_DIR"
tar -xzf "${TMPDIR}/${ARCHIVE}" -C "$TMPDIR"
install -m 755 "${TMPDIR}/ode" "${INSTALL_DIR}/ode"

echo "Installed ode ${TAG} to ${INSTALL_DIR}/ode"
case ":${PATH}:" in
  *":${INSTALL_DIR}:"*) ;;
  *)
    echo "Add ${INSTALL_DIR} to your PATH:"
    echo "  export PATH=\"${INSTALL_DIR}:\$PATH\""
    ;;
esac
