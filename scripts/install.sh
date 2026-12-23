#!/usr/bin/env bash
# ORNESS cross-platform installer for macOS and Linux.
# Downloads a prebuilt release archive, verifies SHA-256 checksum integrity,
# and installs the `orness` binary. Never downloads LLM weights automatically.

set -euo pipefail

REPO="${ORNESS_REPO:-N-I-M-AI/Orness}"
VERSION="${ORNESS_VERSION:-latest}"
INSTALL_DIR="${ORNESS_INSTALL_DIR:-${HOME}/.local/bin}"
DRY_RUN=0

usage() {
  cat <<'EOF'
ORNESS Installer (macOS & Linux)

Usage:
  install.sh [OPTIONS]

Options:
  --version <TAG>        Release version tag (e.g. v0.1.0 or latest) [default: latest]
  --install-dir <DIR>    Installation directory for the orness binary [default: ~/.local/bin]
  --repo <OWNER/REPO>    GitHub repository slug [default: N-I-M-AI/Orness]
  --dry-run              Print detected platform, URLs, and install plan without downloading
  -h, --help             Show this help message

Notes:
  - Verifies SHA-256 checksums against SHA256SUMS.txt before installing.
  - Never downloads AI model weights automatically; pull local models manually (e.g. via Ollama).
EOF
}

log() {
  printf '[orness-install] %s\n' "$*"
}

fail() {
  printf '[orness-install] ERROR: %s\n' "$*" >&2
  exit 1
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --version)
      [[ $# -ge 2 ]] || fail "--version requires a value"
      VERSION="$2"
      shift 2
      ;;
    --install-dir)
      [[ $# -ge 2 ]] || fail "--install-dir requires a value"
      INSTALL_DIR="$2"
      shift 2
      ;;
    --repo)
      [[ $# -ge 2 ]] || fail "--repo requires a value"
      REPO="$2"
      shift 2
      ;;
    --dry-run)
      DRY_RUN=1
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      fail "Unknown argument: $1 (run with --help for usage)"
      ;;
  esac
done

detect_target() {
  local os arch
  os="$(uname -s)"
  arch="$(uname -m)"

  case "${os}:${arch}" in
    Linux:x86_64|Linux:amd64)
      printf 'x86_64-unknown-linux-gnu'
      ;;
    Darwin:arm64|Darwin:aarch64)
      printf 'aarch64-apple-darwin'
      ;;
    Darwin:x86_64)
      printf 'x86_64-apple-darwin'
      ;;
    *)
      fail "Unsupported platform (${os}/${arch}). Prebuilt binaries support Linux x86_64 and macOS arm64/x86_64. Build from source with: cargo build --release -p orness-cli"
      ;;
  esac
}

download_file() {
  local url="$1"
  local dest="$2"
  if command -v curl >/dev/null 2>&1; then
    curl -fsSL --retry 3 --connect-timeout 15 -o "$dest" "$url"
  elif command -v wget >/dev/null 2>&1; then
    wget -qO "$dest" "$url"
  else
    fail "Neither curl nor wget is installed; cannot download release artifacts."
  fi
}

fetch_stdout() {
  local url="$1"
  if command -v curl >/dev/null 2>&1; then
    curl -fsSL --retry 3 --connect-timeout 15 "$url"
  elif command -v wget >/dev/null 2>&1; then
    wget -qO- "$url"
  else
    fail "Neither curl nor wget is installed; cannot query release metadata."
  fi
}

compute_sha256() {
  local file="$1"
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$file" | awk '{print $1}'
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$file" | awk '{print $1}'
  elif command -v openssl >/dev/null 2>&1; then
    openssl dgst -sha256 "$file" | awk '{print $NF}'
  else
    fail "No SHA-256 tool found (need sha256sum, shasum, or openssl)."
  fi
}

resolve_version() {
  local requested="$1"
  if [[ "$requested" == "latest" ]]; then
    local api_url="https://api.github.com/repos/${REPO}/releases/latest"
    local tag
    tag="$(fetch_stdout "$api_url" | sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' | head -n 1)"
    [[ -n "$tag" ]] || fail "Failed to resolve latest release tag from ${api_url}. Pass --version vX.Y.Z explicitly."
    printf '%s' "$tag"
  else
    case "$requested" in
      v*) printf '%s' "$requested" ;;
      *) printf 'v%s' "$requested" ;;
    esac
  fi
}

TARGET="$(detect_target)"

