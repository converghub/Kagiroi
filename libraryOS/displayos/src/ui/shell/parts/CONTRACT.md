# 動きの部品の約束（部品を書く人へ）

Dawn の部品を、組（base、overlay、charts、chat、runs、graphs、decisions、effects）ごとに足していくための決まり。自分の組のファイルだけを書けば、部品の一覧の画面に出て、共通の試験も通るようにしてある。

## 1. 読む順番

1. この `CONTRACT.md`
2. `PARTS.md`（186 件の項目表。自分の組の節）
3. `mod.rs` の `PartV1`、`PartLook`、`ShellPartStateV1`
4. `kit.rs`（部品どうしで使う描き方）と `motion/`（動きの計算）
5. 見本の部品: 小さいものは `base/button.rs`、大きいものは `runs/approval_card.rs`、ばねは `runs/agent_checkpoints.rs`
6. `gallery.rs`（一覧の画面が部品をどう呼ぶか）

時間・曲線・ばねの値は `../motion.rs` の 1 か所にある。部品はそこから取る。

## 2. 置き場所と、書いてよいファイル

| ファイル | 書く人 |
| --- | --- |
| `<組>/<部品>.rs`（例: `runs/agent_inbox.rs`） | その組 |
| `<組>/mod.rs` の `mod` 行と `PARTS` | その組 |
| `PARTS.md` の自分の組の節（行の中身） | その組 |
| `libraryOS/displayos/tests/support/parts/<組>_tests.rs` | その組 |
| `mod.rs`、`kit.rs`、`field.rs`、`gallery.rs`、`checklist.rs`、`motion/`、`CONTRACT.md` | 土台 |
| `../widgets.rs`、`../paint.rs`、`../theme.rs`、`../motion.rs` ほか `ui/shell` の他のファイル | 土台。組からは変えない |

- ファイル名は項目表の名前の `-` を `_` にしたもの（`tool-call-card` → `tool_call_card.rs`）。
- `PARTS` には項目表の順に並べる（試験が順番を見る）。
- ほかの組のファイルは使ってよいが変えない。使えるのは `base/` の部品と `kit.rs`、`motion/`、`../widgets.rs`、`../paint.rs`。base 以外の組どうしで使い合わない。
- 足りない描き方は、まず自分のファイルの中に書く。いくつかの組で要るものは土台に頼んで `kit.rs` に移す。
- 件数をどこかに書き足すことはない。一覧の画面と試験が、登録した部品と `PARTS.md` から数える。

## 3. 部品の書き方

一つのファイルに、次の 4 つを書く。

1. **本当の呼び手のための描き方**（任意）: 型のあるデータを受けて描く関数。例: `base::button::draw_button`、`base::badge::draw_tag`、`runs::tool_call_card::draw_line`。あとで Claude Code の表示を組む人がここを呼ぶ。見える範囲は `pub(in super::super)`（`parts` の中）にする。
2. **見本のデータ**: 使う場面が分かる、本当らしい例。数と言葉は例であり、実際の記録ではない（一覧の画面がそう書く）。
3. **見本を描く関数** `draw(surface, r, look)` と、動いているかを答える `moving(look)`。
4. **`PART`**: 名前と状態の一覧と関数をまとめたもの。

```rust
//! agent-inbox（エージェントの受け箱）: 何を見せ、どう動くかを英語で数行。

use super::super::super::layout::ShellRect;
use super::super::super::motion::{SHOW_MS, TOUCH_MS};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::{PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1, kit, scaled};

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 320), scaled(th, 96)) // 文字の大きさの倍率から。画面の大きさから決めない
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    // r の中だけに描く。色は th の値だけ。言葉を薄めるときは look.ground へ
    let _ = paint::text(surface, r.x, r.y, th.text(13, th.ink), "見本の言葉", r.w);
}

fn moving(look: &PartLook) -> bool {
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Running => look.clock_ms != 0 && !look.at_rest_now(),
        _ => look.within(SHOW_MS),
    }
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "agent-inbox",                // 項目表の名前のまま
    group: ShellPartGroupV1::Runs,
    name: "エージェントの受け箱",       // PARTS.md と同じ
    role: "エージェントからの問いと報告を集める", // PARTS.md と同じ
    status: ShellPartStatusV1::Making, // 基準を満たしたら Done にし、PARTS.md も「完了」に
    states: &[ShellPartStateV1::Idle, ShellPartStateV1::Running, ShellPartStateV1::Done],
    size,
    draw,
    moving,
    play_ms: 3_000,                    // 見本が一度動き終わるまで
    ..PartV1::BASE
};
```

