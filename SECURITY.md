# セキュリティ

Kagiroi は実験段階の OS です。本番の用途には使わないでください。大事なデータを置いたり、信頼できないプログラムを動かしたりするのも避けてください。守りがまだ働かないところは [STATUS.md](STATUS.md#使えない) にまとめています。

## 脆弱性の知らせ方

公開の Issue や Pull Request には書かず、GitHub の[非公開の報告](https://github.com/converghub/Kagiroi/security/advisories/new)を使ってください。リポジトリの Security タブにある「Report a vulnerability」からも開けます。

次のことが分かると、早く調べられます。

- 使ったコミット、ホストの OS と CPU
- 再現の手順と、起きたこと
- 何が読めるか、書き換えられるか、止められるか

ログからは、個人の情報、パス、鍵を消してください。保守しているのは1人で、返事や修正の期限は約束できません。

## 対象

直すのは、このリポジトリの既定のブランチにある最新のコードだけです。たとえば次のようなものを知らせてください。

- カーネルが守るはずの境界を、アプリやサービスが越えられる
- 渡していない権限を使える、または偽造できる
- 開発用の道具やサーバーを通じて、開発機のファイルを読み書きできる、またはコマンドを実行できる

次のものは対象外です。

- STATUS.md に「使えない」と書いてある機能がないこと
- 開発用の鍵で署名したものが検証を通ること
- [試験用の証明書の鍵](tests/fixtures/network_authority/parallel_tls/README.md)など、公開するつもりで置いている試験の材料
- 同梱していないソフトウェアの脆弱性。開発元に知らせてください

## 手元で動かすとき

クローンして動かすだけの人にも関わることです。

- **待ち受け**: 開発用の道具とサーバーが開くポートは、既定ではこのPCの `127.0.0.1` だけで待ち受けます。ほかのPCからはつながりません。QEMU を操作する接続（QMP）はポートを使いません。
- **ネットワーク**　`python3 dev.py desktop` で起動した OS は、既定では外につながりません。`desktop` に `--codex-native-package FILE` を指定すると、内部で `xtask run` に `--with-net` が渡ります。ネットワークを有効にすると、インターネットに加えて、この PC の `127.0.0.1` で待ち受けるサービスにも届きます。開発中のサーバーやデータベースも含みます。信用できないプログラムを中で動かすときは、ネットワークを無効のままにしてください。
- **画面の共有**: `xtask run --display-backend vnc=127.0.0.1:1` は、OS の画面を `127.0.0.1` の VNC に出します。パスワードはないので、このPCで動くほかのプログラムからも操作できます。`,websocket=127.0.0.1:ポート番号` を加えると、開いている間は、ブラウザで見ているほかのサイトからも操作されるおそれがあります。
- **取得するパッケージ**: デスクトップの準備（`--prepare-only`）は、Debian のパッケージを HTTPS で取得し、パッケージの一覧に書かれた SHA-256 と照合します。ただし、その一覧の署名は確かめていません。Debian の鍵をリポジトリに入れておらず、署名を確かめる道具も macOS に標準で入っていないためです。配布元か通信の経路が乗っ取られると、差し替えられたものを見分けられません。
- **AI の作業の承認**: 作業サーバーは、変更の承認に、いつもパスキーでの本人確認を求めます。`--allow-approvals-without-presence` を付けて起動すると、このPCで動くほかのプログラムも承認できます。

どれも、あなたと同じ利用者で動く悪意のあるプログラムを防ぐものではありません。

## 署名の鍵

標準のビルドは、開発用の鍵による署名を信頼します。この鍵は署名用の値もソースに含まれていて、だれでも同じ署名を作れます。署名で分かるのは中身が壊れていないことだけで、だれが作ったかは分かりません。標準のビルドを製品として配らないでください。

自分の鍵を使うときは、ML-DSA-87 の公開鍵を SPKI 形式で `abi/src/kex_release_ml_dsa_87.spki` に置いてビルドします。このビルドは開発用の鍵を拒否します。パッケージについては信頼する鍵が1つもない状態になるので、[信頼する鍵の一覧](crates/kagiroi_pkg_format/src/signature.rs)も別に用意してください。

---

## Security policy (English)

Kagiroi is experimental. Do not use it in production, to protect valuable data, or to run untrusted programs. Protections that do not work yet are listed in [README.en.md](README.en.md#what-does-not-work).

**Reporting.** Please use GitHub's [private vulnerability reporting](https://github.com/converghub/Kagiroi/security/advisories/new) ("Report a vulnerability" on the Security tab). Do not open a public issue. Include the commit, host OS and CPU, steps to reproduce, and the impact. Remove personal data, paths and keys from logs. One person maintains this project, so there is no guaranteed response time.

**Scope.** Only the latest code on the default branch is supported. Reports about crossing a kernel protection boundary, using or forging a capability that was not granted, or reaching a developer's files through the development tools are especially useful. Missing features that are already documented, packages signed with the development key, and the public test keys under `tests/fixtures/` are out of scope.

**Running it on your computer.** These points matter even if you only clone and run Kagiroi.

- **Ports.** By default the development tools and servers listen on `127.0.0.1` only, so other computers cannot connect. The connection that controls QEMU (QMP) does not use a port.
- **Network access** is off by default when you run `python3 dev.py desktop`. Adding `--codex-native-package FILE` to that command passes `--with-net` to `xtask run`. With networking enabled, the guest can reach the internet and services listening on your computer’s `127.0.0.1`, including development servers and databases. Keep networking off when running untrusted programs.
- **Screen sharing.** `xtask run --display-backend vnc=127.0.0.1:1` offers the screen of the OS over VNC on `127.0.0.1`. There is no password, so other programs on your computer can control it. If you add `,websocket=127.0.0.1:PORT`, other sites open in your browser may be able to control it too while it runs.
- **Downloaded packages.** Preparing the desktop (`--prepare-only`) downloads Debian packages over HTTPS and compares them with the SHA-256 values in the package index. The signature of that index is not checked: the Debian keys are not in this repository, and macOS does not include a tool to check it. If the mirror or the connection were taken over, replaced packages would not be noticed.
- **Approving work done by AI.** The work server always asks for your passkey before it accepts an approval. If you start it with `--allow-approvals-without-presence`, other programs on your computer can approve changes as well.

None of this protects you from a malicious program that runs under your own user account.

**Signing keys.** A default build trusts the development key, and the secret half of that key is in this repository. A valid signature therefore shows that the content is intact, not who made it. To use your own key, put an ML-DSA-87 public key in SPKI form at `abi/src/kex_release_ml_dsa_87.spki` before building. That build rejects the development key and starts with an empty list of trusted package keys, which you have to provide separately.
