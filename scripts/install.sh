#!/usr/bin/env bash
set -euo pipefail

# One-line binary installer for Omega Cognitive Kernel
# Supports: Linux x86_64, Linux aarch64/arm64 (e.g. Oracle Cloud ARM64), macOS arm64 (Apple Silicon).
#
# Usage:
#   curl -fsSL https://raw.githubusercontent.com/4jb5nkddkb-dot/omega-cognitive-kernel/main/scripts/install.sh | bash
# Optional env vars:
#   OMEGA_VERSION=v4.2.0       Install a specific release tag (default: latest)
#   OMEGA_INSTALL_DIR=/path    Target bin directory (default: /usr/local/bin or ~/.local/bin)
#   OMEGA_RELEASE_TARBALL=/p   Install from a local release .tar.gz instead of downloading
#   OMEGA_EXPECTED_SHA256=hex  Require exact SHA-256 digest match (fail-closed)
#   OMEGA_CHECKSUMS_FILE=/p    Verify against a local SHA256SUMS.txt file (fail-closed)
#   OMEGA_REQUIRE_SHA256=1     Require SHA-256 verification (default)
#   OMEGA_REQUIRE_SHA256=0     Explicitly allow unverified install if checksums are missing (insecure)
#   OMEGA_NO_SUDO=1            Do not invoke sudo even if /usr/local/bin is not writable

OMEGA_REPO="${OMEGA_REPO:-4jb5nkddkb-dot/omega-cognitive-kernel}"
OMEGA_VERSION="${OMEGA_VERSION:-latest}"
OMEGA_RELEASE_TARBALL="${OMEGA_RELEASE_TARBALL:-}"
OMEGA_EXPECTED_SHA256="${OMEGA_EXPECTED_SHA256:-}"
OMEGA_CHECKSUMS_FILE="${OMEGA_CHECKSUMS_FILE:-}"
OMEGA_REQUIRE_SHA256="${OMEGA_REQUIRE_SHA256:-1}"
OMEGA_NO_SUDO="${OMEGA_NO_SUDO:-0}"

case "$OMEGA_REQUIRE_SHA256" in
  0|1) ;;
  *)
    echo "error: OMEGA_REQUIRE_SHA256 must be 0 or 1 (got '${OMEGA_REQUIRE_SHA256}')." >&2
    exit 1
    ;;
esac

OS_NAME="${OMEGA_TEST_OS:-$(uname -s)}"
ARCH_NAME="${OMEGA_TEST_ARCH:-$(uname -m)}"

TARGET_ID=""
case "${OS_NAME}:${ARCH_NAME}" in
  Linux:x86_64|Linux:amd64)
    TARGET_ID="linux-x86_64"
    ;;
  Linux:aarch64|Linux:arm64)
    TARGET_ID="linux-aarch64"
    ;;
  Darwin:arm64|Darwin:aarch64)
    TARGET_ID="macos-arm64"
    ;;
  *)
    echo "error: prebuilt binaries via install.sh currently support Linux (x86_64, aarch64) and macOS (arm64); detected OS=${OS_NAME}, arch=${ARCH_NAME}." >&2
    echo "hint: install from source with 'cargo install omega-cognitive-kernel --locked' or Python wheels with 'pip install omega-cognitive-kernel'." >&2
    exit 1
    ;;
esac

ASSET_NAME="omega-kernel-${TARGET_ID}.tar.gz"
KERNEL_BIN_NAME="omega-kernel-${TARGET_ID}"
AGENT_BIN_NAME="omega-agent-${TARGET_ID}"
AUDIT_BIN_NAME="omega-audit-panel-${TARGET_ID}"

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

compute_sha256() {
  local file_path="$1"
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$file_path" | awk '{print tolower($1)}'
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$file_path" | awk '{print tolower($1)}'
  elif command -v python3 >/dev/null 2>&1; then
    python3 -c 'import hashlib, sys; print(hashlib.sha256(open(sys.argv[1], "rb").read()).hexdigest().lower())' "$file_path"
  else
    echo "error: sha256sum, shasum, or python3 is required for SHA-256 verification." >&2
    return 1
  fi
}

lookup_checksum_in_file() {
  local checksums_file="$1"
  local asset="$2"
  awk -v target="$asset" '
    $0 ~ /^[[:space:]]*#/ || NF < 2 { next }
    {
      fname = $2
      sub(/^\*/, "", fname)
      if (fname == target) {
        print tolower($1)
        exit 0
      }
    }
  ' "$checksums_file"
}

verify_sha256() {
  local file_path="$1"
  local expected_hex
  expected_hex="$(printf '%s' "$2" | tr '[:upper:]' '[:lower:]')"
  local actual_hex
  actual_hex="$(compute_sha256 "$file_path")"
  if [[ "$actual_hex" != "$expected_hex" ]]; then
    echo "error: SHA-256 mismatch for ${ASSET_NAME}!" >&2
    echo "  expected: ${expected_hex}" >&2
    echo "  actual:   ${actual_hex}" >&2
    exit 1
  fi
  echo "Verified SHA-256 for ${ASSET_NAME}: ${actual_hex}"
}

