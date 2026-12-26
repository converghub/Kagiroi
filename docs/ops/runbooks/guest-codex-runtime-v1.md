---
doc_id: OPS-RUNBOOK-GUEST-CODEX-RUNTIME-V1
type: runbook
status: active
owner:
  - displayos
  - xtask
version: 2026-12-guest-codex-v2
source_of_truth: docs/ops/runbooks/guest-codex-runtime-v1.md
applies_to:
  - scripts/kagiroi_dawn_security_key.py
  - xtask/src/cmd/run_parts/run_command_impl.rs
  - xtask/fixtures/dawn/**
related_tests:
  - scripts/tests/test_kagiroi_dawn_security_key.py
supersedes: []
validated_at:
  commit: open-source-trim-2026-12-25
  ci_job: doc-lint
replaced_by: null
generated_from: null
---

# Dawn の端末から公式 CLI とブラウザを使う

Dawn の端末で公式 Codex CLI の `codex login` を起動し、同じゲストのブラウザでサインインの画面を開くための手順です。
CPU で描画する開発診断用の構成で、AArch64 だけを対象にします。結果は受け入れの判定に使いません。

## イメージを作って起動する

検証済みの公式 ARM64 パッケージをホストに置き、`CODEX_NATIVE_PACKAGE` にそのパスを入れます。
ブラウザは `--dawn-browser` に `netsurf`、`firefox`、`chrome`、`chromium` のどれかを指定します。

```sh
out/broker/bin/kagiroi-broker --scope dawn-chromium-display \
  --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- \
  cargo run --package xtask -- --arch aarch64 run --desktop --desktop-renderer cpu \
  --display-backend cocoa --smp 1 --with-net --dawn-browser chromium \
  --codex-native-package "$CODEX_NATIVE_PACKAGE" --timeout 1500
```

- イメージの生成には、ホストの `update-mime-database` を使う。PATH にないときは、ルートファイルシステムを作るときに `--mime-database-tool` で実行ファイルを指定する。
- 既存のイメージで `COMPAT_ROOTFS_STALE_IN_BOUND_FLIGHT` が出たときは、[compat rootfs の更新手順](build-and-run-runbook.md#materialize-the-external-compat-rootfs)に従う。入力照会では `KAGIROI_DAWN_BROWSER` と `KAGIROI_CODEX_NATIVE_PACKAGE` を起動時とそろえる。
- Chromium の補助プログラムは、ゲストの中では所有者が root、モードが `04755` になる。ホストの作業ディレクトリには通常の実行ファイルとして展開する。

## ページを開く

Dawn の端末で `open chromium about:blank` のように入力すると、ブラウザだけを起動できます。
ほかのブラウザは `open firefox-esr <URL>`、`open netsurf-gtk` です。ほかのサイトへは、ブラウザのアドレスバーから移ります。

## `codex login` から開く

Dawn の端末に `codex login` と入力します。CLI はゲストの localhost にコールバックの待受を作ります。
Dawn はその端末の専用の出力から、公式オリジン、PKCE、ローカルコールバックを持つ URL を取り出し、同じゲストのブラウザに渡します。
URL を端末に貼り直す操作は要りません。Firefox ESR と Google Chrome の両方があるときは Firefox ESR を使います。
認証 URL のクエリ、コード、アカウントの情報は、実行の記録に残しません。

## 確かめたところと、まだのところ

公開前の版を AArch64 のゲストで動かした結果です。この版では試し直していません。

| ブラウザ | 確かめたところ | できないこと、確かめていないこと |
| --- | --- | --- |
| NetSurf GTK | 付属の HTML、外部の HTTPS のページの本文 | JavaScript を使うサインインのフォームは描けない |
| Firefox ESR | 窓、アドレスバー、`about:license` の本文、`codex login` から開いたサインインのフォーム | 最初の読み込みに失敗し、開き直した回がある。ゲストの中に本人確認の装置はない |
| Google Chrome | プログラムの起動 | 窓が出る前に終了した。UID 0 での起動は Chrome が拒否する |
| Chromium | 窓、公開ページの英語の本文、スクロールバー、日本語の文字。UID 1000 で起動する | 最初の読み込みに失敗し、読み込み直した回がある |

どのブラウザでも、アカウントでのサインインの完了、`codex login status` での確認、モデルからの応答は確かめていません。

起動や表示が止まるときは、次の試験を通常の Dawn の端末から再生すると、原因を分けて調べられます。ソースは
`xtask/fixtures/dawn/` と `xtask/fixtures/wayland_audit/` にあります。

| 試験 | 調べること |
| --- | --- |
| `epoll-pipe-wakeup.json` | パイプへの書き込みで epoll の待機が起きるか |
| `parallel-recvmsg.json` | 複数のスレッドが同時に受信を待てるか |
| `mixed_xdg_versions.py`、`mixed_seat_versions.py` | 同じ接続で違う版の窓と入力装置を使えるか。2つを同じディレクトリに置いて実行する |
| `no_new_privs.pl` | 権限獲得の禁止が fork と exec に引き継がれるか |
| `getres_ids.pl` | UID と GID の読み取りが正しいか |

Chromium の起動前にメモリが足りないときは、OrchestratorOS の `KAGIROI_NATIVE_HEAP_FAILURE_V1` の記録を見ます。

## macOS に接続した物理セキュリティキーを Dawn で使う

`scripts/kagiroi_dawn_security_key.py` は、選んだ装置の FIDO HID インターフェースを macOS の IOHID で開き、一つのゲストに接続します。
USB の vendor ID と product ID を指定します。同じ型のキーが複数あるときは、接続ポートの location ID も指定します。
起動には Chromium と署名済みの AArch64 Codex パッケージを使います。ゲストを起動する broker は、このスクリプトが呼び出します。

```sh
/usr/bin/python3 -I -S -B scripts/kagiroi_dawn_security_key.py \
  --vendor "$USB_VENDOR_ID" --product "$USB_PRODUCT_ID" --location "$USB_LOCATION_ID" \
  --codex-native-package "$CODEX_NATIVE_PACKAGE" --desktop-disk "$DESKTOP_DISK"
```

- 認証器だけを調べるときは、スクリプト名の直後に `--probe-guest` を加える。ゲストで作った乱数を CTAPHID_INIT の応答と照合し、続いて CTAP2 GetInfo の結果を確かめる。公開前の版で、市販のセキュリティキーから両方の応答を受け取った。
- 窓のないホストでは `--headless` を指定し、表示された Unix ソケットに、手元の VNC ビューアーでつなぐ。ソケットは実行した人専用の一時ディレクトリに置き、QEMU の終了時に消す。
- `--prepare-login` は、Dawn の端末にログインのコマンドを入力し、アドレス欄の公式オリジン、メール欄、続行ボタンを確かめる。この確認に使う専用のモニターは、本人が操作する前に閉じる。
- 画面は既定で 1280×720。`--res <幅>x<高さ>` で変えられる。ほかの大きさでの `--prepare-login` は、保存した画面での照合まで確かめた。物理キーを使った通しの実行はしていない。
- `--session-report` に新しい JSON ファイルのパスを指定すると、キーからの署名の成功応答がゲストに最後まで渡ったか、起動 ID、終了状態だけを記録する。応答の中身、アカウント、PIN、認証 URL は保存しない。

ブラウザが登録済みのキーを求めたら、本人がアドレス欄の公式オリジンを確かめてからキーを操作します。
サービスの側で認証が成立したことは、同じゲストで `codex login status` を実行して確かめます。アカウントを使ったこの確認は、まだしていません。

## サインインの状態を保存する

物理キーを使う起動では、`dawn-owner-store` がゲストの `/root/.codex` を所有者専用のモード `0700` で用意します。
CLI が成功すると、`0600` の `auth.json` を StorageOS の私有領域に保存します。端末に `Sign-in saved on this guest disk.` が出てから QEMU を終了し、
同じディスクで起動して `codex login status` を実行します。ホストのディスクファイルにも、所有者の読み書きだけを許します。CLI の `logout` が成功すると、保存した状態も消します。

保存は 64 KiB までです。使っていない側へ 3 KiB ずつ書き、最後に有効な世代を切り替えます。このファイルを、通常のディスクの読み出しや端末の `storage load` で取り出す経路はありません。
ゲストの補助プログラムは検証済みのシステムイメージから起動します。専用の出力リングには一回の接続照合だけが入り、ファイルの本文はゲストの私有の UNIX ソケットで渡します。
診断の記録は、KLog2 の `DawnOwnerFileOutcome` に、読み込みか保存か、試験用のデータか、成否だけを残します。

アカウントを使わずに再起動の後の読み戻しを試すには、`dawn-owner-store-neutral` の試験イメージで `codex account-store-probe save` を実行します。
QEMU を起動し直して `codex account-store-probe restore` を実行すると、固定ファイルの権限と全内容を開き直して照合します。
