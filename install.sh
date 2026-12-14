#!/usr/bin/env sh
# One-line zero-toolchain installer for ripgraph (macOS / Linux)
# Usage: curl -fsSL https://raw.githubusercontent.com/Tikkaaa3/ripgraph/main/install.sh | sh
# Optional flags: --with-laya (also installs & starts optional Laya semantic turbocharger)
set -eu

REPO="Tikkaaa3/ripgraph"
INSTALL_DIR="${RIPGRAPH_INSTALL_DIR:-$HOME/.local/bin}"
WITH_LAYA=0

for arg in "$@"; do
  case "$arg" in
    --with-laya) WITH_LAYA=1 ;;
  esac
done

OS="$(uname -s)"
ARCH="$(uname -m)"

case "$OS" in
  Darwin)
    case "$ARCH" in
      arm64|aarch64) ASSET="ripgraph-macos-arm64.tar.gz" ;;
      x86_64|amd64)  ASSET="ripgraph-macos-x64.tar.gz" ;;
      *) echo "Unsupported macOS architecture: $ARCH" >&2; exit 1 ;;
    esac
    ;;
  Linux)
    case "$ARCH" in
      x86_64|amd64)  ASSET="ripgraph-linux-x64.tar.gz" ;;
      aarch64|arm64) ASSET="ripgraph-linux-arm64.tar.gz" ;;
      *) echo "Unsupported Linux architecture: $ARCH" >&2; exit 1 ;;
    esac
    ;;
  *)
    echo "Unsupported OS: $OS (on Windows use install.ps1)" >&2
    exit 1
    ;;
esac

BASE_URL="https://github.com/${REPO}/releases/latest/download"
URL="${BASE_URL}/${ASSET}"
SUMS_URL="${BASE_URL}/SHA256SUMS.txt"
TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

echo "[ripgraph] Downloading ${URL} ..."
if curl -fsSL "$URL" -o "${TMP_DIR}/${ASSET}"; then
  if curl -fsSL "$SUMS_URL" -o "${TMP_DIR}/SHA256SUMS.txt"; then
    EXPECTED="$(grep " ${ASSET}\$" "${TMP_DIR}/SHA256SUMS.txt" | awk '{print $1}' | head -n 1)"
    if [ -n "$EXPECTED" ]; then
      if command -v sha256sum >/dev/null 2>&1; then
        ACTUAL="$(sha256sum "${TMP_DIR}/${ASSET}" | awk '{print $1}')"
      elif command -v shasum >/dev/null 2>&1; then
        ACTUAL="$(shasum -a 256 "${TMP_DIR}/${ASSET}" | awk '{print $1}')"
      else
        ACTUAL=""
      fi
      if [ -n "$ACTUAL" ] && [ "$ACTUAL" != "$EXPECTED" ]; then
        echo "[ripgraph] ERROR: SHA256 checksum mismatch for ${ASSET}!" >&2
        echo "  expected: ${EXPECTED}" >&2
        echo "  actual  : ${ACTUAL}" >&2
        exit 1
      fi
      [ -n "$ACTUAL" ] && echo "[ripgraph] Verified SHA256 checksum (${ACTUAL})."
    fi
  fi

  mkdir -p "$INSTALL_DIR"
  tar -xzf "${TMP_DIR}/${ASSET}" -C "$TMP_DIR"
  mv "${TMP_DIR}/ripgraph" "${INSTALL_DIR}/ripgraph"
  chmod +x "${INSTALL_DIR}/ripgraph"
  echo "[ripgraph] Installed to ${INSTALL_DIR}/ripgraph"
elif command -v cargo >/dev/null 2>&1; then
  echo "[ripgraph] Prebuilt release not available yet; falling back to cargo install ..."
  cargo install --locked ripgraph --force
else
  echo "[ripgraph] Failed to download ${URL} and cargo is not installed." >&2
  exit 1
fi

case ":$PATH:" in
  *":${INSTALL_DIR}:"*) ;;
  *) echo "[ripgraph] Note: add ${INSTALL_DIR} to your PATH (e.g. export PATH=\"${INSTALL_DIR}:\$PATH\")" ;;
esac

if [ "$WITH_LAYA" -eq 1 ]; then
  "${INSTALL_DIR}/ripgraph" laya install
  "${INSTALL_DIR}/ripgraph" laya start
fi

echo "[ripgraph] Ready! Inside any repo run: ripgraph install --agent claude,codex --hooks"
