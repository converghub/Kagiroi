#!/usr/bin/env bash
# 境界検査を固定した Linux の仮想マシンの中で動かすための起動役。
# broker だけがこの形のコマンドを descendant-contained として受け付ける。
# 渡された実行ファイルのダイジェストを確かめ、写しに仮想化の権限を付けて署名し、置き換わる。
set -euo pipefail

if [[ "$#" -ne 10 || "$1" != "--boundary-policy-capture" ]]; then
    echo 'usage: kagiroi_mac_vz_containerization_controller_test.sh --boundary-policy-capture <unsigned-runner> <sha256> <boot-root> <sha256> <builder-root> <sha256> <workload-root> <sha256> <fresh-evidence-root>' >&2
    exit 2
fi

unsigned_runner="$2"
expected_unsigned_sha256="$3"
evidence_root="${10}"
repo_root=$(cd -- "$(/usr/bin/dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)
entitlements_file="$repo_root/tools/mac_vz_execution_domain/containerization_controller/Entitlements/KagiroiContainerizationExecutionBindingDiagnostic.entitlements.plist"
[[ "${KAGIROI_BUILD_BROKER_EXECUTION_CLASS:-}" == "descendant-contained" ]] || exit 74
[[ "$unsigned_runner" == /* && "$evidence_root" == /* && ! -e "$evidence_root" && ! -L "$evidence_root" ]] || exit 74
[[ "$expected_unsigned_sha256" =~ ^sha256:[0-9a-f]{64}$ ]] || exit 74
unsigned_line=$(/usr/bin/shasum -a 256 "$unsigned_runner") || exit 74
[[ "${unsigned_line%% *}" == "${expected_unsigned_sha256#sha256:}" ]] || exit 74
/bin/mkdir -m 700 "$evidence_root" || exit 74
signed_runner="$evidence_root/kagiroi-containerization-execution-binding-diagnostic"
/bin/cp -p "$unsigned_runner" "$signed_runner" || exit 74
/usr/bin/codesign --force --sign - --entitlements "$entitlements_file" "$signed_runner" || exit 74
/usr/bin/codesign --verify --all-architectures --verbose=4 "$signed_runner" || exit 74
exec "$signed_runner" "$@"
