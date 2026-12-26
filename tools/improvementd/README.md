# improvementd

改善の作業（job）の状態、審査の結果、承認、試験配備の記録を `out/improvementd/` に残す開発用の道具。

## 承認の署名に使う鍵

`admin approval record`、`admin approval verify` と、人の確認が要る `admin release canary-start` は、承認の記録を HMAC-SHA256 で署名・照合する。鍵は使う人が自分で用意する。既定の鍵は無く、用意していなければこれらの操作はエラーで止まる。

```sh
mkdir -p ~/.config/kagiroi && chmod 700 ~/.config/kagiroi
(umask 077 && openssl rand -hex 32 > ~/.config/kagiroi/improvementd-signing-key)
export KAGIROI_IMPROVEMENTD_SIGNING_KEY_FILE=~/.config/kagiroi/improvementd-signing-key
```

- 環境変数に書くのはファイルの場所だけで、鍵の値は書かない。鍵のファイルは本人だけが読める設定（`chmod 600`）にする。リンクや、他の人も読めるファイルは断る。
- `admin approval verify` の結果は、出力の `valid` で見る。署名が合わないときは `false` になるが、終了コードは 0 のままなので、script から使うときも `valid` を確かめる。
- 鍵を替えると、前の鍵で署名した記録は照合に通らなくなる。以前の版が作った記録（環境変数 `KAGIROI_IMPROVEMENTD_SIGNING_KEY` か、ソースに書かれていた固定の値で署名したもの）も通らないので、必要なら承認を記録し直す。
- AI が `tools/mcp_bridge` から記録した承認には、記録した人として `mcp-agent` が入る。この記録は、試験配備に必要な人の確認として数えない。
