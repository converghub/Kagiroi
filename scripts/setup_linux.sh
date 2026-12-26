#!/usr/bin/env bash
# Kagiroi Linux host bootstrap.
#
# This script only installs/configures host dependencies. Builds, tests, QEMU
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

readonly RED=$'\033[0;31m'
readonly GREEN=$'\033[0;32m'
readonly YELLOW=$'\033[1;33m'
readonly BLUE=$'\033[0;34m'
readonly NC=$'\033[0m'

info() { printf '%sℹ️  %s%s\n' "${BLUE}" "$*" "${NC}"; }
ok() { printf '%s✅ %s%s\n' "${GREEN}" "$*" "${NC}"; }
warn() { printf '%s⚠️  %s%s\n' "${YELLOW}" "$*" "${NC}"; }
die() { printf '%s❌ %s%s\n' "${RED}" "$*" "${NC}" >&2; exit 1; }

trap 'code=$?; printf "%s❌ setup failed at line %s (exit=%s)%s\n" "${RED}" "${LINENO}" "${code}" "${NC}" >&2; exit "${code}"' ERR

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

# Print the path of a system program that only root can change, or fail.
trusted_system_executable() {
  local name=$1
  local base
  local candidate
  local resolved
  local metadata
  local owner
  local mode
  local folder

  [[ "${name}" =~ ^[A-Za-z0-9._+-]+$ ]] || return 1
  [[ -x /usr/bin/readlink && -x /usr/bin/stat ]] || return 1
  for base in /usr/bin /usr/sbin /bin /sbin; do
    candidate="${base}/${name}"
    [[ -f "${candidate}" && -x "${candidate}" ]] || continue
    resolved="$(/usr/bin/readlink -f -- "${candidate}")" || continue
    # Ubuntu 25.10 and later keep sudo-rs and the Rust coreutils under /usr/lib/cargo/bin.
    case "${resolved%/*}" in
      /usr/bin|/usr/sbin|/bin|/sbin|/usr/lib/cargo/bin|/usr/lib/cargo/bin/coreutils) ;;
      *) continue ;;
    esac
    folder="${resolved}"
    while :; do
      metadata="$(/usr/bin/stat -Lc '%u %a' -- "${folder}")" || break
      owner="${metadata%% *}"
      mode="${metadata#* }"
      if [[ "${owner}" != "0" ]] || (( (8#${mode} & 8#022) != 0 )); then
        metadata=""
        break
      fi
      [[ "${folder}" != / ]] || break
      folder="${folder%/*}"
      folder="${folder:-/}"
    done
    [[ -n "${metadata}" ]] || continue
    # One program that serves as many commands chooses by the name it is called with.
    if [[ "${resolved##*/}" == coreutils ]]; then
      resolved="${candidate}"
    fi
    printf '%s\n' "${resolved}"
    return 0
  done
  return 1
}

as_root() {
  local sudo_path
  sudo_path="$(trusted_system_executable sudo)" || \
    die "root-owned system sudo が必要です。導入後に標準ユーザーで再実行してください"
  "${sudo_path}" -- "$@"
}

install_host_packages() {
  local manager=""
  local candidate
  local env_path
  for candidate in apt-get dnf yum pacman zypper; do
    # An absent candidate is normal. Keep it out of the inherited ERR trap.
    if manager="$(trusted_system_executable "${candidate}" || exit 1)"; then
      break
    fi
  done
  [[ -n "${manager}" ]] || \
    die "root-owned package manager (apt-get/dnf/yum/pacman/zypper) が見つかりません"

  info "ホスト依存物をインストールします"
  local -a install packages guest
  case "${manager##*/}" in
  apt-get)
    env_path="$(trusted_system_executable env)" || die "root-owned system env が見つかりません"
    as_root "${env_path}" DEBIAN_FRONTEND=noninteractive "${manager}" update
    install=("${env_path}" DEBIAN_FRONTEND=noninteractive "${manager}" install -y)
    packages=(build-essential curl git python3 pkg-config procps libssl-dev)
    guest=(libarchive-tools qemu-system-x86 qemu-system-arm qemu-system-gui ovmf)
    ;;
  dnf|dnf-3|dnf5)
    install=("${manager}" install -y)
    packages=(gcc gcc-c++ make curl git python3 pkgconf-pkg-config procps-ng openssl-devel)
    guest=(bsdtar qemu-system-x86 qemu-system-aarch64 qemu-ui-sdl edk2-ovmf)
    ;;
  yum)
    install=("${manager}" install -y)
    packages=(gcc gcc-c++ make curl git python3 pkgconfig procps-ng openssl-devel)
    guest=(qemu-system-x86 edk2-ovmf)
    ;;
  pacman)
    install=("${manager}" -Syu --needed --noconfirm)
    packages=(base-devel curl git python pkgconf procps-ng openssl)
    guest=(libarchive qemu-system-x86 qemu-system-aarch64 qemu-ui-sdl edk2-ovmf)
    ;;
  zypper)
    install=("${manager}" --non-interactive install)
    packages=(gcc gcc-c++ make curl git python3 pkg-config procps libopenssl-devel)
    guest=(qemu-x86 qemu-arm edk2-ovmf)
    ;;
  *) die "package manager identity が不正です: ${manager}" ;;
  esac
  if [[ "${1:-}" != --host-only ]]; then
    packages+=(cpio nasm clang llvm lld "${guest[@]}")
  fi
  as_root "${install[@]}" "${packages[@]}"
}

