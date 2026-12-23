#!/usr/bin/env bash
set -euo pipefail

REPO="samuraisatoshi/v4agent"
VERSION="${V4AGENT_VERSION:-latest}"
INSTALL_DIR="${V4AGENT_INSTALL_DIR:-/usr/local/bin}"

if [ ! -w "${INSTALL_DIR}" ] && [ "$(id -u)" -ne 0 ]; then
  INSTALL_DIR="${HOME}/.local/bin"
fi

OS="$(uname -s)"
ARCH="$(uname -m)"

case "${OS}" in
  Darwin)
    case "${ARCH}" in
      arm64|aarch64) TARGET="aarch64-apple-darwin" ;;
      x86_64) TARGET="x86_64-apple-darwin" ;;
      *) echo "Unsupported macOS architecture: ${ARCH}" >&2; exit 1 ;;
    esac
    ;;
  Linux)
    case "${ARCH}" in
      aarch64|arm64) TARGET="aarch64-unknown-linux-gnu" ;;
      x86_64) TARGET="x86_64-unknown-linux-gnu" ;;
      *) echo "Unsupported Linux architecture: ${ARCH}" >&2; exit 1 ;;
    esac
    ;;
  *)
    echo "Unsupported OS: ${OS}. Use install.ps1 on Windows." >&2
    exit 1
    ;;
esac

if [ "${VERSION}" = "latest" ]; then
  TAG="$(curl -fsSL "https://api.github.com/repos/${REPO}/releases/latest" | python3 -c 'import json,sys; print(json.load(sys.stdin)["tag_name"])')"
else
  TAG="v${VERSION#v}"
fi

ARCHIVE="v4agent-${TAG}-${TARGET}.tar.gz"
BASE_URL="https://github.com/${REPO}/releases/download/${TAG}"
TMP_DIR="$(mktemp -d)"
trap 'rm -rf "${TMP_DIR}"' EXIT

echo "Downloading ${ARCHIVE}..."
curl -fsSL "${BASE_URL}/${ARCHIVE}" -o "${TMP_DIR}/${ARCHIVE}"
curl -fsSL "${BASE_URL}/SHA256SUMS.txt" -o "${TMP_DIR}/SHA256SUMS.txt"

EXPECTED="$(grep " ${ARCHIVE}$" "${TMP_DIR}/SHA256SUMS.txt" | awk '{print $1}')"
if [ -z "${EXPECTED}" ]; then
  echo "Missing checksum for ${ARCHIVE} in SHA256SUMS.txt" >&2
  exit 1
fi

if command -v sha256sum >/dev/null 2>&1; then
  ACTUAL="$(sha256sum "${TMP_DIR}/${ARCHIVE}" | awk '{print $1}')"
else
  ACTUAL="$(shasum -a 256 "${TMP_DIR}/${ARCHIVE}" | awk '{print $1}')"
fi

if [ "${EXPECTED}" != "${ACTUAL}" ]; then
  echo "SHA-256 mismatch for ${ARCHIVE}: expected ${EXPECTED}, got ${ACTUAL}" >&2
  exit 1
fi

mkdir -p "${INSTALL_DIR}" "${TMP_DIR}/unpacked"
tar -xzf "${TMP_DIR}/${ARCHIVE}" -C "${TMP_DIR}/unpacked"
install -m 0755 "${TMP_DIR}/unpacked/v4agent" "${INSTALL_DIR}/v4agent"
install -m 0755 "${TMP_DIR}/unpacked/v4stream" "${INSTALL_DIR}/v4stream"

echo "Installed v4agent and v4stream (${TAG}) to ${INSTALL_DIR}"
echo "Next step: run 'v4agent setup' to configure your AI workbenches."
