# パッケージを作って、削除前の状態に戻す

`kagiroi-pkg` はパッケージの作成と検査、インストール済みの組み合わせの管理、ルートファイルシステムの書き出しを行います。この例では、[短い日本語のテキスト](examples/greeting.txt)を登録して一度削除し、世代を戻して同じ内容が読めることを確認します。操作はホスト上の作業ディレクトリで完結します。

[Rust の準備](../../README.md#rust-で動かす)ができていれば、リポジトリのルートで `python3 dev.py example` を実行すると、[実際の CLI を呼ぶテスト](tests/cli.rs)が一時ディレクトリでこの例を再現します。登録した世代や書庫の中身を自分で確認したい場合は、以下の手順を使ってください。

## 1. 作業ディレクトリを作る

[ホストの準備と broker の導入](../../README.md#rust-で動かす)を済ませ、リポジトリのルートから同じシェルで順に実行してください。毎回新しい出力先を用意し、既存のパッケージは上書きしません。

```sh
demo=$(mktemp -d out/pkg-example.XXXXXX)
echo "$demo"
```

`out/pkg-example.` で始まるパスが表示されたら次へ進みます。

この例は macOS または Linux で、ハードリンクと既存の名前を置換しないディレクトリ移動に対応したファイルシステムを使います。出力先がすでにあるときは、新しい作業ディレクトリを作ってやり直せます。

## 2. ファイルを梱包する

[hello.toml](examples/hello.toml) では、パッケージ名を `hello-data`、種類を `data` としています。`--as` は、取り込むファイルをルート以下のどこに置くかを指定します。

```sh
out/broker/bin/kagiroi-broker --scope pkg-demo-pack \
  --execution-class authority-free-local-diagnostic --timeout-secs 600 \
  -- cargo run --locked --package kagiroi_pkg_tool -- pack \
  --manifest tools/kagiroi_pkg_tool/examples/hello.toml \
  --from-file tools/kagiroi_pkg_tool/examples/greeting.txt \
  --as usr/share/kagiroi/greeting.txt --key none --out "$demo/hello.kpkg"
out/broker/bin/kagiroi-broker --scope pkg-demo-verify \
  --execution-class authority-free-local-diagnostic --timeout-secs 600 \
  -- cargo run --locked --package kagiroi_pkg_tool -- \
  verify-package "$demo/hello.kpkg"
```

`hello.kpkg` はディレクトリです。作成と検査の結果で `id` が一致し、`files` が `1` になっているか確認します。ここでは手元で作ったデータに `--key none` を指定するため、`signed` は `false` です。内容の整合性は確認できますが、発行者の身元は確認できません。

### 開発用の鍵の署名は、作った人の証明ではない

`--key dev` を指定すると開発用の鍵で署名します。この鍵は署名用の値もソースに公開していて、だれでも同じ署名を作れます。通常のビルドはこの鍵を信頼するため、他人から受け取ったパッケージも検証を通ります。分かるのは中身が壊れていないことだけで、だれが作ったかは分かりません。`verify-package` と `store list` の出力の `signer` は、この鍵なら `development`、署名が無ければ `none` です。ゲストの `pkg show` と `pkg verify` にも、開発用の公開鍵と表示します。

## 3. 登録してから削除する

```sh
out/broker/bin/kagiroi-broker --scope pkg-demo-init \
  --execution-class authority-free-local-diagnostic --timeout-secs 600 \
  -- cargo run --locked --package kagiroi_pkg_tool -- \
  store init --store "$demo/store"
out/broker/bin/kagiroi-broker --scope pkg-demo-add \
  --execution-class authority-free-local-diagnostic --timeout-secs 600 \
  -- cargo run --locked --package kagiroi_pkg_tool -- \
  store add --store "$demo/store" "$demo/hello.kpkg"
out/broker/bin/kagiroi-broker --scope pkg-demo-remove \
  --execution-class authority-free-local-diagnostic --timeout-secs 600 \
  -- cargo run --locked --package kagiroi_pkg_tool -- \
  store remove --store "$demo/store" hello-data
out/broker/bin/kagiroi-broker --scope pkg-demo-empty \
  --execution-class authority-free-local-diagnostic --timeout-secs 600 \
  -- cargo run --locked --package kagiroi_pkg_tool -- \
  store list --store "$demo/store"
```

`store init` で空の第 1 世代を作ります。`store add` の出力では `added` に `hello-data`、`to.number` に `2` が表示されます。削除後の `store list` は第 3 世代を指し、`packages` は空になります。

## 4. 世代を戻し、内容を読み出す

```sh
out/broker/bin/kagiroi-broker --scope pkg-demo-rollback \
  --execution-class authority-free-local-diagnostic --timeout-secs 600 \
  -- cargo run --locked --package kagiroi_pkg_tool -- \
  store rollback --store "$demo/store"
out/broker/bin/kagiroi-broker --scope pkg-demo-history \
  --execution-class authority-free-local-diagnostic --timeout-secs 600 \
  -- cargo run --locked --package kagiroi_pkg_tool -- \
  store generations --store "$demo/store" --profile user
out/broker/bin/kagiroi-broker --scope pkg-demo-check \
  --execution-class authority-free-local-diagnostic --timeout-secs 600 \
  -- cargo run --locked --package kagiroi_pkg_tool -- \
  store verify --store "$demo/store"
out/broker/bin/kagiroi-broker --scope pkg-demo-export \
  --execution-class authority-free-local-diagnostic --timeout-secs 600 \
  -- cargo run --locked --package kagiroi_pkg_tool -- \
  store root --store "$demo/store" --out "$demo/root.tar"
tar -xOf "$demo/root.tar" usr/share/kagiroi/greeting.txt
```

`store generations` で第 2 世代の `current` が `true` になり、`store verify` の `status` が `ok` になります。最後に書庫から標準出力に取り出すと、次の一行が読めます。

```text
こんにちは、Kagiroi！
```

[CLI の回帰テスト](tests/cli.rs)は、この例の入力と、書庫から読んだバイト列を比較します。[パッケージ形式の設計](../../docs/plans/package-manager-p0-format-v1-20261208.md)では、パッケージと世代の関係、検査の範囲、ゲストでの利用に必要な条件を説明しています。