TARBALL_PATH="$TMP_DIR/$ASSET_NAME"
RELEASE_BASE_URL=""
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
    RELEASE_BASE_URL="https://github.com/${OMEGA_REPO}/releases/latest/download"
  else
    TAG="$OMEGA_VERSION"
    if [[ "$TAG" != v* ]]; then
      TAG="v${TAG}"
    fi
    RELEASE_BASE_URL="https://github.com/${OMEGA_REPO}/releases/download/${TAG}"
  fi
  DOWNLOAD_URL="${RELEASE_BASE_URL}/${ASSET_NAME}"
  echo "Downloading ${DOWNLOAD_URL} ..."
  curl -fsSL -H "User-Agent: omega-installer/1.0" "$DOWNLOAD_URL" -o "$TARBALL_PATH"
fi

missing_checksum() {
  if [[ "$OMEGA_REQUIRE_SHA256" == "0" ]]; then
    echo "WARNING: $1" >&2
    echo "WARNING: OMEGA_REQUIRE_SHA256=0 is set. Installing ${ASSET_NAME} WITHOUT SHA-256 verification." >&2
    echo "WARNING: The archive may be corrupted or tampered with. Continue only if you trust this archive." >&2
    return 0
  fi
  echo "error: $1" >&2
  echo "hint: provide OMEGA_EXPECTED_SHA256 or OMEGA_CHECKSUMS_FILE. Installing unverified archives requires the explicit insecure opt-out OMEGA_REQUIRE_SHA256=0." >&2
  exit 1
}

if [[ -n "$OMEGA_EXPECTED_SHA256" ]]; then
  verify_sha256 "$TARBALL_PATH" "$OMEGA_EXPECTED_SHA256"
elif [[ -n "$OMEGA_CHECKSUMS_FILE" ]]; then
  if [[ ! -f "$OMEGA_CHECKSUMS_FILE" ]]; then
    echo "error: OMEGA_CHECKSUMS_FILE not found: $OMEGA_CHECKSUMS_FILE" >&2
    exit 1
  fi
  EXPECTED_FROM_FILE="$(lookup_checksum_in_file "$OMEGA_CHECKSUMS_FILE" "$ASSET_NAME")"
  if [[ -z "$EXPECTED_FROM_FILE" ]]; then
    echo "error: checksum entry for '${ASSET_NAME}' not found in ${OMEGA_CHECKSUMS_FILE}." >&2
    exit 1
  fi
  verify_sha256 "$TARBALL_PATH" "$EXPECTED_FROM_FILE"
elif [[ -n "$RELEASE_BASE_URL" ]]; then
  CHECKSUMS_TMP="$TMP_DIR/SHA256SUMS.txt"
  if curl -fsSL -H "User-Agent: omega-installer/1.0" "${RELEASE_BASE_URL}/SHA256SUMS.txt" -o "$CHECKSUMS_TMP" 2>/dev/null; then
    EXPECTED_FROM_RELEASE="$(lookup_checksum_in_file "$CHECKSUMS_TMP" "$ASSET_NAME")"
    if [[ -n "$EXPECTED_FROM_RELEASE" ]]; then
      verify_sha256 "$TARBALL_PATH" "$EXPECTED_FROM_RELEASE"
    else
      missing_checksum "SHA256SUMS.txt downloaded but contained no entry for ${ASSET_NAME}."
    fi
  else
    missing_checksum "SHA256SUMS.txt could not be downloaded from ${RELEASE_BASE_URL}."
  fi
else
  missing_checksum "local release archive requires OMEGA_EXPECTED_SHA256 or OMEGA_CHECKSUMS_FILE."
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
if [[ -f "$EXTRACT_DIR/$AGENT_BIN_NAME" ]]; then
  run_install "$EXTRACT_DIR/$AGENT_BIN_NAME" "$INSTALL_DIR/omega-agent"
fi
if [[ -f "$EXTRACT_DIR/$AUDIT_BIN_NAME" ]]; then
  run_install "$EXTRACT_DIR/$AUDIT_BIN_NAME" "$INSTALL_DIR/omega-audit-panel"
fi

echo "Installed omega-kernel (${TARGET_ID}) to $INSTALL_DIR/omega-kernel"
"$INSTALL_DIR/omega-kernel" --version
if [[ -f "$INSTALL_DIR/omega-agent" ]]; then
  echo "Installed omega-agent (${TARGET_ID}) to $INSTALL_DIR/omega-agent"
  "$INSTALL_DIR/omega-agent" --version
fi

case ":${PATH:-}:" in
  *":$INSTALL_DIR:"*) ;;
  *)
    echo "note: $INSTALL_DIR is not in your PATH. Add: export PATH=\"$INSTALL_DIR:\$PATH\""
    ;;
esac

echo "Next steps:"
echo "  1) Inspect v6.0 agent contract: $INSTALL_DIR/omega-agent contract"
echo "  2) Quick local dry-run: $INSTALL_DIR/omega-kernel daemon --state-dir .omega-runtime --once"
if [[ "$OS_NAME" == "Linux" ]]; then
  echo "  3) Ubuntu systemd setup: $INSTALL_DIR/omega-kernel init --os-profile ubuntu --state-dir /var/lib/omega-runtime"
else
  echo "  3) Verify MCP proxy help: $INSTALL_DIR/omega-kernel mcp-proxy --help"
fi
