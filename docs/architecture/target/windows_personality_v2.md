---
doc_id: ARCH-TARGET-WINDOWS-PERSONALITY-V2
type: design
status: draft
owner:
  - windows_compat
version: v2
source_of_truth: docs
applies_to:
  - libraryOS/windows_compat/**
related_tests: []
supersedes:
  - docs/design/windows_personality_v2.md
validated_at:
  commit: fa485c93a2aafd8e594a7712a01aaeb7543d30fc
  ci_job: manual-docs-governance-2026-03-08
replaced_by: null
generated_from: null
---
# Windows Personality v2（ネイティブ API とユーザー空間の PE32 実行）

最終更新: 2026-12-11 (JST)
ステータス: Draft

> 本文の `xtask-ci.yml` は手動でだけ起動できる workflow で、成功した実績はまだない。Windows personality の
> 試験と build は手元の broker から実行する。変更のたびに動く `ci.yml` には含まれない。詳細は
> `docs/ops/runbooks/github-actions-posture.md` を参照する。

## 1. 目的

Windows 互換を Exokernel 方針のまま userland で実装する。
現状の `libraryOS/windows_compat` は Kagiroi-native 向け API サブセットであり、v2 ではこれを **“互換レベル”として定義**し、段階的に拡張する。

## 2. 互換レベル

* **W0（Kagiroi-native Win API subset）**

  * `WriteConsole` 相当、`ExitProcess`、最小の error 取得など
  * 目的：Windows 風 API を使う Kagiroi-native アプリを成立させる（現行 `win_hello` 相当）
* **W1（ファイル/ハンドル/スレッド）**

  * `CreateFile/ReadFile/WriteFile/CloseHandle` を Kagiroi FS/ResId にマップ
  * `GetSystemTimeAsFileTime` 等の time API
* **W2（ネット・同期）**

  * Winsock を net_socket ring にマップ
  * WaitForSingleObject 等を WaitSet/イベントで実現
* **W3（将来: PE loader）**

  * PE 解析/リロケーション/インポート解決（範囲を限定して試験導入）

W0/W1 は Kagiroi ネイティブアプリ用の API である。配布済みの Windows 実行ファイルを読み込む開発用プロファイルは §6.2 に記す。

### 2.1 W0/W1 API 範囲（2026-02-28 時点）

| Level | API | 現行ステータス | テスト |
| --- | --- | --- | --- |
| W0 | `write_console` / `read_console` / `exit_process` / `get_std_handle` / `get_last_error` | 実装済み（`libraryOS/windows_compat/src/lib.rs`） | `std_handle_mapping`, `write_console_returns_len`, `last_error_maps_errno_and_status_to_win32` |
| W1 | `create_file` / `read_file` / `write_file` / `close_handle` | 実装済み（型タグ付き `Handle(u64)` + Kagiroi FS マッピング） | `create_write_read_file_roundtrip`, `typed_handle_roundtrip_preserves_kind_and_value`, `close_handle_distinguishes_std_and_file_handles` |
| W1 | `GetSystemTimeAsFileTime` 相当 | 実装済み（`FILETIME` 変換層 + telemetry 由来の単調カウンタを使用） | `file_time_from_unix_ms_preserves_windows_epoch_offset`, `get_system_time_as_file_time_uses_test_hook` |

### 2.2 互換レベル matrix と gate

| Level | 主系 gate | 補助 gate | 目的 |
| --- | --- | --- | --- |
| W0 | `out/broker/bin/kagiroi-broker --scope windows-compat --execution-class authority-free-local-diagnostic --timeout-secs <n> -- cargo test -p windows_compat` | なし | console/error/std handle の unit surface を固定。live Windows support proof ではない |
| W1 | `out/broker/bin/kagiroi-broker --scope windows-compat --execution-class authority-free-local-diagnostic --timeout-secs <n> -- cargo test -p windows_compat` | `out/broker/bin/kagiroi-broker --scope build-all --execution-class authority-free-local-diagnostic --timeout-secs <n> -- cargo run --package xtask -- build-all` で `win_hello.kex` を継続生成 | file/handle/error model を userland personality として固定。live PE execution proof ではない |

### 2.3 cross-runtime spawn matrix

| Runtime | 入口 | 期待 gate |
| --- | --- | --- |
| Kagiroi-native | `hello_world` / `busy_loop` / `yield_ping` | `out/broker/bin/kagiroi-broker --scope build-all --execution-class authority-free-local-diagnostic --timeout-secs <n> -- cargo run --package xtask -- build-all` |
| Linux personality | `SpawnRequestV3` + `execution_lifecycle.v1` endpoint | structured lifecycle verifier 未完成のため blocked |
| Windows personality | `win_hello` + `windows_compat` W0/W1 unit surface | `out/broker/bin/kagiroi-broker --scope build-all --execution-class authority-free-local-diagnostic --timeout-secs <n> -- cargo run --package xtask -- build-all` と `out/broker/bin/kagiroi-broker --scope windows-compat --execution-class authority-free-local-diagnostic --timeout-secs <n> -- cargo test -p windows_compat`。live PE execution proof は未完成 |

## 3. ハンドルモデル（v2 固定）

* Windows の `HANDLE` は “型タグ付きの `u64`” として userland で表現する
* 現在のタグ実装：`Std` / `File`（`Event` / `Thread` / `Process` / `Socket` は予約）
* `CloseHandle` は以下を明示
  * `Std` handle: no-op（成功）
  * `File` handle: Kagiroi FS の close を実行
  * 無効タグ/不正値: fail-closed（`ERROR_INVALID_HANDLE`）

## 4. I/O マッピング

* ファイルパス：Windows パスを userland で正規化し、Kagiroi の VFS（StorageOS）へ
* Console：DisplayOS/Shell へルーティング（ログと混線させない）
* ネット：Winsock 呼び出しは net_socket ring に変換する

## 5. エラー/ステータス

* `GetLastError` 相当は `windows_compat` 内部の mutex ベース状態で保持する
* `errno/status -> Win32` 変換表（最小）
  * `ENOENT -> ERROR_FILE_NOT_FOUND`
  * `EACCES/EPERM -> ERROR_ACCESS_DENIED`
  * `EBADF -> ERROR_INVALID_HANDLE`
  * `EINVAL -> ERROR_INVALID_PARAMETER`
  * `EAGAIN -> ERROR_RETRY`
  * その他は `ERROR_IO_DEVICE` へフォールバック

### 5.1 ECK-A5 ForeignBoundaryOS contract

Windows personality の WinAPI 境界も `libos_common::foreign_boundary` を使う。`issue_winapi_foreign_call_receipt` は `ForeignAbiKind::WinApi`、borrow-only policy、非ゼロ `trace_id` を要求し、copy-free shared-memory view は capture なしの borrow としてだけ成立する。

`kagiroi.foreign_call_receipt.v1` receipt は WinAPI call id、trace id、guest buffer、status を bind する。PE loader や Win32 policy を Kernel へ押し込まず、未整列/overflow/null/trace missing/capture は userland personality 側で fail-closed にする。

## 6. PE アプリケーションの実行

* loader は kernel に入れず、userland で

  1. PE 解析 → 2) セグメント map（exo_alloc_and_map）→ 3) リロケーション
     を行う
* インポートは “Kagiroi 提供 DLL（互換層）”で解決する設計を目標とする

### 6.1 loader / runtime matrix（2026-03-13 固定）

| 入力 | personality | 現行入口 | 現行ステータス | 次段階 |
| --- | --- | --- | --- | --- |
| KEX | Kagiroi-native | `native_importer` | 実装済み | hash/signature strict 化 |
| ELF | Linux | `elf_importer -> KEX -> SpawnRequest` | 実装済み（User + ELF first-run/CAS） | dynamic-link / PIE / TLS の導入 |
| PE/COFF | Windows | `User + PE` は fail-closed | W0/W1 API unit surface のみ。User + PE importer と live proof は未実装 | `pe_importer -> KEX -> SpawnRequest` |

- `windows_compat` は W0/W1 API と HANDLE model を先に固定し、PE loader は userland の後段 stream として分離する。
- 旧 host-generated DisplayOS `pe-hello` serial scenario alias と compatibility image generator は削除済みで、再生成・fallback・acceptance 利用を禁止する。
- 直接の `User + PE` 起動は fail-closed を維持する。§6.2 の ELF ランナーは開発用の別の入口である。release の判定には `pe_importer -> KEX -> SpawnRequest` と同一実行の structured execution receipt を要する。

### 6.2 AArch64 開発ゲストの Win32 ユーザー空間

#### Dawn から Jw_cad を導入する

ネットワークと永続 `/home` を備えた Windows 対応イメージでは、Dawn の端末で次のように操作する。

```text
pkg install jwcad
pkg show jwcad
pkg run jwcad
```

ゲストの共通 CLI は `pkg install <名前>` と `pkg uninstall <名前>`。たとえば `pkg uninstall jwcad` は、現在のユーザー世代から Jw_cad を削除する。ホームに保存した図面、他のパッケージ、P2 の過去の世代は保持する。もう一度削除すると `already_uninstalled` を返す。再導入は同じ `pkg install jwcad`。初回は公式配布元に接続し、照合済みのデータがストアに残っていればオフラインでも復元できる。

Dawn の `pkg list` と `pkg show <名前>` はシステムの置き場を参照する。カタログに登録された Windows アプリは、従来どおり `pkg show jwcad` でユーザー世代を照会できる。ユーザー世代を明示するには `pkg show <名前> --user` を使う。`pkg list --user` はこの CLI で導入したユーザーパッケージを一覧する。`--json` を末尾に付けると機械可読な結果と終了ステータスが得られる。通常の P2 パッケージは、読み取り専用カタログの `/usr/share/kagiroi/pkg/catalog/<名前>/package.kpkg`、あるいはユーザーが置いた `/home/dawn/.local/share/kagiroi/inbox/<名前>.kpkg`（P2 のパッケージディレクトリ）から同じコマンドで導入できる。名前、説明書き、ファイルツリーを P2 が照合する。P2 のシステムイメージに同名のパッケージがある場合は `pkg install <名前> --user` のようにユーザーストアを指定できる。イメージ側の変更は P2 の検証・確認と世代切り替えの対象になる。ゲストの POSIX プログラム向けには `/usr/bin/pkg` が同じ操作を提供する。Windows 実行器を含まないイメージにも `scripts/build_compat_rootfs.py --pkg-manager <AArch64用kagiroi-pkg>` で組み込める。

配布元は Jw_cad 公式サイト。カタログは 10.03.8 の URL、サイズ、SHA-256 を固定している。ゲストが通常の HTTPS 証明書検証付きでインストーラーを取得し、展開した431ファイルの名前とハッシュを照合する。検証後にゲストの `kagiroi-pkg pack` と `store add` が AArch64 ランチャーとアプリをユーザー世代に登録する。置き場は `/home/dawn/.local/share/kagiroi/pkg`。再度の導入では有効な世代とファイルを検証する。ダウンロードや照合に失敗した場合は先の世代を保持する。Jw_cad 本体の利用条件は作者のものが適用される。[公式配布ページ](https://www.jwcad.net/download.htm)・[作者の利用条件](https://www.jwcad.net/copyright.htm)

実行器は起動時にパッケージ世代と実行ファイルを照合する。付属の図形やヘルプは Windows アプリが最初に読む時に、同じ索引の SHA-256 と照合する。保存では、内容と保存先ディレクトリをディスクに同期してから完了を返す。

導入した Jw_cad 専用の仮想 Windows レジストリには、配布元の設定に従い `.jww` と `Jwwin.document` の起動コマンドを登録する。ゲストデスクトップやホストの既定アプリは利用者の設定に従う。Dawn の録画器は `dialog_wait` を受けると、ダイアログ内部の画素が QEMU の画面にそろったフレームを保存してから次の入力を送る。

付属の図面は `pkg run jwcad --document Test1.jww --save-copy /home/dawn/edited.jww` で開ける。編集後に Jw_cad の保存を実行し、閉じてから `pkg run jwcad --document /home/dawn/edited.jww` で保存結果を開く。

配布イメージを作る側は、このリポジトリの `tools/kagiroi_pkg_tool` から作った AArch64 Linux 用 `kagiroi-pkg` を `scripts/kagiroi_windows_guest.py --runtime-only --pkg-manager <kagiroi-pkg> --zig <zig>` に渡す。このモードはパッケージ管理コマンド、汎用 Win32 実行器、取得レシピ、リンクしたライブラリの MIT・BSD の許諾文を収録する。Jw_cad のインストーラー・実行ファイル・図面はゲストでの導入時に取得する。QEMU の開発イメージには下記の `--windows-guest` を使い、オンライン導入を試す起動では `--with-net` を指定する。

#### 手元の Windows アプリを組み込んだ開発イメージ


Dawn の `open` は、通常のユーザーアプリと同じ名前空間・イメージハッシュ検査を通して `/usr/bin/winrun` を起動する。ランナーは、アプリと付属ファイルのバイト列を取り込み時の SHA-256 と照合し、仮想 C ドライブに渡す。PE32 のロード、i386 命令の実行、DLL・Win32 API、GDI、ウィンドウと入力は `libraryOS/windows_compat/runner` のプロセスが所有する。画面は DisplayOS の Wayland ソケットと共有メモリを使う。Kernel は既存の rootfs を不透明なデータとしてブートイメージに収録する。境界検査は Kernel のソースに Windows ランナーや DLL ディスパッチを持ち込む変更を検出する。

32 ビット x86 の実行を高速化するため、バンドル作成時に PE32 の読み取り専用コードから直接呼び出される基本ブロックを選び、AArch64 のランナーに事前コンパイルする。実行時には Windows の仮想アドレス、ページの実行・書き込み権限、現在の命令バイトを照合する。ほかのアドレスではネイティブ実装の i386 命令実行器を使い、未対応の命令・例外・Win32 呼び出しは同じプロセスの参照実装へ渡す。いずれも同じレジスタとページを共有する。

実行器は版と SHA-256 を固定した Browser86、QuickJS、stb_truetype の MIT 条項を使用する。英字には DOSGothic、かな・漢字には DOSPilgi を優先し、足りない字形はもう一方から取る。両書体ともオリジナルの MIT 許諾で同梱する。許諾文はゲストの `/opt/kagiroi/windows/licenses/` に収録する。Jw_cad や利用者の図面は利用者が用意するローカル入力である。[Browser86](https://github.com/SamG-Coder/Browser86/blob/d5ff8e77b9c37484c89ec5f36506ae7c7d6b4c65/LICENSE)・[QuickJS](https://bellard.org/quickjs/)・[stb_truetype](https://github.com/nothings/stb/blob/6b5799bae8a1fe3792691ef4b72ae26434c3e799/stb_truetype.h)・[DOSGothic・DOSPilgi](https://github.com/hurss/fonts/blob/3fc1181c6b4af095206068188c3ea966d6738add/LICENSE.txt)

ローカルの独立 checkout で、実行ファイルと一緒に使う DLL・データだけを一つのディレクトリに用意する。最初のコマンドは固定した公開ソースを取得して検証し、Zig の C コンパイラで AArch64 用 ELF をビルドする。検証済みのソースを手元で指定するオプションは `--help` で確認できる。

```bash
python3 -I -S scripts/kagiroi_windows_guest.py --app-dir "/path/to/JWW" --entry Jw_win.exe --name Jw_cad --zig /path/to/zig
out/broker/bin/kagiroi-broker --scope compat-rootfs-materialize --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- python3 scripts/build_compat_rootfs.py --keep-cache --windows-guest
out/broker/bin/kagiroi-broker --scope windows-rootfs --execution-class authority-free-local-diagnostic --timeout-secs 900 -- cargo run --package xtask -- --arch aarch64 check windows-rootfs
out/broker/bin/kagiroi-broker --scope windows-desktop --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- cargo run --package xtask -- --arch aarch64 run --windows-guest --desktop
```

日本語版のバージョンリソースを持ち、英語版を併記しない実行ファイルでは、Win32 の既定 ANSI/OEM コードページに 932 を選ぶ。混在した言語や版情報のない実行ファイルでは、起動引数 `--ansi-code-page 932` または `--ansi-code-page 1252` で指定できる。JWW 旧版の Shift-JIS 文字列とフォント名は、読み書きの両方向で同じ設定を使う。変換表の MIT 許諾文は配布物に同梱する。[iconv-lite の変換表](https://github.com/ashtuchkin/iconv-lite/blob/d13de386c07a1574425811f8f219c181c633e88d/encodings/tables/shiftjis.json)・[MIT 許諾文](https://github.com/ashtuchkin/iconv-lite/blob/d13de386c07a1574425811f8f219c181c633e88d/LICENSE)

Dawn の端末で `open Jw_cad` を実行する。同梱した別の実行ファイルは `open Jw_cad --exe example.exe` で選べる。`--` の後の引数は Windows プログラムに渡る。既定プロファイルでもアプリの変更後でも rootfs の入力は改めて照合される。現在のインポート上限はアプリと付属データを合わせて 64 MiB で、対象はネイティブ i386 の GUI・コンソール PE32 である。未実装 API・命令に到達した場合は対象を診断として返す。

ゲストの図面を読み、編集結果を別名で取り出す例を示す。両パスはゲスト内のファイルを指す。

```text
open Jw_cad --document /opt/kagiroi/windows/app/Test1.jww --save-copy /tmp/Edited.jww
```

タイトルバーは開いている図面名を示し、拡大・復元・閉じる操作を Windows アプリに渡す。描画にはウィンドウごとのクリップと Win32 共通 DC の初期状態を使い、ボタンをアプリ自身が描くときは `WM_DRAWITEM` を渡す。

`--document` は指定した図面を仮想ドライブの `C:\Drawings` に読み込み、Windows アプリの第 1 引数に渡す。`--save-copy` はその図面への書き込みが完了してハンドルが閉じた時点の内容を指定先に出力する。既存のファイルがあると `Edited.2.jww` のように番号が付く。他の仮想ファイルはプロセス内に留まる。再起動を越えて保持するには、出力先に永続化されたゲストのファイルシステムを指定する。

`kagiroi.windows.execution.v1` は実行ファイルのハッシュ、終了・停止位置、画面が入力を待った時点、保存したコピーのハッシュを開発診断として記録する。0.16 の release acceptance は同一 run の専用 importer・spawn・trace 契約を要する。

## 7. 既存 docs とのマッピング

* 補完

  * `docs/architecture/as-is/architecture.md` の Windows 互換方針 → 本書で互換レベル/DoD を固定
* 参照

  * `libraryOS/windows_compat`（現行実装）
  * `docs/architecture/as-is/runtime.md` / `docs/architecture/as-is/network_ipc.md`（I/O/FS/Net の共通基盤）

## 8. DoD

* [x] W0/W1 の API 範囲が明記され、テストがある
* [x] W0/W1 の unit gate を broker 経由で実行できる（`out/broker/bin/kagiroi-broker --scope windows-compat --execution-class authority-free-local-diagnostic --timeout-secs <n> -- cargo test -p windows_compat`）。これは live PE execution proof ではない
* [x] HANDLE モデルが固定され、漏れなく Close が定義される（`Handle(u64)` + kind タグ導入、`CloseHandle` の std/file/invalid 振る舞いをテストで固定）
* [x] エラー変換規約が固定される（`get_last_error` と `errno/status -> Win32` の最小変換表を実装・テスト）

## 9. 依存関係

* StorageOS の VFS API
* net_socket ring の安定化
* runtime の Status/trace_id

## 10. ロールバック戦略

* Windows personality は独立クレートであり、問題が出たら feature で無効化できる
* W1 以降は段階導入し、W0 は常に維持する