if [[ "$DRY_RUN" -eq 1 ]]; then
  if [[ "$VERSION" == "latest" ]]; then
    DISPLAY_VERSION="<latest-release-tag>"
    ARCHIVE_NAME="orness-${DISPLAY_VERSION}-${TARGET}.tar.gz"
    BASE_URL="https://github.com/${REPO}/releases/download/${DISPLAY_VERSION}"
  else
    case "$VERSION" in
      v*) DISPLAY_VERSION="$VERSION" ;;
      *) DISPLAY_VERSION="v${VERSION}" ;;
    esac
    ARCHIVE_NAME="orness-${DISPLAY_VERSION}-${TARGET}.tar.gz"
    BASE_URL="https://github.com/${REPO}/releases/download/${DISPLAY_VERSION}"
  fi

  log "Dry run mode — no files will be downloaded or modified."
  log "Repository:      ${REPO}"
  log "Detected target: ${TARGET}"
  log "Version:         ${DISPLAY_VERSION}"
  log "Archive URL:     ${BASE_URL}/${ARCHIVE_NAME}"
  log "Checksums URL:   ${BASE_URL}/SHA256SUMS.txt"
  log "Install path:    ${INSTALL_DIR}/orness"
  log "Model weights:   never downloaded automatically"
  exit 0
fi

RESOLVED_VERSION="$(resolve_version "$VERSION")"
PKG_NAME="orness-${RESOLVED_VERSION}-${TARGET}"
ARCHIVE_NAME="${PKG_NAME}.tar.gz"
BASE_URL="https://github.com/${REPO}/releases/download/${RESOLVED_VERSION}"
ARCHIVE_URL="${BASE_URL}/${ARCHIVE_NAME}"
CHECKSUMS_URL="${BASE_URL}/SHA256SUMS.txt"

TMP_DIR="$(mktemp -d)"
cleanup() {
  rm -rf "$TMP_DIR"
}
trap cleanup EXIT

log "Installing ORNESS ${RESOLVED_VERSION} (${TARGET})"
log "Downloading ${ARCHIVE_URL}"
download_file "$ARCHIVE_URL" "${TMP_DIR}/${ARCHIVE_NAME}"

log "Downloading ${CHECKSUMS_URL}"
download_file "$CHECKSUMS_URL" "${TMP_DIR}/SHA256SUMS.txt"

EXPECTED_SHA="$(awk -v name="$ARCHIVE_NAME" '$2 == name || $2 == ("*" name) { print $1; exit }' "${TMP_DIR}/SHA256SUMS.txt")"
[[ -n "$EXPECTED_SHA" ]] || fail "Checksum entry for ${ARCHIVE_NAME} not found in SHA256SUMS.txt"

ACTUAL_SHA="$(compute_sha256 "${TMP_DIR}/${ARCHIVE_NAME}")"
if [[ "$ACTUAL_SHA" != "$EXPECTED_SHA" ]]; then
  fail "SHA-256 checksum mismatch for ${ARCHIVE_NAME}! Expected ${EXPECTED_SHA}, got ${ACTUAL_SHA}"
fi
log "SHA-256 verified (${ACTUAL_SHA})"

tar -xzf "${TMP_DIR}/${ARCHIVE_NAME}" -C "$TMP_DIR"

EXTRACTED_BIN="${TMP_DIR}/${PKG_NAME}/orness"
[[ -f "$EXTRACTED_BIN" ]] || fail "Expected binary not found in archive: ${PKG_NAME}/orness"

mkdir -p "$INSTALL_DIR"
if command -v install >/dev/null 2>&1; then
  install -m 0755 "$EXTRACTED_BIN" "${INSTALL_DIR}/orness"
else
  cp "$EXTRACTED_BIN" "${INSTALL_DIR}/orness.tmp"
  chmod 0755 "${INSTALL_DIR}/orness.tmp"
  mv -f "${INSTALL_DIR}/orness.tmp" "${INSTALL_DIR}/orness"
fi

log "Installed ORNESS to ${INSTALL_DIR}/orness"

case ":${PATH}:" in
  *":${INSTALL_DIR}:"*)
    ;;
  *)
    log "NOTE: ${INSTALL_DIR} is not currently in your PATH."
    log "Add this line to your shell profile (~/.zshrc or ~/.bashrc):"
    log "  export PATH=\"${INSTALL_DIR}:\$PATH\""
    ;;
esac

log "Next steps:"
log "  1. Verify installation:   ${INSTALL_DIR}/orness --version"
log "  2. Run diagnostics:       ${INSTALL_DIR}/orness doctor"
log "  3. Offline smoke check:   ${INSTALL_DIR}/orness --provider mock doctor"
log "  4. Local models (manual): ORNESS never downloads model weights automatically."
log "     Pull NIM-2 Coder 7B manually when ready:"
log "       ollama pull hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M"
