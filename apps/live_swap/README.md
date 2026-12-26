# 動かしたまま入れ替える（live-swap）

ゲストを起動し直さずに、Linux 互換の中で動く協調サービスと、Dawn の画面の一部（パネルの窓）を新しい版に入れ替える監督と、その見本。監督そのものも動かしたまま入れ替えられる。設計と段階は `docs/plans/live-swap-v1-20261208.md`。結果はどれも開発用の診断で、受け入れの根拠にはしない。

- `swapd.py`: 監督。`/usr/bin/kagiroi-service`（`apps/guest_service/supervisor.py`）の協定 `kagiroi.service.v1` の定義をそのまま読み込んで使う。端末の行は小さな子プロセス（pump）が読んで渡す。
- `packages/counter-*`: 見本のサービス。1.0.0 は数を数えて 1 つごとに確定する。2.0.0 は表示を変えた版、3.0.0 は確定しない（わざと壊した）版。
- `panel.py`: 画面の一部の見本。`--host` は窓と最後の絵を持つ中心（入れ替えない）、引数なしは絵を描いて送る描き手（入れ替える）。Python の標準ライブラリだけで Wayland を話す。版は `bundle.py` が作る（1.0.0 青、2.0.0 緑と棒、3.0.0 壊した版）。
- `kagiroi-live-swap.toml`: 監督のパッケージの説明書き。`scripts/kagiroi_update.py prepare` がデスクトップのディスクに入れる。
- `bundle.py`: ホスト側。パッケージのフォルダーを `swapd` が読む行にする。監督とパネルの版を作る。録画の台本を作る。ゲストの RAM の写しから記録を取り出す。
- `dawn_session.py`: `scripts/kagiroi_dawn_record.py` と同じ録画に、最後にゲストの RAM を写す手順（`memdump`）を足したもの。
- `test_swapd.py`: 実際の子プロセスを使う試験。`python3 -I -S -B apps/live_swap/test_swapd.py`

## 普段の使い方