登録は `<組>/mod.rs` に 2 行足すだけ。

```rust
pub(super) mod agent_inbox;
pub(super) const PARTS: &[&PartV1] = &[&approval_card::PART, &tool_call_card::PART, &agent_inbox::PART];
```

`PARTS.md` の行の名前・役目・状態を、`PART` と同じにする（試験が照らし合わせる）。

## 4. 状態と、状態から状態への動き

- 状態は `ShellPartStateV1` の 7 つ（待機 Idle、触れている Hover、押している Pressed、動作中 Running、完了 Done、失敗 Failed、使えない Disabled）のうち、その部品に要るものを `ALL` の順に並べる。
- 一覧の画面は、状態ごとに 1 つのセルを出す。セルを押すか Space で、その状態に「入る」動きをもう一度流す。入る前の状態は `look.from`（`ShellPartStateV1::before()`: 完了と失敗は動作中から、など）。部品は `from` を使っても使わなくてもよい。
- `PartLook` の読み方:
  - `since_ms`: その状態に入ってからの時間。`REST`（`u64::MAX`）なら動きはすべて終わっている。動きを切った設定のときも `REST` になる。このとき最後の形を出す。
  - `clock_ms`: 動きの時計。0 なら何も動かさない（回る印なら止まった 1 コマ）。
  - `progress(delay, length)`、`out(...)`（`ease_out`）、`springy(...)`（`ease_spring`）、`within(until)` を使う。自分で時計を読まない。
  - `value`、`was`、`value_since_ms`、`spring`: 部品が自分の見本のために使う値（選んだ行、数の切り替え、ばね）。
  - `trying`: 一覧の画面の「試す」セル。見本を通しで見せてよい。
  - `ground`: 部品の後ろの色。言葉を薄めるときは `kit::faded(ground, 色, 強さ)`。
- `moving(look)` は正確に答える。一覧の画面は `moving` が真の間だけ、そのセルを毎コマ描き直す。描き直しは「セルの内側を地の色で塗る → 部品を描く」だけなので、
  - 見た目が変わるのに `moving` が偽だと、途中のコマで止まって見える。
  - ずっと真だと CPU を使い続ける。真のままでよいのは、仕事が続いている（Running の）間の回る印や光だけ。
- 時計が回っていても、Running 以外の状態は見本の `play_ms` の後には止まっていること（共通の試験が `since_ms` 30 秒で確かめる）。

## 5. 動きの決まり

