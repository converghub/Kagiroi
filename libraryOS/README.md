# カーネルの外で動く部分

Kagiroi は、カーネルの役目を資源の保護と分離、割り当てに絞ることを目指しています。画面、保存、通信、Linux アプリの動作は、このフォルダのサービスとライブラリが決めます。まだカーネルに残っている処理は、[全体設計の A1.6.2](../docs/architecture/as-is/architecture.md#a162-いまカーネルにあるもの)にまとめています。どこまで動くかは [STATUS.md](../STATUS.md)、作りは[全体設計](../docs/architecture/as-is/architecture.md)にあります。

## OS と一緒に起動するもの

| フォルダ | 役割 |
| --- | --- |
| [orchestratoros](orchestratoros/) | 最初に動くサービス。ほかのサービスの起動の順番、資源の配布、復旧を受け持つ |
| [storageos](storageos/) | ファイルとディスクへの保存 |
| [displayos](displayos/) | Dawn デスクトップ、ウィンドウ、入力、Wayland |
| [networkos](networkos/) | 通信 |
| [diagnosticsos](diagnosticsos/) | 記録と観測 |

起動の順番は [gen/orch_topology.toml](../gen/orch_topology.toml) にあります。

## アプリを動かすためのもの

| フォルダ | 役割 |
| --- | --- |
| [linux_libos](linux_libos/) | Arm64 の Linux アプリと同じメモリの中で動き、ファイル、ソケット、シグナルなどの呼び出しに応える |
| [linux_compat](linux_compat/) | Linux アプリのためのサービス側。[linux_compat_guest_app](linux_compat_guest_app/) から起動する |
| [vfs](vfs/) | Linux などの互換層が共通で使う、ファイルシステムのインターフェース |
| [ioos](ioos/) | 実行ファイルの読み込みと入出力の部品 |
| [windows_compat](windows_compat/) | Windows アプリの互換層。一部を試せる段階 |
| [foreign_runner](foreign_runner/) | x86-64 の Linux と Windows の端末用プログラムを、CPU の命令を変換して動かす試作。Web 版と Arm64 の Dawn のために[別にビルドする](../web/dawn-wasm/x64/) |

## 共通の部品

| フォルダ | 役割 |
| --- | --- |
| [kagiroi_rt](kagiroi_rt/) | Kagiroi 向けのアプリとサービスが使うランタイム |
| [common](common/) | サービスが共有する部品と、システムコールの呼び出し |
| [memoryos](memoryos/) | メモリの割り当て方を決めるライブラリ。独立したサービスとしては動かない |
| [kagiroi_compat_rt](kagiroi_compat_rt/) | `linux_compat` の部品をほかのサービスに渡す |

## 実験中のもの

OS の起動には使いません。設計を型と試験で確かめている段階です。

| フォルダ | 役割 |
| --- | --- |
| [kwasmrt](kwasmrt/) | Wasm で書いた方針や画面の部品を動かす仕組み。一部だけ実装した |
