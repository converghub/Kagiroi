# 運営のしかた

保守者は `@converghub` の1人です。方針を決め、変更を取り込み、版を出すのは保守者です。

- 小さな修正は、そのまま Pull Request を送ってください。
- カーネル ABI、ディスク形式、サービスの境界を変えるもの、新しい依存を足すものは、先に Issue で相談してください。作った後に方針が合わないと、取り込めないことがあります。
- 取り込むかどうかは、[設計の考え方](docs/architecture/as-is/architecture.md)に合うか、検査に通るか、1人で保守を続けられるかで決めます。断るときは理由を書きます。

開発には Claude Code や Codex などの AI エージェントも使っています。何を作るか、取り込むかを決めるのは保守者です。

保守者を増やす手順は、まだ決めていません。

---

**English.** `@converghub` is the only maintainer and makes the decisions on direction, merges and releases. Small fixes can go straight to a pull request. Please open an issue first for changes to the kernel ABI, disk formats or service boundaries, and for new dependencies. A change is merged when it fits the design, passes the checks and can be maintained by one person. If it is declined, the maintainer says why. AI agents such as Claude Code and Codex are used in development. The maintainer decides what to build and what to merge. There is no process for adding maintainers yet.
