#!/usr/bin/env bash
# Kagiroi macOS host bootstrap.
#
# This script only installs/configures host dependencies. Builds, tests, VM
# boots, and acceptance checks must go through BuildFlightBrokerV1.

set -Eeuo pipefail
unset \
  KAGIROI_REMOTE_OPS_TOKEN \
  KAGIROI_REMOTE_OPS_FIXED_TOKEN \
  KAGIROI_REMOTE_OPS_TOKEN_FILE \
  KAGIROI_REMOTE_OPS_AUTHORITY_CONTRACT \
  KAGIROI_REMOTE_OPS_AUTHORITY_FD \
  KAGIROI_REMOTE_OPS_AUTHORITY_ID \
  RUSTUP_TOOLCHAIN
umask 022

readonly SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)"
readonly REPO_ROOT="$(cd -- "${SCRIPT_DIR}/.." && pwd -P)"
cd "${REPO_ROOT}"

info() { printf 'ℹ️  %s\n' "$*"; }
ok() { printf '✅ %s\n' "$*"; }
warn() { printf '⚠️  %s\n' "$*"; }
die() { printf '❌ %s\n' "$*" >&2; exit 1; }

RUSTUP_INSTALLER_TMP=""

cleanup_rustup_installer() {
  local status=$?
  if [[ -n "${RUSTUP_INSTALLER_TMP}" ]]; then
    rm -f -- "${RUSTUP_INSTALLER_TMP}"
    RUSTUP_INSTALLER_TMP=""
  fi
  return "${status}"
}

trap cleanup_rustup_installer EXIT

ensure_ovmf_destination_root() {
  local ovmf_dir="${REPO_ROOT}/ovmf"
  if [[ -e "${ovmf_dir}" || -L "${ovmf_dir}" ]]; then
    [[ -d "${ovmf_dir}" && ! -L "${ovmf_dir}" ]] || \
      die "ovmf は repository 内の実ディレクトリでなければなりません"
  else
    mkdir -m 0755 -- "${ovmf_dir}"
  fi
  [[ "$(cd -- "${ovmf_dir}" && pwd -P)" == "${ovmf_dir}" ]] || \
    die "ovmf directory が repository 外へ解決されました"
  printf '%s\n' "${ovmf_dir}"
}

validate_ovmf_destinations() {
  local ovmf_dir=$1
  local destination
  for destination in "${ovmf_dir}/OVMF_CODE.fd" "${ovmf_dir}/OVMF_VARS.fd"; do
    if [[ -e "${destination}" || -L "${destination}" ]]; then
      [[ -f "${destination}" && ! -L "${destination}" ]] || \
        die "OVMF destination は symlink でない regular file が必要です: ${destination}"
    fi
  done
}

install_rustup() {
  export PATH="${HOME}/.cargo/bin:${PATH}"
  if [[ -f "${HOME}/.cargo/env" ]]; then
    # shellcheck source=/dev/null
    source "${HOME}/.cargo/env"
  fi

  if ! command -v rustup >/dev/null 2>&1; then
    info "rustup をインストールします"
    RUSTUP_INSTALLER_TMP="$(
      mktemp "${TMPDIR:-/tmp}/kagiroi-rustup.XXXXXX"
    )"
    curl --proto '=https' --tlsv1.2 --fail --silent --show-error \
      https://sh.rustup.rs --output "${RUSTUP_INSTALLER_TMP}"
    # This also installs the stable toolchain. On macOS it is needed: the Task
    # runtime builds a source tree that pins no version with it and never
    # downloads one (crates/kagiroi_task_runtime/src/cargo_domain.rs).
    sh "${RUSTUP_INSTALLER_TMP}" -y --no-modify-path
    rm -f -- "${RUSTUP_INSTALLER_TMP}"
    RUSTUP_INSTALLER_TMP=""
    # shellcheck source=/dev/null
    source "${HOME}/.cargo/env"
  fi
}

