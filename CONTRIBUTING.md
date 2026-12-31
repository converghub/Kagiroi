# Kagiroi の開発に参加する

不具合の報告、文書の訂正、テストの追加、コードの変更を受け付けています。日本語でも英語でも構いません。相談の送り先は [SUPPORT.md](SUPPORT.md)、方針の決め方は [GOVERNANCE.md](GOVERNANCE.md) にあります。

## Your first contribution

Issues and pull requests in English are welcome. The rest of this page is in Japanese. This section covers what you need to get started.

1. Run `python3 dev.py` in the source root for an offline check. It needs Python 3.11+ and Git 2.28+.
2. For Rust work, follow [Building with Rust](README.en.md#building-with-rust), then run `python3 dev.py setup`.
3. Run `python3 dev.py example`. Edit [the greeting](tools/kagiroi_pkg_tool/examples/greeting.txt) and run it again. The [test](tools/kagiroi_pkg_tool/tests/cli.rs) restores your text in a temporary folder and compares every byte.
4. Check your change before you send it. Use `python3 dev.py` for documents (it also finds broken links), `python3 dev.py pkg` for packaging and `python3 dev.py web` for the web version. For Rust formatting, use the `cargo fmt --check` command [shown below](#変更に応じた検査). After editing files under `docs/`, also run the `doc-lint` command shown there, which checks the metadata at the top. It has been tried on macOS and on Ubuntu 24.04 (Arm64), and CI runs it too. `python3 dev.py check` picks tests for changes to the kernel, services and build tools. It needs a Mac with 16 GB of memory or more, prepared once with `python3 dev.py setup --dev-cycle` and `python3 dev.py desktop --prepare-only`. Do not change files while a check runs. If you cannot run a check, say so in the pull request.
5. Sign off your commits with `git commit -s` ([Developer Certificate of Origin](https://developercertificate.org/)). There is no CLA. A one-line subject and the checks you ran are enough for a commit message. Push the branch to your fork (`git push -u origin <branch>`) and open a pull request against `main`.
6. AI-assisted changes are fine. Say that you used AI, and send only what you have checked and can explain yourself.
7. Do not copy code or comments from the Linux kernel source or other GPL projects. For third-party material under other licenses, state the source, license and your changes.

Numbers such as `#160` or `#195` in documents and comments usually refer to a private issue tracker used before publication, not to issues in this repository. Paths under `out/` and most commit hashes point to local records and history from that time and are not published.

If you started from a source archive, run `python3 -I -S -B scripts/public_source/checkout.py --init-git` before you edit anything, and mention `source_commit` from `SOURCE_DISTRIBUTION.json` when you send a patch.

## 変更の前に

1. `git status --short` と `git diff` で、すでにある変更と自分が触る範囲を確かめます。
2. バグを直すときは、再現に必要な最小限の入力、いまの出力、期待する出力を書き留めます。できれば、直す前に失敗するテストを作ります。
3. 変更を置く場所は、[全体設計](docs/architecture/as-is/architecture.md)に沿って決めます。カーネルに置くのは、保護、分離、資源の割り当てに必要な仕組みだけです。プロトコルの解釈や再試行は libOS、画面の状態は DisplayOS、起動や更新の方針は担当のサービスに置きます。

カーネル ABI、ディスク形式、サービスの境界を変えるときや、新しい依存を足すときは、先に Issue で相談してください。

## 最初の変更

GitHub の[リポジトリのページ](https://github.com/converghub/Kagiroi)で Fork を押し、自分のところにできた写しを複製します。[ソース書庫](README.md#ソース書庫から始める場合)の場合は、複製の代わりに、編集の前の初期化を済ませてください。

```sh
git clone https://github.com/<自分のユーザー名>/Kagiroi.git
cd Kagiroi
git switch -c my-first-change
python3 dev.py
```

[Rust の準備](README.md#rust-で動かす)ができたら、変更前の結果を見ます。その後、[挨拶のファイル](tools/kagiroi_pkg_tool/examples/greeting.txt)を好きな文章に書き換えて、もう一度実行します。

```sh
python3 dev.py example
```

`example_packs_a_text_file_and_restores_it_after_removal ... ok` と表示されれば成功です。書き換えた文章が、削除した後に1バイトも変わらずに戻ったことを[テスト](tools/kagiroi_pkg_tool/tests/cli.rs)が確かめています。練習で書き換えた挨拶を送る必要はありません。

最初に送るものとしては、[準備の手順](README.md#rust-で動かす)で迷ったところの訂正や、[エラー表示](tools/kagiroi_pkg_tool/src/main.rs)を再現する小さなテストが向いています。

| 変更するもの | 送る前の検査 | 使える環境 |
| --- | --- | --- |
| 文書、製品情報、ライセンス | `python3 dev.py` | Python と Git だけ |
| `docs/` の文書 | 上の検査と[文書の検査](#変更に応じた検査) | Rust の準備をした macOS、Linux |
| [パッケージの道具](tools/kagiroi_pkg_tool/src)と[形式](crates/kagiroi_pkg_format/src) | `python3 dev.py pkg` | Rust の準備をした macOS、Linux、WSL |
| [Web 版](web/dawn-wasm/README.md)の画面や入力 | `python3 dev.py web` | 同上と Node.js |
| Rust のコード | [書式の検査](#変更に応じた検査) | 同上 |
| カーネル、サービス、ビルドの道具 | `python3 dev.py check` | [準備をした](#変更に応じた検査) macOS（メモリ 16 GB 以上） |

自分の環境で実行できない検査があれば、そのことを Pull Request に書いてください。

## 手元で検査する

[Rust の準備](README.md#rust-で動かす)を済ませ、リポジトリのルートで実行します。検査が終わるまで、ソースのファイルを変えないでください。途中で変わると、検査に合格していても、終了コード 78 の失敗になります。

### パッケージのテスト

`python3 dev.py pkg` は、`kagiroi_pkg_format` と `kagiroi_pkg_tool` のテストを、ふだんは省くものも含めて実行します。必要な書庫はテストの中で作るので、QEMU や起動用の書庫は要りません。

### Web 版のテスト

Node.js 22.13 以降を使います。初回は Rust に Wasm のターゲットを追加します。

```sh
rustup target add wasm32-unknown-unknown
python3 dev.py web
```

DisplayOS を Wasm にビルドし、`web/dawn-wasm/tests/*.test.mjs` を Node.js で実行します。

画面の見た目や操作を変えたときは、ブラウザでも確かめてください。[Web 版をビルドして起動する](web/dawn-wasm/README.md#ビルドとローカル起動)には、Mac と、Binaryen の `wasm-opt` が必要です。Zig は、Linux 端末も使うときだけ要ります。

[ブラウザを操作する試験](web/dawn-wasm/README.md#ブラウザで動かす試験)には、Playwright とブラウザも入れます。

```sh
npm ci
npx playwright install chromium webkit
```

試験を通したことがあるのは、Apple Silicon の Mac の Chromium、WebKit、Firefox です。Firefox を使うときは、`npx playwright install firefox` も実行します。確かめた Mac では、そのままでは起動せず、[空のフォルダをホームとして渡す方法](web/dawn-wasm/README.md#ブラウザで動かす試験)で動かしました。

### 変更に応じた検査

Rust のコードを変えたら、書式を調べます。Cargo は broker を通して実行します。

```sh
out/broker/bin/kagiroi-broker --scope fmt \
  --execution-class authority-free-local-diagnostic --timeout-secs 600 \
  -- cargo fmt --check
```

書式が合っていれば、差分は出ず、記録の場所を示す `evidence=` の行だけが表示されます。差分が出たら、`python3 -I -B scripts/kagiroi_rustfmt_in_place.py --changed` で変更したファイルを整えられます。

broker が実行を止めたときは、`kagiroi-broker:` で始まる行に、理由と次にすることを表示します。

文書のリンク切れは `python3 dev.py` で見つかります。リポジトリにあるすべての Markdown の、ファイルと見出しへのリンクを調べます。外部の URL は調べません。`docs/` の文書を変えたら、次の検査で、先頭の frontmatter も調べます。用語集など、この検査の対象に入れていない文書もあります。macOS と、Linux の Ubuntu 24.04（Arm64）で動くことを確かめています。Linux では、先に `./scripts/setup_linux.sh` を `--host-only` なしで実行してください。Pull Request を送ると、GitHub でも同じ検査が動きます。

```sh
out/broker/bin/kagiroi-broker --scope doc-lint \
  --execution-class authority-free-local-diagnostic --timeout-secs 1800 \
  -- cargo run --locked --package xtask -- check doc-lint
```

次の3つは macOS だけで使えます。変更したファイルを見て、必要な検査を選びます。

| コマンド | 内容 |
| --- | --- |
| `python3 dev.py doctor` | 検査に必要なものがそろっているかを調べる。何も変更しない |
| `python3 dev.py check` | 変更に対応する代表的なテストを実行する |
| `python3 dev.py run` | 仕上げの検査を実行する |

コミットした変更も調べるときは、`check` か `run` に `--base <変更前のコミット>` を付けます。

`check` と `run` には、メモリが 16 GB 以上の Mac と、約 35 GB（33 GiB）以上のディスクの空きが必要です。複製したばかりのソースでは、先に次の2つを1回ずつ実行します。

```sh
python3 dev.py setup --dev-cycle
python3 dev.py desktop --prepare-only
```

- 1つ目は、検査に使うメモリの上限を `.git/kagiroi/host-admission.json` に書きます。その Mac で最初に作るときは、メモリの半分か 12 GB の大きいほうを上限にします。2か所目からは、最初に決めた値を使います。すでにある設定は書き換えません。設定した後は、ディスクの空きが上の値より少ないと、`example` などのビルドも始まりません。
- 2つ目は、起動用の書庫 `dist/compat/rootfs.cpio` を作ります。Debian のパッケージを約 0.1 GB 取得します。

`doctor` が `stop` と表示したら、理由と対処を読んでください。

どの変更にどの検査が要るかは[検査の一覧](docs/ops/runbooks/workflow-gates.md#gate-matrix)にあります。手順書や `AGENTS.md` を変えたときは、`out/broker/bin/kagiroi-broker --check-instructions` も実行します。

### カーネルを変えたとき

カーネルのファイルやマクロの一覧を、[カーネルの台帳](xtask/support/boundary-policy/kernel_linux_policy_backflow_counts.txt)に記録しています。`kernel/` を変えると台帳と合わなくなり、検査が止まります。次のコマンドで合わせます。

```sh
python3 -I -S scripts/kagiroi_kernel_ledger.py
```

ソースから決まる行だけを書き直します。何が変わったかを差分で読み、理由をコミットに書いてください。Linux の動作に関わる呼び出しをカーネルに足した場合など、人が決める行は書き直さず、名前を表示して終わります。`--check` を付けると、台帳を変えずに古い行だけを表示します。

外部から届いた変更を所有者が手元で確認するときは、台帳を編集せず、検査に出す差分だけを作れます。まず、所有者が管理する独立した作業場所で、基準版に変更を当てます。対象は `kernel/src/` 以下に既にある通常の Rust ファイルだけです。過去の記録やコメントも含め、`release_budgets.yaml` にパスがあるファイルは手動で確認します。ステージには何も載せず、未追跡のファイルを含む他の変更がない状態にします。次の差分を読み、手元で検査してよいと判断したら、表示したコミット ID と SHA-256 を指定します。

```sh
unset GIT_DIFF_OPTS
mkdir -p out/review
base=$(git rev-parse HEAD)
input=$(mktemp out/review/kernel-input.XXXXXXXX)
git diff --unified=3 --full-index --no-ext-diff --no-textconv --no-color --no-renames HEAD -- > "$input"
cat "$input"
digest=$(shasum -a 256 "$input" | cut -d ' ' -f 1)
echo "$base $digest"
```

確認後、同じシェルで実行します。

```sh
python3 -I -S scripts/kagiroi_kernel_ledger.py --owner-proposal out/review/kernel-proposal --base "$base" --diff-sha256 "$digest"
```

出力先には `out/review/` 直下の新しい名前を指定します。ソース全体のダイジェスト1行だけが変わる場合に、元の変更とその1行を合わせた `proposal.diff` と、基準版と変更前後の差分の SHA-256 を示す `record.json` を出力します。権限や責務の審査が必要な場合、または同じソースを既に観測していて broker から新しい記録が得られない場合は停止します。承認や合格の記録は作りません。所有者が差分全体を新たに確認し、同じ基準版のきれいな作業場所に適用して、通常の統合検査を行ってください。

## 権利と署名

- 受け取った変更は、本体と同じ [Apache License 2.0](LICENSE) で公開します。CLA への同意は求めません。
- コミットには `git commit -s` で `Signed-off-by` を付けてください。その変更を提供する権利が自分にあることを、[Developer Certificate of Origin](https://developercertificate.org/) に沿って示すものです。
- AI を使った変更も受け付けます。使ったことを書き、内容を自分で確かめて説明できるものだけを送ってください。
- Linux カーネルなど GPL のソースから、コードやコメントを写さないでください。動作は、公開されている仕様、man ページ、実際の動きから確かめます。
- ほかの外部のコードや素材を含めるときは、取得元、版、ライセンス、変えたところを書き、告知を [THIRD_PARTY.md](THIRD_PARTY.md) に足します。

## 変更を送る

`git diff --check` と `git diff` で差分を読み、変更したファイルだけをコミットします。差分とログに、鍵、個人のパス、作業用のファイルが混ざっていないことも見ます。コミットしたら、全体の差分を確かめて、自分の写しに送ります。

```sh
base=$(git merge-base main HEAD)
git diff --check "$base" HEAD
git push -u origin my-first-change
```

フォークせずに `converghub/Kagiroi` をそのまま複製していたときは、フォークしてから、先に `git remote set-url origin https://github.com/<自分のユーザー名>/Kagiroi.git` で送り先を変えます。

送った後に GitHub のリポジトリのページを開くと、Pull Request を作るボタンが出ます。送り先は `converghub/Kagiroi` の `main` です。次のことを書きます。

- 何が起きていて、どう変わるか。確かめる方法
- 実行した検査と結果。実行できなかった検査があれば、その理由
- 互換性への影響。操作や仕様を変えたときは、読む人のための手順も直します

コミットの本文は、題名の1行と、実行した検査だけで足ります。保守者と AI の作業者は[詳しい書き方](xtask/support/skills/kagiroi-commit-message-skill.md)を使っています。

ソース書庫から始めたときは、`git push` の代わりに `git format-patch --stdout main..HEAD > my-change.patch` で変更を取り出し、Issue に添えてください。`SOURCE_DISTRIBUTION.json` の `source_commit` も書きます。取り出したファイルには、コミットの作者名とメールアドレスが入ります。

## 文書に出てくる番号と記録

- 文書やコメントの `#番号` には、公開前の非公開の Issue を指すものがあります。このリポジトリの Issue の番号とは関係ありません。
- 文書や台帳に書いてあるコミットの ID は、公開前の履歴のものです。このリポジトリでは見つかりません。
- `out/review/` などにある検査の記録は、大きく、開発機の情報も含むため、リポジトリに入れていません。
- `AGENTS.md` は AI の作業者向けの規則です。人が読む必要はありません。

## 公開用のソースを書き出す

保守者がソース書庫を作るときの手順です。変更をすべてコミットした開発用のリポジトリで実行します。

```sh
mkdir -p out
python3 -I -S -B scripts/public_source/export.py out/kagiroi-source.tar.gz
```

Git の履歴を含まない書庫ができ、SHA-256 が表示されます。同じ名前のファイルがあると、上書きせずに止まります。手元のパスなどの公開できない情報が見つかったときも止まります。

- コミットしたファイルを、変えずにすべて入れます。ファイルの一覧は、書庫の `SOURCE_DISTRIBUTION.json` にあります。
- 外部への公開はしません。

書き出したら、[書庫から始める手順](README.md#ソース書庫から始める場合)で展開し、`python3 dev.py` を実行します。保守者が版を出すときの手順は、[版を出す手順](docs/ops/runbooks/release-publication.md)にあります。
