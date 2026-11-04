#!/usr/bin/env bash
set -euo pipefail

REPO="kabarbaik-xyz/tuiai"
BIN_DIR="${HOME}/.local/bin"
BIN_PATH="${BIN_DIR}/tuiai"
MARKER="# tuiai-path"

say() { printf '%s\n' "$*"; }

command -v curl >/dev/null 2>&1 || { say "error: curl is required"; exit 1; }

ARCH=$(uname -m)
OS=$(uname -s)
case "${OS}-${ARCH}" in
  Linux-aarch64)
    if [[ "${PREFIX:-}" == *"com.termux"* ]]; then ASSET="tuiai-aarch64-linux-android"; else ASSET="tuiai-aarch64-unknown-linux-musl"; fi ;;
  Linux-x86_64|Linux-*) ASSET="tuiai-x86_64-unknown-linux-musl" ;;
  Darwin-arm64) ASSET="tuiai-aarch64-apple-darwin" ;;
  Darwin-*) ASSET="tuiai-x86_64-apple-darwin" ;;
  *) say "unsupported platform ${OS}-${ARCH}"; exit 1 ;;
esac

mkdir -p "${BIN_DIR}"

say "[1/3] fetching latest release…"
DL=$(curl -fsSL "https://api.github.com/repos/${REPO}/releases/latest" | grep -o '"browser_download_url": *"[^"]*"' | cut -d'"' -f4) || {
  say "no releases found — install with: cargo install --git https://github.com/${REPO}"; exit 1; }

ASSET_URL=$(printf '%s\n' "${DL}" | grep "${ASSET}\$" || true)
if [ -z "${ASSET_URL}" ]; then
  say "no binary '${ASSET}' in the latest release — build from source:"
  say "  cargo install --git https://github.com/${REPO}"
  exit 1
fi

say "[2/3] downloading ${ASSET}…"
TMP=$(mktemp)
trap 'rm -f "${TMP}"' EXIT
curl -fSL "${ASSET_URL}" -o "${TMP}"

SUM_URL=$(printf '%s\n' "${DL}" | grep 'sha256sums.txt' || true)
if [ -n "${SUM_URL}" ]; then
  curl -fsSL "${SUM_URL}" -o "${TMP}.sums" || true
  WANT=$(grep "${ASSET}" "${TMP}.sums" 2>/dev/null | awk '{print $1}' || true)
  if [ -n "${WANT}" ]; then
    case "${OS}" in
      Darwin) GOT=$(shasum -a 256 "${TMP}" | awk '{print $1}') ;;
      *) GOT=$(sha256sum "${TMP}" | awk '{print $1}') ;;
    esac
    if [ "${WANT}" != "${GOT}" ]; then
      say "checksum mismatch! want ${WANT} got ${GOT} — aborting"
      exit 1
    fi
    say "      checksum ok"
  fi
fi

if [ -f "${BIN_PATH}" ]; then
  cp "${BIN_PATH}" "${BIN_PATH}.bak"
  say "      previous version backed up to ${BIN_PATH}.bak"
fi
chmod +x "${TMP}"
mv "${TMP}" "${BIN_PATH}"
trap - EXIT

say "[3/3] PATH…"
case ":${PATH}:" in
  *":${BIN_DIR}:"*) ;;
  *)
    for RC in "${HOME}/.profile" "${HOME}/.bashrc" "${HOME}/.zshrc"; do
      [ -f "${RC}" ] || continue
      grep -q "${MARKER}" "${RC}" 2>/dev/null || {
        printf '\nexport PATH="%s:$PATH" %s\n' "${BIN_DIR}" "${MARKER}" >> "${RC}"
      }
    done
    ;;
esac

case ":${PATH}:" in
  *":${BIN_DIR}:"*) ;;
  *) export PATH="${BIN_DIR}:${PATH}" ;;
esac

VERSION_OUT=$("${BIN_PATH}" --version 2>/dev/null || echo "unknown")
say ""
say "installed: ${BIN_PATH} (${VERSION_OUT})"
say "run 'tuiai' to start the TUI, 'tuiai skills seed' to install the bundled skills"
command -v tuiai >/dev/null 2>&1 || say "restart your shell (or: source ~/.bashrc) to get 'tuiai' on PATH"
