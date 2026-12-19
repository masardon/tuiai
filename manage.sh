#!/usr/bin/env bash
set -euo pipefail

REPO="masardon/tuiai"
MARKER="# tuiai-path"
DRY_RUN=0

say() { printf '%s\n' "$*"; }
die() { printf 'error: %s\n' "$*" >&2; exit 1; }

usage() {
  cat <<'EOF'
tuiai manager — one script for install, release, and cargo shortcuts

usage: manage.sh <command> [args]

commands:
  install    [--local|--from-release] [--bin-dir DIR] [--version vX.Y.Z]
             install the release binary from GitHub (default) or a local
             target/release build (--local)
  uninstall  [--purge]
             remove the binary and PATH entries; --purge also deletes config,
             history, backups, and skills
  release    [--bump patch|minor|major|--version X.Y.Z] [--skip-tests]
             [--no-push] [--no-install] [--dry-run] [--yes]
             clean -> bump version -> fmt/clippy/test -> release build ->
             smoke test -> release commit -> tag vX.Y.Z -> push main + tag
             -> install local build
  update     run the installed tuiai self-updater
  build      [cargo args]   cargo build --release
  clean      [cargo args]   cargo clean
  check      [cargo args]   cargo check --workspace
  verify     fmt --check + clippy -D warnings + test --workspace (CI gate)
  run        [args]         cargo run --bin tuiai --

environment:
  TUIAI_BIN_DIR         override the install directory (default: $PREFIX/bin
                        in Termux, otherwise ~/.local/bin)
  TUIAI_CONFIG_DIR      config dir honored by uninstall --purge
EOF
}

resolve_bin_dir() {
  if [ -n "${1:-}" ]; then echo "$1"
  elif [ -n "${TUIAI_BIN_DIR:-}" ]; then echo "${TUIAI_BIN_DIR}"
  elif [[ "${PREFIX:-}" == *"com.termux"* ]]; then echo "${PREFIX}/bin"
  else echo "${HOME}/.local/bin"; fi
}

path_setup() {
  local bin_dir="$1"
  case ":${PATH}:" in *":${bin_dir}:"*) return ;; esac
  for RC in "${HOME}/.profile" "${HOME}/.bashrc" "${HOME}/.zshrc"; do
    [ -f "${RC}" ] || continue
    grep -q "${MARKER}" "${RC}" 2>/dev/null || {
      printf '\nexport PATH="%s:$PATH" %s\n' "${bin_dir}" "${MARKER}" >> "${RC}"
    }
  done
}

path_cleanup() {
  for RC in "${HOME}/.profile" "${HOME}/.bashrc" "${HOME}/.zshrc"; do
    [ -f "${RC}" ] || continue
    if grep -qF "${MARKER}" "${RC}" 2>/dev/null; then
      local tmp="${RC}.tuiai-tmp"
      grep -vF "${MARKER}" "${RC}" > "${tmp}" || true
      mv "${tmp}" "${RC}"
      say "cleaned PATH entry from ${RC}"
    fi
  done
}

backup_existing() {
  local bin_path="$1"
  if [ -f "${bin_path}" ]; then
    cp "${bin_path}" "${bin_path}.bak"
    say "previous version backed up to ${bin_path}.bak"
  fi
}

install_local_into() {
  local bin_dir="$1"
  [ -f target/release/tuiai ] || die "target/release/tuiai not found — run './manage.sh build' first"
  mkdir -p "${bin_dir}"
  local bin_path="${bin_dir}/tuiai"
  backup_existing "${bin_path}"
  cp target/release/tuiai "${bin_path}"
  chmod 755 "${bin_path}"
  path_setup "${bin_dir}"
  say "installed: ${bin_path} ($("${bin_path}" --version 2>/dev/null || echo unknown))"
}

