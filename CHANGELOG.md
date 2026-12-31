# 変更の記録

0.0.4 が最初の公開版です。それより前に使った 0.2〜3.0 の番号は、非公開で開発していた頃の内部の番号で、公開版の続きではありません。番号の付け方は[製品版の番号の付け方](docs/plans/releases/product-versioning-policy.md)にあります。

0.0.4 is the first public version. The numbers 0.2 to 3.0 were used internally before publication and are not earlier public releases.

## 0.0.4（未リリース）

タグと GitHub Release はまだありません。

### できること

- Apple Silicon の Mac の QEMU で Arm64 版を起動し、Dawn デスクトップを表示する
- OS を起動したまま、試験用の `hello_world` を新しい版に替えて実行し、元の版に戻す
- ファイルを保存し、再起動した後に読み戻す
- 時刻に合わせて空と海の色が変わるホームと、ドック、検索を使う
- 「ファイル」の窓で、`/home` のファイルをコピー、移動、検索し、捨てたものを元に戻す
- ファイルをパッケージにして登録し、以前の世代に戻す（`python3 dev.py example`）

### 制限

- 標準のビルドは、だれでも使える開発用の鍵を信頼します。
- 実機で動かした記録がありません。
- x86_64 版は、イメージをビルドできることだけを確かめました。この版を起動したことはなく、Linux アプリを動かす仕組みもありません。
- 配布用のバイナリはありません。

どこまで確かめたかは [STATUS.md](STATUS.md) にあります。

### ライセンス

- 本体のライセンスを Apache License 2.0 にしました。同梱物の条件は [THIRD_PARTY.md](THIRD_PARTY.md) にあります。
