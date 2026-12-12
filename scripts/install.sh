#!/usr/bin/env bash
set -euo pipefail

# One-line Linux x86_64 binary installer for Omega Cognitive Kernel.
# Usage:
#   curl -fsSL https://raw.githubusercontent.com/4jb5nkddkb-dot/omega-cognitive-kernel/main/scripts/install.sh | bash
# Optional env vars:
#   OMEGA_VERSION=v3.2.0       Install a specific release tag (default: latest)
#   OMEGA_INSTALL_DIR=/path    Target bin directory (default: /usr/local/bin or ~/.local/bin)
#   OMEGA_RELEASE_TARBALL=/p   Install from a local release .tar.gz instead of downloading
#   OMEGA_NO_SUDO=1            Do not invoke sudo even if /usr/local/bin is not writable

OMEGA_REPO="${OMEGA_REPO:-4jb5nkddkb-dot/omega-cognitive-kernel}"
OMEGA_VERSION="${OMEGA_VERSION:-latest}"
OMEGA_RELEASE_TARBALL="${OMEGA_RELEASE_TARBALL:-}"
OMEGA_NO_SUDO="${OMEGA_NO_SUDO:-0}"

OS_NAME="${OMEGA_TEST_OS:-$(uname -s)}"
ARCH_NAME="${OMEGA_TEST_ARCH:-$(uname -m)}"

if [[ "$OS_NAME" != "Linux" ]]; then
  echo "error: prebuilt binaries via install.sh currently support Linux x86_64 (detected OS=$OS_NAME)." >&2
  echo "hint: install from source with 'cargo install omega-cognitive-kernel --locked' or Python wheels with 'pip install omega-cognitive-kernel'." >&2
  exit 1
fi

case "$ARCH_NAME" in
  x86_64|amd64)
    ASSET_NAME="omega-kernel-linux-x86_64.tar.gz"
    KERNEL_BIN_NAME="omega-kernel-linux-x86_64"
    AUDIT_BIN_NAME="omega-audit-panel-linux-x86_64"
    ;;
  *)
    echo "error: prebuilt Linux binaries currently target x86_64 (detected arch=$ARCH_NAME)." >&2
    echo "hint: build from source with 'cargo install omega-cognitive-kernel --locked'." >&2
    exit 1
    ;;
esac

USE_SUDO=0
if [[ -n "${OMEGA_INSTALL_DIR:-}" ]]; then
  INSTALL_DIR="$OMEGA_INSTALL_DIR"
elif [[ -w "/usr/local/bin" ]] || [[ "$(id -u)" -eq 0 ]]; then
  INSTALL_DIR="/usr/local/bin"
elif [[ "$OMEGA_NO_SUDO" != "1" ]] && command -v sudo >/dev/null 2>&1; then
  INSTALL_DIR="/usr/local/bin"
  USE_SUDO=1
else
  INSTALL_DIR="${HOME}/.local/bin"
fi

TMP_DIR="$(mktemp -d)"
cleanup() {
  rm -rf "$TMP_DIR"
}
trap cleanup EXIT

TARBALL_PATH="$TMP_DIR/$ASSET_NAME"
if [[ -n "$OMEGA_RELEASE_TARBALL" ]]; then
  if [[ ! -f "$OMEGA_RELEASE_TARBALL" ]]; then
    echo "error: OMEGA_RELEASE_TARBALL not found: $OMEGA_RELEASE_TARBALL" >&2
    exit 1
  fi
  cp "$OMEGA_RELEASE_TARBALL" "$TARBALL_PATH"
else
  if ! command -v curl >/dev/null 2>&1; then
    echo "error: curl is required to download release artifacts." >&2
    exit 1
  fi
  if [[ "$OMEGA_VERSION" == "latest" ]]; then
    DOWNLOAD_URL="https://github.com/${OMEGA_REPO}/releases/latest/download/${ASSET_NAME}"
  else
    TAG="$OMEGA_VERSION"
    if [[ "$TAG" != v* ]]; then
      TAG="v${TAG}"
    fi
    DOWNLOAD_URL="https://github.com/${OMEGA_REPO}/releases/download/${TAG}/${ASSET_NAME}"
  fi
  echo "Downloading ${DOWNLOAD_URL} ..."
  curl -fsSL -H "User-Agent: omega-installer/1.0" "$DOWNLOAD_URL" -o "$TARBALL_PATH"
fi

EXTRACT_DIR="$TMP_DIR/extract"
mkdir -p "$EXTRACT_DIR"
tar -xzf "$TARBALL_PATH" -C "$EXTRACT_DIR"

if [[ ! -f "$EXTRACT_DIR/$KERNEL_BIN_NAME" ]]; then
  echo "error: expected binary '$KERNEL_BIN_NAME' not found in release archive." >&2
  exit 1
fi

run_install() {
  local src="$1"
  local dst="$2"
  if [[ "$USE_SUDO" -eq 1 ]]; then
    sudo mkdir -p "$(dirname "$dst")"
    sudo install -m 0755 "$src" "$dst"
  else
    mkdir -p "$(dirname "$dst")"
    install -m 0755 "$src" "$dst"
  fi
}

run_install "$EXTRACT_DIR/$KERNEL_BIN_NAME" "$INSTALL_DIR/omega-kernel"
if [[ -f "$EXTRACT_DIR/$AUDIT_BIN_NAME" ]]; then
  run_install "$EXTRACT_DIR/$AUDIT_BIN_NAME" "$INSTALL_DIR/omega-audit-panel"
fi

echo "Installed omega-kernel to $INSTALL_DIR/omega-kernel"
"$INSTALL_DIR/omega-kernel" --version

case ":${PATH:-}:" in
  *":$INSTALL_DIR:"*) ;;
  *)
    echo "note: $INSTALL_DIR is not in your PATH. Add: export PATH=\"$INSTALL_DIR:\$PATH\""
    ;;
esac

echo "Next steps:"
echo "  1) Quick local dry-run: $INSTALL_DIR/omega-kernel daemon --state-dir .omega-runtime --once"
echo "  2) Ubuntu systemd setup: $INSTALL_DIR/omega-kernel init --os-profile ubuntu --state-dir /var/lib/omega-runtime"