install_release_into() {
  local bin_dir="$1" ver="${2:-}"
  command -v curl >/dev/null 2>&1 || die "curl is required"
  local ARCH OS ASSET
  ARCH=$(uname -m)
  OS=$(uname -s)
  case "${OS}-${ARCH}" in
    Linux-aarch64)
      if [[ "${PREFIX:-}" == *"com.termux"* ]]; then ASSET="tuiai-aarch64-linux-android"; else ASSET="tuiai-aarch64-unknown-linux-musl"; fi ;;
    Linux-x86_64) ASSET="tuiai-x86_64-unknown-linux-musl" ;;
    Darwin-arm64) ASSET="tuiai-aarch64-apple-darwin" ;;
    Darwin-x86_64) ASSET="tuiai-x86_64-apple-darwin" ;;
    *) die "unsupported platform ${OS}-${ARCH}" ;;
  esac
  mkdir -p "${bin_dir}"
  local api="https://api.github.com/repos/${REPO}/releases/latest"
  if [ -n "${ver}" ]; then
    api="https://api.github.com/repos/${REPO}/releases/tags/v${ver#v}"
  fi
  say "[1/3] fetching release…"
  local DL
  DL=$(curl -fsSL "${api}" | grep -o '"browser_download_url": *"[^"]*"' | cut -d'"' -f4) || {
    die "no releases found — install a local build with './manage.sh install --local', or: cargo install --git https://github.com/${REPO}"
  }
  local ASSET_URL
  ASSET_URL=$(printf '%s\n' "${DL}" | grep "${ASSET}\$" || true)
  if [ -z "${ASSET_URL}" ]; then
    say "no binary '${ASSET}' in the release — build from source:"
    say "  cargo install --git https://github.com/${REPO}"
    exit 1
  fi
  say "[2/3] downloading ${ASSET}…"
  local TMP
  TMP=$(mktemp)
  trap 'rm -f "${TMP}" "${TMP}.sums"' EXIT
  curl -fSL "${ASSET_URL}" -o "${TMP}"
  local SUM_URL
  SUM_URL=$(printf '%s\n' "${DL}" | grep '/sha256sums\.txt$' || true)
  [ -n "${SUM_URL}" ] || die "release is missing sha256sums.txt — refusing unverified install"
  curl -fsSL "${SUM_URL}" -o "${TMP}.sums" || die "failed to download sha256sums.txt — refusing unverified install"
  local WANT GOT
  WANT=$(awk -v a="${ASSET}" '{f=$2; sub(/^\*/, "", f); if (f == a) print $1}' "${TMP}.sums")
  [ -n "${WANT}" ] || die "sha256sums.txt has no exact entry for '${ASSET}' — refusing unverified install"
  case "${OS}" in
    Darwin) GOT=$(shasum -a 256 "${TMP}" | awk '{print $1}') ;;
    *) GOT=$(sha256sum "${TMP}" | awk '{print $1}') ;;
  esac
  if [ "${WANT}" != "${GOT}" ]; then
    die "checksum mismatch! want ${WANT} got ${GOT} — aborting"
  fi
  say "      checksum ok"
  local bin_path="${bin_dir}/tuiai"
  backup_existing "${bin_path}"
  chmod +x "${TMP}"
  mv "${TMP}" "${bin_path}"
  trap - EXIT
  say "[3/3] PATH…"
  path_setup "${bin_dir}"
  say "installed: ${bin_path} ($("${bin_path}" --version 2>/dev/null || echo unknown))"
  command -v tuiai >/dev/null 2>&1 || say "restart your shell (or: source ~/.bashrc) to get 'tuiai' on PATH"
}

cmd_install() {
  local mode="release" bin_dir="" ver=""
  while [ $# -gt 0 ]; do
    case "$1" in
      --local) mode="local"; shift ;;
      --from-release) mode="release"; shift ;;
      --bin-dir) bin_dir="$2"; shift 2 ;;
      --bin-dir=*) bin_dir="${1#*=}"; shift ;;
      --version) ver="$2"; shift 2 ;;
      --version=*) ver="${1#*=}"; shift ;;
      *) die "install: unknown option $1" ;;
    esac
  done
  local dir
  dir=$(resolve_bin_dir "${bin_dir}")
  if [ "${mode}" = "local" ]; then
    install_local_into "${dir}"
  else
    install_release_into "${dir}" "${ver}"
  fi
}

