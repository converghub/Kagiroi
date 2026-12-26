# Kagiroi Commit Message Skill

## 目的
- コミットメッセージを `xtask/support/commit_message_template.md` に統一する。
- `\n` 文字列混入を防ぎ、実改行で本文を記録する。

## 使う場面
- 実装やドキュメント変更をコミットするとき。
- 複数ファイルを含む中〜大規模コミットで、背景/検証/Rollback を漏れなく残したいとき。

## 必須ルール
- タイトル形式: `type(scope[,scope...]): 日本語要約`
- 本文テンプレート: `xtask/support/commit_message_template.md` の見出しを維持して記入する。
- 本文入力方法: `git commit -F <message-file>` を使う（`-m` で `\n` を埋め込まない）。
- ロールバック方針は `git revert <commit>` 前提で記載する。

## 手順
1. 差分確認:
```bash
git status --short
git diff --stat
```

2. テンプレートを元にメッセージファイル作成:
```bash
cat > /tmp/commit-msg.txt <<'EOF'
type(scope[,scope...]): 日本語要約

背景:
- ...

目的:
- ...

実装点:
- ...

設計判断:
- 採用した案: ...
- 採用理由: ...
- 却下した案: ...
- 却下理由: ...

互換性・安全性:
- 破壊的変更の有無: ...
- fail-closed / 権限制約への影響: ...
- 既存運用への影響: ...

検証:
- 実行コマンド: `...`
- 結果要約: ...

証跡:
- ...

Rollback:
- `git revert <commit>`
- ...

Future work:
- なし
EOF
```

3. コミット実行:
```bash
git add <files...>
git commit -F /tmp/commit-msg.txt
```

4. 最低確認:
```bash
git log -1 --pretty=full
```

## チェックリスト
- タイトルが Conventional Commits + 日本語になっている。
- 本文見出しが不足していない。
- `\n` の文字列が本文に残っていない。
- 検証コマンドと結果が記載されている。
