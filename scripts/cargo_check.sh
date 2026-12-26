#!/usr/bin/env bash
# Read-only Rust/Cargo active-selection diagnostic for Kagiroi.
#
# This script never builds, tests, cleans, downloads or starts QEMU. Mutating
# project commands must use BuildFlightBrokerV1. Exit zero means that rustup
# selects the version of rust-toolchain.toml here and has its components and
# targets. Otherwise the commands that put it right go to stderr, last.

set -Eeuo pipefail

unset \
  KAGIROI_REMOTE_OPS_TOKEN \
  KAGIROI_REMOTE_OPS_FIXED_TOKEN \
  KAGIROI_REMOTE_OPS_TOKEN_FILE \
  KAGIROI_REMOTE_OPS_AUTHORITY_CONTRACT \
  KAGIROI_REMOTE_OPS_AUTHORITY_FD \
  KAGIROI_REMOTE_OPS_AUTHORITY_ID

readonly SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)"
readonly REPO_ROOT="$(cd -- "${SCRIPT_DIR}/.." && pwd -P)"
cd "${REPO_ROOT}"

readonly TOOLCHAIN_CONTRACT="${REPO_ROOT}/rust-toolchain.toml"

export RUSTUP_AUTO_INSTALL=0

missing=0
readonly SETUP="python3 dev.py setup"

show_command() {
  local command_name=$1
  if command -v "${command_name}" >/dev/null 2>&1; then
    printf '[OK]   %-8s %s\n' "${command_name}" "$(command -v "${command_name}")"
    local version_output
    if version_output="$("${command_name}" --version 2>&1)"; then
      printf '%s\n' "${version_output}"
    else
      printf '%s\n' "${version_output}"
      printf '[FAIL] %s --version\n' "${command_name}"
      missing=1
    fi
  else
    printf '[MISS] %s\n' "${command_name}"
    missing=1
  fi
}

# The value of a key in rust-toolchain.toml. A list, which can take several
# lines, is joined by commas.
toolchain_setting() {
  tr '\n' ' ' <"${TOOLCHAIN_CONTRACT}" \
    | sed -nE "s/.* $1 = (\"[^\"]*\"|\[[^]]*\]).*/\\1/p" | tr -d '[]" ' | sed 's/,$//'
}

# What rust-toolchain.toml names and rustup does not have, one per line.
# Naming the version keeps every rustup from installing it.
missing_parts() {
  local channel installed name
  channel="$(toolchain_setting channel)"
  if ! installed="$(rustup component list --installed --toolchain "${channel}" 2>/dev/null)"; then
    printf '%s\n' "${channel}"
    return
  fi
  # rustup lists rust-src as such and the rest with their target. It calls some
  # components "-preview" and shows them without it.
  installed="$(sed 's/-preview//' <<<"${installed}")"
  for name in $(toolchain_setting components | tr ',' ' '); do
    grep -qE "^${name%-preview}(-|\$)" <<<"${installed}" || printf '%s\n' "${name}"
  done
  for name in $(toolchain_setting targets | tr ',' ' '); do
    grep -qx "rust-std-${name}" <<<"${installed}" || printf '%s\n' "${name}"
  done
}

# Usage: show_fix <reason in Japanese> <reason in English> <command>...
show_fix() {
  printf '%s次の順に実行してください。\n%s Run these commands in this order:\n\n' "$1" "$2"
  shift 2
  printf '  %s\n' "$@" "${SETUP}"
}

main() {
  # What follows is one report, whatever rustup writes where. Only the last
  # lines, which dev.py shows, go to stderr.
  exec 3>&2 2>&1
  printf 'Kagiroi Rust/Cargo active-selection diagnostic\n'
  printf 'repository: %s\n' "${REPO_ROOT}"
  printf 'toolchain contract: %s\n\n' "${TOOLCHAIN_CONTRACT}"

  if ! command -v rustup >/dev/null 2>&1 || ! command -v cargo >/dev/null 2>&1; then
    printf '[MISS] rustup or cargo\n'
    local environment='if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi'
    if [[ -f "${HOME}/.cargo/env" ]]; then
      show_fix 'cargo が見つかりません。1行目は、ターミナルを開くたびに必要です。' \
        'cargo was not found. Every new terminal needs the first line.' "${environment}" >&3
    else
      local script=setup_linux.sh
      [[ "$(uname -s)" != Darwin ]] || script=setup_macos.sh
      show_fix 'rustup が見つかりません。README.md の「必要なものを入れる」に説明があります。' \
        'rustup was not found. "Install the tools" in README.en.md has the details.' \
        "./scripts/${script} --host-only" "${environment}" >&3
    fi
    exit 1
  fi

  local parts
  parts="$(missing_parts)"
  if [[ -n "${parts}" ]]; then
    printf '[MISS] %s\n' ${parts}
    local -a commands=()
    [[ -z "${RUSTUP_TOOLCHAIN:-}" ]] || commands+=("unset RUSTUP_TOOLCHAIN")
    # rustup before 1.28 does not read rust-toolchain.toml here by itself.
    commands+=("rustup toolchain install $(toolchain_setting channel) --profile minimal --component $(toolchain_setting components) --target $(toolchain_setting targets)")
    show_fix "Rust に足りないものがあります（$(paste -sd ' ' - <<<"${parts}")）。" \
      "Some parts of Rust are missing ($(paste -sd ' ' - <<<"${parts}"))." "${commands[@]}" >&3
    exit 1
  fi

  show_command rustup
  show_command rustc
  show_command cargo

  local active_toolchain
  if active_toolchain="$(rustup show active-toolchain)" &&
    [[ "${active_toolchain}" == *"${TOOLCHAIN_CONTRACT}"* ]]; then
    printf '[OK]   active toolchain is bound by rust-toolchain.toml\n'
    printf '%s\n' "${active_toolchain}"
  else
    printf '[FAIL] active toolchain is not bound by %s\n' \
      "${TOOLCHAIN_CONTRACT}"
    printf '%s\n' "${active_toolchain:-unavailable}"
    local command="rustup override unset"
    [[ -z "${RUSTUP_TOOLCHAIN:-}" ]] || command="unset RUSTUP_TOOLCHAIN"
    show_fix '別の版の Rust が選ばれています。' 'Another version of Rust is selected.' "${command}" >&3
    exit 1
  fi

  rustup show || missing=1

  if (( missing != 0 )); then
    printf '%s\n' 'Rust を起動できません。[FAIL] の行にある理由を直してから、もう一度実行してください。' \
      'Rust does not start. Fix what the [FAIL] line says, then run it again.' "" "  ${SETUP}" >&3
    exit 1
  fi
  if [[ "${1:-}" == "--check-only" ]]; then return 0; fi
  cat <<'EOF'

次はこの checkout に broker を導入し、QEMU を使わずにパッケージ形式をテストできます。

  python3 dev.py setup
  python3 dev.py pkg

開発サイクルを使う前に、作業用の容量や RAM 予約の設定を確認してください。

  python3 dev.py doctor

ゲスト実行とリリースには別の検証が必要です。固定 VM での検査は
docs/ops/runbooks/workflow-gates.md の「Contained boundary-policy」を参照してください。
EOF
}

if [[ "${BASH_SOURCE[0]}" == "$0" ]]; then
  main "$@"
fi
