# Linux ARM64 の依存関係をゲスト内で解決する

対象は、信頼できる配布元から取り出した未改変の AArch64 Linux ELF と、ローカルに用意した共有ライブラリ。通常のデスクトップやシステム全体の探索パスを変更せず、試験ディスク上のゲストが起動方針を選ぶ。

ゲスト内での互換規則の合成、Lean による検査、未見試験、任意の ELF を1回起動する手順は [実行結果から互換動作を学ぶ](EVOLUTION.md) を参照。以下は初期版の依存解決器の手順。

## 何を学ぶか

* 初回は通常のローダーで実行する。次に ELF の動的セグメントを読み、直接参照するライブラリだけを渡す案と、さらに依存先をたどる案を試す。既に試した案と入力が同じときはその記録を利用する。候補の SONAME と SHA-256 を照合し、専用の読み取り専用ディレクトリだけを子プロセスの LD_LIBRARY_PATH に渡す。システムにあるライブラリは候補から除いてある。
* ローダーが報告した不足を実際に解消し、従来成功したものをすべて保ち、成功が増えた案を残す。CPU 情報の参照に失敗する場合には、GC、Go、Rayon の並列数も OpenMP と同様に1とする案も比較する。アプリ名や期待出力を起動方針に記録しない。
* 別の全件実行で再確認し、学習用ディスクの /home/abi-policy.json に保存する。試験は再実行が許される入力だけを対象にする。通常利用の launch は一度だけ execve する。
* 追加した機能は解決規則の選択と再利用。ネットワークからのコード取得、新しいシステムコールの合成、既存プロセスへの修正適用は行わない。未登録の dlopen、データファイル、サービス、GUI の互換性を保証しない。

## 追試

macOS arm64 のチェックアウト直下で実行する。既存の desktop 手順でビルド済みの out/images/uefi-aarch64.bin、kagiroi-pkg、指定の起動書庫、Python 3.11 以上、bsdtar、QEMU が必要。デスクトップを再ビルドしたら新しい作業先で両組とも測定する。取得にはリポジトリが固定する Debian Bookworm arm64 の索引を使う。配布ファイル本体をリポジトリに含めない。

~~~sh
work=out/review/abi-run
app=apps/abi_resolver
python3 -I -S -B "$app/test_resolver.py"
python3 -I -S -B "$app/bundle.py" reference "$work/reference"
~~~

出力された broker コマンドを単独で実行する。ネットワークと書き込みディスクのない Debian Linux を起動し、時刻を固定したファイル入力を各2回測る。次に以下を実行する。

~~~sh
python3 -I -S -B "$app/reference.py" "$work/reference"
python3 -I -S -B "$app/bundle.py" learn "$work/learn"
trial="$work/learn"
~~~

各組の実行には同じイメージを指定する。記録先は組ごとに新しいディレクトリを使う。

~~~sh
python3 -I -S -B scripts/kagiroi_dawn_record.py record --no-build \
  --input-only --headless --renderer cpu --shared-guest-slot \
  --desktop-disk "$PWD/$trial/disk.img" --script "$trial/input.json" \
  --out "$trial/boot" --timeout-secs 1450
~~~

学習組の結果を確認する。未見組には正解データを入れない。ホスト側でその組が必要とするライブラリを用意し、ゲスト側で同じ規則を適用する。

~~~sh
python3 -I -S -B "$app/verify.py" "$work/learn"
python3 -I -S -B "$app/bundle.py" holdout "$work/holdout" --learned "$work/learn"
trial="$work/holdout"
~~~

上の record を再度実行してから照合する。

~~~sh
python3 -I -S -B "$app/verify.py" "$work/holdout" --learned "$work/learn"
~~~

## 試験表にない実行ファイル

学習後に、利用者が信頼する実行ファイルと、足りない共有ライブラリの実体を明示する。必要に応じて --library を繰り返す。指定したライブラリはコードとして実行される。現在の実装はシステムライブラリとの衝突や依存バージョンの選択を扱わない。信用できないコードの隔離には利用しない。

~~~sh
python3 -I -S -B "$app/bundle.py" launch "$work/local" \
  --learned "$work/learn" --program "$elf" --library "$library"
~~~

作成した disk.img をテスト用デスクトップに接続し、表示された run コマンドに必要な引数を足して使う。起動には正解表も検査対象リストも必要ない。

## 評価の境界

corpus.json は入力、配布元、ハッシュ、Linux の正解値を固定する。対象は実処理のある CLI。Debian Source、パッケージ、実行名、ELF の SHA-256 のすべてを分離した。学習前に選んだ200本の Source を kagiroi-linux-arm64-v1/ に続けてハッシュ化し、昇順で交互に二分した。参照環境で正常終了して空でない出力が再現した候補から選んだ標本で、Linux 全体の無作為標本ではない。

保存した起動イメージで確認するときは verify.py に --image とそのファイルのパスを指定する。各作業先の report.json に試行と差を記録する。終了コード、標準出力の長さ、標準出力と標準エラーの SHA-256 を照合する。標準入力の更新時刻が圧縮ヘッダーに入る場合を含め、パイプ入力の差もそのまま記録し、片方でも不一致なら検証コマンドの終了値は 1。試験用ディスクの /home 領域から試行ID、連番、ダイジェスト、終端を検証する。改ざん耐性のある署名や、リリース認証用の証跡ではない。Linux 参照側のコンソール出力も診断用に限る。

DependencyClosure.lean は提供可能な依存関係のグラフで、探索が完了したときに選ばれる頂点と到達可能な頂点が一致することを示す。実装との形式的な対応、実行時の互換性、探索停止は定理の範囲外。ホスト試験では3頂点の全グラフと根集合について Python の結果も検査する。
