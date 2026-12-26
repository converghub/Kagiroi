# 困ったとき

| 内容 | 送り先 |
| --- | --- |
| 不具合、質問、提案 | [Issues](https://github.com/converghub/Kagiroi/issues) |
| 脆弱性 | [非公開の報告](SECURITY.md) |
| 変更の提案 | [CONTRIBUTING.md](CONTRIBUTING.md) を読んでから Pull Request |

書く前に、[STATUS.md](STATUS.md) で、その機能が動く段階にあるかを確かめてください。手順の途中で止まったときは、打ったコマンド、表示されたエラー、OS と CPU、コミットを添えてもらえると調べやすくなります。

## 使える環境

| 環境 | 使えるもの |
| --- | --- |
| Apple Silicon の Mac | README.md の手順。開発環境のない Mac での準備だけは、試していません |
| Ubuntu 24.04（Arm64） | `setup`、`example`、`pkg`、`demo`、OS のイメージのビルド、画面を出さない起動。デスクトップと、開発用の `doctor`、`check`、`run` は使えません。`web` は試していません |
| x86_64 の Linux、ほかのディストリビューション、WSL | 手順はありますが、通して試していません |
| Intel の Mac | 試していません |

確かめた内容は [STATUS.md](STATUS.md) にあります。

## 返事と古い版

保守しているのは1人で、返事や修正の期限は約束できません。日本語でも英語でも書けます。

0.0.x の間は、カーネル ABI、ディスク形式、API を予告なく変えることがあります。古い版の修正版は出しません。最新のソースで試してください。

---

**English.** The steps in the README work on an Apple silicon Mac, but the preparation has not been tried on a Mac without developer tools. On Ubuntu 24.04 (Arm64), `setup`, `example`, `pkg`, `demo`, building the OS image and starting it without a window work. The desktop and the `doctor`, `check` and `run` commands do not, and `web` was not tried. Other Linux distributions, x86_64 Linux, WSL and Intel Macs have not been tried from start to finish. Please use [Issues](https://github.com/converghub/Kagiroi/issues) for bugs, questions and ideas, and [private reporting](SECURITY.md#security-policy-english) for vulnerabilities. English and Japanese are both fine. One person maintains Kagiroi, so there is no guaranteed response time. During 0.0.x the ABI, disk format and APIs may change without notice, and only the latest source gets fixes.