cmd_uninstall() {
  local purge=0 bin_dir=""
  while [ $# -gt 0 ]; do
    case "$1" in
      --purge) purge=1; shift ;;
      --bin-dir) bin_dir="$2"; shift 2 ;;
      --bin-dir=*) bin_dir="${1#*=}"; shift ;;
      *) die "uninstall: unknown option $1" ;;
    esac
  done
  local dir
  dir=$(resolve_bin_dir "${bin_dir}")
  local removed=0 f
  for f in "${dir}/tuiai" "${dir}/tuiai.bak"; do
    if [ -f "${f}" ]; then
      rm -f "${f}"
      say "removed ${f}"
      removed=1
    fi
  done
  [ "${removed}" -eq 1 ] || say "no binary found at ${dir}/tuiai"
  path_cleanup
  local config_dir="${TUIAI_CONFIG_DIR:-${HOME}/.config/tuiai}"
  if [ "${purge}" -eq 1 ]; then
    if [ -d "${config_dir}" ]; then
      rm -rf "${config_dir}"
      say "deleted ${config_dir} (config, history, backups, skills)"
    else
      say "nothing to purge at ${config_dir}"
    fi
  else
    say "kept ${config_dir} — rerun with --purge to delete config, history, and skills"
  fi
}

current_version() {
  sed -n '/^\[workspace\.package\]/,/^\[workspace\.dependencies\]/p' Cargo.toml |
    grep -m1 '^version' | cut -d'"' -f2
}

set_version() {
  sed -i.bak "/^\[workspace\.package\]/,/^\[workspace\.dependencies\]/ s/^version = \".*\"/version = \"$1\"/" Cargo.toml
  rm -f Cargo.toml.bak
}

bump_semver() {
  local major minor patch
  IFS='.' read -r major minor patch <<< "$1"
  case "$2" in
    major) major=$((major + 1)); minor=0; patch=0 ;;
    minor) minor=$((minor + 1)); patch=0 ;;
    patch) patch=$((patch + 1)) ;;
    *) die "unknown bump type: $2" ;;
  esac
  printf '%s.%s.%s' "${major}" "${minor}" "${patch}"
}

ver_num() {
  local major minor patch
  IFS='.' read -r major minor patch <<< "$1"
  printf '%06d%06d%06d' "${major}" "${minor}" "${patch}"
}

run() {
  if [ "${DRY_RUN}" -eq 1 ]; then
    say "[dry-run] $*"
  else
    "$@"
  fi
}

run_verify() {
  say "== fmt =="
  run cargo fmt --all --check
  say "== clippy =="
  run cargo clippy --workspace --all-targets -- -D warnings
  say "== test =="
  run cargo test --workspace
}