- 長さと曲線は `../motion.rs` の値を使う（`TOUCH_MS` 120、`MOVE_MS` 220、`SHOW_MS` 320、`STAGGER_MS` 45、`TICKER_MS` 620、`SHEEN_MS` 1700、`RAYS_TURN_MS` 800、`STROKE_MS` 360、`BAR_MS` 700、ばね 230 / 21）。新しい長さが要るときは土台に頼んで表に足す。部品の中に数字を直に書かない。
- 計算は `motion/` の関数を使う: `spring`（行き先を途中で変えても速さを引き継ぐ。閉じた式なのでコマの間隔によらない）、`stagger`（行が順に現れる）、`swap`（言葉の入れ替え）、`ticker`（桁ごとに回る数字）、`sheen`（言葉の上を通る光）、`stroke`（線を途中まで描く）、`spin`（回る 8 本の線と輪）。
- 描き方は `kit.rs` を使う: `kit::text_swap`、`kit::text_sheen`、`kit::ticker`、`kit::rays`、`kit::ring`、`kit::arc_span`（好きな角度の弧）、`kit::mark`、`kit::band`、`kit::text_in`（四方を切って描く）、`kit::text_gradient`（二色が出会う文字）、`kit::inside`（はみ出しを切る）、`kit::wrap`（日本語の折り返し）、`kit::disabled_button`（押せないボタン。`widgets::button` に無い形）、`kit::eased`・`kit::landed`（いつからを `Option` で受ける時間の進み）、`kit::spring_settled`・`kit::spring_rest_ms`（ばねを止まった時刻から行き先ちょうどに描く）。
- 入力欄は `field.rs` を使う: `field::draw_frame`（枠・指・焦点・結果の色）、`field::draw_edit`（文字・選択・組み立て中の文字・カーソル。長い文字はカーソルが見えるように左へ送る）、`field::draw_kana`（入力の札）、`field::draw_placeholder`、`field::draw_result`。欄の文字は `Edit::plain`、下の帯のモデルからは `Edit::of_input`、試す見本の打った文字からは `Edit::of_look(look)`。
- 長さは `../motion.rs` に足してある: `NAME_DELAY_MS` 600（名前・一言の説明が出るまで）、`CARD_DELAY_MS` 450（指で開く説明）、`FLOW_MS` 24,000（流れる地が一回りする）、`LEAN_PX` 3（傾くカード）、`DRIFT_PX` 8（面が出てくる距離）、`DAY_FILL_MS` 14（期間の帯が一日ずつ満ちる）。
- ぼかしは使わない。位置と濃さで同じ意味を伝える。
- ばねが止まったかは、その時刻だけで見ない。`kit::spring_settled`・`kit::spring_rest_ms`（行き先から 1 画素（`SPRING_SETTLE_PX`）より離れることが二度と無くなった時刻から、行き先ちょうどに描く）か、`Spring::resting`（止まった時刻から先はずっと真）を使う。ばねの最後の 1 画素未満の揺れは、描くと位置の丸めや色の切り捨てで 1 画素・1 段だけ行って戻り、録画で blink になる（入・切のつまみ、model-picker の帯で当たった）。`Spring::position` をそのまま描くのは動いている途中だけにする。
- 文字の行（言葉の並び、表の行）はばねで動かさず、`ease_out` で動かす。ばねの小さな揺れで文字が 1 画素行き来し、録画でちらつきになる（実行と承認の組、重ねて出す組の教訓）。ばねは面や印の位置に使い、文字を載せた面の濃さは `float::settled` のように両端でそろえる。
- 動きは意味のあるものだけ。作業中だけ回る、終わったら印になる、値が変わったら桁が回る。飾りの動き、待っている間の脈打ちは入れない。動いていないのに動いているように見せない（#441、#449、#454）。
- 例外は effects の組の「流れる地」（apricot・iris・lagoon の流れ、色の流れる文字）だけ。役目（起動の画面、空の画面、ロックの画面、見出し）が決まっていて、止まっていても一枚の絵として完成していること、流れるのはその役目の状態（Running）で時計が回っている間だけ、動きを切ると止まること、を守る。描き方は `effects/flow.rs`（`flow::field`、`flow::ground`、`flow::phase`）。
- 動きを切った設定では、どの部品も最後の形をすぐに出す（`since_ms == REST`、`clock_ms == 0`）。

## 6. 描き方の決まり

- 渡された `r` の中だけに描く。一覧の画面ははみ出しを切るが、共通の試験は切らずに描いて、外に 1 画素でも描いたら落とす。
- `kit::inside(surface, r, |surface, at| ...)` の中では、渡される `at` の座標で描く。CPU の面では、中は `r` の写しの小さな面で、`at` は `r` と位置が違うことがある。外で求めた四角は `at.x - r.x`、`at.y - r.y` だけずらしてから使う。入れ子にすると、ずれが重なる（数値と図表の組が当たった落とし穴。`charts/plot.rs` の `clipped` はずれの量を受け取って避けている）。面の座標のまま切りたいときは `float::clipped` を使う。
- 大きさはテーマと文字の大きさから決める（`scaled(th, px)`、`kit::line_h(style)`、`paint::measure`）。画面の幅や高さの固定値、1280 や 720 を書かない。
- 色はテーマの値（`th.ink`、`th.ink_soft`、`th.ink_faint`、`th.ink_dim`、`th.ok`、`th.attention`、`th.brand`、`th.brand_low`、`th.line`、`th.card`、`th.tile`）とその混ぜ合わせ（`paint::mix`）だけ。16 進の色を書かない。4 つのプリセット（Midnight、Graphite、Paper、Contrast）すべてで読めること。
- 文字は小さく密に、今のシェルに合わせる: 本文 13、値と説明 12、札と注 11（`SHELL_TEXT_NOTE`）。数字は `kit::digits`（等幅）。
- 言葉は日本語で短く自然に。翻訳調にしない。絵文字を使わない。印（✓、✕）は `kit::mark` で線として描く。
- 部品は描くだけ。時計、ポインター、設定、システムの状態を自分で読まない。必要なものは `PartLook` で受ける。
- f32 の `ceil`・`floor`・`round`・`abs`・`sqrt`・`powf`・`sin`・`cos` などは `libm`（`libm::ceilf`、`libm::fabsf` ほか）を使う。ゲスト用の displayos は no_std で組むので、std にしかない書き方は組めない。ホストの試験と `check` は std で組むため気づけない。取り込みのたびに、ゲスト用の組み立て（録画のビルド）が通ることを確かめる。

