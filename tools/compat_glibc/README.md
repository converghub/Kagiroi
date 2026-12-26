# Debian arm64 libc のプロセスID照会

Kagiroi の AArch64 vDSO が公開する `__kagiroi_getpid` を、GNU libc の動的リンク時に解決する。公開APIを使う通常のELFに適用する。vDSOにそのシンボルがない環境、静的リンク、ランタイムローダー自身の処理では Linux の `getpid` システムコールを使う。

`getpid.c` は Debian bookworm の glibc `2.36-9+deb12u14` へ追加するソース。`bookworm-arm64-getpid.bsdiff` は、このソースを加えて再ビルドした `libc.so.6` と Debian 配布版の差分である。ルートファイルシステムの作成時に元のELF、Cソース、差分、復元したELFのSHA-256を照合する。他のアーキテクチャやDebianの新しいパッケージにはその版のライブラリを使用する。

## 再ビルド

arm64 Debian 12 の専用ビルドディレクトリで行う。ビルドには Debian の glibc ソースパッケージのビルド依存と `bsdiff` を使用する。検証時のコンパイラは `gcc-12 12.2.0-14+deb12u1`、binutils は `2.40-2`。ビルド用の通常の Debian ローダー、元の `libc6` パッケージとカーネルを利用できる環境で実行する。

```sh
apt-get source glibc=2.36-9+deb12u14
cd glibc-2.36
install -m 644 "$KAGIROI_CHECKOUT/tools/compat_glibc/getpid.c" sysdeps/unix/sysv/linux/aarch64/getpid.c
export SOURCE_DATE_EPOCH="$(dpkg-parsechangelog -STimestamp)"
DEB_BUILD_OPTIONS='parallel=4 nocheck' debian/rules build_libc
strip --strip-unneeded -o libc-kagiroi.so.6 build-tree/arm64-libc/libc.so
bsdiff /lib/aarch64-linux-gnu/libc.so.6 libc-kagiroi.so.6 bookworm-arm64-getpid.bsdiff
sha256sum libc-kagiroi.so.6 bookworm-arm64-getpid.bsdiff
```

上流ソースのSHA-256は `glibc_2.36.orig.tar.xz` が `a543c02070d46ccaf866957efd13f10c924daa74c86a90a0254db09a92a708ee`、`glibc_2.36-9+deb12u14.debian.tar.xz` が `cf4ac9cd98185452cae3ef34e2e4ee12753e3d93fd0c62c61396d4a47eec902f`。対象Debian版を更新するときは、公開シンボルとバージョンの集合、標準Linuxでのシステムコール経路、Kagiroiでのスレッド・fork・vforkと通常ライブラリ呼び出しを照合する。[Debian のソースパッケージ](https://packages.debian.org/source/bookworm/glibc)

同じテストソースを通常の動的リンクでビルドして `getpid` と `SYS_getpid` を比較できる。

```sh
cc -O2 -pthread "$KAGIROI_CHECKOUT/tools/compat_glibc/test-getpid.c" -o test-getpid
./test-getpid
```
