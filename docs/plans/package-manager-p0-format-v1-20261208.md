---
doc_id: PLAN-PACKAGE-MANAGER-P0-FORMAT-V1-20261208
type: plan
status: draft
version: v1
title: パッケージ管理 P0 の形式（説明書き・木のハッシュ・署名・世代・置き場）とホスト側の道具
owner:
  - docs
  - xtask
source_of_truth: code-and-tests
applies_to:
  - crates/kagiroi_pkg_format/**
  - tools/kagiroi_pkg_tool/**
  - libraryOS/displayos/src/shell/pkg.rs
  - docs/reference/traceability/autogenesis-impact-manifest.json
related_tests:
  - crates/kagiroi_pkg_format/src/format_tests.rs
  - crates/kagiroi_pkg_format/src/tree.rs
  - tools/kagiroi_pkg_tool/src/tests.rs
  - libraryOS/displayos/tests/pkg_command_tests.rs
supersedes: []
validated_at:
  commit: pending
  ci_job: pending-local-diagnostic
replaced_by: null
generated_from: null
release_proof: false
acceptance_eligible: false
---

# パッケージ管理 P0 の形式とホスト側の道具

P0 では、パッケージの説明書き、木のハッシュ、署名、世代、置き場の形式を決め、ホスト側の道具
`kagiroi-pkg` で、パッケージを作る、置き場に入れる、確かめる、世代を進める、戻す、までを実装し、試験で確かめた。
形式を読み書きして照合する中心は `crates/kagiroi_pkg_format` に `no_std` で書いたので、ゲストの
pkgd（P2）も同じコードを使える。イメージにはまだつないでいない。今の起動の経路、rootfs の作り方、
DisplayOS の一覧は変えていない。

後から変えにくい判断は、木のハッシュの決め方（3 章）と署名の対象（4 章）の 2 つである。どちらも
案を 1 つ選んで実装し、ほかの案と選んだ理由を書いた。確定するかどうかは所有者の判断を待つ（11 章）。

コマンドの名前、Linux のソフトの出どころ、置き場の大きさはまだ決まっていないので、名前や数を
1 か所で変えられる形にした。

本文に出てくる `evidence/…` と `out/…` は、開発したときの記録の置き場所である。リポジトリには含まれない。
コミットの番号は、公開前の開発リポジトリのものである。

## 1. 4 つのものと P0 の範囲

| もの | P0 での形 |
| --- | --- |
| パッケージ | ファイルの木 1 つと説明書き。ID は正規の書き方の説明書きの SHA-256。説明書きが木のハッシュを持つので、ID が同じなら中身の木も同じである。一度置いたら書き換えない |
| ランタイム | `kind = "libos"` のパッケージで、`provides` に差し出すランタイムを書く。P0 では libOS はまだイメージに組み込みで、パッケージにはしていない |
| 世代 | 入っているパッケージの ID の一覧に番号を付けたもの。`system` と `user` の 2 系統がある |
| 出どころ | `static`・`local-dev`・`nix`・`oci` の 4 つを形式に入れた。P0 の道具が扱うのは、`static` を手元に取得済みのファイルから取り込む部分と、`local-dev` だけ |

ダウンロードはしない。Claude Code、Codex、Chromium の実物は扱わず、説明書きの例だけを 2.5 節に載せた。

## 2. 説明書き `kagiroi-package-v1`

### 2.1 書き方は TOML の部分集合

設計の案どおり TOML で書く。workspace の `Cargo.lock` には `toml` 0.8.23 があるが、`std` が要るので
ゲストでは使えない。そこで、この形式が使う TOML の部分集合を読み書きする処理を
`crates/kagiroi_pkg_format/src/toml_subset.rs` に自前で書いた。ホストの試験では、同じ文書を
`toml` 0.8.23 でも読み、同じ値になることを照合している。

受け付けるのは、注釈、`[名前]` と `[[名前]]`、英数字・`_`・`-` だけの名前、基本の文字列とリテラルの
文字列、0 以上の整数（`i64` の範囲）、真偽値、それらの配列（複数行に分けてよい）である。
TOML としては正しいが使わない書き方（点で区切った名前、引用符の付いた名前、インラインの表、
複数行の文字列、小数、符号付きの数、`_` の入った数、日付、配列の中の配列、BOM）は、
`PKG_TOML_UNSUPPORTED` で断る。JSON にする案もあったが、TOML の部分集合を `no_std` で読む処理を
書けたので採らなかった。

### 2.2 項目

最上位の項目:

| 項目 | 要否 | 値 |
| --- | --- | --- |
| `format` | 必須 | `"kagiroi-package-v1"` |
| `name` | 必須 | 小文字の英数字で始まり、小文字の英数字と `+ . _ -` が続く。64 文字まで |
| `version` | 必須 | 配布元の版。英数字で始まり、英数字と `. + ~ _ : -` が続く。64 文字まで（Debian の `1:131.0-1~deb12u1` も書ける） |
| `kind` | 必須 | `kex` `elf` `pe` `wasm` `oci` `libos` `server` `kernel` |
| `arch` | 必須 | `aarch64` `x86_64` `wasm32` |
| `runtime` | 必須 | `native` `linux` `windows` `wasi` `custom` |
| `apply` | 必須 | `next-launch` `live-swap` `reboot` |
| `provides` | `libos` だけ必須 | 差し出すランタイム（`native` `linux` `windows` `wasi`）。`native` はデスクトップ本体 |
| `tree` | 置き場では必須 | 木のハッシュ `"sha256:<16 進 64 文字>"`。人が書く説明書きでは省いてよく、道具が計算して入れる。書いてあれば、計算した値と合わないときに断る |

`[source]`（必須）:

| `type` | 項目 |
| --- | --- |
| `static` | `url`（`https://` で始まる）、`digest`（取得したファイルの `"sha256:…"`） |
| `local-dev` | `revision`（省略可。git のコミットなど。英数字と `. _ / -`、128 文字まで） |
| `nix` | `url`、`store_path`（`/nix/store/<ハッシュ>-<名前>`）。P4 で確定する案 |
| `oci` | `reference`（`<名前>@sha256:<16 進>`）。P4 で確定する案 |

`[caps]` は求める権限で、省いてよい。書けるのはアプリの kind と、`[service]` のある `server`（`fs` だけ。12-23）である。入れるときに確認のカードで
見せる。`fs` は起動のときに守らせる（12-23 から。[live-swap-v1 の 5.12](live-swap-v1-20261208.md)）。省けば、専用の
置き場のほかはどの場所にも触れない。`display` はまだ見せるだけで、`net` は許可の行がなければ使えない。

| 項目 | 値 |
| --- | --- |
| `display` | `true` なら画面（Wayland のセッション）を使う |
| `fs` | `"<home\|work\|tmp>:<ro\|rw>"` の配列。範囲ごとに 1 つ |
| `net` | `"<小文字の DNS 名か *>:<1〜65535>"` の配列。`*` はどこへでも |

`[[entry]]` は入口で、1 つ以上書く。

| 項目 | 値 |
| --- | --- |
| `path` | 必須。木の中の相対パス。シンボリックリンクは木の中でたどる |
| `command` | 端末のコマンド名（名前と同じ決まり） |
| `app` | アプリの一覧に出す名前（1〜64 文字、制御文字なし、前後に空白なし） |
| `icon` | アイコンのパス（`app` と一緒に書く）。棚は、8 bit の RGB か RGBA の PNG（縦横 512 画素、1 MiB まで）を絵に使う。読めないときは名前から決まる形を描く |

知らない表と知らない項目は、`PKG_UNKNOWN_TABLE` と `PKG_UNKNOWN_KEY` で断る。項目を足すときは、
古い版の道具や pkgd が断るので、形式の版を上げるかどうかをその都度決める。

設計の案からは 2 か所を変えた。取得したファイルのハッシュは、案の `sha256 = "…"` を
`digest = "sha256:…"` にした。ほかのハッシュと書き方をそろえ、先頭の `sha256:` で算法を見分けるためである。
また、案に無かった `tree` と `provides` を足した。

### 2.3 項目どうしの決まり

| kind | runtime | arch | apply | `[caps]` | `[[entry]]` | 署名 |
| --- | --- | --- | --- | --- | --- | --- |
| `kex` | `linux`（Linux の libOS の上の KEX。利用者の層はこれ）か `native` | `aarch64` / `x86_64` | `next-launch` | 可 | 1 つ以上。それぞれ `command` か `app` | 任意 |
| `elf` | `linux` | `aarch64` / `x86_64` | `next-launch` | 可 | 同上。入口に実行の印が要る | 任意 |
| `pe` | `windows` | `aarch64` / `x86_64` | `next-launch` | 可 | 同上 | 任意 |
| `wasm` | `wasi` | `wasm32` | `next-launch` | 可 | 同上 | 任意 |
| `oci` | `linux` | `aarch64` / `x86_64` | `next-launch` | 可 | 入口は木の根の `config.json`（木の根が OCI の bundle） | 任意 |
| `libos` | `native` | `aarch64` / `x86_64` | `live-swap` / `reboot` | 不可 | イメージのファイルを指す 1 つだけ。`command`・`app` なし | 必須 |
| `server` | `native` | 同上 | `live-swap` / `reboot` | 不可 | 同上 | 必須 |
| `kernel` | `native` | 同上 | `live-swap` / `reboot` | 不可 | 同上 | 必須 |

ほかに、`runtime = "custom"` は断る。ABI に `RuntimeId::CUSTOM` はあるが、どの kind と組むかが
決まっておらず、`libraryOS/common/src/spawn_policy.rs` の `runtime_allowed_for_service` も
`CUSTOM` を許していないためである。`source.type = "nix"` は `kind = "elf"` のときだけ、
`source.type = "oci"` は `kind = "oci"` のときだけ書ける。1 つの説明書きの中で、同じ `command`、
同じ `app`、同じ `fs` の範囲、同じ `net` の接続先が重なれば断る。

入口のファイルは、木と照らし合わせたうえで先頭の 64 バイトも確かめる
（`crates/kagiroi_pkg_format/src/abi_map.rs` の `check_entry_head`）。`kex`・`libos`・`server` は
`KEX1`・版 1・KEX の arch、`elf` は 64 ビット・リトルエンディアンの ELF と `e_machine`（`#!` で始まるスクリプトも受け付ける）、
`pe` は `MZ`、`wasm` は `\0asm` 版 1 を見る。`oci` と `kernel` は見ない。

### 2.4 正規の書き方とパッケージの ID

置き場の `manifest.toml` は、`Manifest::to_canonical` が出すバイト列と 1 バイトでも違えば断る
（`PKG_NON_CANONICAL`）。決まりは次のとおり。

- 項目の順番は 2.2 節の表の順で、値の無い省略可の項目は書かない
- `name = "値"` の形で、`=` の前後に空白 1 つ、文字列はいつも `"…"`、改行は LF、注釈は書かない
- `fs` は範囲の順、`net` は接続先の文字列の順に並べる。`[caps]` が空なら表ごと書かない
- `[[entry]]` は書かれた順を保つ（先頭を主な入口として扱えるようにするため）

パッケージの ID は、このバイト列の SHA-256 である。同じ説明書きを注釈や順番を変えて書いても、
道具が正規の書き方に直すので、ID は同じになる。

### 2.5 説明書きの例

道具では作っていない、文書だけの例である。値は【要確認】。

Codex は、npm の linux-arm64 の tar を `--strip-prefix package` で取り込む想定である。

```toml
format = "kagiroi-package-v1"
name = "codex"
version = "0.137.0"
kind = "elf"
arch = "aarch64"
runtime = "linux"
apply = "next-launch"

[source]
type = "static"
url = "https://registry.npmjs.org/@openai/codex/-/codex-0.137.0-linux-arm64.tgz"  # 【要確認】
digest = "sha256:…"                                                                # 取得したときに記録する

[caps]
fs = ["home:rw", "work:rw"]
net = ["api.openai.com:443", "auth.openai.com:443"]                                # 【要確認】

[[entry]]
path = "vendor/aarch64-unknown-linux-musl/bin/codex"
command = "codex"
```

Claude Code の配布の形は、C0 の調査で決める。

```toml
format = "kagiroi-package-v1"
name = "claude-code"
version = "…"
kind = "elf"
arch = "aarch64"
runtime = "linux"
apply = "next-launch"

[source]
type = "static"
url = "https://…"          # 【要確認】Node.js を要らない配布の形、glibc か musl か
digest = "sha256:…"

[caps]
fs = ["home:rw", "work:rw"]
net = ["api.anthropic.com:443"]   # ログイン用の接続先は【要確認】

[[entry]]
path = "bin/claude"        # 【要確認】
command = "claude"
```

Chromium は、Debian の `.deb` からホスト側で 1 つの木に組む想定である（9.3 節）。

```toml
format = "kagiroi-package-v1"
name = "chromium"
version = "…"
kind = "elf"
arch = "aarch64"
runtime = "linux"
apply = "next-launch"

[source]
type = "local-dev"         # 署名を確かめた Debian のパッケージから組んだ木

[caps]
display = true
fs = ["home:rw", "tmp:rw"]
net = ["*:443", "*:80"]

[[entry]]
path = "usr/lib/chromium/chromium"
command = "chromium"

[[entry]]
path = "usr/lib/chromium/chromium"
app = "Chromium"
icon = "usr/share/icons/hicolor/256x256/apps/chromium.png"   # 【要確認】
```

## 3. 木のハッシュ `kagiroi-pkg-tree-v1`

### 3.1 入れるものと入れないもの

木は、根からの相対パスを持つ項目の並びで、項目はフォルダー、ファイル、シンボリックリンクの 3 種類
だけである。ハッシュに入れるのは、パス、種類、ファイルの実行の印・大きさ・中身の SHA-256、
シンボリックリンクのリンク先の文字列だけにした。持ち主、時刻、ほかの許可の印、拡張属性、ハードリンクの
つながりは入れない。空のフォルダーは項目として入る。根のフォルダーそのものは項目にしない。

実行の印は、元のファイルに実行の許可（`0o111` のどれか）が 1 つでもあれば 1 とした。置き場では、
実行の印のあるファイルを `0555`、ないファイルを `0444` で置く。

### 3.2 符号化

すべての整数は小さい方から並べる。

| 順 | 中身 |
| --- | --- |
| 1 | `"kagiroi-pkg-tree-v1\0"`（20 バイト） |
| 2 | 項目の数（`u64`） |
| 3 | 項目ごと、パスの UTF-8 のバイト列の辞書順に: 種類（`u8`。1 = フォルダー、2 = ファイル、3 = シンボリックリンク）、パスの長さ（`u32`）、パス |
| 3a | ファイルなら続けて: 実行の印（`u8`、0 か 1）、大きさ（`u64`）、中身の SHA-256（32 バイト） |
| 3b | シンボリックリンクなら続けて: リンク先の長さ（`u32`）、リンク先 |

木のハッシュは、この符号化の SHA-256 である。長さを前に置くので、パスにどんな文字が入っていても
区切りは 1 通りに決まる。並び順はバイト列の辞書順と決めたので、項目を渡す順番によらない。
`crates/kagiroi_pkg_format/src/tree.rs` の試験に既知の木のハッシュを固定し、同じ値をこの表だけから
書いた別の実装（Python）でも得ることを確かめた。実物の木 2 つ（8.3 節の記録）でも、Rust と Python の
値は一致した。

### 3.3 パスとシンボリックリンクの決まり

パスは相対パスで、`/` で区切る。空の区切り、`.`、`..`、制御文字、先頭と末尾の `/` は使わない。
長さは全体で 1024 バイト、1 つの区切りで 255 バイトまでで、1 つの木の項目は 2^20 個までとした。
項目の親はフォルダーとして木になければならない。同じパスの重複は断る。大文字と小文字だけが違う
パス（ASCII の範囲）も断る。ホストの macOS の既定のファイルシステムは大文字と小文字を区別しないので、
置き場に書くと 2 つが 1 つに重なってしまうためである。

シンボリックリンクのリンク先は相対パスで、`..` はリンク先の先頭にだけ置ける（`../lib/x` は可、`a/../b` は不可）。
`..` の数は、リンクのあるフォルダーの深さまでとした。この決まりなら、どのリンクをどの順でたどっても
根より上に出られない。先頭の `..` が上るのは本物のフォルダーだけで、そのあとは下りるだけになり、
途中でたどるリンクのリンク先も同じ決まりで木の中に収まるためである。絶対パスのリンク先は断る。Codex の今の
入れ方が作る `/usr/local/bin/codex` のようなリンクは、パッケージの中ではなく、世代の `command`
から作る（10 章）。

### 3.4 今の OCI の木の digest との違い

`libraryOS/ioos/src/oci.rs` の `compute_fs_tree_digest`（`KAGIROI_FS_TREE_V1`）は、ファイルの中身だけを、
根の絶対パスを含めてハッシュする。置き場所でハッシュが変わり、種類や実行の印を含まないので、
パッケージの ID には使えない。P0 では別の版として決め、OCI の digest は変えていない。

### 3.5 ほかの案と、この案を選んだ理由

フォルダーごとに子のハッシュをまとめる木構造（git の tree や nix の NAR に近いもの）にする案もある。
部分木を使い回せる利点があるが、P0 の使い方（パッケージ全体を 1 つの値で指し、置き場ではパッケージ
ごとに木を置く）では使わない。平らな一覧にした今の案は、決まりが短く、別の実装で検算しやすい。
符号化そのものが各ファイルの SHA-256 の一覧なので、P1 で IOOS がファイルごとの digest を調べるときにも
同じ一覧を使える。

## 4. 署名 `kagiroi-package-signature-v1`

署名の対象は、決まったバイト列 `"kagiroi-pkg-signature-v1\0"`（25 バイト）のあとにパッケージの ID（32 バイト）を
並べた 57 バイトである。ID は木のハッシュを含むので、署名は説明書きと中身の両方を守る。署名は
`signature.toml` に分けて置き、署名し直しても ID は変わらない。

```toml
format = "kagiroi-package-signature-v1"
package = "sha256:<ID>"
algorithm = "ed25519"
public_key = "<16 進 64 文字>"
signature = "<16 進 128 文字>"
```

鍵は、ABI の `KEX_DEV_SIGNING_PUBLIC_KEY_ED25519` と同じ開発用の鍵を使う。KEX の署名はイメージのバイト列
（先頭が `KEX1`）そのものに付く。署名するバイト列の先頭が違うので、KEX の署名をパッケージの署名として
使い回せない。照合は `ed25519-dalek` の `verify_strict` で行う。

`libos`・`server`・`kernel` は署名が必須で（ABI の `REQUIRE_HASH_AND_SIG`）、アプリは任意とした
（`REQUIRE_HASH`）。アプリの出どころの確かさは、P2 で名前から取得先を調べる署名付きの索引に持たせる
想定で、設計の案に合わせた。

ホストの道具は、開発用の鍵の元になる 32 バイトの値（シード）を `xtask/src/cmd/kex/encoding.rs` と同じ値で中に持ち、試験で ABI の公開鍵に
対応することを確かめている。今の `tools/guest_image_pack` と同じく、鍵を argv や環境変数で受け取る
方法は作っていない。本番の鍵は、所有者だけが読めるファイル（mode 0600）から読む形を P3 で足す。

ほかの案として、正規の説明書きのバイト列そのものに署名する案もある。結果の強さは同じだが、ID に
署名すれば、世代が指す値と署名の対象が 1 つにそろい、照合に要るのも 32 バイトだけになる。

## 5. 世代 `kagiroi-generation-v1`

```toml
format = "kagiroi-generation-v1"
profile = "user"
number = 2
previous = 1
previous_id = "sha256:<世代 1 の ID>"

[[package]]
name = "debianutils"
version = "5.7-0.5~deb12u1"
kind = "elf"
id = "sha256:<パッケージの ID>"
```

世代は 2 系統あり、番号と「今」をそれぞれ別に持つ。`system` には `libos`・`server`・`kernel` と最初から
入る一式を、`user` には利用者が入れるアプリを入れる。`user` に `libos`・`server`・`kernel` を入れると
`PKG_GENERATION_PROFILE_KIND` で断る。

世代の ID は正規の書き方の SHA-256 で、`[[package]]` は名前の順に並べる。名前・版・kind は説明書きから
写した値で、説明書きを読まずに一覧を出すためにある。置き場の検証で説明書きと照らし合わせる。
1 つの世代の中では、パッケージの名前と ID、パッケージをまたいだ `command` と `app` が重なれば断り、
`kernel` は 1 つまで、同じランタイムを差し出す `libos` は 1 つまでとした（パッケージごとに libOS の版を
選ぶのは P6）。

番号は 1 から始まり、前の世代より必ず大きい。新しい世代の番号は、その系統で一番大きい番号の次にする。
戻したあとに新しく進めても、戻す前の番号を使い直さない。前の世代は番号と ID の両方で指すので、
世代の記録は ID でつながる。戻すときは新しい世代を作らず、今を指す記録を前の世代に書き換えるだけ
にした。そのため、世代の履歴は 1 本の列でなく枝分かれした木になりうる。

今を指す記録（`profiles/<系統>/current`）:

```toml
format = "kagiroi-generation-pointer-v1"
profile = "user"
number = 2
id = "sha256:<世代 2 の ID>"
```

## 6. 置き場の配置と、書き換えの順序

### 6.1 配置

（P0 の配置。木の持ち方は 12.5 節で「索引と中身」に変えた。）

```text
<置き場>/
  store.toml                           format = "kagiroi-store-v1"、arch
  lock                                 書き込む処理を同時に 1 つにする（flock）
  trees/sha256-<木のハッシュ>/          パッケージの木。同じ木は 1 つだけ置く
  packages/sha256-<ID>/manifest.toml   正規の説明書き
  packages/sha256-<ID>/signature.toml  署名（あれば）
  profiles/system/generations/<番号>.toml
  profiles/system/current
  profiles/user/generations/<番号>.toml
  profiles/user/current
  tmp/                                 書きかけ
```

フォルダーの名前では `/` と `:` を避けて `sha256-<16 進>` と書く。木は説明書きとは別に置くので、
権限だけが違う 2 つのパッケージが同じ木を持っても、木は 1 つで済む。置き場の arch と違う
パッケージは断る（`wasm32` と `any` は除く）。

### 6.2 書き換えの順序

1. 木を `tmp/` に書く。ファイルごとに `fsync` し、書いた木をディスクから読み直してハッシュを照合して
   から、`trees/` へ `rename` し、親のフォルダーを `fsync` する
2. 説明書きと署名を `tmp/` に書いて `fsync` し、`packages/` へ `rename` する
3. 世代の記録を一時の名前で書いて `fsync` し、`<番号>.toml` に `hard_link` する。`hard_link` は既にある
   名前を上書きしないので、同じ番号の世代を書き換えることは起きない
4. 今を指す記録を一時の名前で書いて `fsync` し、`current` に `rename` する。`rename` は不可分なので、
   読む側は古い記録か新しい記録のどちらかを見る

置き場を読む側（P1 以降の起動の処理や pkgd）は、`current`、世代、説明書き、木の順にたどる。
`current` からたどれるものは、どれも書き終えてから名前を付けたものだけになる。1〜3 の途中で電源が切れると、参照されない木・パッケージ・世代と、`tmp/` や
一時の名前の書きかけが残るが、`current` は前のままである。次に書き込む処理は `lock` を取ったあと `tmp/` を
片付け、残った世代の番号の次から番号を使う。これは
`tools/kagiroi_pkg_tool/src/tests.rs` の `interrupted_writes_leave_the_current_generation_intact` で
確かめている。

木を `tmp/` に書くとき、フォルダー、ファイル、シンボリックリンクの順に作る。リンクを最後に作るので、
ファイルを書くときのパスの途中にリンクが入ることはない。tar の中の `a -> /etc` と `a/passwd` のような
組み合わせは、書く前の検証で、`a/passwd` の親がフォルダーでないとして断られる。

macOS の `fsync` は記憶装置のキャッシュまでは書き出さない。ホストの道具としてはこれで足りるとした。
ゲストの pkgd は、StorageOS の決まりで同じ順序を守る。古い世代と参照されないものを消す処理は P0 に
ない。いくつ残すかは決めてほしい点に入れた（11 章）。

### 6.3 置き場の検証

`kagiroi-pkg store verify` は次を確かめる。

- 置き場に知らないものが無いこと
- すべての木のハッシュを計算し直し、フォルダーの名前と一致すること
- すべての説明書きが正規の書き方で、SHA-256 がフォルダーの名前と一致すること
- 署名があれば信頼する鍵で照合でき、`libos`・`server`・`kernel` には必ずあること
- 説明書きが指す木が置き場にあり、入口とアイコンが木の中のファイルに解決し、入口の先頭が kind と arch に合うこと
- 世代の記録が正規の書き方で、ファイル名の番号と中身が合い、パッケージがすべて置き場にあること
- 世代に写した名前・版・kind が説明書きと一致し、前の世代が置き場にあって、番号と ID が合うこと
- `current` が置き場にある世代を指し、ID が合うこと

現在の[ホスト側の検査](../../tools/kagiroi_pkg_tool/src/store/verify.rs)は、世代から参照されない
中身もハッシュで照合する。`gates/` があれば、記録と署名を読み、対象パッケージの ID と名前を確認する。
記録が検査の不合格を示している場合でも、記録そのものの整合性と、記録された結果は区別する。

世代の照合では、同じ系統の番号と ID をたどる。例えば第 2 世代から第 1 世代へ戻した後に
作った第 3 世代は、第 1 世代を指してよい。切替時は切替先から戻る経路を確認し、別の枝が
壊れていても正常な枝へ戻れるようにする。[ディスク像](../../tools/kagiroi_pkg_tool/src/image.rs)
の検査と追記では、現在使っていない世代についても前の世代への参照を照合する。世代番号や
見出しの連番を増やせない場合は、次の世代や見出しを書き込む前にエラーを返す。

参照されないパッケージと木、`tmp/` の書きかけは誤りにせず、数だけを出す。`user` の今の世代が使う
ランタイムを差し出す `libos` が、`system` の今の世代に無いときも誤りにせず、
`runtimes_from_image` に記録する。P0 では libOS がイメージに組み込みだからである。

## 7. ABI の今の値との対応

`crates/kagiroi_pkg_format/src/abi_map.rs` が `abi` の定数をそのまま使って対応を返す。ABI は変えていない。

| kind | `ImageKind` | `RuntimeId` | `EntryKind` | `IntegrityPolicy` |
| --- | --- | --- | --- | --- |
| `kex` | `KEX`（1） | runtime=linux なら `LINUX`（1）、native なら `NATIVE`（0） | `LIBOS`（1） | `REQUIRE_HASH`（1） |
| `elf` | `ELF`（2） | `LINUX`（1） | `LIBOS` | `REQUIRE_HASH` |
| `pe` | `PE`（3） | `WINDOWS`（2） | `LIBOS` | `REQUIRE_HASH` |
| `wasm` | 無い | `WASI`（3） | `LIBOS` | `REQUIRE_HASH` |
| `oci` | `OCI`（4） | `LINUX` | `LIBOS` | `REQUIRE_HASH` |
| `libos` | `KEX` | `NATIVE` | 無い | `REQUIRE_HASH_AND_SIG`（2） |
| `server` | `KEX` | `NATIVE` | `SERVER`（2） | `REQUIRE_HASH_AND_SIG` |
| `kernel` | 無い | `NATIVE` | 無い | `REQUIRE_HASH_AND_SIG` |

`kex` の runtime（12-08 夜、`2ca2142`）: システムは自分の KEX のアプリ（`apps/` のもの。`linux_compat` の呼び出しを使う）を `RuntimeId::LINUX`・`EntryKind::LIBOS`・`ImageKind::KEX` で起動する（`spawn_proc_control.rs`、`mac_graphics_keymap_owner.rs`、`hello_sink_admission.rs`）。はじめは kex を native だけにしていたので、`pkg run` が hello_world の KEX を `NATIVE` で起動し、Linux の呼び出しが通らないまま終わらずに残った。そのあと Linux のプロセスの終わりが詰まった（カーネルの側の弱さは `evidence/pkg-p2/NEEDS-FROM-MIGRATION.md` の 2）。いまは kex に runtime=linux を許し、DisplayOS の `pkg run` は runtime=linux でない kex を `PKG_GUEST_KEX_NOT_LINUX` で断る。native の kex は、システムのサーバーと同じ形の起動の経路ができるまで書けるだけ。

arch は `EXO_ABI_ARCH_X86_64`（1）、`EXO_ABI_ARCH_AARCH64`（2）、`EXO_ABI_ARCH_WASM32`（3）に対応させる。
`kex` を `LIBOS` にしたのは、今の OrchestratorOS が KEX のイメージに `LIBOS` だけを受け付けるためである
（`libraryOS/orchestratoros/src/spawn_server/request_v2_inner.rs` の `image_kind == ImageKind::KEX` の分岐）。

ABI に足りない点は次のとおりで、どれも足さずに残した。

- Wasm のイメージの `ImageKind` の番号が無い。ランタイムの `WASI` と arch の `WASM32` はある
- `AppPackageRef.store_kind` には `APP_PACKAGE_STORE_NONE`（0）と `APP_PACKAGE_STORE_NIX`（1）しか無く、この置き場を指す値が無い。P1 で起動の要求からパッケージを指すなら要る
- `EntryKind::SERVER` は定義されているが、今これを受け付ける起動の経路は無い。`libos` と `kernel` に対応する入口の種類も無い
- `RuntimeId::CUSTOM` に、どの kind と組み、どの libOS を選ぶかの決まりが無い
- `IntegritySpecV1` は `hash_alg` と `hash` を持つが、どの鍵で署名を確かめたかを運ぶ欄は無い。P0 では署名の照合を pkgd（libOS）の側で済ませる想定で、ABI に運ばなくてよいと考えている

## 8. ホスト側の道具 `kagiroi-pkg`

### 8.1 tools の下に置いた理由

道具は `tools/kagiroi_pkg_tool`（bin `kagiroi-pkg`）に置き、xtask のサブコマンドにはしなかった。
署名する道具には `tools/guest_image_pack` という前例があり、同じ置き方にした。xtask に入れると
`xtask/Cargo.toml` に依存が増え、変更の影響の対応表で `cargo test --package xtask` 全体が選ばれる。
P1 で xtask から使うときは、`kagiroi_pkg_tool` を lib として呼ぶか、作った bin を実行する。

### 8.2 使い方

```bash
# パッケージを作る（手元のフォルダー、tar / tar.gz、単体のファイルのどれか）
kagiroi-pkg pack --manifest hello-world.toml --from-file hello_world.kex --as bin/hello_world.kex --out hello-world.kpkg
kagiroi-pkg pack --manifest codex.toml --from-tar codex.tgz --strip-prefix package --out codex.kpkg
kagiroi-pkg pack --manifest tool.toml --from-dir ./build/tool --out tool.kpkg --key none

# パッケージのフォルダーを確かめる
kagiroi-pkg verify-package codex.kpkg

# 置き場を作り、system と user の世代 1 を作る
kagiroi-pkg store init --store ./store --arch aarch64 --system displayos.kpkg --user hello-world.kpkg

# 世代を進める・戻す・番号で選ぶ
kagiroi-pkg store add --store ./store --profile user codex.kpkg
kagiroi-pkg store remove --store ./store --profile user codex
kagiroi-pkg store rollback --store ./store --profile user
kagiroi-pkg store switch --store ./store --profile user --number 2

# 見る・確かめる
kagiroi-pkg store list --store ./store --profile user
kagiroi-pkg store generations --store ./store --profile user
kagiroi-pkg store verify --store ./store
```

`pack` の出力は `manifest.toml`、`signature.toml`、`tree/` を持つフォルダーである。`static` の出どころは、
`--from-tar` か `--from-file` に渡したファイルの SHA-256 が `[source] digest` と合わなければ断る。
`--from-dir` からは作れない。`nix` と `oci` の出どころは `PKG_TOOL_SOURCE_NOT_IN_P0` で断る。
tar のハードリンク、デバイスなどの特殊なファイル、UTF-8 でないパスも断る。npm の tar のように
フォルダーの項目を持たない tar では、無い親をフォルダーとして足す。

結果は JSON で標準出力に出し、誤りは標準エラーに符号（`code=PKG_…`）と一緒に出す。どの結果にも
`role=diagnostic_fallback`、`acceptance_eligible=false`、`release_proof=false` を付けた。ホスト側の
開発用の診断で、受け入れの根拠にはしない。

### 8.3 試験と動作の記録

P0 の初回の記録では `crates/kagiroi_pkg_format` の試験は 27 件、`tools/kagiroi_pkg_tool` の試験は 9 件だった。
現在は[形式](../../crates/kagiroi_pkg_format/src/)と[機能別の試験](../../tools/kagiroi_pkg_tool/src/tests/)に加え、
[コマンドの結合試験](../../tools/kagiroi_pkg_tool/tests/cli.rs)で[再現用の入力](../../tools/kagiroi_pkg_tool/examples/)を使っている。試験には正しい例、
項目の欠け、知らない項目、型の違い、矛盾する組み合わせ、ハッシュの不一致、署名の不一致と欠け、
木の外を指すパス、木の外に出るシンボリックリンク、同じ名前の重複、世代の番号の逆行、壊れた置き場、
書き込む処理の重なり、途中で止まった書き込みを含む。小さな ELF と KEX の先頭を持つファイルで、作る、
置き場に入れる、確かめる、世代を進める、戻す、を順に行う試験もある。

実物でも確かめた。ビルド出力の `hello_world.kex` と、rootfs の作成で取得済みの Debian の `debianutils`（arm64）の `data.tar` で、
作る、置き場に入れる、確かめる、進める、戻す、進め直す、を順に行った。1 バイト書き換えた置き場の複製は
`PKG_DIGEST_MISMATCH` で断られた。

## 9. 今の Codex と Chromium の入れ方

### 9.1 Codex（基点 `fb07cc839` にある）

Codex は、イメージを作るときに rootfs へ直接入れている。流れは次のとおり。

1. `xtask run --codex-native-package <PATH>`（`xtask/src/main.rs` の `codex_native_package`）が環境変数
   `KAGIROI_CODEX_NATIVE_PACKAGE` を設定する
2. `xtask/src/cmd/build.rs` の `ensure_compat_rootfs_current` がこの変数を読み
   （`CODEX_NATIVE_PACKAGE_ENV`）、rootfs が古ければ `scripts/build_compat_rootfs.py --codex-native-package <PATH>`
   を実行する。xtask はフォルダーの形の入力を断る（`COMPAT_ROOTFS_DIRECTORY_PACKAGE_NOT_REUSABLE`）
3. `scripts/build_compat_rootfs.py` の `install_codex_native_payload` が tar を展開する。絶対パス、`..`、
   シンボリックリンク、ハードリンクの項目は断る。`vendor/aarch64-unknown-linux-musl/` を
   `/opt/kagiroi/codex/aarch64-unknown-linux-musl/` に写し、`bin/codex`・`codex-path/rg`・
   `codex-resources/bwrap` を `0755` にして、`/usr/local/bin/codex` から本体へのリンクを作る
4. `dist/compat/rootfs.packages.txt` の `[extra]` に `codex_native_package`、`codex_native_package_sha256`、
   `codex_native_install`、`codex_native_release_proof=false` を書く。ファイルは
   `/opt/kagiroi/rootfs-file-digests-v1.txt` の記録にも入る

照合しているのは、入力の SHA-256 を rootfs の入力の印に記録して比べることだけである。配布元、版、
署名、信頼する値との照合は無い。direct-QEMU の経路だけは、入力が `out/review/` の下にある通常のファイルで
あることや、大きさの上限（512 MiB）を確かめている（`xtask/src/cmd/run_parts/run_command_impl.rs`）。

入れた場所は libOS に固定で書かれている。`libraryOS/common/src/spawn_policy.rs` の
`OFFICIAL_CODEX_CLI_PATH_PREFIX`（`/opt/kagiroi/codex/`）と `OFFICIAL_CODEX_CLI_PATH_SUFFIX`（`/bin/codex`）を
`official_codex_cli_path_allowed` が使い、`libraryOS/orchestratoros/src/spawn_server/request_v2_inner.rs` と
`libraryOS/displayos/src/runtime/tasks/guest_command_executor.rs` がそれを呼ぶ。Codex の `.desktop` は無く、
`/opt` は DisplayOS が見るフォルダーでないので、Codex は DisplayOS の一覧には出ない。認証の
`auth.json` は rootfs に入れず、起動のときに QEMU の fw_cfg から `/root/.codex/auth.json` に渡している。
これは秘密の値なので、パッケージには入れない。

### 9.2 Chromium（基点にはまだ無い）

`--dawn-browser chromium` は、基点 `fb07cc839` には無い。まだ統合していなかった
開発ブランチにある。そのブランチでは次のように
入れている。

- `xtask run --dawn-browser [all|netsurf|chromium|chrome|firefox]` が `KAGIROI_DAWN_BROWSER` を設定し、
  `build.rs` が `build_compat_rootfs.py --dawn-browser <種類>` を実行して、cargo の feature
  `dawn-browser-image` を付ける
- Debian bookworm の `chromium` と `chromium-sandbox` を取得する。`scripts/kagiroi_debian_browser.py` が
  Release の署名を gpgv と固定の鍵の指紋で確かめ、`.deb` ごとの大きさと SHA256 を索引と照合する
- `.deb` を rootfs に展開し、`/usr/lib/chromium/chrome-sandbox` を setuid root（`4755`）のまま cpio に入れ、
  フォントの複製、`/dev/shm`（`1777`）、`update-mime-database` の実行、利用者 `dawn`（uid 1000）の追加を行う
- DisplayOS は Debian の `chromium.desktop` を読み、`program_list.rs` で `chromium` を ELF
  `/usr/lib/chromium/chromium`（`spawn_policy.rs` の `DAWN_BROWSER_ELF_PATH`）に当てる

### 9.3 この形式に置き換える手順（P1 以降）

（P0 の時点の見立て。Chromium の足りない点は 12 章で形式を広げて表せるようにし、表せないものは 12.8 節に残した。）

Codex は、npm の tar をそのまま `kind = "elf"` の `static` のパッケージにできる（2.5 節）。
`/usr/local/bin/codex` のリンクは、世代の `command = "codex"` から作る名前空間の見え方に置き換える。

Chromium は、P0 の形式だけでは足りない点が 3 つある。1 つ目に、`chrome-sandbox` の setuid の印を
木のハッシュに入れていない。Chromium のサンドボックスを libOS の名前空間で代えるか、形式に印を足すかを
決める必要がある。2 つ目に、フォント、`/dev/shm`、MIME の索引、利用者の追加は、入れるときにスクリプトを
動かさない決まりの外にある。これらは system の世代かイメージの側で用意する。3 つ目に、`.deb` に絶対パスの
シンボリックリンクがあれば、相対に書き換えるか除く処理が要る【要確認: chromium の `.deb` に絶対パスの
リンクがあるか】。複数の `.deb` を 1 つの木に組む処理はホスト側で書き、組んだ木を `local-dev` で
パッケージにする想定である。

Claude Code は C0 の調査で配布の形が決まってから、Codex と同じ手順で `static` のパッケージにする。

置き換えは、まず xtask が「パッケージの一覧 → 置き場」を作る段を足し、今の個別の指定と並べて
同じ中身になることを確かめてから、個別の指定を外す。

## 10. P1 で変える場所

| 場所 | 変えること |
| --- | --- |
| `xtask/src/main.rs` の `--codex-native-package`、`xtask/src/cmd/build.rs` の `CODEX_NATIVE_PACKAGE_ENV` と `ensure_compat_rootfs_current`、`scripts/build_compat_rootfs.py` の `install_codex_native_payload` | パッケージの一覧から `kagiroi-pkg store init` で置き場を作る段に置き換える。置き場をイメージのどこに置くか（rootfs の中に読み取り専用で入れるか、2 台目のディスクか）は決めてほしい点 |
| `libraryOS/common/src/spawn_policy.rs` の `OFFICIAL_CODEX_CLI_PATH_PREFIX` / `_SUFFIX` / `official_codex_cli_path_allowed` と、それを呼ぶ `request_v2_inner.rs`・`guest_command_executor.rs` | 固定のパスでなく、今の世代の `codex` の `[[entry]]` と木から決める |
| `libraryOS/displayos/src/shell/program_catalog.rs`（`RECORD`）と `program_list.rs`（`BIN_DIRS`、`/usr/share/applications/`） | rootfs の記録に加えて、今の世代の `command` と `app`・`icon` から一覧を作る（`pkg list` も同じ情報を出す） |
| `libraryOS/ioos/src/elf/rootfs_resolver.rs` の `ROOTFS_FILE_DIGEST_MANIFEST_PATH` | パッケージの木の中のファイルの digest を、木の符号化（3.2 節）から引けるようにする。置き場に符号化を `trees/<名前>.list` として置く案がある |
| OrchestratorOS の起動の要求 | 説明書きから `ImageKind`・`RuntimeId`・`EntryKind`・`IntegrityPolicy` を `abi_map` で決め、`[caps]` を名前空間の対応付けと接続の許可に変える |
| Linux の名前空間のパスの解決 | パッケージの木を読み取り専用で見せる。移設の段 5b〜5d と同じ場所なので、その統合を待つ |
| `libraryOS/ioos/src/oci.rs` の `compute_fs_tree_digest` | `oci` のパッケージでは、木のハッシュ（3 章）と並べて使うか置き換えるかを決める |
| 開発ブランチの `--dawn-browser` | 統合されたあと、9.3 節の手順でパッケージに置き換える |

## 11. 決めてほしいこと

1. 木のハッシュの決め方（3 章）と署名の対象（4 章）をこのまま確定してよいか。変えるなら、形式の版
   （`kagiroi-pkg-tree-v1` の `v1` など）を上げて作り直す
2. 説明書きを TOML の部分集合にしたこと（2.1 節）でよいか
3. 木の決まりのうち、絶対パスのシンボリックリンク、ハードリンク、setuid などの印、大文字と小文字だけが
   違うパスを扱わないことでよいか。このままだと、Debian のパッケージから組む Chromium で問題になる（9.3 節）
4. フォント、証明書、ロケールのような、入口を持たないデータだけのパッケージに対応する kind が無い。
   `data` を足すか
5. アプリの署名を任意にしたこと（4 章）でよいか
6. 戻したあとに進めると、世代の履歴が枝分かれすること（5 章）でよいか
7. 置き場をイメージのどこに置くか、置き場の大きさ、古い世代をいくつ残すか（設計の案のとおり未定）
8. ホストの道具の名前 `kagiroi-pkg` と、ゲストのコマンドの名前（案は `pkg`）
9. workspace に crate を 2 つ足したので、boundary-policy の Cargo の台帳
   （`xtask/support/boundary-policy/kernel_cargo_resolved_authority_v2.txt` と
   `kernel_linux_policy_backflow_counts.txt` の `cargo_authority|Cargo.toml`、`cargo_authority|Cargo.lock`、
   `cargo_metadata` の行）を更新する必要がある。台帳はこの作業では書き換えていないので、更新は所有者が行う

## 12. 拡張（2026-12-08）: Chromium を最初から入れられる形と、実物を入れながらの確認

12 章から後は、P0 のあとに足したもの。Chromium のような大きなソフトも、最初からパッケージの道具で入れられるようにするためである。決まりの全文はコードの先頭の説明にあり、ここでは要点と理由を書く。どれも開発用の診断で、受け入れの根拠にはしない。

### 12.1 説明書きに足したもの

| 項目 | 意味 |
| --- | --- |
| `layout = "prefix" \| "fhs"` | `prefix`（既定）は P0 と同じく自分の木の中だけ。`fhs` は木を Linux の根に重ねる（`kind = "elf"` か `"data"` だけ） |
| `replaces = ["<名前>"]` | `fhs` の重ね合わせで、同じパスに違う中身があっても、書いた側を優先する |
| `[caps] setuid` / `setgid` | その印を持つファイルのパス。書いたら署名が要る（3.1 節の「印は木に入れない」はそのまま。印は説明書きに書き、パッケージの ID に入る） |
| `[setup]` `generate = [...]` | 入れるときに作るもの。`ca-bundle` と `mime-database`（一部。12.15 節）は道具が作る。`fontconfig-cache`、`ld-cache`、`gdk-pixbuf-loaders`、`glib-schemas` はまだ作れず、`--skip-generator <名前>` で明示的に飛ばしたときだけ先に進み、飛ばしたことを記録に残す |
| `[[user]]` `[[group]]` `[[dir]]` `[[empty_file]]` | 利用者・グループ（`etc/passwd`・`etc/group` の行）、フォルダーの許可（`1777` など）、空のファイルと許可。スクリプトは実行しない |
| `[setup] readonly = [...]` | 書き込みの印を付けずに置くファイル（0444、実行できるものは 0555）。どの layout でも書ける。取り込みで書き込みの印の無いファイルは道具が自動で足す（12.17 節） |
| `[source] type = "deb"` | 署名した固定の一覧（12.4 節）の ID、使う `.deb` の名前、`exclude`（取り込まないパスの前置き）、`clear_special_modes`（`.deb` の setuid・setgid の印のうち `[caps]` に無いものを落とす。互換用の rootfs の作り方の `bsdtar --no-same-permissions` と同じ） |
| `kind = "data"` | 入口の無いデータ（フォント、証明書など）。`runtime = "none"`、`arch = "any"`、`[caps]` は持たない。user の世代にも入れられる |
| `[service]` と、`server` の `runtime = "linux"`、`elf` の `apply = "live-swap"` | 監督 `swapd` の下で動かしたまま入れ替える Linux 互換の協調サービス（12.18 節） |

### 12.2 木に取り込むときの決まり（`fhs`）

- 絶対パスのリンク先は、根からの意味を変えずに相対に書き換える（`/usr/bin/python3.11` → `python3.11`）。`.` や途中の `..` を含む相対のリンク先（Debian の x11-common の `usr/bin/X11 -> .`）も、リンクのあるフォルダーから字面で解いてから同じ形にする（`../bin`）。木の決まり（3.3 節）は変えていない。
- ハードリンクは同じ中身の通常のファイルにする（木は持ち主・inode を持たない）。
- 大文字と小文字だけが違うパスを許す。置き場の木を「索引と中身」（12.5 節）で持つので、macOS の大文字と小文字を区別しないファイルシステムでも重ならない。
- setuid・setgid の印は、`[caps]` に書いてあれば残し、書いていなければ断る（`clear_special_modes` なら落として記録する）。

### 12.3 重ね合わせ

`fhs` のパッケージは名前の順に重ねる。同じパスに同じ中身なら 1 つにまとめ、違う中身なら断る（`replaces` を書いた側が勝つ）。フォルダーとフォルダーでないものが重なるときは、`replaces` があっても断る。setuid の印は持ち主のパッケージの宣言だけを使う。利用者・グループ・フォルダーの許可の宣言も、食い違えば断る。同じ世代からは同じ根になる（`store root` の tar がバイト単位で同じ）。

### 12.4 Debian の固定した一覧 `kagiroi-deb-list-v1` と取得

一覧は、パッケージの名前・版・配布元の中のパス・`.deb` の SHA-256 と大きさを並べ、Kagiroi の開発用の鍵で署名する（署名の対象は `kagiroi-deb-list-signature-v1\0` で区切る）。入れる側は一覧の署名と `.deb` の SHA-256 だけを確かめ、依存の解決と Debian の署名の確認は一覧を作るときに行う。作り方は 2 つ。

- `deb-list make`: 互換用の rootfs の記録 `rootfs.packages.txt` と手元の `.deb` から（`origin = "rootfs-packages-txt"`。Debian の署名はこの作り方では確かめない）
- `deb-list from-index`: `fetch index` で取った索引を手元で確かめ直して作る（`origin = "debian-inrelease"`）。頼んだ名前だけを入れ、ほかに要る依存は一覧に足さずに `resolve.json` に分けて出す

ネットワークに出るのは `fetch index`（Debian 12 の archive key、InRelease、by-hash の Packages.gz）と `fetch debs`（一覧の `.deb`）だけ。InRelease はホストの `gpgv` で、主鍵 `B8B80B5B623EAB6AD8775C45B7C5D7D6350947F8` の正しい署名（`GOODSIG` と `VALIDSIG` の組）を求める（`scripts/kagiroi_debian_browser.py` と同じ判定）。接続は計画の URL だけ、https だけ、転送は同じホストの中だけ。確かめられないファイルは残さず、`record.jsonl` に結果を残す。`--dry-run` は何にも接続せずに計画を出す。ダウンロードはユーザーの許可を直接持つ担当が実行する（12-08 は起動元が実行した）。

### 12.5 置き場の配置（索引と中身）

6.1 節の配置は次に変えた。木はファイルの中身を `objects/` に SHA-256 の名前で 1 つずつ置き、パスは木の符号化（3.2 節のバイト列そのもの）にだけ持つ。

```text
<置き場>/
  store.toml、lock、tmp/、profiles/...       6.1 節と同じ
  objects/sha256-<中身の SHA-256>             ファイルの中身（同じ中身は 1 つ）
  trees/sha256-<木のハッシュ>                 木の符号化（3.2 節）
  packages/sha256-<ID>/manifest.toml          正規の説明書き
  packages/sha256-<ID>/signature.toml         署名（あれば）
```

パッケージのフォルダー（`pack` の出力）も同じ形（`manifest.toml`、`signature.toml`、`tree`、`objects/`）にした。世代を変える操作（`init`・`add`・`remove`・`rollback`・`switch`）は、`fhs` の重ね合わせを確かめてから今を指す記録を書き換える。

### 12.6 世代から rootfs を組む（`rootfs compose`）

もとの互換用の rootfs（`dist/compat` の 4 つのファイル）に、置き場の世代を置いた新しい rootfs を組む（`tools/kagiroi_pkg_tool/src/compose.rs`）。claude-c0 の `add_claude_to_rootfs.py` の置き換え。

- `fhs` のパッケージは根に置き、もとの rootfs の同じパスは置き換える。フォルダーとフォルダーでないものが重なれば断る。
- `prefix` のパッケージの置き方は 2 通り。`rootfs` は `/opt/kagiroi/pkg/<名前>/` に置き、`[[entry]]` の `command` を `/usr/local/bin/<command>` に通常のファイルで置く（Dawn の `run` が起動できる）。`store-disk` は中身を rootfs に入れず、置き場のディスク（12.7 節）から読む前提で、`/usr/local/bin/<command>` から `/opt/kagiroi/pkg/<名前>/<入口>` へのリンクだけを置く。
- 組む世代は番号で選べる（同じ置き場から、Chromium を入れた像と、Claude Code を rootfs に入れた像を組み分ける）。
- 同じ中身の 64 KiB 以上のファイルは、最初の 1 つへのリンクにする（Dawn の `run` が探すフォルダーは除く）。Debian ではハードリンクだったものが多い（Mesa の dri の 43 個など）。`libraryOS/linux_compat/build_support/boot_archive.rs` の `compile` は newc の各項目の大きさを個別に読み、ハードリンク先の中身を補わないので、ハードリンクにはしない。
- ダイジェストの記録（`/opt/kagiroi/rootfs-file-digests-v1.txt`）を今の作り方と同じ順で書き直す。組んだ世代と説明書きを `/opt/kagiroi/pkg-store/` に写し、パッケージごとの置き方を `placement.toml` に書く。`rootfs.packages.txt` の最後に、世代、置き方、飛ばした生成の行を足す。`inputs.json` は `rootfs_sha256` だけを新しくする。
- 書き出す前に大きさを計算し、broker の上限（現行の既定は 1536 MiB）を超えるなら、rootfs に置くパッケージを大きい順に挙げて断る。上限は rootfs の出力にだけ当てる。以下の 1 GiB の上限に関する実測は、測定当時の設定による。結果にパッケージごとの展開後の大きさを大きい順に出す。
- 宣言した利用者・グループが土台に同じ名前で既にあり、パスワードの欄のほかが同じなら、土台の行を残す（`accounts_kept_from_base`）。違えば断る。
- `--omit <パス>` は、そのパスとその下を土台とパッケージの両方から外す（`packages.txt` の `kagiroi_pkg_omitted=`）。パッケージの `exclude` は土台にもあるファイルを消さないので、土台に重ねる形で減らすときに使う。
  - `/usr/bin` と `./usr/bin/` はどちらも `usr/bin` と同じ扱いで、`usr/binary` は残る。空の指定、根、`..`、制御文字は受け付けない。
  - 除外後に残る通常ファイルを、重複した内容のリンク先に選ぶ。コマンドを外すと、そのコマンドの起動項目と配置記録の `[[command]]` も外れる。
  - 既に合成した書庫を使う場合など、残すリンクの直接の参照先だけを取り除くと、リンク元を示して書き出しを中止する。参照先を残すか、不要なリンク元も一緒に外す。
  - `rootfs` から `store-disk` に切り替えるときは、たとえば `--omit opt/kagiroi/pkg/tool` で書庫内の旧コピーを外せる。新しいコマンドはディスク上のファイルを読むため、ディスクを見せる `/opt/kagiroi/pkg` は残す。
  - 証明書の束と MIME データベースを作るときは、置換と除外の後に残る通常ファイルから材料を集める。
  - ダイジェストの台帳は通常ファイル一つとして書き直す。パッケージで同じパスやその下にファイルを置くことはできない。
    土台から残す通常ファイルはハッシュ、バイト数、絶対パスを元の行と照合する。行がなければ補い、重複や内容の違いがあれば書き出しを中止する。
- 世代の写し（`/opt/kagiroi/pkg-store/`）と置き場のディスクを見せる `/opt/kagiroi/pkg` のためには、土台の途中のフォルダー（0700 の `/opt` など）を開かない。

### 12.7 置き場のディスクの像 `kagiroi-pkg-store-image-v1`

置き場の全部の世代とパッケージを 1 つのディスクの像にする（読む側の決まりは no_std の `crates/kagiroi_pkg_format/src/image.rs`、ホスト側は `tools/kagiroi_pkg_tool/src/image.rs`）。大きさの上限は置かない（12-08 のユーザーの決定「ファイルシステム内ならまあ上限なくてもいいな」）。

- 4096 バイトのブロック。ブロック 0・1 は見出しの枠 A・B（`sequence` と 0..4064 の SHA-256）。読む側は確かめの合う `sequence` の大きい方を使う。
- ブロック 2 から中身（説明書き・署名・木の符号化・世代の記録・ファイルの中身）。SHA-256 ごとに 1 つ、ブロックの境目から置く。最後に索引（中身・パッケージ・世代の 3 つの表）。
- 足すとき（`image update`）は使っている範囲の後ろに中身と新しい索引を書き、終わってから使っていない方の枠を書く。世代の切り替え（`image switch`）は枠を書くだけ。どちらも書きかけで止まれば、もう一方の枠が前の状態を指したまま残る。前の中身は消さない（詰め直しはまだ無い）。
- ゲストでは、今の世代の `prefix` のパッケージを `/opt/kagiroi/pkg/<名前>/` に見せる（12.6 節の `rootfs` の置き方と同じパス）。ゲストで像を読む側は IOOS の `pkg_store` に作る。パスの引き方の手本は `image read`。

### 12.8 Chromium が要るものと、この形式で表せるか

まだ統合していなかった開発ブランチの `build_compat_rootfs.py --dawn-browser chromium` が行うことを並べた。表せないもの・まだ足りないものを先に書く。

| 要るもの | 開発ブランチでの作り方 | この形式 |
| --- | --- | --- |
| MIME の索引（`usr/share/mime/mime.cache` など） | ホストの `update-mime-database` を実行 | **一部だけ作れる**。道具が `types`・`globs2`・`globs`・`magic`・`aliases`・`subclasses`・`icons`・`generic-icons`・`XMLnamespaces`・`treemagic` を作る（12.15 節）。`mime.cache`、型ごとの説明の XML（約 850 個）、`version` はまだ作らない |
| getpid を直した libc（`install_arm64_glibc_getpid`） | 版の決まった `libc.so.6` に `tools/compat_glibc` の bsdiff を当てる | 表せるが、**出どころの半分は再現していない**。`libc6-kagiroi-getpid`（`local-dev`、`replaces = ["linux-base"]`）にした。差分を当てる段は手元で再現し、結果の SHA-256（`40743e8a…`）がもとの rootfs と同じことを確かめた。差分そのものを作る段（glibc のソースからの arm64 の再ビルド）はこのホストで再現していない |
| Debian の署名を確かめた一覧 | `kagiroi_debian_browser.py` が bookworm と bookworm-security の Release の署名を確かめ、`.deb` ごとに照合して取得 | **今回の一覧は確かめていない**。`lists/chromium-bookworm-arm64.debs` は、今入っている rootfs の一覧（`rootfs.packages.txt`）と手元の `.deb` から作った（`origin = "rootfs-packages-txt"`）。作り直しに要る索引は 12.11 節 |
| ハードリンク（Mesa の dri ドライバー 43 個など） | bsdtar の newc のハードリンク（ゲストの読み手は解かないので、データを持たない方は空のファイルになる） | **形が変わる**。木では通常のファイル。rootfs では同じ中身の大きなファイルをリンクにまとめる（12.6 節）。ハードリンクとは `lstat` の結果が違う |
| ファイルの許可 0444（フォント） | `chmod 0o444` | 表せる。`[setup] readonly`（12.17 節。12-08 の夕方までは 0644 になっていた） |
| passwd の行のパスワードの欄 `!` | `dawn:!:1000:1000:Dawn:/tmp/dawn:/bin/sh` | `x` で書く（`/etc/shadow` に行が無いので、どちらもパスワードでは入れない） |
| 1 GiB に収めること | 開発ブランチの rootfs は 1,068,144,708 バイト（上限まで 5.6 MB） | 表せる。大きさは書く前に判定する。Claude Code・Codex を置き場のディスクに置けば、Chromium の像は 917,700,492 バイト（12.9 節）。削る案は 12.10 節 |
| `chromium`・`chromium-sandbox` と依存の `.deb` | 署名つきの索引（bookworm と bookworm-security）から解決して取得 | 表せる。`lists/chromium-bookworm-arm64.debs`（266 個。署名は上の行のとおり確かめていない） |
| `chrome-sandbox` の setuid root（4755） | tar の印のまま cpio に入れる | 表せる。`[caps] setuid` と署名 |
| ほかの `.deb` の setuid（`mount`、`su`、`passwd` など） | `--no-same-permissions` で落とす | 表せる。`clear_special_modes = true` |
| 利用者・グループ `dawn`（1000） | passwd・group に行を足す | 表せる。`[[user]]`・`[[group]]` |
| `/dev/shm`（1777） | フォルダーを作る | 表せる。`[[dir]]` |
| フォント（NotoSansJP） | リポジトリの資源を写す | 表せる。`kind = "data"` の `fhs` のパッケージ |
| 説明文書・マニュアル・翻訳などを除く（`prune_stage`） | 展開のあと消す | 表せる。`exclude` |
| 絶対パスのリンク、`.` を指すリンク | そのまま | 表せる。相対に書き換える（12.2 節） |
| 証明書の束 | `write_deterministic_ca_bundle` | 表せる。`generate = ["ca-bundle"]`（同じ決まりで作る） |
| maintainer script（`postinst` など） | 実行しない | 実行しない（`pack` の結果に名前を出す） |

### 12.9 実物を入れて確かめたこと（2026-12-08）

どれも、互換用の rootfs（334,196,224 バイト）をもとにした。

| 組み合わせ | rootfs の大きさ |
| --- | --- |
| Claude Code 2.1.332 と Codex 0.137.0（`prefix`）を rootfs に | 918,979,096 |
| Debian の 7 つ（coreutils・diffutils・findutils・grep・libattr1・patch・sed）を `fhs`、Claude Code と Codex を置き場のディスクに | 345,022,984 |
| 同じ世代で Claude Code と Codex も rootfs に | 929,796,304 |
| linux-base・chromium-deps・chromium・dawn-fonts-noto-jp・libc6-kagiroi-getpid と 7 つ（system の世代 2）を `fhs`、Claude Code と Codex を置き場のディスクに | 917,700,492 |
| 同じ世代で Claude Code と Codex も rootfs に | 1,502,473,812（上限を超えるので、書く前に断った） |
| 開発ブランチ `cfa71ca24` の rootfs（`72c8cbba…`、1,068,144,708）を土台に、Debian の 7 つ + 開発ブランチ用の linux-base・chromium-deps・chromium（.129）+ フォント + getpid の libc。Vulkan の検査の層と模擬のドライバーを `--omit` で外す | 1,060,947,324（上限まで 12,794,500）。外さないと 1,083,603,432 で断る |
| system の世代 1（7 つだけ）で Claude Code と Codex を rootfs に（同じ置き場から組み分け） | 929,796,304 |

置き場のディスクの像は、7 つ + Claude Code + Codex の置き場から 595,836,928 バイト。取り出した `claude` の SHA-256 はもとと同じだった。Chromium まで入れた置き場（世代 3 つ、パッケージ 14）からは 1,466,986,496 バイトで、`image verify` が通った。

Chromium の像では、もとの rootfs の 10,958 個のパスを linux-base が置き換えた（ほとんどは同じ中身。24 個の `.deb` は新しい版）。getpid を直した `libc.so.6`（libc6-kagiroi-getpid が linux-base の Debian のままのものを `replaces` で上書きし、SHA-256 `40743e8a…` のまま）、`/bin/sh` のリンク、`/etc` の設定、`/root`・`/tmp` の許可はもとのまま、`/usr/lib/chromium/chrome-sandbox` だけが 4755、`/bin/mount`・`/usr/bin/passwd` は印なし、`/dev/shm` は 1777、`/etc/passwd` に `dawn` の行が足されたことを、組んだ cpio を読んで確かめた。

パッケージごとの展開後の大きさ（バイト）: chromium 372,007,935、chromium-deps 1,195,678,993（同じ中身を除くと 191,240,385。Mesa の dri ドライバーの 23,915,168 バイトの同じファイルが 43 個）、linux-base 286,128,686（ほとんどがもとの rootfs の同じパスを置き換える。証明書の束は新しい ca-certificates から作り直す）、dawn-fonts-noto-jp 4,539,748。

#### 見つけたこと: ハードリンクの名前がゲストで空のファイルになる

- 原因: 互換用の rootfs の作り方（`scripts/build_compat_rootfs.py` の `build_cpio` が、ステージのフォルダーを `cpio -o -H newc` で書く）は、ハードリンクを newc のハードリンク（同じ inode、リンク数 2、データは最後の名前だけ、ほかの名前は大きさ 0）で書く。ゲストの読み手 `kernel/src/compat/initramfs.rs` の `load_initramfs` は inode とリンク数を見ず、項目ごとに大きさの欄のバイトだけを中身にするので、データを持たない方の名前は空のファイルになる。
- 影響するファイル（試した `dist/compat` の rootfs、sha256 `890ad860…`）:

  | ゲストで空になる名前 | 同じ中身を持つ名前 | ダイジェストの記録の値 |
  | --- | --- | --- |
  | `/usr/bin/perl` | `/usr/bin/perl5.36.0` | 3,681,928 バイト `a87e4138…` |
  | `/usr/bin/perlbug` | `/usr/bin/perlthanks` | 45,183 バイト `0dd82bf9…` |

  ダイジェストの記録（`/opt/kagiroi/rootfs-file-digests-v1.txt`）は中身のある値を載せているので、ゲストが読むファイル（0 バイト）と記録が食い違う。開発ブランチの Chromium 入りの rootfs（bsdtar の newc）では、Mesa の dri ドライバーの 43 個の名前のうち 42 個が同じ理由で空になっているはず（コールドストレージにあるので読んでいない）。
- `rootfs compose` で置いたファイルは、ハードリンクにしないので空にならない（`usr/bin/perl` も linux-base で置き換えると中身が入る）。作り方と読み手は当時の調査範囲外。

現在は `scripts/build_compat_rootfs.py` で台帳を作る前に、作業用ディレクトリのハードリンクを解く。複数の名前を持つ実行コマンドと読み取り専用の公開対象には、それぞれのファイルに中身を置く。同じフォルダーにある 64 KiB 以上の大きなライブラリは、実体を一つ残して相対リンクで共有する。

従来の newc を土台にした `rootfs compose` では、装置番号と inode 番号の組から中身を確認してから除外と置換を反映する。本体の名前を外しても、残した別名から内容を読める。異なる内容が一つの組にある場合や、出力するファイルの中身が台帳と合わない場合は書き出さない。

### 12.10 削れるものの案（まだ削っていない）

`[source] exclude` で表せる。何を削ると何が動かなくなりうるかを並べる。12-08 の決定: 1 GiB に収まっているので、今は適用しない（Mesa の dri なども外さない）。MIME の索引も今は飛ばしたままにし、生成を道具に入れるか、ゲストの最初の起動のときに作るかは後で決める。

| 案 | 減る大きさ | 動かなくなりうるもの |
| --- | --- | --- |
| Mesa の dri ドライバー（`usr/lib/aarch64-linux-gnu/dri/`）と、それだけが使う `libLLVM-15.so.1`・`libz3.so.4` | 約 157 MB（23.9 + 111.6 + 22.1） | Mesa の OpenGL・EGL（llvmpipe などのソフトウェアの描画を含む）と、GBM で dri を使うバッファ。Chromium は自分の SwiftShader（`libvk_swiftshader.so`）とソフトウェアの合成で描けるはずだが、ゲストで確かめていない。GTK3 は GL を要らない |
| `usr/lib/chromium/libVkLayer_khronos_validation.so` | 22.1 MB | Vulkan の検査の層（開発のときに明示的に有効にしたときだけ使う） |
| `usr/lib/chromium/libVkICD_mock_icd.so` | 0.5 MB | 試験用の Vulkan の偽の装置 |
| `usr/lib/chromium/chrome_200_percent.pak` | 0.9 MB | 2 倍の画面の画像（等倍の画面では使わない） |
| linux-base の perl（52 MB）、アイコン（18 MB）、gconv（19.6 MB） | もとの rootfs にも同じものがあるので、`rootfs compose` では減らない | もとの rootfs から消すには、rootfs を置き場だけから組む形（12.13 節）が要る |

Chromium の言語の資源は、Debian では別のパッケージ（`chromium-l10n`）で、今は en-US だけが入っている。

### 12.11 署名を確かめた一覧に作り直すために要る索引（取得はしていない）

`lists/chromium-bookworm-arm64.debs` の 266 個のうち、`chromium`（`156.0.8078.114-1~deb12u1`）などセキュリティ更新の版は bookworm の本体の索引に無い。12-08 に取得した bookworm（main、arm64、`Date: Sat, 11 Jul 2026`）の索引に加えて、次が要る見込み。

| 索引 | 取得元 | 署名の鍵（主鍵の指紋） |
| --- | --- | --- |
| bookworm-security の InRelease | `https://deb.debian.org/debian-security/dists/bookworm-security/InRelease` | Debian 12 security archive key `05AB90340C0C5E797F44A8C8254CF3B5AEC0A8F0`（鍵は `https://ftp-master.debian.org/keys/archive-key-12-security.asc`）。bookworm-security は Debian 11 の security key `AC530D520F2F3269F5E98313A48449044AAD5C5D`（`archive-key-11-security.asc`）でも署名されている（`kagiroi_debian_browser.py` と同じ） |
| bookworm-security の Packages | InRelease の `SHA256:` の欄の `main/binary-arm64/Packages.xz`（by-hash） | InRelease の値で照合 |
| bookworm の本体の索引 | 取得済み（`downloads/debian/dists/bookworm/`） | `B8B80B5B623EAB6AD8775C45B7C5D7D6350947F8` |

bookworm-security の索引には `Valid-Until` があり、期限が過ぎた索引は使えない。今の `fetch index` は鍵の指紋を 1 つ（bookworm の本体の鍵）に決めて書いてあるので、索引ごとに鍵を選べるようにしてから取得する。一覧の版が今の索引から消えていれば（セキュリティ更新で新しい版に替わったものなど）、その版の `.deb` は索引で照合できず、新しい版に替えて取り直すことになる。

### 12.13 置き場だけから互換用の rootfs を組む（`rootfs compose --store-only`）

もとの rootfs の中身を使わず、置き場の世代だけから組む（`--base` は付属のファイルの書式と時刻にだけ使う）。今の互換用の rootfs（`dawn-master-merge-dest-1206`、sha256 `890ad860…`、334,196,224 バイト、12,753 項目）を、次の 3 つのパッケージで表した（手順と結果は共有フォルダーの `evidence/pkg-p2/store-only/`）。

- `compat-base-debs`: `rootfs.packages.txt` の Debian の 199 個（一覧 `lists/compat-base-bookworm-arm64.debs`。Debian の署名は確かめていない）。`clear_special_modes`、`prune_stage` と同じ `exclude`、`generate = ["ca-bundle"]`
- `libc6-kagiroi-getpid`: getpid を直した libc（12.8 節）。`replaces = ["compat-base-debs", "linux-base"]`
- `kagiroi-compat-base`: `build_compat_rootfs.py` が Debian のあとに置くもの（`/bin/sh` などのリンク、`/etc` の設定、root の利用者とグループ、`/root`・`/tmp`・`/etc/ssl/private` の許可、`/dev` の空のファイル、`kagiroi-*` の guest services、既定のカーソル）。1 つずつの出どころは、その NOTES.md の表

組んだ rootfs は 338,440,340 バイト、12,781 項目。パスごとに比べた違い（`evidence/pkg-p2/store-only/run/diff.json`、`cpio_diff.py`）は、全部が次のどれかだった。

| 違い | 数 | 種類 |
| --- | --- | --- |
| シンボリックリンクの許可（もと 0755、新 0777） | 460 | 意図した違い。もとの rootfs は macOS で作ったので、リンクの許可が umask の 0755 になる。Linux はリンクの許可を見ない。compose は 0777 で書く |
| 絶対パスのリンク先が相対になる（`/bin/bash` → `bash` など） | 59 | 意図した違い（12.2 節。`fhs` の決まり）。指す先は同じ |
| 同じ中身の大きなファイルがリンクになる（`evdev.xml` → `base.xml`、`openhand` → `hand1`、`NFKCCF.pl`） | 3 | 意図した違い（12.6 節） |
| `/usr/bin/perl`・`perlbug` に中身が入り、`perl5.36.0`・`perlthanks` のリンク数が 1 になる | 4 | **もとの作り方の不具合**（12.9 節の「見つけたこと」。もとの rootfs ではゲストで空のファイル） |
| perl の `sys/*.ph`（13 個）と `pod/perldiag.pod` が、もとの rootfs では `Sys/`・`Pod/` の下にある | 14 と 16 | **もとの作り方の不具合**。Debian の perl は `Sys/`（`Hostname.pm` など）と `sys/`（`*.ph`）、`Pod/` と `pod/` を別に持つが、もとの rootfs は大文字と小文字を区別しない macOS のフォルダーで展開したので 1 つにまとまった。新しい rootfs は Debian のとおり分かれる |
| `/opt/kagiroi/pkg-store/` の世代の写し | 26 | 意図した違い（12.6 節） |
| ダイジェストの記録 | 1 | 上の違いに合わせて行が変わる |

表せなかったものは無かった。ただし `kagiroi-compat-base` の入力は、今の rootfs から取り出したもので、`build_compat_rootfs.py` の関数を動かして作ったものではない（中身は同じことを確かめた。`resolv.conf` は `--dns-nameserver` の既定の値のもの）。

大きさ: 置き場だけから組めば、もとの rootfs に重ねる形と違って、どのパッケージ・どのパスを入れるかを説明書きで選べる。Chromium の像を置き場だけから組むと（linux-base・chromium-deps・chromium・フォント・getpid の libc・kagiroi-compat-base・Debian の 7 つ、Claude Code と Codex は置き場のディスク、Vulkan の 2 つを `--omit`）、848,249,676 バイトで上限まで 225,492,148 バイト空く（土台に重ねた 917,700,492 バイトより小さいのは、土台だけにある GTK4 の見本など 13 個の `.deb` と、土台と同じ中身の二重が無いため。共有フォルダーの `evidence/pkg-p2/store-only/chromium.sh`）。Debian の 199 個の展開後は 10,875 ファイル、334,108,993 バイト（`exclude` で 6,331 項目を除いたあと）。大きいものは linux-base と同じく perl（52 MB）、gconv（19.6 MB）、アイコン（18 MB）、Python の標準ライブラリなどで、`exclude` で外せば同じだけ減る（何が動かなくなるかは 12.10 節の考え方で、パッケージごとに確かめる）。

#### 開発ブランチ `cfa71ca24` の rootfs と比べる

開発ブランチの rootfs（sha256 `72c8cbba…`、1,068,144,708 バイト、14,051 項目）を、置き場だけから組んだ（共有フォルダーの `evidence/pkg-p2/store-only-dev/run.sh`）。使ったのは開発ブランチ用の `linux-base`・`chromium-deps`・`chromium`（.129、Vulkan の 2 つを外す）、`libc6-kagiroi-getpid`、`dawn-fonts-noto-jp`、開発ブランチ用の `kagiroi-compat-base`（master のものに `/usr/share/kagiroi/dawn-us.xkb` と `/opt/kagiroi/readonly-exports-v1` を足したもの）、Codex の fhs の版（`--codex-native-package` と同じ `/opt/kagiroi/codex/aarch64-unknown-linux-musl/` と `/usr/local/bin/codex`）。Codex の入れ方が置くものは、この版で全部表せた（5 つのファイルとリンク。中身は tgz と同じ）。

パスごとの違い（`run/diff.json`）は全部が次のどれか。

| 違い | 数 | 種類 |
| --- | --- | --- |
| リンクの許可（もと 0700、新 0777） | 522 | 意図した違い。開発ブランチの作り方は自分だけに開く umask で作るので、リンクが 0700 になる。Linux はリンクの許可を見ない |
| 作り方が作ったフォルダーの許可（もと 0700、新 0755）: `/opt`、`/opt/kagiroi`、`/opt/kagiroi/codex/…`、`/usr/local`、`/usr/local/bin`、`/usr/local/ssl`、`/lib/aarch64-linux-gnu/tls` | 13 | 意図した違い（同じ umask による）。宣言の無いフォルダーは 0755。0700 に合わせるなら `[[dir]]` で書ける |
| ファイルの許可（もと 0444、新 0644）: `dawn-us.xkb`、`readonly-exports-v1`、フォント 3 つ | 5 → 0 | 道具の不足だった。`[setup] readonly` で直し、組み直した像では 0 件（12.17 節） |
| 絶対パスのリンク先が相対になる | 63 | 意図した違い |
| 同じ中身の大きなファイルがリンクになる | 45 | 意図した違い。うち 42 は Mesa の dri ドライバーで、**もとの rootfs では空のファイル**（ハードリンクの件。データを持つのは `zink_dri.so` だけ）。新しい rootfs では `armada-drm_dri.so` に中身があり、ほかはそこへのリンク |
| `/etc/passwd`・`/etc/group` の `dawn` の行のパスワードの欄（もと `!`、新 `x`） | 2 | 意図した違い（どちらもパスワードでは入れない） |
| perl の `sys/`・`pod/`、`perl`・`perlbug` | 30 と 4 | もとの作り方の不具合（master と同じ） |
| `chrome-sandbox` のリンク数（もと 0、新 1） | 1 | もとの作り方の書き方（bsdtar で後から足した項目）。中身と許可（4755）は同じ |
| Vulkan の検査の層と模擬のドライバー | 2 | 意図した違い（12-08 の決定で外す） |
| MIME の `mime.cache`、`version`、型ごとの説明の XML 851 個とそのフォルダー 13 個 | 866 | **道具の不足**（12.15 節。まだ作らない） |
| MIME の `aliases`・`generic-icons`・`globs`・`globs2`・`subclasses` | 5 | 行の並び（とヘッダーの説明）だけの違い（12.15 節） |
| 世代の写し、ダイジェストの記録 | 42 と 1 | 意図した違い |

Debian の 7 つと Claude Code（置き場のディスク）を足した像は 1,057,849,140 バイト（上限まで 15,892,684 バイト。`evidence/pkg-p2/store-only-dev/image.sh`）。この像（rootfs `1484b961…`）では、`dawn-us.xkb` が 0644 になったため、カーネルが読み取り専用の渡しを全部断り、Chromium の窓が出なかった（pkg-chromium の報告）。読み取り専用の宣言を入れて組み直した像は 12.17 節。

### 12.14 今の作り方からの置き換えの手順（P1。まだ置き換えていない）

| 今 | 置き換えたあと |
| --- | --- |
| `xtask/src/cmd/build.rs` の `ensure_compat_rootfs_current` が、古ければ `python3 scripts/build_compat_rootfs.py --keep-cache …` を実行する | 置き場（`kagiroi-pkg store init` と、説明書きの一覧から作る世代）から `kagiroi-pkg rootfs compose --store-only` で組む。`--codex-native-package` などの個別の指定は、user の世代にパッケージを足す操作になる |
| `build_compat_rootfs.py` が Debian の索引を取り、依存を解き、`.deb` を取る | `kagiroi-pkg fetch index`・`deb-list from-index`・`fetch debs`（12.4 節）。取得は許可のある担当が行い、一覧に署名する |
| `prune_stage`、`install_arm64_glibc_getpid`、`ensure_symlink`・`ensure_file`、`install_guest_services` など | 説明書きの `exclude`、`libc6-kagiroi-getpid`、`kagiroi-compat-base`（とその宣言） |
| `write_deterministic_ca_bundle`、`write_rootfs_file_digest_manifest` | `generate = ["ca-bundle"]`、compose が書くダイジェストの記録 |
| `rootfs.cpio.inputs.json` の入力の印（builder の SHA-256 など） | 置き場の世代の ID（`packages.txt` の `kagiroi_pkg_*_generation`）を入力の印にする。xtask の新しさの判定を、builder の SHA-256 から世代の ID に変える |

順番: (1) 今の作り方と並べて、同じ一覧から組んだ 2 つの rootfs が 12.13 節の違いだけになることを、CI の代わりの検査で毎回確かめる。(2) xtask に「世代から組む」段を足し、既定は今の作り方のまま、指定したときだけ使う。(3) ゲストの起動と、Chromium・Codex の確認を新しい段で通す。(4) 既定を切り替え、`build_compat_rootfs.py` は比べる相手として残す。(5) 比べる必要が無くなったら外す。

### 12.15 MIME の索引を道具で作る（`generate = ["mime-database"]`）

ホストに `update-mime-database` が無いので、道具の中で作る（`tools/kagiroi_pkg_tool/src/mime.rs`。XML は Cargo.lock にある quick-xml 0.39.4 で読む）。入力は、重ねた木（土台に重ねる形では土台も）の `usr/share/mime/packages/*.xml`。`kagiroi-pkg mime-generate --packages <フォルダー> --out <出力>` で単体でも作れる。

| ファイル | 読み手 | この道具 | `update-mime-database`（shared-mime-info 2.x）の出力との比べ |
| --- | --- | --- | --- |
| `types` | GIO | 作る | バイト単位で同じ |
| `globs2`・`globs` | xdgmime（GLib・GTK・Chromium の `base/third_party/xdg_mime`） | 作る | 行の集まりが同じ。並びは、あちらがハッシュ表の順、こちらが重みの大きい順・型・パターンの順。2.x の癖（区別するパターンは `:cs` の行ともとの綴りの行の 2 つ、同じ行の重なりを残す、区別しないパターンは小文字、古い `globs` は `:cs` の行を書かない）も同じにした。ヘッダーの説明の行は違う |
| `magic` | xdgmime | 作る | バイト単位で同じ（host16・host32 は大きい方から書き、`~2`・`~4` を付ける） |
| `aliases`・`subclasses`・`generic-icons` | xdgmime、GIO | 作る | 行の集まりが同じ（並びだけ違う） |
| `icons`・`XMLnamespaces`・`treemagic` | xdgmime、GIO | 作る | バイト単位で同じ |
| `mime.cache` | xdgmime（あれば先に読む） | **まだ作らない** | 無ければ xdgmime はテキストのファイルを読む |
| `<media>/<subtype>.xml`（約 850 個） | GIO の `g_content_type_get_description` | **まだ作らない** | 型の説明（ファイルの選び方の画面など）が出ない |
| `version` | 読み手なし | 作らない | |

`mime.cache` と型ごとの XML は、pkg-chromium が置き場だけから組んだ像で確かめたところ、Chromium の起動と表示（Codex のログインのフォーム、日本語、chrome://gpu）に効かなかった。ダウンロードやファイルを開く窓のように MIME が効く場面を使う段になったら作る（12-08 夜の決定）。

比べた相手: 開発ブランチの rootfs（1,068,144,708 バイト）の `usr/share/mime/` と、同じ rootfs の `packages/freedesktop.org.xml`。土台に重ねる形で土台に `mime.cache` があるときは、土台のものが残る（同じ XML から作られたものなので食い違わない）。

### 12.16 足りない点と次

- 生成: `fontconfig-cache`・`ld-cache`・`gdk-pixbuf-loaders`・`glib-schemas` はまだ。`mime-database` は `mime.cache` と型ごとの XML がまだ（12.15 節）。
- 依存の欄: 説明書きに依存が無い。`.deb` の依存は一覧を作るときに調べるだけで、世代を作るときには確かめない。
- rootfs を置き場だけから組む: 12.13 節で組めるようになった。xtask の作り方はまだ置き換えていない（12.14 節）。
- ゲストの中の読み取り（P2 の最初）: DisplayOS の `pkg list|gens|show <名前>|verify|run <名前> [引数]`（`libraryOS/displayos/src/shell/pkg.rs`、`shell/commands/dispatch.rs` の `pkg_command`）が、rootfs の `/opt/kagiroi/pkg-store/` を `kagiroi_pkg_format` で読み、世代の記録・説明書き・木の索引の SHA-256 と署名を確かめる。`pkg run` は `kex` のパッケージの入口を読み、木の SHA-256 と照らしてから、KEX の digest を求めて OrchestratorOS に起動を頼む。`elf` のパッケージは、`[[entry]]` のコマンドを `run <コマンド> [引数]` と同じ経路で起動する（Linux 互換には触れない）。説明書きの `[caps]` を起動のときに守らせる部分はまだ無く、そのことを端末に出す。12-08 にゲスト（Debian の 7 つ + Claude Code・Codex を置き場のディスクに置いた rootfs）で `pkg list`・`pkg verify`（パッケージ 9、署名 9）・`pkg show coreutils` と、パッケージの `ls`・`grep` を `run` で動かせることを画面で確かめた。試験用の kex のパッケージ（`hello_world.kex`）を足した rootfs では、`pkg run hello-kex` に OrchestratorOS が起動の応答（status=0、pid 4103）を返し、`ps` に出た。`pkg run coreutils`（elf）は終了 1 で断る（共有フォルダーの `evidence/pkg-p2/guest/`）。
- まだ: 置き場のディスクの像を DisplayOS から読むこと（読む側の決まりは no_std の `image.rs` にあり、起動の側は IOOS の `pkg_store`）、ゲストの中での世代の切り替え（像の見出しの枠の書き換え）、動いているゲストへの追加。
- 古い世代と使わない中身の片付け、置き場のディスクの像の詰め直し（最初はホスト側だけ、残す世代は直近 10 個。13.6 節）。
- 大きさの上限は broker の 1 GiB だけではない: 基点 `fb07cc839` では、929,796,304 バイトの rootfs（Debian の 7 つ + Claude Code・Codex を rootfs に置いたもの）で、カーネルのリンクが `AArch64 permanent EL1 stack L3 tables leave the first DRAM GiB` で失敗した（rootfs がカーネルの像に入り、最初の 1 GiB の DRAM に収まらない）。開発ブランチ `cfa71ca24` は 1,068,144,708 バイトで起動しているので、配置が違う。基点ごとの実際の上限を調べ、`rootfs compose` の `--max-bytes` の既定をそれに合わせるかを決める。
- 署名の鍵の持ち方: パッケージ・一覧・世代は開発用の鍵（ABI の KEX の開発用の鍵）で署名している。公開の前に、本番の鍵をどこに置き、誰が署名し、どう替えるかを決める。

### 12.17 読み取り専用のファイル（`[setup] readonly`、12-08 の夕方）

木のハッシュ（`kagiroi-pkg-tree-v1`）はファイルの許可を実行の印しか持たないので、rootfs に置くときの許可は 0644 か 0755 だけだった。開発ブランチの作り方は `dawn-us.xkb` と `readonly-exports-v1`、フォントを 0444 で置き、カーネルの rootfs の読み手（`kernel/src/compat/initramfs.rs` の `grant_readonly_exports`）は、`opt/kagiroi/readonly-exports-v1` に載ったファイルに書き込みの印（`mode & 0o6222`）が 1 つでもあると、読み取り専用の渡しを全部断る。置き場だけから組んだ像では、合成器が鍵盤の配列の fd を開けず、Chromium の Wayland の接続が切れた。

決め方: 木のハッシュは変えず、setuid と同じく説明書きで宣言する。説明書きの一部なのでパッケージの ID と署名の対象に入る。

- `[setup] readonly = ["<木の中のパス>", ...]`: 書き込みの印を外して置く（0444、実行の印があれば 0555）。setuid・setgid の宣言とも重ねられる（0o4555 など）。決まりは `kagiroi_pkg_format::setup::file_mode` と `Manifest::file_mode` の 1 か所にまとめ、rootfs を組む側（`rootfs compose`、`store root`）と、置き場のディスクの像からパスを引く側（`image read`。ゲストの読み口も同じ関数を使う）が使う。
- 読み取り専用は書き込みの印を外すだけで、root のプロセスは書ける（ゲストで確かめた）。守るのはカーネルの読み取り専用の渡しの条件と、root でないプロセス。
- 宣言は木の中の通常のファイルそのもの（リンクはたどらない）。木に無いパス、リンク、フォルダーは作るときに断る。どの layout でも書ける（ほかの準備は `fhs` だけのまま）。重ね合わせでは持ち主のパッケージの宣言だけを使う。
- 取り込みで、書き込みの印の無いファイルは道具が自動で宣言に足す（ハードリンクも同じ）。足したものは `pack` の記録の `readonly_from_input` に出る。入力の許可によってパッケージの ID が変わるので、決まった許可にしたいものは説明書きに書く（フォントと kagiroi-compat-base はそうした）。
- `rootfs compose` は、組んだ rootfs に `opt/kagiroi/readonly-exports-v1` があれば、書く前にカーネルと同じ条件（通常のファイル、書き込みと setuid・setgid の印なし、ほかの人が読める、中身の SHA-256 が記録と同じ、「ハッシュ パス」の行と `/` で始まるパスの形、重複なし、256 行・64 KiB まで）で確かめる。合わなければ、合わないものを全部並べて `PKG_TOOL_READONLY_EXPORTS` で断り、何も書かない。渡すファイルは同じ中身のリンクにまとめない。確かめた数を `packages.txt` の `kagiroi_pkg_readonly_exports_checked` に書く。カーネルの読み手は変えていない。

0644・0755 の制限で変わっていたファイルを探した（共有フォルダーの `evidence/pkg-p2/readonly/`、`cpio_tool.py scan`）: 開発ブランチの rootfs（`72c8cbba…`）の書き込みの印の無いファイルは `dawn-us.xkb`、`readonly-exports-v1`、フォント 3 つの 5 つだけ。master の rootfs（`890ad860…`）は 0、pkg-chromium の土台（`7d381bbb…`）は xkb と exports の 2 つ。`dawn-fonts-noto-jp`（3 つ）と開発ブランチ用の `kagiroi-compat-base`（2 つ）の説明書きに `readonly` を書き、kagiroi-compat-base の入力はもとの許可のまま取り出し直した（前の取り出しとの違いはこの 2 つの許可だけ）。Debian 由来と prefix の 15 パッケージは作り直して、前と同じ ID になった（書き込みの印の無いファイルは無い）。

組み直した像（開発ブランチ用、前の `1484b961…` と同じ組み合わせ）: rootfs `dd755a64…`、1,057,849,416 バイト。開発ブランチの rootfs とのパスごとの比較で、ファイルの許可の違いは 0 件（前は 5 件）、新しい rootfs の 0444 のファイルはもとと同じ 5 つ。`readonly-exports-v1` の 1 行（`dawn-us.xkb`）の確かめが通った。

### 12.18 動かしたまま入れ替えるサービス（`[service]`、12-08 の夕方）

監督 `swapd`（`apps/live_swap/swapd.py`）は、Linux 互換の中で動く協調サービスを、協定 `kagiroi.service.v1` の確定の境目で新しい版に替え、試用で確かめ、だめなら前の版に戻す（ゲストで 1.0.0 → 2.0.0、壊した 3.0.0 から自動で戻る、undo を確かめた）。見本の説明書きが今の形式で 3 点断られた（live-swap の文書 2.8 節）ので、形式に入れた。実物が先にできたので、版の名前は `kagiroi-package-v1` のまま、表を足す。

```toml
kind = "server"          # または "elf"
runtime = "linux"
apply = "live-swap"
layout = "prefix"

[[entry]]
path = "bin/counter.py"  # 監督が起動する子。ELF か #! のスクリプト

[service]
protocol = "kagiroi.service.v1"  # 今はこれだけ
healthy_checkpoints = 2          # 試用の間に返す確定の回数（1〜1000）
trial_secs = 20                  # 試用の長さ（1〜3600 秒）
progress_secs = 20               # 確定の間があいてよい長さ（1〜3600 秒）
one_way = true                   # 省けば false。途中結果の形を前の版が読めない形に変える版（自動で戻さず止める）
```

決まり（`Manifest::validate`）:

- `[service]` は `runtime = "linux"`・`apply = "live-swap"`・`layout = "prefix"` の `server` か `elf` だけ。監督は版ごとに別のフォルダーに置いて並べるので、根に重ねる `fhs` は使わない。協定の運び手（1 行の JSON を標準入出力で）が Linux の子にしか無いので、ネイティブのサービス（`runtime = "native"`）には付けない（live-swap の 2.3 節の「ネイティブに足りないもの」）。
- `runtime = "linux"` の `server` は `[service]` が要る。起動するのは監督だけで、ほかに起動の経路が無いため。`elf` の `apply = "live-swap"` も `[service]` があるときだけ。`[service]` の無い `elf` は今までどおり `next-launch` だけ。
- 入口は監督が起動する 1 つだけで、`command`・`app`・`icon` は書かない（`/usr/local/bin` から人が起動するものではない）。見本の説明書きの `command = "live-swap-counter"` は、この決まりで断る。その 1 行を外せば 3 つの版とも作れて、置き場に入り、確かめが通る（共有フォルダーの `evidence/pkg-p2/service/`）。
- 入口の形は、`runtime = "linux"` の `server` も `elf` と同じ（ELF か `#!` のスクリプト。`abi_map::check_entry_head` に runtime を渡すようにした）。`runtime = "native"` の `server` は今までどおり KEX。
- `server` は今までどおりシステムの一部: 署名が要り、system の世代に入る。`[caps]` は `[service]` があるときだけ、`fs` だけを書ける（12-23。[live-swap-v1 の 5.12](live-swap-v1-20261208.md)）。`elf` のサービスは署名が要らず、user の世代にも入る。
- 値は全部パッケージの ID に入る。正規の書き方では `[setup]` のあと、`[[entry]]` の前に `protocol`・`healthy_checkpoints`・`trial_secs`・`progress_secs` の順で書き、`one_way` は `true` のときだけ書く。

`swapd` が今読む値（`protocol`、`healthy_checkpoints`、`trial_secs`、`progress_secs`）は、同じ名前・同じ意味にした。`swapd` の既定の値（2、5 秒、5 秒）は形式では持たず、説明書きに必ず書く。`one_way` は `swapd` がまだ読まない（2.3 節の 5 を作るときに読む）。

#### 監督そのものの版（`[supervisor]`、12-08 の夕方）

監督 `swapd` そのものも、動かしたまま新しい版に替える（live-swap の段階 S4。ゲストで 0.1.0 → 0.2.0 が 471 ms、子は止まらず、壊した版は前に戻った）。監督は `kagiroi.service.v1` のサービスではないので `[service]` では表せない。

```toml
kind = "server"
runtime = "linux"
apply = "live-swap"
layout = "prefix"

[[entry]]
path = "bin/kagiroi-live-swap"
command = "kagiroi-live-swap"   # 監督は最初に人（Dawn の run）が起動するので書ける

[supervisor]
state = "kagiroi.live_swap.supervisor_state.v1"   # 新しい版に渡す状態の形。今はこれだけ
healthy_secs = 10                                  # 新しい版が動いていると知らせるまで（1〜3600 秒）
```

決まり: `[supervisor]` は `runtime = "linux"`・`apply = "live-swap"`・`layout = "prefix"` の `server` だけ。`[service]` とは一緒に書かない（監督の下のサービスか、監督そのものか、のどちらか）。`runtime = "linux"` の `server` は `[service]` か `[supervisor]` のどちらかが要る。入口は 1 つで、`app`・`icon` は書かず、`command` は書ける（`server` の入口に `command` を書けるのはこの場合だけ）。`server` なので署名が要り、system の世代に入る。値は ID に入り、正規の書き方では `[service]` の位置（`[setup]` のあと、`[[entry]]` の前）に `state`・`healthy_secs` の順で書く。`bundle.py` の見本の説明書きと `swapd.py` で pack・置き場・確かめが通る（共有フォルダーの `evidence/pkg-p2/service/supervisor.sh`）。

#### `[service]` の `host` は今は入れない

live-swap の段階 S6 の見本は `[service] host = ["--host"]`（監督がサービスの最初の起動のときに 1 回だけ起動する、入れ替えない側のプロセスの引数）を書くが、今は入れない（`PKG_UNKNOWN_KEY` のまま）。起動元は、次の段階で「入れ替えない側」を DisplayOS の中心に持たせ、この仮のプロセスを無くすよう live-swap に頼んだ。形式に入れると、説明書きの ID に入り、あとで消すときに版の上げ下げが要るので、相手の次の段階の結果（入れ替えない側をどこに置くか）を見てから決める。

## 13. pkgd の設計（ゲストの中でパッケージを扱うサービス。まだ作っていない）

12-08 の時点の設計。ゲストが置き場のディスク（2 台目）を読む口は IOOS にある（`libraryOS/ioos/src/pkg_store.rs`。`kagiroi_pkg_format` の `choose_superblock`・`ImageIndex`・`Generation`・`Manifest`・`Tree` をそのまま使う）。動かしたままの入れ替えは[入れ替えの設計](live-swap-v1-20261208.md)（協定 `kagiroi.service.v1` と監督 `swapd`）に合わせる。

### 13.1 誰が何を持つか（書けるのは 1 か所）

| 役 | 置き場所 | 置き場のディスクに対して |
| --- | --- | --- |
| 読み口（`pkg_store`） | IOOS（libOS の中） | 読むだけ。見出しの枠を選び、索引・世代・説明書き・木・中身を引く。起動の経路（OrchestratorOS が IOOS を通して ELF・KEX を読む）と DisplayOS の `pkg` が使う |
| 書き手（store writer） | 置き場のディスクの I/O を持つサービスの中の小さな部分（下の案 A か B） | **ただ 1 つの書き手**。決まった 3 つの操作だけを受ける: 使っている範囲の後ろに中身を足す、索引を足す、使っていない方の見出しの枠を書く。像の決まり（12.7 節）を守るのは書き手で、受け取った索引を `ImageIndex::decode` で確かめてから枠を書く |
| pkgd（方針） | 動的 PID の Linux 互換の協調サービス（live-swap の S5 と同じ）。`swapd` の下で動き、`kagiroi.service.v1` に従う | 書き手に頼むだけで、ディスクを直接は触らない。入れる流れ（13.2）、世代の番号、署名と一覧の照合、記録を持つ |
| DisplayOS の `pkg` | 端末の命令（12.16 節の `pkg list` など） | 読むときは読み口。入れる・戻すときは、利用者の確認を取ってから pkgd に頼む |
| 起動の経路 | OrchestratorOS（起動の権限と照合）、IOOS（読み口） | 読むだけ。今の世代の木から ELF・KEX を引き、SHA-256（KEX は digest）を `IntegrityPolicy` で照らす |

書き手の置き場所の案:

- 案 A: StorageOS の中の package store の部分。StorageOS はすでにディスクの I/O と、copy-on-write で不可分に書く名前付きのファイルを持つ。2 台目のディスクを StorageOS に渡すには、OrchestratorOS の endpoint class（今は STORAGE が 1 台だけ）を広げる必要がある。
- 案 B: 読み口と同じ IOOS に書く口も置く。読み口が 2 台目のディスクをどう見せるかに合わせられるが、書き手が libOS のプロセスごとにできないよう、書けるのは pkgd の名前空間だけに絞る仕組みが要る。

どちらでも、pkgd から書き手への道は、今の `kagiroi-service` の storage session と同じく、DisplayOS が標準入出力の決まった行を書き手への求めに変える形で始められる（live-swap の 3.1 節）。決め手は読み口の形なので、その結果を見て決める。

### 13.2 入れる流れと、途中で止まったときの状態

1. 確認: 何を（名前、版、kind、`apply`、要る権限 `[caps]`、大きさ）入れるかを DisplayOS の確認のカードに出し、利用者が「入れる」を選ぶ。system の世代と setuid を含むものは、確認を省けない。
2. 取得または受け取り: ホストから届く（開発のあいだは 12-08 の `fs import`、TCP、mcpfs の短い依頼、または打鍵の代わりの像への書き足し。live-swap の S3）か、NetworkOS で固定した一覧の取得元から取る（取得元と大きさ・SHA-256 は一覧が決める。一覧の外に出ない）。
3. 照合: パッケージの署名（開発用の鍵、のちに本番の鍵）、`deb` なら一覧の署名と `.deb` の SHA-256、木のハッシュ、中身の SHA-256、`fhs` なら今の世代との重ね合わせ（12.3 節）。ここまでは何も書かない。
4. 書き足し: 書き手に中身・木・説明書き・署名を足してもらう（使っている範囲の後ろ）。この段で止まっても、見出しの枠は前のままなので、ゲストからは何も変わって見えない。足した分は使われないまま残る（詰め直しで回収する）。
5. 世代: 新しい世代の記録と索引を足し、`begin_effect` を出してから、使っていない方の見出しの枠を書いてもらう。枠の書き換えが「入れた」の境目で、確かめ（SHA-256）があるので、書きかけは前の枠が選ばれる。
6. 適用: `apply` ごとに 13.3 節。

pkgd が途中で止まったとき: 4 までなら、新しい pkgd は書き足した分を捨てて最初からやり直す（像は変わっていない）。5 の `begin_effect` のあとで、枠が新しい世代を指していれば「入れた」として続ける。指していなければ、もう一度枠を書く（同じ内容なので 2 回書いても同じ）。どちらか分からないときは、`outcome_unknown` で止まり、利用者の判断を待つ（今の協定と同じ）。

### 13.3 入れ替え方ごとの扱い

| `apply` | 世代を進めたあと | だめなとき |
| --- | --- | --- |
| `next-launch`（アプリ、`fhs` のライブラリなど） | 何もしない。次に起動したプロセスから新しい木を使う。動いているプロセスは前の木のまま | `pkg` で前の世代に戻す（枠を書き換えるだけ） |
| `live-swap`（`kind = "server"`、`[service]` のある協調サービス。12.18 節） | pkgd が `swapd` に入れ替えを頼む（13.4） | `swapd` が前の版に戻し、pkgd が世代を前に戻す |
| `reboot`（libOS、kernel、予約 PID のサービス） | 次の起動から新しい世代。起動に失敗したら前の世代で起動し直す（live-swap の K5） | 起動の側が前の世代を選ぶ |

### 13.4 swapd とのつなぎ

- pkgd は世代を進めてから、`swapd` に「サービス S を、世代 n の版（パッケージ ID と木）に替える」を頼む。`swapd` は協定の境目で古い子を止め、新しい版を試用で起動し、`applied`・`rolled_back`・`outcome_unknown` のどれかを返す（live-swap の 2.3 節と 2.7 節の記録）。
- `applied` なら pkgd は世代をそのままにして記録する。`rolled_back` なら pkgd は世代を前に戻す（枠の書き換え）。`outcome_unknown` なら、世代は進めたまま止まり、利用者に出す。
- 世代を戻すのは pkgd だけ、プロセスを入れ替えるのは `swapd` だけにする。どちらも相手の持ち物を書き換えない。
- 説明書きに要るもの（live-swap の 2.8 節の依頼）: `kind = "server"` に `runtime = "linux"`、`[service] protocol = "kagiroi.service.v1"`・`healthy_checkpoints`・`trial_secs`・`progress_secs`、途中結果の形を変える片道の版の印。12-08 の夕方に `kagiroi-package-v1` に足した（12.18 節）。

pkgd 自身を最初から入れ替えられる作りにする: pkgd の状態は、像の中（足したが世代にしていない中身と索引）と、小さな checkpoint（進行中の入れる流れの手順と、対象の ID）だけにする。取り消せない作用は枠の書き換えだけで、その前に `begin_effect` を出す。こうすると、`swapd` は pkgd を確定の境目で入れ替えられ、新しい pkgd は checkpoint から続けるか、足した分を捨ててやり直せる（live-swap の S5 の合格の条件と同じ）。

### 13.5 段階と合格の条件

| 段階 | 中身 | 合格の条件 |
| --- | --- | --- |
| P2a（済み） | DisplayOS の `pkg list|gens|show|verify|run`。rootfs の写しを読む | 12.16 節のゲストの確認 |
| P2b | 読み口の上で、`pkg` が置き場のディスクの像を読む。像の `prefix` のパッケージを `/opt/kagiroi/pkg/<名前>/` から起動する | ゲストの `pkg list` が、ホストの `kagiroi-pkg image list` と同じ世代とパッケージを出す。Claude Code を像から起動できる |
| P2c | 書き手と、ゲストの中での世代の切り替え（枠の書き換え） | `pkg switch` で世代が替わり、起動し直しても残る。枠を書く途中で止めた像（試験で壊す）は、前の世代のまま起動する |
| P2d | 動いているゲストへの追加（pkgd の 1〜5） | 試験用の kex のパッケージを、起動し直さずに足して `pkg run` で起動できる。照合に失敗したものは世代に入らない。4 で止めても前の世代のまま |
| P2e | pkgd を `swapd` の下に置き、`live-swap` のパッケージの入れ替えをつなぐ | live-swap の S5 の合格の条件（追加の途中で pkgd を入れ替えても、像が壊れず、追加が 1 回だけ起きる） |
| P2f | 世代の記録か見出しの枠への署名 | 署名の無い世代・枠を、起動の経路が使わない |

### 13.6 決めたこと（12-08、起動元の答え）

1. 書き手の置き場所: 読み口ができてから、両方を読んで確定する。起動元の見立ては StorageOS（ディスクを持つのは StorageOS、IOOS は実行ファイルを読むだけ）。
2. 像の詰め直し: 最初はホスト側だけ（ゲストを止めているときに `kagiroi-pkg` が新しい像に詰め直す）。ゲストの中での詰め直しは後の段階。残す世代は直近 10 個。
3. 署名の鍵: 今は開発用の鍵でよい。公開の前に、鍵の持ち方（どこに置き、誰が署名し、どう替えるか）を決める必要がある（12.16 節の足りない点）。

### 13.7 置き場をゲストに渡す形（12-08 夕方に決めた: 案 a、デスクトップのディスクの中の範囲）

決めたこと: 置き場の像（`kagiroi-pkg-store-image-v1`、形は変えない）を、今のデスクトップのディスク（xtask の `--desktop-disk`。開発ブランチの永続の `/home` が載っている）の中に置く。範囲の先頭は、`/home` の範囲（`abi::storage::persistent_pages` の見出し `KGPV0001`、LBA `FIRST_LBA` = 8 MiB から `total_pages` ページ）の終わりを 1 MiB に切り上げた所で、ディスクの終わりまで（`kagiroi_pkg_format::image_read::desktop_disk_region`）。今のディスクは 72 MiB で終わるので、像は 72 MiB から。像の中の位置は範囲の先頭からの相対なので、像のファイルと範囲の中の像はバイト単位で同じ。

この形にした理由:

- 新しい端末も割り込みの線も要らない。StorageOS は `/home` の大きさを見出しだけから決め（「空きから上限を決めない」と ABI に書いてある）、ゲストの側にディスク全体の確かめや大きさの確かめが無い。後ろに足しても、今の `/home`・スナップショット・名前付きファイルは 1 バイトも変わらない（ホストの道具の試験で確かめている）。xtask は 72 MiB より長いディスクをそのまま使う（診断用の `desktop-home inspect` と probe だけが大きさをぴったりで求める）。
- DisplayOS は、今ある StorageOS の生の Read（名前空間 0、1 回 8 セクター = 4 KiB まで）で読めるので、ABI を変えずに済む。
- 書き手を StorageOS にできる（ディスクの I/O を持っているのが StorageOS）。

採らなかった案:

- (b) 2 台目の virtio-blk と割り込みの線の共有: 線は入力（slot 3・4）、NIC（5）、ディスク（6）、GPU（7）で埋まっている。同じ持ち主の 2 台で線を共有するには、`abi/src/virtio_pci_bootinfo.rs` の `entry_count == 1` と、libOS 共通の `polling_endpoint` の「IRQ の許可はちょうど 1 つ」を変える必要があり、ABI の変更になる。ほかに OrchestratorOS の storage の端末を 1 つから並びに、StorageOS で線の後片付け（`RETIRE_LINE`）の参照数え、も要る（カーネルは、同じ持ち主なら線を共有できる作りに見えるが確かめていない）。
- (c) MSI-X: 後の段階。

ホストの道具: `kagiroi-pkg disk create --out <ディスク> [--store <置き場>] [--spare-bytes <余り>]`（xtask の `desktop_home::create` と同じ形の 72 MiB を作り、像を置き、後ろに余り（既定 1 GiB、穴のまま）を空ける。ゲストの装置の大きさは起動のときのファイルの大きさなので、動かしたまま書き足す分を先に空けておく）、`image build|update|stage|switch|verify|list|read --disk <ディスク>`。大きさの上限は無い。

### 13.8 書き手（StorageOS）と、引く順番（no_std）

引く順番（見出しの枠 → 索引 → 今の世代 → 説明書き → 木 → 中身）は `kagiroi_pkg_format::image_read::ImageReader` の 1 か所にした。ホストの道具、IOOS の `pkg_store`（読み口。今は crate の型を出し直し、IOOS の量 `image_budget` を渡すだけ）、DisplayOS の `pkg` が同じものを使う。新しい方の枠の索引が合わなければ、前の枠を使う（書きかけや壊れた提案で、読めなくならない）。

書き手の決まり（`classify_write`・`check_slot_update`・`check_index_update(_streaming)`）:

- 使っている範囲（`used_blocks` まで）は書き換えない。後ろへの書き足しは自由。
- 見出しの枠は、今使っていない方だけに、丸ごと（4096 バイト）。今の枠の次（`sequence + 1`）で、arch が同じ、`used_blocks` が減らない。
- その枠の索引は、SHA-256 と形が合い、前の索引の中身・パッケージ・世代を全部同じまま残し、新しく足した中身は前の使っている範囲の後ろにあり、新しい今の世代が索引にある。

StorageOS（`core/pkg_store_writer.rs`）は、名前空間 0 の生の Write が置き場の範囲に入るとき、この決まりで見て、合わなければ記録や装置に届く前に断る（`PermissionDenied`、理由の 1 行をログに出す）。StorageOS のヒープは 1 MiB で、本物の像の索引（9,923 個の中身で 478 KB）を丸ごと 2 つは持てないので、索引をディスクから 4 KiB ずつ読み、前と新しいを並べて確かめる（`check_index_update_streaming`）。範囲に像が無ければ自由に書ける（最初の像を作るため）。覚えておくのは今の枠だけで、クライアントが枠を読めば捨てて、次はディスクから読み直す。ABI の opcode は足していない。

### 13.9 ゲストの `pkg`（エージェントが使える形）

- 読む: `pkg list|gens|show <名前>|verify|status`。置き場のディスクの像があればそれを、無ければ rootfs の写し（`/opt/kagiroi/pkg-store/`）を読み、どちらから読んだかを出す。`show` は runtime・apply・`[service]`・`[supervisor]` と、接続先の絞り込みが NetworkOS にまだ無く説明書きの接続先が今は効いていないことを出す。rootfs の写しで prefix のパッケージが置き場のディスクにあるのにディスクが無い像では、「置き場のディスクにあり、このゲストには無いので使えない」と出す（pkg-chromium の指摘）。
- 確かめる: `pkg check <名前> <パス>`（prefix のパッケージのファイルを窓で読み、SHA-256 を確かめ、かかった時間と 1 秒あたりの量を出す）。
- 変える: `pkg switch <system|user> <番号>`、`pkg undo [system|user]`（前の世代へ）、`pkg add`（ホストが置いた更新を入れる）。どれも今使っていない見出しの枠を 1 つ書くだけで、StorageOS が書き手の決まりで確かめる。
- 起動: `pkg run <名前>` は、`kex` の入口を置き場のディスクから読み、木の SHA-256 と照らしてから OrchestratorOS に頼む（rootfs に置かずに起動できる）。置き場のディスクにだけある `prefix` の Linux の ELF は、`run /opt/kagiroi/pkg/<名前>/<入口のパス>` として起動する（LinuxCompat が置き場の窓で読み、木の SHA-256 と照らしてから動かす。13.11 節）。

エージェント向けの決まり（COMMON.md の「エージェントが使いやすい作りにする」）:

- `--json` を付けると、答えは 1 行の JSON（`schema` の欄つき: `kagiroi.pkg.list.v1`、`gens`、`show`、`verify`、`status`、`check`、`switch`、`undo`、`add`、誤りは `kagiroi.pkg.error.v1`）。項目の名前はホストの道具にそろえた（`profile`・`number`・`id`・`current`・`generation_list`・`packages`・`slot`・`sequence`・`base`）。同じ行をシリアルにも `[PKG][JSON] ` を付けて出すので、ホスト側のエージェントが読める。
- 変える操作は 2 段: `--confirm` が無ければ何も書かず、`"state":"needs_confirmation"` と合図 `confirm`（書く予定の 4096 バイトの SHA-256 の先頭 16 桁）を返す。同じ行に `--confirm <合図>` を付けると書く。合図は書く枠そのものを指すので、ほかの変更が先に入れば古くなり、`PKG_GUEST_STALE_CONFIRMATION` で断る。端末の対話は要らない（本人の確認は Dawn の側で行う）。
- 誤りは `PKG_…` の符号と、次に何をすればよいかの 1 行（`next`）を付ける。
- 待ち: 今の操作（枠を 1 つ書く、索引を読む）は 1 回の呼び出しで終わる。取得や展開のような長い操作は pkgd で「始める」と「状態を問い合わせる」に分ける（`pkg status` がその問い合わせの入口）。

### 13.10 決めた範囲の入れ替えは自動で進める

判定は `kagiroi_pkg_format::policy::judge`（no_std）で、pkgd と DisplayOS の `pkg add` が同じものを使う。ゲストの中の Claude Code の申告ではなく、説明書きと関門の記録から機械的に決める。結果は 3 つ: 自動で入れる（`auto`）、確認待ち（`confirm`）、断る（`refuse`）。確認待ちと断るには、当たらなかった条件の符号と中身を全部付ける（`pkg add --json` の `changes[].reasons`）。

| 条件 | 判定のしかた | 当たらないとき |
| --- | --- | --- |
| 1. カーネルの外 | `kind = "kernel"` と `apply = "reboot"` は範囲の外 | 確認待ち `PKG_POLICY_OUTSIDE_USER_LAYER` |
| 2. 権限を広げない | 今の世代の同じ名前のパッケージと比べ、`[caps]`（画面、ファイルの範囲と書き込み、接続先、setuid・setgid）と `[setup]` の準備（利用者、グループ、フォルダーの許可、空のファイル、生成）が 1 つでも増えれば外。読み取り専用の宣言は狭める向きなので見ない。新しく入るパッケージは、権限も準備も何も求めないものだけが範囲の中 | 確認待ち `PKG_POLICY_CAPS_WIDENED`・`PKG_POLICY_NEW_PACKAGE_WITH_CAPS`（広がったものを並べる） |
| 3. 出どころと中身 | 署名とハッシュの照合（木と説明書き、要る署名） | 断る `PKG_POLICY_UNVERIFIED`（確認でも入れない。起動元が 12-08 夜に確かめた） |
| 4. 関門の記録 | 関門の記録の要約（下）があり、要約の署名が通り、このパッケージの ID を指し、ホストの検査（置き場に届けた記録とホストの検査の記録の両方）に合格し、複製した VM での基準との比較で「壊していない」と「目的を達成した」の両方に合格。比較は、記録の方法（`compare_method`）が `VM_COMPARE_METHODS`（今は `clone_vm_probe_compare` だけ）のものだけを数える（12-08 夜に厳しくした）。壊していない（`vm_compare`）は比較の記録の `regression`、目的（`purpose`）は頼みの期待する見え方（`expect`）が候補には有り基準には無いこと。`purpose` が `pass` のものだけを数える（12-09、ユーザーの決定） | 確認待ち `PKG_POLICY_GATE_MISSING`・`_OTHER_PACKAGE`・`_UNSIGNED`・`_FAILED`（`_FAILED` はどちらが落ちたかを書く。壊している比べはこれ）・`PKG_POLICY_COMPARE_NOT_VM`（ホストでプロセスを起動して比べた `host_process_start_compare`、方法の書いていない記録・古い要約）・`PKG_POLICY_PURPOSE_MISSING`（目的の確かめが無い: `purpose` が `none`（期待の無い頼み）・`not_run`、欄の無い古い要約）・`PKG_POLICY_PURPOSE_FAILED`（目的を達成していない: 期待した見え方が候補に無いか、基準にもある） |
| 5. だめなら戻る | `[service]`・`[supervisor]` の監督の下の試用か、`next-launch`。加えて、提案の世代が今の世代を前の世代として指し、今の世代が提案の索引に残る（`Change::rollback`。`pkg undo` で戻れる） | 確認待ち `PKG_POLICY_NO_TRIAL`（監督の無い live-swap）・`PKG_POLICY_NO_ROLLBACK` |
| 6. 記録が残る | 要約が、判定に使ったもとの記録の id を挙げている（`GateRecord::evidence`）。要約は置き場の索引に残り、StorageOS の索引の決まりが消させない。判定と結果を記録に書くのは呼ぶ側（`pkg add --json` は各行に `evidence` を出す） | 確認待ち `PKG_POLICY_NO_EVIDENCE` |

試験は条件ごとに 1 件ずつ、その条件だけを欠いた変更がその符号だけで確認待ちになること（`policy.rs` の `each_condition_when_missing_alone_makes_the_change_wait_with_its_code`。3 だけは断る）。目的は `the_purpose_must_pass_for_the_change_to_go_in_automatically`（壊している比べ・VM でない比べは、目的によらず今までどおりの符号だけ）。ゲストの `pkg add` の形でも、合格の要約つきの更新が `applied_automatically` になり、広げた権限・別のパッケージを指す要約・信頼しない鍵の署名・VM の比較の不合格・目的の不合格・目的の確かめなし（`none` と欄の無い要約）・前の世代を指さない世代・証拠を挙げない要約が、それぞれその符号だけで `needs_confirmation` になって世代が変わらないことを試す（`libraryOS/displayos/tests/pkg_command_tests.rs`）。

**条件 4 の今の中身（12-09）**: 複製した VM での基準との比較（方法 `clone_vm_probe_compare`）で、(1) 壊していない（基準と候補が同じ契約の出力を出す。`regression`）と、(2) 目的を達成した（頼みの期待する見え方が、候補には有り、基準には無い。`purpose`）の両方に合格していること。比べの記録に目的の結果（合格）が無い変更は確認を求める。期待する見え方の無い頼み（`kagiroi-agent swap request`・`loop_start` の `--expect` なし）は目的の確かめが無いので、壊していなくても確認待ち（`PKG_POLICY_PURPOSE_MISSING`）。ホストの `kagiroi-host` は、そういう仕事の答え（`loop_start`・`compare_start`・`job_status`）に `purpose_note`「目的の確かめが無いので、ゲストでは確認を求められる」を 1 行付け、ゲストの `kagiroi-agent --human` も出す。ゲストの中の Claude Code の手順（`kagiroi-self-improve-loop`）は「頼みには必ず `--expect` を付ける。付けないと自動では入らない」。ゲストの `pkg add` は、判定の理由の行に「目的: 合格・不合格・なし」と期待した見え方を出す（`--json` は `changes[].purpose`（`pass`・`fail`・`none`・`not_run`。要約が無いか欄が無ければ `null`）と `expect`）。

**関門の記録の要約 `kagiroi-pkg-gate-v1`**（12-08 夜）。もとの記録は `kagiroi-host` が仕事ごとに 1 行書く `gate-records.jsonl`（`kagiroi.agent.gate_record.v1`。`gate` は `host_build`・`host_check`・`clone_compare`・`delivered_to_store`、`result` は `pass`・`fail`。署名は無い）。ホストの道具が、パッケージ 1 つについて次の 3 つのいちばん新しい記録（`t` の大きいもの）を選び、正規の書き方の TOML にまとめて開発用の鍵で署名する（`SignedKind::Gate`、領域 `kagiroi-pkg-gate-signature-v1`、対象は要約の SHA-256）。

対象の ID・名前・版と `subject` の `package_id`・`package`・`version` の対応する値を先に照合する。
明記された項目に型や値の不一致がある行は選ばない。たとえば同じ名前・版で再ビルドして ID が変わった場合、以前の ID を含む記録を引き継がない。
一部の項目がない記録では、次の組み合わせを使う。

- `delivered_to_store`: `subject.package_id` がこのパッケージの ID
- `host_check`: このパッケージを指すもの。「指す」は、`subject.package_id` がこのパッケージの ID か、`subject.package` がこの名前で `subject.version` が説明書きの版のもの（12-08 夜に直した。名前だけでは同じパッケージの別の版の合格を拾い、届けた版が auto になりえた。一巡の担当が見つけた）
- `clone_compare`: このパッケージを指すもの、または名前が合い届けた記録と同じ rootfs（`candidate_rootfs_sha256`）を比べたもの。届けた rootfs と違う rootfs の比べは使わない。その記録の `inputs.method` を `compare_method` に、`inputs.purpose`（`pass`・`fail`・`none`・`not_run`。知らない値なら attest は断る）を `purpose` に、`inputs.expect` を `expect` に写す（どれも署名の対象に入る）。要約の `vm_compare` は「壊していない」の結果で、記録の `inputs.regression`（無い古い記録は `result`）から取る。`kagiroi-host` は目的の不合格でも記録の `result` を `fail` にするので、`result` が `fail` でも `regression` が `pass` で `purpose` が `fail` なら `vm_compare` は `pass` とし、目的の不合格は `purpose` で伝える。それ以外で `result` が `pass` でない記録は、`regression` が `pass` でも `vm_compare` を `fail` にする（食い違う記録を合格に倒さない）
- 合う記録が無ければ、その関門は `missing`（判定は確認待ち）。何で合わせたかを `host_check_key`（`package_id`・`version`）と `compare_key`（`package_id`・`version`・`rootfs`）に残す

条件 4 を厳しくした: 台本での一巡で、ホストでプロセスを起動して比べた記録（`inputs.method = host_process_start_compare`）にも `clone_compare` の名前が付いていて、それでも `auto` になることが分かった。条件 4 は「複製した VM での基準との比較」なので、方法の名前で分ける。VM で基準と候補を起動して比べるもの（`kagiroi-host` の `compare`）が `clone_vm_probe_compare`、ホストのプロセスの比べが `host_process_start_compare`。`compare_method` の欄より前に作った要約は方法が無いので、確認待ちに倒れる。`purpose`・`expect` の欄より前に作った要約（12-09 より前）も、目的の結果が無いので確認待ち（`PKG_POLICY_PURPOSE_MISSING`）に倒れる。

```toml
format = "kagiroi-pkg-gate-v1"
package = "sha256:…"          # パッケージの ID
name = "hello-kex"
delivered = "pass"            # pass・fail・missing
host_check = "pass"
vm_compare = "pass"
compare_method = "clone_vm_probe_compare"  # 比較の記録の inputs.method（無ければ書かない）
host_check_key = "version"    # host_check の記録を何で合わせたか（無ければ書かない）
compare_key = "rootfs"        # 比較の記録を何で合わせたか（無ければ書かない）
purpose = "pass"              # 目的の確かめ: pass・fail・none・not_run（比較の記録の inputs.purpose。無ければ書かない）
expect = "3 乗"               # 期待した見え方（1〜64 字、制御文字なし。比較の記録の inputs.expect。無ければ書かない）
records = ["gr-…", "gr-…"]    # 使ったもとの記録の id（並べて重複なし）
records_sha256 = "sha256:…"   # 使ったもとの記録の行（id の順に改行でつないだもの）の SHA-256
```

置き場では `gates/<パッケージの ID>/gate.toml` と `signature.toml`。像では索引の版 2 の 4 つ目の表（1 行 96 バイト: パッケージの ID、要約の SHA-256、署名の SHA-256。並べて重複なし、3 つとも索引の中にあること）。関門の無い像は版 1 のまま書き、読む側は版 1 も版 2 も読む。索引の更新の決まり（StorageOS が流し読みで確かめるものを含む）に、前の関門の行を残すことを足した。ゲストは `ImageReader::gate_record` で要約と署名を読み、`DEV_PUBLIC_KEY` で確かめて判定の入力にする。

道具の口:

- `kagiroi-pkg gate attest --records <gate-records.jsonl> --package <.kpkg> --out <まだ無いフォルダー>`: 要約と署名を作る（JSON `kagiroi.pkg.gate_attest.v1`）
- `kagiroi-pkg gate store --store <置き場> --gate <フォルダー>`: 置き場に登録する（パッケージが置き場にあること。同じものの再登録は何もしない、違うものは `PKG_TOOL_GATE_EXISTS`）
- `image create`・`update`・`stage` は、置き場の要約を索引に入れる

本人が自動を止める設定: pkgd は、デスクトップのディスクの名前付きファイル `pkg.autonomy`（StorageOS の FILE_SAVE・FILE_LOAD。Dawn の設定の画面が書く）を読む。中身が `auto-within-scope` なら範囲の中を自動で進め、それ以外の中身（`confirm-always` など、読めないものも）なら毎回確認待ち（`PKG_POLICY_CONFIRM_ALWAYS`）。ファイルが無ければ、ユーザーの決定どおり `auto-within-scope`。今の `pkg add`（DisplayOS）はこのファイルをまだ読まない（pkgd で読む）。

### 13.10a 監督が戻したら置き場も戻る（12-09、条件 5「前の世代に戻せる」）

入れ替えの監督（`apps/live_swap/swapd.py`）が試用で前の版に戻しても、置き場の今の世代が新しい版のままだと、次の起動や次の `pkg add` が壊れた版を前提に進む。そこで、監督の戻しを置き場に伝える。

- 道: DisplayOS が監督の出力から受け取る。`pkg add` は live-swap の server を監督に渡すとき、束に置き場の場所（`"store": {"profile", "generation", "id"}`）を入れる。監督は、その版を戻したら 1 行 `\x01kagiroi-store rollback <名前> <版> <戻った先の版> <profile> <世代> <session> <seq> <時刻のミリ秒|-> <理由>` を出す。DisplayOS はこの行を端末に出さずに取り出し（`shell/pkg_rollback.rs` の `Splitter`）、置き場に書き、答え `{"op":"store_result",...}` を監督の入力に返す。監督はそれを自分の記録（`swap-record.jsonl` の `store_rolled_back` など）に残す。
  - 選んだ理由: 監督は Linux のプロセスで、置き場のディスクに触れない。DisplayOS はすでに監督の入出力を両方持っている（渡すときは入力に書く）。戻した直後に置き場が追いつくので、次の `pkg` の呼び出しや再起動を待たない。監督が頼みを残して次の `pkg` が拾う形は、拾うまで置き場が古いままで、DisplayOS からは監督の `/tmp` も読めない。
- 書くもの（書き手の決まりのまま。StorageOS が流し読みで確かめる）: 戻した記録 `kagiroi-pkg-rollback-v1`（`kagiroi_pkg_format::rollback`。profile、パッケージの ID、名前、版、戻った先の版、壊れた版を持つ世代、今にした世代、理由、監督の session と seq、時刻、sequence）を使っている範囲の後ろに書き足し、記録を足した索引（版 3）を書き足し、今使っていない枠に、その索引と前の世代を書く（`pkg undo` と同じ切り替え）。
  - 前の世代を今にするのは、前の世代がその版だけ違い、監督が戻った先の版を持つときだけ。そうでなければ印だけ付け、世代は替えない（`marked`）。置き場から入れた版でなければ何も書かない（`unchanged`）。
  - ホストが提案を置いていれば、その後ろに書き足す（提案は古くなるので、ホストが置き直す）。
- 索引の版 3: 見出しは 56 バイト（48 バイト目に戻した記録の数）。関門の表の後ろに「戻した記録の表」（1 行 64 バイト: 記録の SHA-256 とパッケージの ID、記録の SHA-256 の順）。戻した記録が 1 行以上のときだけ版 3 で書き、そのとき関門の表は 0 行でもよい。前の索引の戻した記録の行は、新しい索引に同じまま残す（索引の更新の決まりに足した。ホストの `image stage`・`update` も前の行を残す）。
- 見え方: `pkg gens`・`pkg status`（`--json` では `rollbacks`）、ホストの `kagiroi-pkg image list`・`image verify`（`rollbacks`）、シリアルの `[PKG][JSON] {"schema":"kagiroi.pkg.rollback.v1",...}`、監督の記録。
- 次の提案: `pkg add` は、戻した記録と同じパッケージ（ID か、名前と版）を自動では入れず、確認を求める（`PKG_POLICY_ROLLED_BACK`。判定は `policy::judge`）。ホストの一巡（`kagiroi_host.py` の `loop_start`）は、版を作る前に、置き場の写しの今の世代をディスクの今の世代に合わせる（`store switch`）。

### 13.11 ゲストでの確認、読み取りの速さ、ホストから動いているゲストへ届ける経路、Linux の ELF を置き場のディスクから起動するのに要るもの

#### ゲストでの確認（12-08 夜、1 回）

12-08 の夜に、開発ブランチの上の同じビルドで 3 回流した（どれも開発用の診断。共有フォルダーの `evidence/pkg-p2/try/run1`・`run2`・`chromium`、`evidence/pkg-p2/live-stage/run1`）。rootfs は全部パッケージから組んだもの（`rootfs compose --store-only`、`baeedcf3…`）、デスクトップのディスクに置き場の像（1,455,534,080 バイト）。

- 読む: `pkg status`（置き場のディスクから、base 75,497,472）、`pkg list`、`pkg verify`（パッケージ 17、署名 17、木のファイル 11,307 を 2.9 秒）、`pkg show`、`pkg gens`（user の世代 1〜3）
- 起動: `pkg run hello-kex` は KEX（197,884 バイト）を置き場のディスクから読み、木の SHA-256 と照らして OrchestratorOS に頼み、起動した（status=0）。rootfs には置いていない。`pkg run hello-pkg`（fhs の ELF、コマンドつき）は `run` の経路で起動し exit 0
- 世代の切り替え: `pkg undo` → `needs_confirmation` と合図 → `pkg undo --confirm <合図>` で `done`（StorageOS が書き手の決まりで枠 1 への書き込みを通した）。`pkg list` が user の世代 2 になった
- Chromium: 同じ像で `codex login` から 2.88 秒で公式のログインのフォーム（`--with-net` のとき。ネットワークが無いと `codex login` は os error 95 で終わる）
- 1 回目に分かったこと: 入口が `/bin/sh` のスクリプトのパッケージは、出力のあとも `run` が「動いています」のままで、後の行が子の入力に入った。ELF（`/bin/echo` の写し）にすると終わった（`run` の側の件として残す）

#### 大きなファイルの読み取りの速さ

`pkg check claude-code bin/claude`（Claude Code、385,475,840 バイト）を、置き場のディスクから読んで SHA-256 を確かめるのに 181,445 ms、**1 秒あたり 2,124,477 バイト（約 2.0 MiB/s）**。DisplayOS が StorageOS の生の Read（1 回 4 KiB）を 1 つずつ出して答えを待つ形で、約 9.4 万回の往復（1 回あたり約 1.9 ms）。小さなファイル（197,884 バイト）は 75 ms（索引を読む時間を含む）。

この速さでは、Claude Code の起動ごとに 3 分かかるので、大きな ELF をこの口で読んで起動する形は使えない。1 回に読む量を増やす（1 MiB の窓）か、往復を重ねる（スロットは 4 つある）必要がある。生の Read の 4 KiB は `storage.request_channel.v1` の 1 スロットの大きさ（ABI）で決まる。

**12-08 夜、ABI を変えずに速くした**（共有フォルダーの `evidence/pkg-p2/speed-1208/`。同じ Mac で続けて測った）:

| 像 | 読み方 | claude | 1 秒あたり |
| --- | --- | --- | --- |
| `2ca2142` | 4 KiB を 1 つずつ待つ。StorageOS は成功のたびにシリアルに 1 行 | 134,893 ms | 約 2.7 MiB |
| `ff46cc3` | DisplayOS が 4 スロットで重ねる（`persistence.rs` の `block_read_span`。StorageOS は sequence の順にだけ取るので、続く sequence をそのスロットに入れ、古い順に受け取って空ける） | 92,965 ms | 約 4.0 MiB |
| `6373121` | 重ねる + StorageOS は成功した生の Read を数えるだけ（4096 回ごとに 1 行） | 30,351 ms | 約 12.1 MiB |

往復のうち大きかったのは StorageOS のシリアルの 1 行（120 バイトほど。9.4 万回で 12 MB）だった。12 MiB/s でも Claude Code を読むのに 30 秒かかるので、大きな ELF を起動する経路には、下の ABI の案 1（1 MiB の窓）が要る見込みは変わらない。詳しい記録は `evidence/pkg-p2/ABI-STORE-READ-CHANNEL.md`。

#### Linux の ELF を置き場のディスクから起動するのに要るもの

今、実行ファイルのバイト列を読む所は 2 つで、どちらも置き場のディスクを読めない。

- execve（Linux 互換の中の exec）: 常駐の LinuxCompat の中の IOOS `ProcessImageDriverV2`（`MountedImageResolver`・`KernelRootfsResolverV2`）。読む先は、カーネルが持つ起動の rootfs（`SYS_EXO_ROOTFS_READ_AT`、48 MiB を超えるものは 1 MiB の窓でカーネルのダイジェストに結び付く）と、private workspace の `/tmp`（workspace pages）だけ。LinuxCompat が持つ StorageOS への口は `/home` のページの口（`persistent_pages`。`/home` の範囲の中の 4 KiB のページだけ）で、置き場の範囲は読めない。
- OrchestratorOS の spawn（`resolve_path_ref_image_snapshot`）: ELF は path_ref だけで、rootfs（カーネルが先、次に libOS の VFS）から読む。OrchestratorOS は StorageOS の channel を持たない。KEX は要求のバイト列として渡す（spawn の ring の 1 項目は 8 MiB まで）。

ABI を変えずにできる案:

1. DisplayOS が置き場のディスクから ELF を読み、要求のバイト列として OrchestratorOS に渡す（KEX と同じ形）。ring の 1 項目が 8 MiB までなので、小さな ELF（busybox のようなもの）に限られ、Claude Code（385 MB）や Codex（193 MB）には使えない。さらに、Linux 互換の中の execve や、プログラムの中から `/opt/kagiroi/pkg/…` を開く読み方には効かない。
2. 置き場の像の中のファイルを、ゲストの中で `/home` や `/tmp` に写す。`/home` の範囲は 64 MiB しかなく、写す時間と場所が要り、中身の確かめが写したあとのファイルには残らない。小さなものの試しにしか使えない。
3. self-host の workspace pages（読むだけの入力の範囲を、ダイジェストで結び付けて 16〜64 ページの窓で渡す仕組み）を流用する案は、その範囲の見出し（`KGBUILD1`）が `/home` の見出しと同じ LBA を使うので、同じディスクには両立しない。

ABI に足すものが要る案（どれも決まりで止める範囲。必要なものを書くだけにする）:

1. **StorageOS から LinuxCompat（と IOOS）への、置き場の範囲を読むだけの口**（見立ての本命）: `/home` のページの口と同じ形の、置き場の範囲を読むだけの共有の窓（1 回 1 MiB 程度。今の 4 KiB の生の Read の約 2.0 MiB/s では足りないため）を、BootInfo の記録と OrchestratorOS の許可で渡す。要るもの: `abi/src/storage/` に口の形（読むだけ、範囲の先頭と長さは StorageOS が `/home` の見出しから決める）、`abi/src/bootinfo.rs` に記録、OrchestratorOS の許可、StorageOS の提供の側、LinuxCompat の受け手（`linux_compat` は移設の範囲、NEEDS の 18）、IOOS の `MountedImageResolver` で `/opt/kagiroi/pkg/` を `pkg_store`（窓の読み口）に向ける所。ファイルの確かめは、置き場の索引の SHA-256 を窓で流して行う（`ImageReader::verify`）。
2. 2 台目の virtio-blk（案 b）: `abi/src/virtio_pci_bootinfo.rs` の `entry_count == 1` を広げる（13.7 節）。読む側が StorageOS なら 1 と同じ口がやはり要る。
3. カーネルが起動の rootfs と同じように置き場の像を持つ（もう 1 つの読み取り専用の源）: カーネルの変更なので採らない。

Chromium と Claude Code を同時に最初から入れるには、rootfs の 1 GiB の中に両方は入らない（12.13 節）ので、置き場のディスクから大きな ELF を起動する口（上の ABI の案 1）が要る。

#### ホストから動いているゲストへ届ける経路

QEMU が開いているディスクの像に、ホストから書き足してよいかを確かめた（`evidence/pkg-p2/live-stage/run1`）: ゲストが動いている間に `kagiroi-pkg image stage --disk <そのディスク>` を流した（130 ms）。QEMU にもゲストにも何も知らせずに、ゲストの次の `pkg status` が提案（sequence 3、user の世代 4）を見つけ、`pkg add` の判定（confirm、関門の記録が無い）と確認のあとで、StorageOS が書き手の決まりで確かめて枠を書き、`pkg run hello-kex` が新しい版（1.2）を置き場のディスクから起動した。

効く理由と決まり:

- QEMU は raw の像のデータを自分では持たず、ゲストの読み取りのたびにファイルを読む。StorageOS もディスクの中身を持たない（覚えるのは今の枠だけで、クライアントが枠を読めば捨てる）。DisplayOS の `pkg` は命令ごとに像を開き直す
- ホストは使っている範囲の後ろにだけ書き、枠は書かない（`stage`）。ゲストの中の書き手と同じ範囲に同時に書くと壊れうるので、**ホストが stage する間は、ゲストの中で書き足しをしない**（pkgd ができたら、pkgd が受け取る形に寄せる）
- ゲストの装置の大きさは起動のときのファイルの大きさで決まるので、書き足す分は `disk create --spare-bytes` で先に空けておく（既定 1 GiB）。足りなくなったら、ゲストを止めて大きくする
- 確認の合図は書く枠の SHA-256 の先頭 16 桁なので、ホストは stage の結果から合図を前もって計算できる（エージェントが確認の流れを機械で通せる）

これで、live-swap の見立て（「新しい版を届ける本命は、置き場の像に書き足して見出しの枠を書き換える形」）は、ゲストを止めずに通る。QMP のキー入力やシリアルで中身を運ぶ必要は無い。

### 13.12 デスクトップから受け取る（12-22）

13.11 の「ホストから動いているゲストへ届ける経路」を、手で合図を書き写さずに使えるようにした。使い方は
[qemu-input-runbook.md](../ops/runbooks/qemu-input-runbook.md) の「起動したまま更新する」、動くサービスの側は
[live-swap の 5.8 節](live-swap-v1-20261208.md) にある。

- ホスト: `scripts/kagiroi_update.py` が、ディスクの用意（`prepare`）、作って届ける（`push`）、外す提案（`remove`）、状態（`status`）を
  まとめる。中では `kagiroi-pkg` の `store add`・`image build`・`image stage` を呼ぶ。まだ答えの無い提案があるときに次を届けると、
  前の提案を `image withdraw` で取り下げ、両方を合わせて出し直す
- ゲスト: DisplayOS が 2 秒ごとに見出しの提案の枠を見て、新しければ知らせる。`update apply`（または知らせの「入れる」）は、
  `pkg add` と同じ計画・確認の合図・`done` を通る。知らせのボタンは、その知らせが告げた更新だけを入れる
- 権限が増える、パッケージを外す、再起動が要る、前に戻した版をまた入れる、のどれかがあれば、知らせのボタンは「入れる」にせず、中身を
  見せる「開く」にする。`update auto on` でもこれらは入れない
- 署名の無い版は、今までどおり開発用のパッケージとして扱う。`PKG_POLICY_GATE_MISSING` は「検査に合格した記録が付いていない」と見せる
- `pkg run` は、いまの世代の版がこのイメージに入っているものと同じときだけイメージの中のコマンドを使い、違えば置き場のディスクから
  起動する。それまでは、イメージに置き場の控えが無いと、届いた版を「このシステムのプログラムではない」と断っていた。`/` に重ねる
  形（`layout = "fhs"`）は動いているデスクトップには入らないので、`push` も `pkg run` もそう言って断る
- どれも置き場の世代の切り替えなので、`update undo` で一つ前に戻る
- 専用の作業場を持たない普通のプログラムも、`/opt/kagiroi/pkg` を読める（`libraryOS/linux_compat/src/server/files.rs`）。読むたびの
  確かめは、専用の作業場のときと同じ `store_mount` が行う