# The value of a key in rust-toolchain.toml. A list, which can take several
# lines, is joined by commas.
toolchain_setting() {
  tr '\n' ' ' <"${REPO_ROOT}/rust-toolchain.toml" \
    | sed -nE "s/.* $1 = (\"[^\"]*\"|\[[^]]*\]).*/\\1/p" | tr -d '[]" ' | sed 's/,$//'
}

install_rustup() {
  export PATH="${HOME}/.cargo/bin:${PATH}"
  if [[ -f "${HOME}/.cargo/env" ]]; then
    # shellcheck source=/dev/null
    source "${HOME}/.cargo/env"
  fi

  if ! command -v rustup >/dev/null 2>&1; then
    command -v curl >/dev/null 2>&1 || die "curl が見つかりません"
    info "rustup をインストールします"
    RUSTUP_INSTALLER_TMP="$(
      mktemp "${TMPDIR:-/tmp}/kagiroi-rustup.XXXXXX"
    )"
    curl --proto '=https' --tlsv1.2 --fail --silent --show-error \
      https://sh.rustup.rs --output "${RUSTUP_INSTALLER_TMP}"
    # Only the version that rust-toolchain.toml names is installed, below.
    sh "${RUSTUP_INSTALLER_TMP}" -y --no-modify-path --profile minimal --default-toolchain none
    rm -f -- "${RUSTUP_INSTALLER_TMP}"
    RUSTUP_INSTALLER_TMP=""
    # shellcheck source=/dev/null
    source "${HOME}/.cargo/env"
  fi

  info "rust-toolchain.toml の toolchain contract を構成します"
  rustup override unset --path "${REPO_ROOT}"
  # rustup before 1.28, as in Ubuntu 24.04, does not read the file here by itself.
  rustup toolchain install "$(toolchain_setting channel)" --profile minimal \
    --component "$(toolchain_setting components)" --target "$(toolchain_setting targets)"
  cargo --version
}

