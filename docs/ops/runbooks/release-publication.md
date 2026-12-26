---
doc_id: OPS-RUNBOOK-RELEASE-PUBLICATION
type: runbook
status: active
owner:
  - docs
  - release
version: 2026-12
source_of_truth: docs
applies_to:
  - scripts/public_source/**
  - .github/**
  - CHANGELOG.md
  - docs/plans/releases/product-0.0.4-release-notes.md
related_tests:
  - scripts/tests/kagiroi_source_attribution_test.py
  - scripts/tests/kagiroi_check_identity_test.py
supersedes: []
validated_at:
  commit: working-tree
  ci_job: local-required
replaced_by: null
generated_from: null
release_proof: false
---

# 版を出す手順

保守者が Kagiroi の新しい版を GitHub で出すための手順です。参加するだけなら、読む必要はありません。

## 取り消せない操作

| 操作 | 後からできること | 元に戻せないこと |
| --- | --- | --- |
| push する | 新しいコミットで直す | 古いコミットの中身と、作者の名前とメールアドレス |
| タグと Release を出す | 消して、次の番号で出し直す | すでに取得されたもの。同じタグを別のコミットに付け替えると、取得した人の手元と食い違う |
| Pull Request を作る | 閉じる | 閉じても一覧に残る |

鍵やトークンを公開してしまったときは、消す前に、発行元でその鍵を無効にします。

## リポジトリの設定

安全に関わる設定です。版を出す前に、変わっていないことを確かめます。

1. **非公開の脆弱性の報告**　Settings の Advanced Security で「Private vulnerability reporting」を有効にします。[SECURITY.md](../../../SECURITY.md) の報告のリンクは、この設定がないと使えません。
2. **`main` の保護**　Settings の Branches で、`main` に規則を作ります。必須の検査に `linux-x86_64` と `macos-arm64` を選び、強制 push と削除を許可しません。「Do not allow bypassing the above settings」を選ぶと、保守者にも同じ規則が働きます。保守者が1人の間は、承認の必要数を 0 にします。自分の Pull Request は自分で承認できないためです。
3. **Actions の権限**　Settings の Actions > General で、「Workflow permissions」を読み取りだけにします。「Actions permissions」では、GitHub が作った Action だけを許可します。使っているのは `actions/checkout` などの公式のものだけです。
4. **フォークからの検査**　同じ画面で、外から届いた Pull Request の検査を始める前に、承認を求める範囲を選びます。「Require approval for all external contributors」にすると、内容を見てから動かせます。

コミットとタグには、作者のメールアドレスが残ります。GitHub の noreply のアドレスを使ってください。

```sh
git config user.name 'NAME'
git config user.email 'ID+USER@users.noreply.github.com'
```

[Dependabot](../../../.github/dependabot.yml) が、GitHub Actions の更新を週に1回調べ、Pull Request を作ります。試験の固定値も直さないと、検査に合格しません。直し方は[GitHub Actions で動かす検査](github-actions-posture.md)にあります。

## 版を出す

番号の決め方は[製品版の番号の付け方](../../plans/releases/product-versioning-policy.md)にあります。例は `v0.0.4` です。

1. [検査の準備](../../../CONTRIBUTING.md#変更に応じた検査)を済ませ、[開発サイクルの CLI](workflow-gates.md#development-checks) の `merge-check --exhaustive --base main` で、手元のすべての検査を実行します。公開リポジトリの `main` を含む、コミット済みの候補で実行してください。`python3 dev.py desktop` でデスクトップが起動することも確かめます。
2. [STATUS.md](../../../STATUS.md) と [README.md](../../../README.md) に書いた内容が、いまのコードと合っていることを確かめます。
3. [CHANGELOG.md](../../../CHANGELOG.md) の「未リリース」を日付に変え、版の変更と制限を書きます。[リリースノート](../../plans/releases/product-0.0.4-release-notes.md)からは、案であるという説明を消します。Pull Request で `main` に入れます。
4. そのコミットで `ci.yml` が成功したことを確かめます。
5. 新しく複製した場所で、検査し、タグを付けます。

   ```sh
   git switch main
   git pull --ff-only
   python3 dev.py setup
   npm test
   git tag -a v0.0.4 -m 'Kagiroi 0.0.4'
   git log -1 --format='%H' v0.0.4
   ```

6. ソース書庫を2回作って比べます。同じコミットからは、1バイトも違わない書庫ができます。`cmp` が何も表示しなければ一致しています。表示された `sha256` を控えてください。

   ```sh
   mkdir -p out/publication
   out/broker/bin/kagiroi-broker --scope publication-export --execution-class authority-free-local-diagnostic --timeout-secs 600 -- python3 -I -S -B scripts/public_source/export.py out/publication/kagiroi-source.tar.gz
   out/broker/bin/kagiroi-broker --scope publication-export --execution-class authority-free-local-diagnostic --timeout-secs 600 -- python3 -I -S -B scripts/public_source/export.py out/publication/second.tar.gz
   cmp out/publication/kagiroi-source.tar.gz out/publication/second.tar.gz
   ```

   [書き出しの道具](../../../scripts/public_source/export.py)は、手元のパス、メールアドレス、鍵やトークンらしい文字列を見つけると、場所と種類を示して止まります。文章に書いた個人の情報や、画像に写ったものは調べません。

7. 書庫だけで始められることを確かめます。[ソース書庫から始める場合](../../../README.md#ソース書庫から始める場合)の手順を、リポジトリの外の新しいフォルダで試します。
8. `git push origin v0.0.4` でタグを送ります。
9. GitHub の Releases で、タグを選んで下書きを作ります。できること、制限、確かめた環境、`kagiroi-source.tar.gz` の SHA-256 を書き、書庫を添付します。配布用のバイナリがないときは、そのことも書きます。
10. 下書きの表示を確かめてから公開します。取得した書庫の SHA-256 が、書いた値と同じことを確かめます。

タグを付けた後に問題が見つかったら、タグを付け替えず、次の番号で出します。