## 7. ポインターとキーボード

一覧の画面の「試す」セルは、押すと動く見本。押せる部品は次を書く。

- `try_size`: 試す見本の大きさ（`None` なら試すセルは出ない）。
- `controls(th, r, look)`: 押せるところの四角を、キーボードで進む順に返す（`Controls::push`）。必ず `r` の中。
- `press(tried, control, now_ms)`: 押されたときに見本がどうなるか（見本の筋書き）。`ShellPartsTryV1::going(state, now)` で状態を、`valued(value, now)` で値を、`with_spring(spring)` でばねを変える。押せないときは `None`。
- `try_look(tried, now_ms)`: 時間で進む筋書き（例: 動作中が 1.5 秒で完了になる）があるときだけ書く。

ボタンは 32 まで（`CONTROLS`）。押したあとにボタンが減ると、キーボードの位置は残っているものの最後へ移る。

キーボードは一覧の画面が受ける（↑↓ で部品、←→ で組、Tab で次のボタン、Enter で押す、Space でもう一度、R ですべてもう一度、Esc で端末へ）。部品はキーを読まない。

入力は、一覧の画面が `PartLook` と `ShellPartsTryV1` で部品へ渡す。部品は描き、筋書きを決めるだけで、編集もキーの読み取りもしない。

| 渡るもの | どこで | 何か |
| --- | --- | --- |
| キーボードの位置 | `look.focus`、`look.focused(i)` | 選んだ行の試す見本で、キーボードがいるボタン。ふつうは一覧の画面が輪を描く。自分で描く部品は `controls` の中で `Controls::draws_focus()` を呼ぶ（輪は描かれない） |
| 打った文字 | `look.text`、`look.caret`、`look.preedit`、`look.kana`、`look.typing`、`ShellPartsTryV1::text` | 文字を受けるボタンは `Controls::push_text(r)` で足す。Enter か押すと打てるようになり、文字・Backspace・Delete・←→・Home・End・日本語・Ctrl+V はシェルの 1 行の決まり（`settings::shell_text_edited`）で `text` に入る。Esc で打つのをやめ、Tab・↑↓ は打つのをやめて元の働き。打つ間は一覧の画面は輪を描かない。描くのは `field::Edit::of_look(look)` |
| 指の位置 | `look.pointer` | 試す見本の上にいるか、見本で押したままのとき、見本の左上からの位置。指が動いただけなら、そのセルだけが描き直される |
| 押した位置と時刻 | `look.grab`、`look.grab_ms` | 押したままの間、どこでいつ下りたか。引く操作は、引いている間を look で描く |
| 押したあとの結果 | `ShellPartsTryV1::pointer_down`、`pointer_up` | `press` が呼ばれるとき、指で押したなら下りた位置と上がった位置（見本の左上から）。キーで押したなら `None`。引く操作の結果はここから決める（例: `effects/grid_background.rs`） |

時間で状態が変わる見本（例: 動作中が 1.5 秒で完了になる）は、待っている間に `moving` を真にしなくてよい。一覧の画面は 160 ms 先の `moving` も見て、変わる前からコマを描き始める（`LOOK_AHEAD_MS`）。そのかわり、自分で変わる見本は、変わった時刻から 160 ms 以上 `moving` を真にする（ふつうは変わった先の状態の入る動きで足りる。例: `effects/text_reveal.rs`）。

試すセルを押すと動くのはそのセルだけ。状態のセルが流れ直すのは、行を見せ直したとき（セルを押す、Space、↑↓ で行を選ぶ）だけ。

「部品は描くだけ」との違い: 部品は押せるところの位置と、見本の筋書き（押すと見本がどうなるか）を持つ。これは一覧の画面で見本を動かすためで、本当の意味（押したら何が起きるか）は呼び手が決める。本当の呼び手は 3 章 1. の描き方を呼び、状態の変化を自分で決める。