configure_ovmf() {
  local ovmf_dir
  ovmf_dir="$(ensure_ovmf_destination_root)"
  validate_ovmf_destinations "${ovmf_dir}"

  local code_ready=false
  local vars_ready=false
  [[ -f "${ovmf_dir}/OVMF_CODE.fd" ]] && code_ready=true
  [[ -f "${ovmf_dir}/OVMF_VARS.fd" ]] && vars_ready=true

  if [[ "${code_ready}" == "${vars_ready}" && "${code_ready}" == "false" ]]; then
    local pair
    local source_code
    local source_vars
    local -a pairs=(
      "/usr/share/OVMF/OVMF_CODE.fd|/usr/share/OVMF/OVMF_VARS.fd"
      "/usr/share/OVMF/OVMF_CODE_4M.fd|/usr/share/OVMF/OVMF_VARS_4M.fd"
      "/usr/share/edk2/ovmf/OVMF_CODE.fd|/usr/share/edk2/ovmf/OVMF_VARS.fd"
      "/usr/share/edk2/x64/OVMF_CODE.fd|/usr/share/edk2/x64/OVMF_VARS.fd"
      "/usr/share/ovmf/x64/OVMF_CODE.fd|/usr/share/ovmf/x64/OVMF_VARS.fd"
      "/usr/share/qemu/ovmf-x86_64-code.bin|/usr/share/qemu/ovmf-x86_64-vars.bin"
    )
    for pair in "${pairs[@]}"; do
      source_code="${pair%%|*}"
      source_vars="${pair#*|}"
      if [[ -f "${source_code}" && -f "${source_vars}" ]]; then
        install -m 0644 "${source_code}" "${ovmf_dir}/OVMF_CODE.fd"
        install -m 0644 "${source_vars}" "${ovmf_dir}/OVMF_VARS.fd"
        [[ -f "${ovmf_dir}/OVMF_CODE.fd" &&
          ! -L "${ovmf_dir}/OVMF_CODE.fd" &&
          -f "${ovmf_dir}/OVMF_VARS.fd" &&
          ! -L "${ovmf_dir}/OVMF_VARS.fd" ]] || \
          die "OVMF pair publication identity が不正です"
        code_ready=true
        vars_ready=true
        break
      fi
    done
  elif [[ "${code_ready}" != "${vars_ready}" ]]; then
    warn "OVMF firmware が片方だけ存在します。size/version が一致する pair を手動配置してください"
  fi

  if command -v qemu-system-aarch64 >/dev/null 2>&1; then
    qemu-system-aarch64 --version
  else
    warn "デスクトップには qemu-system-aarch64 と SDL 対応の表示環境が必要です"
  fi

  if command -v qemu-system-x86_64 >/dev/null 2>&1; then
    qemu-system-x86_64 --version
  else
    warn "qemu-system-x86_64 が PATH にありません"
  fi

  [[ "${code_ready}" == "true" ]] || warn "${ovmf_dir}/OVMF_CODE.fd を手動配置してください"
  [[ "${vars_ready}" == "true" ]] || warn "${ovmf_dir}/OVMF_VARS.fd を手動配置してください"
}

find_python() {
  local name
  for name in python3 python3.14 python3.13 python3.12 python3.11; do
    if command -v "${name}" >/dev/null 2>&1 \
      && "${name}" -c 'import sys; sys.exit(sys.version_info < (3, 11))'; then
      printf '%s\n' "${name}"
      return 0
    fi
  done
  return 1
}

print_canonical_next_steps() {
  local python=${1:-python3}
  cat <<EOF

リポジトリのルートに移動し、今お使いのシェルで次の3行を実行してください。

  if [ -f "\$HOME/.cargo/env" ]; then . "\$HOME/.cargo/env"; fi
  ${python} dev.py setup
  ${python} dev.py example

setup は Rust の設定を確認して broker を導入します。example で登録と復元を試せます。パッケージ全体の検査は ${python} dev.py pkg で実行します。
固定 VM での検査は docs/ops/runbooks/workflow-gates.md の「Contained boundary-policy」を参照してください。
EOF
}

main() {
  case "${1:-}" in
    -h|--help) echo "Usage: $0 [--host-only]  (skip guest tools, QEMU and firmware)"; return ;;
    ""|--host-only) ;;
    *) die "Usage: $0 [--host-only]" ;;
  esac
  (( $# <= 1 )) || die "Usage: $0 [--host-only]"
  [[ "$(uname -s)" == "Linux" ]] || die "このスクリプトは Linux 専用です"
  [[ "${EUID}" -ne 0 ]] || \
    die "root 直実行は禁止です。標準ユーザーで実行し package 操作だけ sudo 昇格してください"
  [[ -f Cargo.toml && -f scripts/kagiroi_broker_install.py ]] \
    || die "Kagiroi repository root から実行してください"

  install_host_packages "$@"
  install_rustup
  if [[ "${1:-}" != --host-only ]]; then
    command -v bsdtar >/dev/null 2>&1 || warn "互換 rootfs の作成には bsdtar が必要です"
    configure_ovmf
  fi
  local python
  if ! python="$(find_python || exit 1)"; then
    warn "Python 3.11 以降が見つかりません。Ubuntu 22.04 では sudo apt-get install python3.11 で導入できます。導入後は、次の python3 を新しい Python の名前（python3.11 など）に読み替えてください"
    python=python3
  fi
  ok "bootstrap/install/configuration が完了しました"
  print_canonical_next_steps "${python}"
}

if [[ "${BASH_SOURCE[0]}" == "$0" ]]; then
  main "$@"
fi
