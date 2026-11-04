#!/usr/bin/env bash
set -euo pipefail

BIN_DIR="${HOME}/.local/bin"
BIN_PATH="${BIN_DIR}/tuiai"
MARKER="# tuiai-path"
PURGE=0

for arg in "$@"; do
  case "${arg}" in
    --purge) PURGE=1 ;;
    -h|--help)
      echo "usage: uninstall.sh [--purge]"
      echo "  removes ${BIN_PATH} (and .bak); --purge also deletes the config, history, and skills"
      exit 0
      ;;
    *) echo "unknown option: ${arg}"; exit 2 ;;
  esac
done

say() { printf '%s\n' "$*"; }

removed=0
for f in "${BIN_PATH}" "${BIN_PATH}.bak"; do
  if [ -f "${f}" ]; then
    rm -f "${f}"
    say "removed ${f}"
    removed=1
  fi
done
[ "${removed}" -eq 1 ] || say "no binary found at ${BIN_PATH}"

for RC in "${HOME}/.profile" "${HOME}/.bashrc" "${HOME}/.zshrc"; do
  [ -f "${RC}" ] || continue
  if grep -qF "${MARKER}" "${RC}" 2>/dev/null; then
    tmp="${RC}.tuiai-tmp"
    grep -vF "${MARKER}" "${RC}" > "${tmp}" || true
    mv "${tmp}" "${RC}"
    say "cleaned PATH entry from ${RC}"
  fi
done

CONFIG_DIR="${TUIAI_CONFIG_DIR:-${HOME}/.config/tuiai}"
if [ "${PURGE}" -eq 1 ]; then
  if [ -d "${CONFIG_DIR}" ]; then
    rm -rf "${CONFIG_DIR}"
    say "deleted ${CONFIG_DIR} (config, history, backups, skills)"
  else
    say "nothing to purge at ${CONFIG_DIR}"
  fi
else
  say "kept ${CONFIG_DIR} — rerun with --purge to delete config, history, and skills"
fi
