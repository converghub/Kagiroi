---
doc_id: OPS-RUNBOOK-EXTERNAL-AI-REACHABILITY-PROBE
type: runbook
status: active
title: 外部のAIサービスから届くかを確かめる手順
owner:
  - apps
  - security
  - docs
version: 2026-11-external-ai-probe-v1
source_of_truth: docs
applies_to:
  - tools/external_ai_probe/probe_server.py
  - tools/external_ai_probe/results-template.json
  - tools/external_ai_probe/tests/probe_server_test.py
  - tools/kagiroi_resident_relay/relay_server.py
  - tools/kagiroi_resident_relay/relay_client.py
related_tests:
  - tools/external_ai_probe/tests/probe_server_test.py
  - tools/kagiroi_resident_relay/tests/relay_test.py
  - apps/codex_app_server/tests/resident_http.rs
supersedes: []
validated_at:
  commit: pending-external-ai-probe-00a
  ci_job: local-external-ai-probe-unittest-2026-11-23
replaced_by: null
generated_from: null
release_proof: false
acceptance_eligible: false
---

# 外部のAIサービスから届くかを確かめる手順

外部のAIサービス（ChatGPT など）が、この Mac の MCP サーバーに届くか、どの操作まで許すかを、
Kagiroi をつなぐ前に無害な受け口で確かめる。実際に Kagiroi につなぐ手順は 12 に書く。

## 1. 受け口とは

- [probe_server.py](../../../tools/external_ai_probe/probe_server.py) は Python の標準ライブラリだけで書いた1ファイルのプログラムで、
  Kagiroi のコード、Task のデータ、秘密を含まない。決まった答えだけを返す。
- 記録に残すのは件数と成否だけで、要求の中身、トークン、コード、メールアドレスは残さない。
- 接続の登録や許可の操作は、アカウントの持ち主が自分で行う。
- ここでの成功は、相手のサービスから届くことだけを示す。Kagiroi の機能や受入の合格とは扱わない。

## 2. 確かめること

| 番号 | 内容 |
| --- | --- |
| P1 | 自分のプランで、自作の接続先を追加できる |
| P2 | 読取りと宣言した道具（`probe_read`）を呼べる |
| P3 | 書込みと宣言した道具（`probe_write`）を呼べる |
| P4 | スマートフォンのアプリからも P2、P3 が成り立つ |
| P5 | 無害な操作を続けて30回呼べる |
| P6 | 受付を先に返し、150秒後に同じ結果を受け取れる |
| P7 | 会話を閉じた後も、頼んだ操作が続く |
| P8 | トンネル経由と公開アドレス経由で、できることが違うか |
| P9 | サービスにつないだ Mac から、その Mac の loopback に届くか |
| P10 | AI 側の計算機から、任意の HTTPS の宛先に届くか |
| P11 | 受け口に置いた OAuth の認可を相手が受け入れる |

## 3. 始める前に

- ChatGPT は `localhost` に直接は届かない。公開の HTTPS の URL か、OpenAI の Secure MCP Tunnel が要る。
- 自作の接続先を追加できるか、書込みの道具を呼べるかは、プランと権限で変わる。画面と公式の案内で確かめる。
- Mac に Python 3.9 以上と、Kagiroi の checkout を用意する。12 の公開の中継を使うときだけ、Python 3.15 以上も要る。P9 の間は Kagiroi の server を止める。

## 4. 秘密の扱い

- トンネルの実行時 API キー（`CONTROL_PLANE_API_KEY`）は、tunnel-client を動かす端末だけに置く。ファイル、Issue、AI との会話に書かない。
- 認可つきで動かすと、受け口の端末に8文字の承認コードが出る。受け口の許可の画面だけに入力し、記録しない。

## 5. 受け口の動かし方

受け口は cargo や QEMU を使わないので、broker を通さず Python で直接動かす。checkout の最上位で次を打つ。

```text
# HTTP、認証なし（P1〜P7）
/usr/bin/python3 -I -S tools/external_ai_probe/probe_server.py --transport http --port 8765 --results out/review/external-ai-probe/http.jsonl

# HTTP、受け口の認可つき（P11）
/usr/bin/python3 -I -S tools/external_ai_probe/probe_server.py --transport http --port 8765 --auth oauth --results out/review/external-ai-probe/http-oauth.jsonl

# P9 の受け口。最初の応答の後か、1時間で終わる
/usr/bin/python3 -I -S tools/external_ai_probe/probe_server.py --loopback-receiver 8766 --wait-for-hit 3600 --results out/review/external-ai-probe/loopback.jsonl
```