cmd_release() {
  local bump="patch" newver="" skip_tests=0 no_push=0 no_install=0 yes=0
  while [ $# -gt 0 ]; do
    case "$1" in
      --bump) bump="$2"; shift 2 ;;
      --bump=*) bump="${1#*=}"; shift ;;
      --version) newver="$2"; shift 2 ;;
      --version=*) newver="${1#*=}"; shift ;;
      --skip-tests) skip_tests=1; shift ;;
      --no-push) no_push=1; shift ;;
      --no-install) no_install=1; shift ;;
      --dry-run) DRY_RUN=1; shift ;;
      --yes|-y) yes=1; shift ;;
      *) die "release: unknown option $1" ;;
    esac
  done
  [ -f Cargo.toml ] || die "run from the repo root (Cargo.toml not found)"
  command -v git >/dev/null 2>&1 || die "git is required"
  local branch
  branch=$(git rev-parse --abbrev-ref HEAD)
  [ "${branch}" = "main" ] || die "not on main (branch: ${branch}) — checkout main first"
  [ -z "$(git status --porcelain)" ] || die "working tree is dirty — commit or stash first"
  local cur
  cur=$(current_version)
  [ -n "${cur}" ] || die "cannot read version from Cargo.toml"
  if [ -z "${newver}" ]; then
    newver=$(bump_semver "${cur}" "${bump}")
  fi
  newver="${newver#v}"
  [[ "${newver}" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || die "invalid version: ${newver}"
  [ "$(ver_num "${newver}")" -gt "$(ver_num "${cur}")" ] || die "version ${newver} is not greater than current ${cur}"
  if git rev-parse -q --verify "refs/tags/v${newver}" >/dev/null; then
    die "tag v${newver} already exists"
  fi
  local install_dir
  install_dir=$(resolve_bin_dir "")
  if [ "${yes}" -ne 1 ] && [ "${DRY_RUN}" -ne 1 ]; then
    say "release ${cur} -> v${newver}"
    say "  push:    origin main + tag v${newver}"
    say "  install: ${install_dir}"
    read -r -p "proceed? [y/N] " ans
    case "${ans}" in
      y|Y|yes|YES) ;;
      *) die "aborted" ;;
    esac
  fi
  trap 'say "release failed — restore with: git checkout -- Cargo.toml Cargo.lock" >&2' ERR
  run cargo clean
  if [ "${DRY_RUN}" -eq 1 ]; then
    say "[dry-run] set version ${cur} -> ${newver} in Cargo.toml"
  else
    set_version "${newver}"
  fi
  if [ "${skip_tests}" -eq 0 ]; then
    run_verify
  else
    say "skipping fmt/clippy/tests (--skip-tests)"
  fi
  run cargo build --release
  if [ "${DRY_RUN}" -eq 1 ]; then
    say "[dry-run] target/release/tuiai --version (expect ${newver})"
  else
    local out
    out=$(./target/release/tuiai --version 2>/dev/null || true)
    case "${out}" in
      *"${newver}"*) say "smoke ok: ${out}" ;;
      *) die "smoke test failed: '${out}' does not contain ${newver}" ;;
    esac
  fi
  run git add Cargo.toml Cargo.lock
  run git commit -m "chore: release v${newver}"
  run git tag -a "v${newver}" -m "release v${newver}"
  if [ "${no_push}" -eq 0 ]; then
    run git push origin main "v${newver}"
  else
    say "not pushing (--no-push)"
  fi
  if [ "${no_install}" -eq 0 ]; then
    if [ "${DRY_RUN}" -eq 1 ]; then
      say "[dry-run] install local build into ${install_dir}"
    else
      install_local_into "${install_dir}"
    fi
  fi
  trap - ERR
  say "release v${newver} done"
}

cmd_update() {
  local dir bin
  dir=$(resolve_bin_dir "")
  if [ -x "${dir}/tuiai" ]; then
    bin="${dir}/tuiai"
  elif command -v tuiai >/dev/null 2>&1; then
    bin=$(command -v tuiai)
  else
    die "tuiai is not installed — run './manage.sh install' first"
  fi
  exec "${bin}" update
}

main() {
  [ $# -ge 1 ] || { usage; exit 2; }
  local cmd="$1"
  shift
  case "${cmd}" in
    install) cmd_install "$@" ;;
    uninstall) cmd_uninstall "$@" ;;
    release) cmd_release "$@" ;;
    update) cmd_update "$@" ;;
    build) exec cargo build --release "$@" ;;
    clean) exec cargo clean "$@" ;;
    check) exec cargo check --workspace "$@" ;;
    verify) run_verify ;;
    run) exec cargo run --bin tuiai -- "$@" ;;
    help|-h|--help) usage ;;
    *) usage; exit 2 ;;
  esac
}

if [[ "${BASH_SOURCE[0]}" == "${0}" ]]; then
  main "$@"
fi