`python3 -I scripts/kagiroi_update.py push <パッケージのフォルダー>` で届け、デスクトップの端末で `update apply`（[手順](../../docs/ops/runbooks/qemu-input-runbook.md#起動したまま更新する)）。監督は DisplayOS（`shell/pkg_live.rs`）が裏で起動し、置き場の今の世代に合わせて `keep` と `deploy` を送る。

## 端末で監督を直接動かす（開発と試験）

```text
run kagiroi-live-swap                    ← rootfs に組んだとき。組んでいなければ bundle.py bootstrap で届ける
pkg begin <sha256> <base64 の長さ>      ← bundle.py lines <フォルダー> の出力をそのまま送る
…
pkg end
start live-swap-counter 1.0.0 {"period":0.5}
swap live-swap-counter 2.0.0             ← 次の確定で入れ替える。after <秒> で遅らせられる
undo live-swap-counter                   ← 前の版に戻す（これも動かしたまま）
start live-swap-panel 1.0.0 {"period":0.5}   ← パネルの窓。最初の起動で中心も起動する
swap-supervisor 0.2.0                    ← 監督そのものを替える。子は止めない
status
```

入れ替えは次の確定の境目で行い、`begin_effect` を許したあと次の確定までは待つ。新しい版は試用になり、説明書きの `[service]` の `healthy_checkpoints` 回の確定を `trial_secs` 秒のうちに返さなければ、前の版に戻る（`one_way = true` の版は戻さずに止める）。試用の間に作用が無ければ、入れ替えの前の途中結果から続ける。

監督の入れ替えは、状態をファイルに書いて `exec` する。`exec` の先は出ていく版の自分のファイル（受け渡し役）で、新しい版を読み込み、`healthy_secs` のうちに「動いている子のすべてが新しい監督を通して 1 回確定した」にならなければ、出ていく版を `exec` し直す。

監督が何も言わずに終わったときのために、置き場から来たサービスの確定した途中結果を、多くて 1 秒に 1 回 `/home/.kagiroi/services/progress-<名前>.{0,1}.json` に控える（2 つのファイルに交互に書き、書きかけは使わない）。次に起動した監督は `deploy` でそこから続ける。外への作用を許す前には必ず控えるので、作用の途中で終わったサービスは続けずに断る（同じ作用を 2 度しない）。試用中の版の途中結果は、作用に関わるものだけを控える。

## 機械が読む形（エージェント向け）

監督の標準入力に 1 行の JSON を送ると、1 行の JSON（`kagiroi.live_swap.reply.v1`）で答える。`{` で始まる行が要求になる。

```text
{"op":"status","id":"a"}                                  ← 状態（kagiroi.live_swap.status.v1）
{"op":"start","service":"live-swap-counter","version":"1.0.0","input":{"period":0.5}}
{"op":"swap","service":"live-swap-counter","version":"2.0.0","id":"b"}   ← 始めるだけ。結果は status か records で見る
{"op":"undo","service":"live-swap-counter"}
{"op":"keep","services":["live-swap-counter"]}            ← 置き場から来たサービスのうち、ここに無いものを止める
{"op":"deploy-limited","service":…,"version":…,"manifest_text":…,"files":{"bin/x.py":"<sha256>"},"limits":"127/<service>","store":{"profile":…,"generation":…,"id":…}}
                                                          ← /opt/kagiroi/pkg/<service>/ の版にする。動いていなければ始め、同じ版なら何もしない。
                                                             limits は手放すビットと専用の置き場の名前。必ず付ける。
                                                             古い監督はこの op を知らずに断るので、制限なしでは動かない
{"op":"deploy",…}                                         ← 上と同じだが limits が無く、絞らない。監督自身に使う
{"op":"records","since":0,"limit":100}                    ← 記録。result.next があれば since に入れて続きを取る
{"op":"swap-supervisor","version":"0.2.0"}
{"op":"quit"}
```

答えは `{"schema":"kagiroi.live_swap.reply.v1","id":…,"op":…,"ok":true,"result":…}` か、`"ok":false` と `code`（`LIVE_SWAP_NOT_INSTALLED`、`LIVE_SWAP_BUSY`、`LIVE_SWAP_ALREADY_RUNNING`、`LIVE_SWAP_NOT_RUNNING`、`LIVE_SWAP_NO_PREVIOUS`、`LIVE_SWAP_SAME_VERSION`、`LIVE_SWAP_STOPPED`、`LIVE_SWAP_EXEC_FAILED`、`LIVE_SWAP_BAD_REQUEST`、`LIVE_SWAP_BAD_JSON`）と `hint`（次にすること）。端末では `status --json` でも同じ状態が出る。入れ替えの終わりは、`status` の `trial` と `pending` が null になり `stable` が替わったこと、または `records` の `applied`・`rolled_back` で分かる。

遷移はゲストの `/tmp/kagiroi-live-swap/swap-record.jsonl` に `kagiroi.live_swap.record.v1` の 1 行ずつで残る。どの行にもある項目は次のとおり。

| 項目 | 意味 |
| --- | --- |
| `seq`、`session` | 1 から始まる行の番号と、監督を起動した回の名前 |
| `service`、`event` | サービスの名前（監督そのものの行では null）と、起きたこと（`swap_requested`、`applied`、`rolled_back` など） |
| `from`、`to`、`reason` | 替える前と後の版と、その理由。当てはまらなければ null |
| `generation`、`step` | サービスのプロセスを起動した回数と、作業がどこまで確定したか。サービスの行でなければ null |
| `monotonic_ms`、`supervisor_age_ms` | ゲストの単調時計の時刻と、監督が動き始めてからの時間（ミリ秒） |
| `supervisor` | 行を書いた監督の版 |

`event` によって、かかった時間（`timings_ms`）、断った理由の符号（`code`）、プロセスの番号（`pid`）などが加わる。

## 届け方

普段は置き場のディスクから届ける（上の「普段の使い方」）。`bundle.py demo-script` は、置き場の無いゲスト向けに、QMP のキー入力で行を打ち込む台本を作る。ゲストは打ち込んだ行を毎秒 400〜500 字ほどで読む。

```sh
python3 -I -S apps/live_swap/bundle.py demo-script --stage s46 --out /tmp/demo.json
python3 -I -S apps/live_swap/dawn_session.py record --script /tmp/demo.json --out out/review/<名前> --renderer cpu --headless --keep-frames --no-video --fps 1
python3 -I -S apps/live_swap/bundle.py extract-records out/review/<名前>/guest_ram-03.ram
```