print_canonical_next_steps() {
  cat <<'EOF'

リポジトリのルートに移動し、今お使いのシェルで次の3行を実行してください。

  if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
  python3 dev.py setup
  python3 dev.py example

setup は Rust の設定を確認して broker を導入します。example で登録と復元を試せます。パッケージ全体の検査は python3 dev.py pkg で実行します。
固定 VM での検査は docs/ops/runbooks/workflow-gates.md の「Contained boundary-policy」を参照してください。
EOF
}

configure_ovmf() {
  local qemu_prefix
  qemu_prefix="$(brew --prefix qemu)"
  local ovmf_dir
  ovmf_dir="$(ensure_ovmf_destination_root)"
  validate_ovmf_destinations "${ovmf_dir}"
  local source_code="${qemu_prefix}/share/qemu/edk2-x86_64-code.fd"
  local source_vars="${qemu_prefix}/share/qemu/edk2-i386-vars.fd"
  if [[ -f "${ovmf_dir}/OVMF_CODE.fd" &&
    -f "${ovmf_dir}/OVMF_VARS.fd" ]]; then
    ok "OVMF firmware pair は配置済みです"
  elif [[ ! -e "${ovmf_dir}/OVMF_CODE.fd" &&
    ! -L "${ovmf_dir}/OVMF_CODE.fd" &&
    ! -e "${ovmf_dir}/OVMF_VARS.fd" &&
    ! -L "${ovmf_dir}/OVMF_VARS.fd" &&
    -f "${source_code}" && -f "${source_vars}" ]]; then
    install -m 0644 \
      "${source_code}" \
      "${ovmf_dir}/OVMF_CODE.fd"
    install -m 0644 \
      "${source_vars}" \
      "${ovmf_dir}/OVMF_VARS.fd"
    [[ -f "${ovmf_dir}/OVMF_CODE.fd" &&
      ! -L "${ovmf_dir}/OVMF_CODE.fd" &&
      -f "${ovmf_dir}/OVMF_VARS.fd" &&
      ! -L "${ovmf_dir}/OVMF_VARS.fd" ]] || \
      die "OVMF pair publication identity が不正です"
  else
    warn "size/version が一致する OVMF_CODE.fd / OVMF_VARS.fd pair を手動配置してください"
  fi
  qemu-system-x86_64 --version
  qemu-system-aarch64 --version
}

main() {
  case "${1:-}" in
    -h|--help) echo "Usage: $0 [--host-only]  (skip guest tools, QEMU and firmware)"; return ;;
    ""|--host-only) ;;
    *) die "Usage: $0 [--host-only]" ;;
  esac
  (( $# <= 1 )) || die "Usage: $0 [--host-only]"
  [[ "$(uname -s)" == "Darwin" ]] || die "このスクリプトは macOS 専用です"
  [[ -f Cargo.toml && -f scripts/kagiroi_broker_install.py ]] \
    || die "Kagiroi repository root から実行してください"
  command -v brew >/dev/null 2>&1 \
    || die "Homebrew が見つかりません。https://brew.sh/ を参照してください"

  local package
  local -a packages=(python pkg-config)
  if [[ "${1:-}" != --host-only ]]; then
    packages+=(qemu nasm llvm lld)
  fi
  for package in "${packages[@]}"; do
    if brew list --versions "${package}" >/dev/null 2>&1; then
      ok "${package} は導入済みです"
    else
      info "brew install ${package}"
      brew install "${package}"
    fi
  done

  install_rustup
  rustup override unset --path "${REPO_ROOT}"
  rustup toolchain install
  cargo --version

  if [[ "${1:-}" != --host-only ]]; then
    configure_ovmf
  fi
  ok "bootstrap/install/configuration が完了しました"

  print_canonical_next_steps
}

if [[ "${BASH_SOURCE[0]}" == "$0" ]]; then
  main "$@"
fi