## 8. 品質の基準（「完了」にしてよい条件）

- 止まっているときに完成して見える。全部の状態のセルが、動きを切っても意味が分かる。
- 押せるものは押すと目に見える結果がある（試すセル）。
- 動きは意味を持ち、`../motion.rs` の時間と曲線で動く。
- 文字は小さく密に。色はテーマの値だけで、4 つのプリセットすべてで読める。
- 日本語の文言が短く自然。見本の数と言葉が本当らしい。
- 共通の試験と、組の試験が通る。デスクトップで録画して、途中のコマを見た。

## 9. 試験の書き方

- 共通の試験（`tests/support/shell_parts_tests.rs`）は登録したすべての部品に自動でかかる: 項目表と `PARTS.md` の照らし合わせ、4 つのプリセット・全部の状態・いくつもの時刻・試す見本の押し方での「`r` の外に描かない」、止まっているときに何かが見えること、動きを切ると止まること、押せるところが `r` の中にあること、一覧の画面をセルごとに描き直した結果が全体を描き直した結果と 1 画素も違わないこと（組ごとに、行を選んだ後と、試すセルのボタンを 1 つずつ押した後の 2 秒を 16 ms ごとに。`the_<組>_parts_draw_again_cell_by_cell_frame_after_frame`）、部品の絵が録画の検出器の決まり（40 ms ごとに見て、変わって 3 回以内に元へ戻る）で blink にならないこと（`no_<組>_part_blinks_as_it_moves`。状態ごとと、試すセルのボタンを押す・もう一度押す）。この 2 種類は時間がかかるので `--ignored` で流す（動き方や一覧の画面の描き直しを変えたとき）。1 画素を超えるばねの行き過ぎや `ease_spring` の棒は、行って戻るのが設計どおりで、録画はこれも数える。後者の試験は、そういう動きを `SWINGS` の表に理由つきで 1 つずつ挙げる。表に無い行き来、表にあるのに行き来しなくなったもの、2 回以上の行き来は、どれも失敗にする。
- 組の試験は `tests/support/parts/<組>_tests.rs` に書く。使える手助け: `index_of(id)`、`probe(state, Some(since))`、`trying(tried, clock)`、`viewing_parts(layout, opened_ms)`、`choosing(layout, snap, id)`。公開の入口は `shell::shell_part_press`、`shell_part_try_state`、`shell_part_moving`、`shell_part_controls`、`shell_part_draw`。
- 走らせ方（broker 経由）:

```
out/broker/bin/kagiroi-broker --scope <scope> --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- cargo test --package displayos --test dawn_zero_contract_tests -- shell_parts
out/broker/bin/kagiroi-broker --scope <scope> --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- cargo test --package displayos --test dawn_zero_contract_tests -- parts_motion
```

## 10. 録画での確かめ方

1. `python3 -I -S scripts/kagiroi_dev_cycle.py desktop` でデスクトップを起動し、端末で `shell view parts`（またはパレット Ctrl+P で「部品の一覧」）。
2. ←→ で組を選び、↑↓ で部品を選ぶ。選んだ部品の動作中のセルは動き続ける。Space でその部品をもう一度、R で全部をもう一度。
3. 録画は `scripts/kagiroi_dawn_record.py record --script <台本.json> --out out/review/<名前>`。台本は `{"version":1,"steps":[{"op":"wait","ms":…},{"op":"text","text":"shell view parts\n"},{"op":"key","chord":["down"]},…]}`。報告の `blinks`（一瞬消えて戻った所）が 0 であること、動画の途中のコマでも状態の意味が正しく伝わることを、自分の目で確かめる。
4. 1 コマの時間は `shell fps` で見られる。写しと録画は開発の診断であり、合格の根拠にしない。

## 11. やってはいけないこと

- ほかの組のファイル、土台のファイル、`ui/shell` の共有のファイルを変える。
- 画面の大きさの固定値を書く。テーマにない色を書く。ぼかしを使う。
- 飾りの動き、待っている間ずっと動くもの、動いていないのに動いて見せる演出。
- `r` の外に描く。時計や全体の状態を部品の中で読む。
- `Cargo.lock` にない crate を足す。カーネル、ABI、`linux_compat` に触れる。
- 英語の文言、翻訳調の文言、絵文字。
