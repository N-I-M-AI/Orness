#!/usr/bin/env bash
# Reproducible local release packaging helper for ORNESS.
# Builds `orness-cli` in release mode, packages the release archive with LICENSE,
# README.md, and orness.example.toml into a gitignored target directory, generates
# SHA256SUMS.txt, and verifies checksum & archive integrity.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"

TARGET=""
VERSION=""
OUT_DIR="${REPO_ROOT}/target/release-dist"
SKIP_BUILD=0

usage() {
  cat <<'EOF'
ORNESS Local Release Packager

Usage:
  scripts/package-release.sh [OPTIONS]

Options:
  --target <TRIPLE>    Rust target triple (defaults to active rustc host triple)
  --version <TAG>      Version label (defaults to v<workspace.package.version> from Cargo.toml)
  --out-dir <DIR>      Output directory [default: target/release-dist]
  --skip-build         Skip `cargo build --release` and package an already-built binary
  -h, --help           Show this help message
EOF
}

log() {
  printf '[package-release] %s\n' "$*"
}

fail() {
  printf '[package-release] ERROR: %s\n' "$*" >&2
  exit 1
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --target)
      [[ $# -ge 2 ]] || fail "--target requires a value"
      TARGET="$2"
      shift 2
      ;;
    --version)
      [[ $# -ge 2 ]] || fail "--version requires a value"
      VERSION="$2"
      shift 2
      ;;
    --out-dir)
      [[ $# -ge 2 ]] || fail "--out-dir requires a value"
      OUT_DIR="$2"
      shift 2
      ;;
    --skip-build)
      SKIP_BUILD=1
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

cd "$REPO_ROOT"

HOST_TARGET="$(rustc -vV | awk '/^host:/ { print $2 }')"
[[ -n "$HOST_TARGET" ]] || fail "Failed to determine Rust host target via rustc -vV"

EXPLICIT_TARGET=0
if [[ -n "$TARGET" ]]; then
  EXPLICIT_TARGET=1
else
  TARGET="$HOST_TARGET"
fi

if [[ -z "$VERSION" ]]; then
  PKG_VER="$(sed -n '/^\[workspace\.package\]/,/^\[/s/^version = "\([^"]*\)"/\1/p' Cargo.toml | head -n 1)"
  [[ -n "$PKG_VER" ]] || fail "Failed to read workspace.package.version from Cargo.toml"
  VERSION="v${PKG_VER}"
fi

case "$VERSION" in
  v*) ;;
  *) VERSION="v${VERSION}" ;;
esac

IS_WINDOWS=0
BIN_NAME="orness"
ARCHIVE_EXT="tar.gz"
case "$TARGET" in
  *windows*)
    IS_WINDOWS=1
    BIN_NAME="orness.exe"
    ARCHIVE_EXT="zip"
    ;;
esac

if [[ "$EXPLICIT_TARGET" -eq 1 && "$TARGET" != "$HOST_TARGET" ]]; then
  BIN_PATH="${REPO_ROOT}/target/${TARGET}/release/${BIN_NAME}"
  BUILD_ARGS=(build --release --locked --target "$TARGET" -p orness-cli)
else
  BIN_PATH="${REPO_ROOT}/target/release/${BIN_NAME}"
  BUILD_ARGS=(build --release --locked -p orness-cli)
fi

if [[ "$SKIP_BUILD" -eq 0 ]]; then
  log "Building release binary: cargo ${BUILD_ARGS[*]}"
  cargo "${BUILD_ARGS[@]}"
fi

[[ -f "$BIN_PATH" ]] || fail "Release binary not found at ${BIN_PATH}"

for req in LICENSE README.md orness.example.toml; do
  [[ -f "${REPO_ROOT}/${req}" ]] || fail "Required release file missing: ${req}"
done

PKG_NAME="orness-${VERSION}-${TARGET}"
ARCHIVE_NAME="${PKG_NAME}.${ARCHIVE_EXT}"
STAGE_ROOT="$(mktemp -d)"
cleanup() {
  rm -rf "$STAGE_ROOT"
}
trap cleanup EXIT

STAGE_DIR="${STAGE_ROOT}/${PKG_NAME}"
mkdir -p "$STAGE_DIR" "$OUT_DIR"

cp "$BIN_PATH" "${STAGE_DIR}/${BIN_NAME}"
if [[ "$IS_WINDOWS" -eq 0 ]]; then
  chmod 0755 "${STAGE_DIR}/${BIN_NAME}"
fi
cp "${REPO_ROOT}/LICENSE" "${REPO_ROOT}/README.md" "${REPO_ROOT}/orness.example.toml" "$STAGE_DIR/"

ARCHIVE_PATH="${OUT_DIR}/${ARCHIVE_NAME}"
rm -f "$ARCHIVE_PATH"

if [[ "$ARCHIVE_EXT" == "tar.gz" ]]; then
  tar -C "$STAGE_ROOT" -czf "$ARCHIVE_PATH" "$PKG_NAME"
  # Verify archive contains all required files.
  ARCHIVE_LISTING="$(tar -tzf "$ARCHIVE_PATH")"
  for expected in "${PKG_NAME}/${BIN_NAME}" "${PKG_NAME}/LICENSE" "${PKG_NAME}/README.md" "${PKG_NAME}/orness.example.toml"; do
    printf '%s\n' "$ARCHIVE_LISTING" | grep -Fxq "$expected" || fail "Archive missing expected entry: ${expected}"
  done
else
  command -v zip >/dev/null 2>&1 || fail "zip command is required to package Windows archives"
  (cd "$STAGE_ROOT" && zip -rq "$ARCHIVE_PATH" "$PKG_NAME")
fi

# Generate and immediately verify SHA256SUMS.txt
(
  cd "$OUT_DIR"
  if command -v sha256sum >/dev/null 2>&1; then
    LC_ALL=C sha256sum "$ARCHIVE_NAME" > SHA256SUMS.txt
    sha256sum -c SHA256SUMS.txt
  elif command -v shasum >/dev/null 2>&1; then
    LC_ALL=C shasum -a 256 "$ARCHIVE_NAME" > SHA256SUMS.txt
    shasum -a 256 -c SHA256SUMS.txt
  else
    fail "Neither sha256sum nor shasum is available to generate SHA256SUMS.txt"
  fi
)

log "Packaged archive: ${ARCHIVE_PATH}"
log "Checksum file:    ${OUT_DIR}/SHA256SUMS.txt"
cat "${OUT_DIR}/SHA256SUMS.txt"