| 指定 | 意味 |
| --- | --- |
| `--transport http` | 127.0.0.1 だけで待つ。`POST /mcp` に JSON で答え、`GET /mcp` は 405 を返す |
| `--transport stdio` | 標準入出力で JSON-RPC を1行ずつ受ける |
| `--auth oauth` | 同じ port に最小の OAuth 2.1 の認可サーバーを置き、`/mcp` に Bearer トークンを求める |
| `--public-base-url` | 外から見える URL の基点。既定は `http://127.0.0.1:<port>` |
| `--allow-cimd-fetch` | `https` の `client_id` の文書を1回だけ取得してよい。既定では外へ通信しない |
| `--results` | 件数と成否を JSON Lines で追記する |
| `--loopback-receiver` | `GET /hit` を数えて `ok` と答える |

道具は4つある。`probe_read` は決まった文を返し、`probe_write` は回数を1つ増やす。`probe_slow_start` は券をすぐ返し、
`probe_slow_result` はその券について、開始から150秒たつまで `pending` を、その後は同じ結果を返す。

## 6. ChatGPT（Secure MCP Tunnel）

1. OpenAI Platform でトンネルと実行時 API キーを作り、使う ChatGPT ワークスペースに関連付ける。
2. 5 の「HTTP、認証なし」で受け口を起動し、別の端末で tunnel-client を動かす。1行目は入力待ちになるので、API キーを貼り付けて Enter を押す。

   ```bash
   read -rs CONTROL_PLANE_API_KEY && export CONTROL_PLANE_API_KEY
   tunnel-client init --sample sample_mcp_remote_no_auth --profile kagiroi-probe-http --tunnel-id <tunnel_id> --mcp-server-url http://127.0.0.1:8765/mcp
   tunnel-client doctor --profile kagiroi-probe-http --explain
   tunnel-client run --profile kagiroi-probe-http
   ```

3. ChatGPT の Web 版で自作の MCP サーバーを追加し、接続にトンネル、認証に「なし」を選ぶ。受け口の記録に `initialize` と `tools/list` が増えれば届いている。
4. 会話で P2〜P7 の操作を頼み、答えと受け口の記録を照らし合わせる。
5. P11 は、受け口を「認可つき」で起動し直し、`--sample sample_mcp_with_dcr` のプロファイルで同じことをする。ChatGPT の接続は認証を OAuth にして別に作る。
   許可の画面が開いたら、「許可した後に戻る先」のホストを確かめてから承認コードを入れる。

stdio でつなぐときは、`--mcp-server-url` の代わりに
`--mcp-command "/usr/bin/env -u CONTROL_PLANE_API_KEY /usr/bin/python3 -I -S <checkout>/tools/external_ai_probe/probe_server.py --transport stdio"` を渡す。

## 7. ほかのサービス

トンネルを持たないサービスは、公開の HTTPS の URL からしか届かない。Kagiroi は公開の入口を用意していないので、
自分で置き場所を決めて `--public-base-url` に指定する。相手がクライアントシークレット、API キー、CIMD、SSE のどれかを
必須にしている場合は、今の Kagiroi の入口では対応できない。

## 8. つないだ Mac の loopback（P9）

5 の「P9 の受け口」を起動し、サービスに `http://127.0.0.1:8766/hit` を1回開くよう頼む。受け口の `loopback.hit` が増えれば届いている。
確認を求められたら、その URL の取得だけを許可する。

## 9. AI 側の計算機から HTTPS（P10）

自分で中身を確かめられる公開のページを1つ選び、題名を答えるよう頼む。検索や閲覧の機能ではなく、計算機から取得したかも尋ねる。

## 10. 結果の記録

[results-template.json](../../../tools/external_ai_probe/results-template.json) を `out/review/external-ai-probe/` に写して埋める。
判定は「合格」「実装不具合」「設定・提供条件により実行不可」「未対応」「未試験」から選ぶ。試していない行は「未試験」のまま残す。

## 11. 後片付け

受け口と tunnel-client を Ctrl-C で止める。サービス側の試験用の接続を消し、試験のためだけに作った API キーを失効させる。

## 12. Kagiroi の入口につなぐ

受け口と tunnel-client を止めてから、同じ経路を Kagiroi の外部AI用の入口に置き換える。入口の `/mcp` は常に OAuth のトークンを求める。
P11 がトンネル越しに成り立たないサービスとは、公開の中継を使わない限りつながらない。

1. [claude-agent](claude-agent.md) の起動に `--resident-listen "127.0.0.1:$RESIDENT_PORT"` と、外から見える基点
   `--resident-public-url "https://<公開の名前>"` を足して server を起動する。基点は OAuth の issuer で、MCP の URL は `<基点>/mcp` になる。
   基点を変えると、それまでのトークンは使えなくなる。
2. サービスに `<基点>/mcp` を、認証 OAuth で登録する。「Kagiroi につなぐ」の画面が開いたら、招待コードを入れる前に次の2つを確かめる。
   違っていたら、コードを入れずに閉じる。
   - その画面を、いま自分の操作で開いたこと
   - 画面の「許可したあとの行き先」が、そのサービスのホスト（ChatGPT なら `chatgpt.com`）であること
3. 作業画面で「OAuth 用の招待」を作り、画面に招待コードを入れる。「直接の招待」のコードはこの画面では使えない。
   待ちの画面に6文字の確認の値が出るので、作業画面に届いた申請で行き先が同じことを確かめ、その6文字を打ってパスキーで許可する。
   値が違うと server が断る。自分で始めた覚えのない申請は許可しない。申請に出る名前は相手が名乗ったもので、誰の接続かの証明にはならない。
4. 接続できたかは、所有者の接続一覧（`GET /owner/connections`）に出る最初の連絡の時刻で確かめる。
5. やめるときは、作業画面で接続を取り消す（`POST /owner/connections/{connection_id}/revoke`）。トークンと、すべての Task への参加がすぐ止まる。
   急ぐときは `POST /owner/entrance/close` で入口を閉じる。すべての接続を終わらせるのは `POST /owner/entrance/revoke-all`。

このMacで動くAI（Muse を動かす Hermes、Claude Code、Codex など）をつなぐだけなら、公開の名前も中継も要らない。
[このMacで動くAIを、何人か同時に迎える](claude-agent.md#このmacで動くaiを何人か同時に迎える)を使う。

公開の中継を使う場合は、置き場所の HTTPS の終端の後ろで `relay_server.py` を、Mac で `relay_client.py` を動かす。

中継と Mac の間は TLS 1.3 で、鍵の交換に ML-KEM-1024、証明書に ML-DSA-87 だけを使う。どちらの側にも Python 3.15 以上と、
この2つに対応した OpenSSL（3.5 以上）が要る。macOS の `/usr/bin/python3` と `/usr/bin/openssl` は対応しておらず、RSA の証明書ではつながらない。
次は Homebrew の Python と OpenSSL を使う例。`relay_server.py` は、置き場所にある同じ条件の Python で動かす。

```text
(umask 077 && /opt/homebrew/bin/openssl req -x509 -newkey ML-DSA-87 -nodes -keyout <relay-key.pem> -out <relay-cert.pem> -days 90 -subj /CN=kagiroi-relay)
(umask 077 && /opt/homebrew/bin/openssl rand -base64 48 > <secret-file>)
/opt/homebrew/bin/python3 -I -S -c "import hashlib,sys; print(hashlib.sha256(open(sys.argv[1]).read().strip().encode()).hexdigest())" <secret-file> > <secret.sha256>
/opt/homebrew/bin/python3 -I -S tools/kagiroi_resident_relay/relay_server.py --public-port <公開ポート> --backend-host <中継の受け口のアドレス> --backend-port <中継の受け口> --backend-secret-sha256-file <secret.sha256> --tls-cert <relay-cert.pem> --tls-key <relay-key.pem>
/opt/homebrew/bin/python3 -I -S tools/kagiroi_resident_relay/relay_client.py --relay-host <中継の名前> --relay-port <中継の受け口> --relay-cert <relay-cert.pem> --secret-file <secret-file> --local-port <RESIDENT_PORT>
```

- 秘密のファイルは自分だけが読める場所に置き、中継には SHA-256 だけを渡す。Kagiroi の server にも `--resident-relay-secret-file <secret-file>` で渡す。
  渡さないと、中継からの要求がすべて同じ送信元として数えられる。
- 中継には、証明書、その秘密の鍵、`<secret.sha256>` を置く。Mac には、同じ証明書と `<secret-file>` を置く。
- `--backend-host` には Mac が接続してくる1つのアドレスを指定する。0.0.0.0 は断る。
- **中継を動かす人は、通る要求と応答を読み、書き換えられる。** トークンも通るので、許可した範囲の操作を単独で行える。
  信頼できない場所には置かない。参加の許可や許可の拡大はできない。

## 参照

- [外部のAIが Task に参加する仕組み](../../plans/external-ai-v5.1-implementation-instructions.md)
- [外部住人Task 共通契約 V1](../../specs/external_resident_v1.md)
- [Secure MCP Tunnels](https://developers.openai.com/api/docs/guides/secure-mcp-tunnels)
- [カスタム MCP サーバーの案内](https://developers.openai.com/api/docs/guides/custom-mcp-server)
