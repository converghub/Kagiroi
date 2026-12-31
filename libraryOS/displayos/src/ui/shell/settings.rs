//! The settings view: what the composition says, in sections, changed in
//! place. A change is in effect at once, on the whole desktop, and stays: the
//! caller keeps it for the next boot without being asked (`shell_store::keep`).
//! What changed since the view opened is counted, and one press puts all of it
//! back.
//!
//! This file is the model, and all of it pure functions, like the palette's: a
//! key or a press goes in with the composition and the pointer state, and the
//! composition and the state after it come out (`ShellOutcomeV1`). The values
//! the view edits are kept twice in its state, as they are now and as they
//! were when the view opened, so that it can count the changes, draw them and
//! put them back without the composition at hand.
//!
//! - `face.rs`: where everything stands (one plan, for the pointer and for the
//!   drawing) and how it is drawn.
//! - `stage.rs`: the live pictures: a desktop in each look, the sky in each
//!   light, the desk with its dock, the keyboard, the prompt.
//! - `world.rs`: the world in grains, for the clock.

extern crate alloc;

use core::fmt::{self, Write as _};

use super::aliases::{SHELL_ALIAS_SLOTS, ShellAliasV1, parse_shell_alias, write_shell_alias};
use super::app_dock::SHELL_DOCK_SIZES;
use super::apps::{SHELL_APP_SLOTS, ShellAppV1, parse_shell_app, write_shell_app};
use super::config::{
    SHELL_PANEL_KIND_COUNT, SHELL_PROMPT_NAME_BYTES, SHELL_TOOL_SLOTS, ShellAiV1, ShellConfigV1,
    ShellCursorV1, ShellFrameV1, ShellKeyboardV1, ShellLightV1, ShellPanelKindV1, ShellPanelSlotV1,
    ShellPromptTextV1, ShellPromptV1, ShellSideV1,
};
use super::custom::{
    SHELL_CUSTOM_PANELS, ShellCustomPanelV1, parse_shell_custom_panel, write_shell_custom_panel,
};
use super::dock_set::{SHELL_DOCK_GROW, ShellDockListV1, ShellDockSetV1, ShellDockShowV1};
use super::dots::ShellMarkV1;
use super::format::ShellText;
use super::home::ShellDockPlaceV1;
use super::input_line::ShellInputTextV1;
use super::motion;
use super::palette::{ShellFocusV1, ShellIoV1, ShellOutcomeV1};
use super::pointer::{ShellHitV1, ShellToolV1, ShellUiV1, ShellViewV1};
use super::snapshot::ShellSnapshotV1;
use super::theme::{
    ShellFontV1, ShellThemePresetV1, ShellThemeTokenV1, ShellThemeV1, ShellThemeValueV1,
};
use super::trial::ShellTrialV1;

mod face;
pub(super) mod stage;
pub(super) mod world;

pub(super) use face::{SHEET, chosen_rect, draw, hit};
pub use face::{shell_settings_dragged, shell_settings_in_view, shell_settings_wheel};

/// Bytes of what is typed to find a setting.
const QUERY_BYTES: usize = 48;
/// Bytes of a launch entry or a custom panel typed whole.
const DRAFT_BYTES: usize = 255;

/// What the view edits of the composition: everything a row shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellSettingsValuesV1 {
    theme: ShellThemeV1,
    light: ShellLightV1,
    mark: ShellMarkV1,
    motion: bool,
    prompt: ShellPromptV1,
    side: ShellSideV1,
    rail: bool,
    tools: [Option<ShellToolV1>; SHELL_TOOL_SLOTS],
    panels: [ShellPanelSlotV1; SHELL_PANEL_KIND_COUNT],
    keyboard: ShellKeyboardV1,
    utc_offset_min: i16,
    apps: [ShellAppV1; SHELL_APP_SLOTS],
    aliases: [ShellAliasV1; SHELL_ALIAS_SLOTS],
    custom: [ShellCustomPanelV1; SHELL_CUSTOM_PANELS],
    /// Goes with `custom`: which of them is only being tried out.
    trial: Option<ShellTrialV1>,
    ai: ShellAiV1,
    history: bool,
    toasts: bool,
    cursor: ShellCursorV1,
    cursor_blink: bool,
    frame: ShellFrameV1,
    dock: ShellDockSetV1,
}

impl ShellSettingsValuesV1 {
    pub fn of(cfg: &ShellConfigV1) -> Self {
        Self {
            theme: cfg.theme,
            light: cfg.light,
            mark: cfg.mark,
            motion: cfg.motion,
            prompt: cfg.prompt,
            side: cfg.side,
            rail: cfg.rail,
            tools: cfg.tools,
            panels: cfg.panels,
            keyboard: cfg.keyboard,
            utc_offset_min: cfg.utc_offset_min,
            apps: cfg.apps,
            aliases: cfg.aliases,
            custom: cfg.custom,
            trial: cfg.trial,
            ai: cfg.ai,
            history: cfg.history,
            toasts: cfg.toasts,
            cursor: cfg.cursor,
            cursor_blink: cfg.cursor_blink,
            frame: cfg.frame,
            dock: cfg.dock,
        }
    }

    /// `cfg` with these values: what the rest of it says stays.
    pub fn onto(&self, mut cfg: ShellConfigV1) -> ShellConfigV1 {
        cfg.theme = self.theme;
        cfg.light = self.light;
        cfg.mark = self.mark;
        cfg.motion = self.motion;
        cfg.prompt = self.prompt;
        cfg.side = self.side;
        cfg.rail = self.rail;
        cfg.history = self.history;
        cfg.toasts = self.toasts;
        cfg.cursor = self.cursor;
        cfg.cursor_blink = self.cursor_blink;
        cfg.frame = self.frame;
        cfg.dock = self.dock;
        cfg.tools = self.tools;
        cfg.panels = self.panels;
        cfg.keyboard = self.keyboard;
        cfg.utc_offset_min = self.utc_offset_min;
        cfg.apps = self.apps;
        cfg.aliases = self.aliases;
        cfg.custom = self.custom;
        cfg.trial = self.trial;
        cfg.ai = self.ai;
        cfg
    }

    fn panel_shown(&self, kind: ShellPanelKindV1) -> bool {
        self.panels
            .iter()
            .any(|slot| slot.kind == kind && slot.enabled)
    }
}

/// A part of the view, as its list at the left names it. Those that a person
/// comes for every day stand first; what follows is `is_deep`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ShellSettingsSectionV1 {
    #[default]
    Look,
    Light,
    Home,
    Clock,
    Keyboard,
    Terminal,
    Place,
    Panels,
    Custom,
    Apps,
    Aliases,
    Ai,
    Save,
}

impl ShellSettingsSectionV1 {
    pub const ALL: [Self; 13] = [
        Self::Look,
        Self::Light,
        Self::Home,
        Self::Clock,
        Self::Keyboard,
        Self::Terminal,
        Self::Place,
        Self::Panels,
        Self::Custom,
        Self::Apps,
        Self::Aliases,
        Self::Ai,
        Self::Save,
    ];

    /// Set once or never by most people: it stands under a line of its own.
    pub const fn is_deep(self) -> bool {
        !matches!(
            self,
            Self::Look | Self::Light | Self::Home | Self::Clock | Self::Keyboard
        )
    }

    pub const fn title(self) -> &'static str {
        match self {
            Self::Look => "見た目",
            Self::Light => "光と動き",
            Self::Home => "ホームとドック",
            Self::Clock => "日付と時刻",
            Self::Keyboard => "キーボード",
            Self::Terminal => "端末",
            Self::Place => "配置",
            Self::Panels => "パネル",
            Self::Custom => "自作パネル",
            Self::Apps => "起動項目",
            Self::Aliases => "コマンドの別名",
            Self::Ai => "外部AI",
            Self::Save => "元に戻す・初期化",
        }
    }

    const fn note(self) -> &'static str {
        match self {
            Self::Look => "窓やメニューの色と、文字の形と大きさ",
            Self::Light => "空と海を照らす光、上のバーの印、画面の動き",
            Self::Home => "ドックの出し方と場所。印はつかんで並べ替え、引き出して外せます",
            Self::Clock => "地図で、いる場所の近くを押してください",
            Self::Keyboard => "お使いのキーボードに近い絵のほうを選んでください",
            Self::Terminal => "入力の行の見え方と、カーソル、履歴",
            Self::Place => "画面の形が「端末とパネル」のときの、側列と上のバー",
            Self::Panels => "画面の形が「端末とパネル」のときに、側列へ出すパネル",
            Self::Custom => {
                "id のあとに「題名 | 名前: 値 | chart: 値」。Enter で決め、空にすると外れます"
            }
            Self::Apps => "id のあとに「題名 | コマンド」。検索から開けます。空にすると外れます",
            Self::Aliases => "名前のあとに、代わりに実行するコマンド。空にすると外れます",
            Self::Ai => {
                "Macにいる外部AIの様子の見せ方だけです。許すのも取り消すのも、Macの作業画面でします"
            }
            Self::Save => "困ったときに、ここから戻せます",
        }
    }

    pub const fn rows(self) -> &'static [ShellSettingV1] {
        use ShellSettingV1 as S;
        match self {
            Self::Look => &[S::Theme, S::Font, S::TextSize],
            Self::Light => &[S::Light, S::Mark, S::Motion, S::Toasts],
            Self::Home => &[
                S::DockShow,
                S::DockPlace,
                S::DockSize,
                S::DockGrow,
                S::DockBlocks,
                S::DockWhole,
                S::Frame,
            ],
            Self::Clock => &[S::Clock],
            Self::Keyboard => &[S::Keyboard],
            Self::Terminal => &[
                S::PromptName,
                S::PromptArrow,
                S::PromptStatus,
                S::PromptTime,
                S::Cursor,
                S::CursorBlink,
                S::History,
            ],
            Self::Place => &[
                S::Side,
                S::SideWidth,
                S::Rail,
                S::Tool(ShellToolV1::Light),
                S::Tool(ShellToolV1::Side),
                S::Tool(ShellToolV1::Edit),
                S::Tool(ShellToolV1::Motion),
                S::Tool(ShellToolV1::Theme),
                S::Tool(ShellToolV1::Palette),
            ],
            Self::Panels => &[
                S::Panel(ShellPanelKindV1::Start),
                S::Panel(ShellPanelKindV1::Windows),
                S::Panel(ShellPanelKindV1::Keys),
                S::Panel(ShellPanelKindV1::Services),
                S::Panel(ShellPanelKindV1::Frame),
                S::Panel(ShellPanelKindV1::Counters),
                S::Panel(ShellPanelKindV1::Leases),
                S::Panel(ShellPanelKindV1::Startup),
            ],
            Self::Custom => &[S::CustomPanel(0), S::CustomPanel(1), S::CustomPanel(2)],
            Self::Apps => &[
                S::App(0),
                S::App(1),
                S::App(2),
                S::App(3),
                S::App(4),
                S::App(5),
                S::App(6),
                S::App(7),
            ],
            Self::Aliases => &[
                S::Alias(0),
                S::Alias(1),
                S::Alias(2),
                S::Alias(3),
                S::Alias(4),
                S::Alias(5),
                S::Alias(6),
                S::Alias(7),
            ],
            Self::Ai => &[S::AiBadges, S::AiTerminal],
            Self::Save => &[S::Revert, S::Defaults, S::Save],
        }
    }

    const fn at(index: usize) -> Self {
        Self::ALL[if index < Self::ALL.len() {
            index
        } else {
            Self::ALL.len() - 1
        }]
    }

    fn index(self) -> usize {
        Self::ALL.iter().position(|s| *s == self).unwrap_or(0)
    }
}

/// One setting, as a row of the view shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellSettingV1 {
    Theme,
    Font,
    TextSize,
    Light,
    Mark,
    Motion,
    PromptName,
    PromptArrow,
    PromptStatus,
    PromptTime,
    /// The lines typed at the prompt are kept for the next boot.
    History,
    /// Notices stand on cards above the bottom bar too.
    Toasts,
    /// Which edge of the screen the dock stands at.
    DockPlace,
    DockSize,
    /// Signs grow under the pointer.
    DockGrow,
    /// Always there, there when the pointer comes to its edge, or never.
    DockShow,
    /// Each sign stands on a block of its own.
    DockBlocks,
    /// Put back what was taken off the dock, in the usual order.
    DockWhole,
    /// A home with a dock, or the bench with the terminal in the middle.
    Frame,
    Side,
    SideWidth,
    Rail,
    /// A button of the top bar, shown or not.
    Tool(ShellToolV1),
    /// A panel of the column, shown or not.
    Panel(ShellPanelKindV1),
    Keyboard,
    Clock,
    /// The shape of the terminal's caret.
    Cursor,
    /// Whether the terminal's caret blinks.
    CursorBlink,
    /// The seats of the external AIs in the top bar.
    AiBadges,
    /// What begins to wait for the owner is said in the terminal too.
    AiTerminal,
    /// A launch entry of the palette, by its slot.
    App(u8),
    /// A panel the user defines, by its slot.
    CustomPanel(u8),
    /// An alias of the shell, by its slot.
    Alias(u8),
    /// Write what is in effect, for the next boot.
    Save,
    /// Put back what was in effect when the view opened or was saved.
    Revert,
    /// Take the defaults of everything the view shows.
    Defaults,
}

/// How a row is changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellSettingKindV1 {
    /// One of a few values, stepped through with the arrows.
    Choice,
    /// On or off.
    Toggle,
    /// Typed, in effect as it is typed.
    Text,
    /// Typed whole, in effect when Enter takes it.
    Entry,
    /// Done when it is chosen.
    Action,
}

/// The arrows the prompt can end with, in the order they are stepped
/// through; the empty one leaves the arrow out.
const ARROWS: [&str; 7] = ["›", ">", "$", "»", "λ", "→", ""];

const SIDES: [ShellSideV1; 3] = [ShellSideV1::Right, ShellSideV1::Left, ShellSideV1::Hidden];

/// A setting that is a number: the least, the step and how many steps.
#[derive(Clone, Copy)]
struct Steps {
    least: i32,
    step: i32,
    count: usize,
}

impl ShellSettingV1 {
    pub const fn kind(self) -> ShellSettingKindV1 {
        match self {
            Self::Theme
            | Self::Font
            | Self::TextSize
            | Self::Light
            | Self::Mark
            | Self::PromptArrow
            | Self::Side
            | Self::SideWidth
            | Self::Keyboard
            | Self::Cursor
            | Self::DockShow
            | Self::DockPlace
            | Self::DockSize
            | Self::Frame
            | Self::Clock => ShellSettingKindV1::Choice,
            Self::Motion
            | Self::DockGrow
            | Self::DockBlocks
            | Self::PromptStatus
            | Self::PromptTime
            | Self::History
            | Self::Toasts
            | Self::CursorBlink
            | Self::Rail
            | Self::AiBadges
            | Self::AiTerminal
            | Self::Tool(_)
            | Self::Panel(_) => ShellSettingKindV1::Toggle,
            Self::PromptName => ShellSettingKindV1::Text,
            Self::App(_) | Self::CustomPanel(_) | Self::Alias(_) => ShellSettingKindV1::Entry,
            Self::DockWhole | Self::Save | Self::Revert | Self::Defaults => {
                ShellSettingKindV1::Action
            }
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Theme => "見た目",
            Self::Font => "書体",
            Self::TextSize => "文字の大きさ",
            Self::Light => "光",
            Self::Mark => "上のバーの印",
            Self::Motion => "なめらかに動かす",
            Self::PromptName => "行の先頭の名前",
            Self::PromptArrow => "名前のあとの矢印",
            Self::PromptStatus => "うまくいったかを出す",
            Self::PromptTime => "かかった時間を出す",
            Self::History => "打ったコマンドを次の起動にも残す",
            Self::Toasts => "知らせを画面の隅に出す",
            Self::DockPlace => "ドックの場所",
            Self::DockSize => "印の大きさ",
            Self::DockGrow => "近づくと大きくなる",
            Self::DockShow => "ドックの出し方",
            Self::DockBlocks => "印に台を付ける",
            Self::DockWhole => "外した印を戻す",
            Self::Frame => "画面の形",
            Self::Side => "側列の場所",
            Self::SideWidth => "側列の幅",
            Self::Rail => "左のレール",
            Self::Tool(tool) => match tool {
                ShellToolV1::Light => "光のボタン",
                ShellToolV1::Side => "側列のボタン",
                ShellToolV1::Edit => "パネルの編集のボタン",
                ShellToolV1::Motion => "動きのボタン",
                ShellToolV1::Theme => "見た目のボタン",
                ShellToolV1::Palette => "検索のボタン",
            },
            Self::Panel(kind) => match kind {
                ShellPanelKindV1::Start => "起動項目",
                ShellPanelKindV1::Windows => "窓",
                ShellPanelKindV1::Keys => "キー",
                ShellPanelKindV1::Services => "サービス",
                ShellPanelKindV1::Frame => "フレーム",
                ShellPanelKindV1::Counters => "主な数値",
                ShellPanelKindV1::Leases => "貸し出し",
                ShellPanelKindV1::Startup => "起動時間",
                ShellPanelKindV1::Custom(_) => "自作のパネル",
            },
            Self::Keyboard => "キーの並び",
            Self::Cursor => "カーソルの形",
            Self::CursorBlink => "カーソルを点滅させる",
            Self::Clock => "いる場所",
            Self::AiBadges => "上のバーに札を出す",
            Self::AiTerminal => "確認待ちを端末にも知らせる",
            Self::App(slot) => [
                "起動項目 1",
                "起動項目 2",
                "起動項目 3",
                "起動項目 4",
                "起動項目 5",
                "起動項目 6",
                "起動項目 7",
                "起動項目 8",
            ][usize::from(slot).min(7)],
            Self::CustomPanel(slot) => {
                ["自作パネル 1", "自作パネル 2", "自作パネル 3"][usize::from(slot).min(2)]
            }
            Self::Alias(slot) => [
                "別名 1", "別名 2", "別名 3", "別名 4", "別名 5", "別名 6", "別名 7", "別名 8",
            ][usize::from(slot).min(7)],
            Self::Save => "いまの状態をまとめて保存",
            Self::Revert => "この画面を開いたときに戻す",
            Self::Defaults => "はじめの設定に戻す",
        }
    }

    /// What there is to know before it is changed, in a line under its name.
    const fn note(self) -> &'static str {
        match self {
            Self::Motion => "切ると、値も窓もすぐに切り替わります",
            Self::Toasts => "切っても、知らせの一覧には残ります",
            Self::DockShow => "出さないときも、検索（Ctrl+P）からアプリを開けます",
            Self::DockWhole => "並び順も、はじめの形に戻ります",
            Self::Frame => "「端末とパネル」は、端末を真ん中に置く開発向けの形です",
            Self::Clock => "夏時間のある所では、季節が変わるときにここで選び直します",
            Self::Keyboard => "Enter が縦に長ければ JIS です",
            Self::PromptName => "空にもできます",
            Self::PromptStatus => "直前のコマンドの結果を、行の先頭に印で出します",
            Self::History => "↑ で呼び出せます",
            Self::Panel(kind) => match kind {
                ShellPanelKindV1::Start => "登録したコマンドと、最近のメモ",
                ShellPanelKindV1::Windows => "いま開いている窓",
                ShellPanelKindV1::Keys => "よく使うキー",
                ShellPanelKindV1::Services => "裏で動いている係の様子",
                ShellPanelKindV1::Frame => "画面を描く速さ",
                ShellPanelKindV1::Counters => "メモリと割り込みの数",
                ShellPanelKindV1::Leases => "機器を、どの係に渡しているか",
                ShellPanelKindV1::Startup => "起動のどこに時間がかかったか",
                ShellPanelKindV1::Custom(_) => "",
            },
            Self::AiTerminal => "あなたの返事を待っているときに、端末に一行出ます",
            Self::Save => "端末やプログラムで試した変更も、次の起動に残します",
            Self::Revert => "開いてから変えたことを、まとめて取り消します",
            Self::Defaults => "見た目もドックも、最初の形になります。Ctrl+Z で取り消せます",
            _ => "",
        }
    }

    /// What its button says: for a setting that is done, not set.
    const fn verb(self) -> &'static str {
        match self {
            Self::Save => "保存",
            Self::Defaults => "初期化",
            _ => "戻す",
        }
    }

    /// More words a person may look for it by, in small letters.
    const fn words(self) -> &'static str {
        match self {
            Self::Theme => {
                "テーマ 色 配色 ダーク ライト 黒 白 明るい 暗い 夜 墨 紙 くっきり 見やすい コントラスト dark light midnight graphite paper contrast"
            }
            Self::Font => "フォント 字体 文字の形 cantarell inter mono",
            Self::TextSize => "字の大きさ 拡大 縮小 大きく 小さく zoom size",
            Self::Light => {
                "背景 壁紙 空 海 夜明け オーロラ 残り火 色 差し色 アクセント wallpaper dawn aurora ember"
            }
            Self::Mark => "ロゴ しるし 地平線 陽炎 日の出 logo",
            Self::Motion => "動き アニメーション 酔う 止める animation",
            Self::Toasts => "通知 お知らせ 札 トースト notification",
            Self::DockShow => "自動 隠す 非表示 いつも 表示 dock hide",
            Self::DockPlace => "位置 左 右 下 縦 dock left right bottom",
            Self::DockSize => "ドック アイコン 大きさ サイズ dock size icon",
            Self::DockGrow => "ドック 拡大 マウス 虫眼鏡 dock magnification",
            Self::DockBlocks => "ドック アイコン 枠 背景 dock tile",
            Self::DockWhole => "ドック アイコン 消えた 復活 並び順 dock",
            Self::Frame => "デスクトップ ホーム ドック 端末 パネル レイアウト desktop layout",
            Self::Clock => {
                "時計 時刻 時間 時差 タイムゾーン 日付 日本時間 標準時 夏時間 time zone clock date"
            }
            Self::Keyboard => "配列 日本語キーボード 英語キーボード 記号 us jis layout",
            Self::PromptName | Self::PromptArrow => "プロンプト 端末 ターミナル prompt",
            Self::PromptStatus | Self::PromptTime => {
                "プロンプト 直前のコマンドの結果 時間 端末 ターミナル prompt"
            }
            Self::Cursor | Self::CursorBlink => "キャレット 端末 ターミナル caret",
            Self::History => "履歴 端末 ターミナル",
            Self::Side | Self::SideWidth => "パネル サイドバー 列 sidebar",
            Self::Rail => "列 サイドバー rail",
            Self::Tool(_) => "上のバーのボタン ツールバー toolbar",
            Self::Panel(_) => "パネル 側列 panel",
            Self::AiBadges | Self::AiTerminal => "claude codex 札",
            Self::App(_) => "アプリ コマンド 登録 ランチャー",
            Self::CustomPanel(_) => "パネル 作る",
            Self::Alias(_) => "エイリアス alias 短縮",
            Self::Save => "保存 セーブ save",
            Self::Revert => "取り消す 元に戻す undo",
            Self::Defaults => "リセット 初期化 工場出荷 既定 デフォルト reset default",
        }
    }

    /// The setting's name in the composition's text.
    pub const fn key(self) -> &'static str {
        match self {
            Self::Theme => "theme",
            Self::Font => "theme.font",
            Self::TextSize => "theme.font_scale",
            Self::Light => "light",
            Self::Mark => "mark",
            Self::Motion => "motion",
            Self::PromptName => "prompt.name",
            Self::PromptArrow => "prompt.arrow",
            Self::PromptStatus => "prompt.status",
            Self::PromptTime => "prompt.time",
            Self::History => "history",
            Self::Toasts => "toasts",
            Self::DockPlace => "dock.place",
            Self::DockSize => "dock.size",
            Self::DockGrow => "dock.grow",
            Self::DockShow => "dock.show",
            Self::DockBlocks => "dock.blocks",
            Self::DockWhole => "dock.off",
            Self::Frame => "frame",
            Self::Side => "side",
            Self::SideWidth => "theme.side_percent",
            Self::Rail => "rail",
            Self::Tool(_) => "tools",
            Self::Panel(_) => "panels",
            Self::Keyboard => "keyboard",
            Self::Cursor => "cursor",
            Self::CursorBlink => "cursor_blink",
            Self::Clock => "utc_offset",
            Self::AiBadges => "ai.badges",
            Self::AiTerminal => "ai.terminal",
            Self::App(_) => "app.<id>",
            Self::CustomPanel(_) => "custom.<id>",
            Self::Alias(_) => "alias.<name>",
            Self::Save => "shell save",
            Self::Revert => "shell undo",
            Self::Defaults => "shell reset",
        }
    }

    /// On or off, for a toggle.
    pub fn on(self, v: &ShellSettingsValuesV1) -> Option<bool> {
        match self {
            Self::Motion => Some(v.motion),
            Self::PromptStatus => Some(v.prompt.status),
            Self::PromptTime => Some(v.prompt.time),
            Self::Rail => Some(v.rail),
            Self::DockGrow => Some(v.dock.grow > 100),
            Self::DockBlocks => Some(v.dock.blocks),
            Self::History => Some(v.history),
            Self::Toasts => Some(v.toasts),
            Self::CursorBlink => Some(v.cursor_blink),
            Self::AiBadges => Some(v.ai.badges),
            Self::AiTerminal => Some(v.ai.terminal),
            Self::Tool(tool) => Some(v.tools.contains(&Some(tool))),
            Self::Panel(kind) => Some(v.panel_shown(kind)),
            _ => None,
        }
    }

    /// The value as the row shows it, for a choice or a text.
    pub(super) fn value(self, v: &ShellSettingsValuesV1) -> ShellText {
        let mut out = ShellText::EMPTY;
        match self {
            Self::Theme => {
                let _ = out.write_str(v.theme.preset.said());
            }
            Self::Font => {
                let _ = out.write_str(match v.theme.font {
                    ShellFontV1::Cantarell => "Cantarell",
                    ShellFontV1::Inter => "Inter",
                    ShellFontV1::Mono => "Mono",
                });
            }
            Self::TextSize => {
                let _ = write!(out, "{}%", v.theme.font_scale);
            }
            Self::Light => {
                let _ = out.write_str(v.light.said());
            }
            Self::Mark => {
                let _ = out.write_str(v.mark.said());
            }
            Self::PromptName | Self::PromptArrow => {
                let text = if self == Self::PromptName {
                    v.prompt.name.as_str()
                } else {
                    v.prompt.arrow.as_str()
                };
                let _ = out.write_str(if text.is_empty() {
                    "（なし）"
                } else {
                    text
                });
            }
            Self::Side => {
                let _ = out.write_str(match v.side {
                    ShellSideV1::Right => "右",
                    ShellSideV1::Left => "左",
                    ShellSideV1::Hidden => "隠す",
                });
            }
            Self::SideWidth => {
                let _ = write!(out, "{}%", v.theme.side_percent);
            }
            Self::DockShow => {
                let _ = out.write_str(v.dock.show.said());
            }
            Self::DockPlace => {
                let _ = out.write_str(v.dock.place.said());
            }
            Self::DockSize => {
                let _ = write!(out, "{}", v.dock.size);
            }
            Self::Frame => {
                let _ = out.write_str(v.frame.said());
            }
            Self::Cursor => {
                let _ = out.write_str(v.cursor.label());
            }
            Self::Keyboard => {
                let _ = out.write_str(v.keyboard.said());
            }
            Self::Clock => {
                if let Some(at) = world::of(v.utc_offset_min) {
                    return world::PLACES[at].label();
                }
                let _ = write!(
                    out,
                    "UTC{}",
                    super::format::offset(v.utc_offset_min).as_str()
                );
            }
            Self::App(_) | Self::CustomPanel(_) | Self::Alias(_) => match self.entry(v) {
                Some(text) => return text,
                None => {
                    let _ = out.write_str(match self {
                        Self::App(_) => "例: memo メモ | note list",
                        Self::Alias(_) => "例: ll fs ls",
                        _ => "例: mem メモリ | 不足: page_faults",
                    });
                }
            },
            _ => {}
        }
        out
    }

    /// The entry as its row shows it, cut to what a line holds. `None` for
    /// a free slot.
    fn entry(self, v: &ShellSettingsValuesV1) -> Option<ShellText> {
        let mut out = ShellText::EMPTY;
        self.write_entry(v, &mut out).map(|()| out)
    }

    /// Writes a launch entry or a custom panel as it is typed: its id, a
    /// blank and its definition. `None` for a free slot.
    fn write_entry(self, v: &ShellSettingsValuesV1, out: &mut impl fmt::Write) -> Option<()> {
        match self {
            Self::App(slot) => {
                let app = v.apps.get(usize::from(slot)).filter(|a| a.is_defined())?;
                let _ = write!(out, "{} ", app.id.as_str());
                let _ = write_shell_app(app, out);
            }
            Self::CustomPanel(slot) => {
                let panel = v.custom.get(usize::from(slot)).filter(|p| p.is_defined())?;
                let _ = write!(out, "{} ", panel.id.as_str());
                let _ = write_shell_custom_panel(panel, out);
            }
            Self::Alias(slot) => {
                let alias = v
                    .aliases
                    .get(usize::from(slot))
                    .filter(|a| a.is_defined())?;
                let _ = write!(out, "{} ", alias.name.as_str());
                let _ = write_shell_alias(alias, out);
            }
            _ => return None,
        }
        Some(())
    }

    /// The steps of a setting that is a number.
    const fn steps(self) -> Option<Steps> {
        let (least, step, count) = match self {
            Self::TextSize => (85, 5, 8),
            Self::SideWidth => (18, 2, 12),
            Self::DockSize => (38, 2, 20),
            _ => return None,
        };
        Some(Steps { least, step, count })
    }

    /// How many values a choice offers, in the order they are stepped
    /// through; 0 for a setting that is no choice.
    pub fn options(self) -> usize {
        match self {
            Self::Theme => ShellThemePresetV1::ALL.len(),
            Self::Font => ShellFontV1::ALL.len(),
            Self::Light => ShellLightV1::ALL.len(),
            Self::Mark => ShellMarkV1::ALL.len(),
            Self::PromptArrow => ARROWS.len(),
            Self::Side => SIDES.len(),
            Self::DockPlace => ShellDockPlaceV1::ALL.len(),
            Self::DockShow => ShellDockShowV1::ALL.len(),
            Self::Frame => ShellFrameV1::ALL.len(),
            Self::Keyboard => ShellKeyboardV1::ALL.len(),
            Self::Cursor => ShellCursorV1::ALL.len(),
            Self::Clock => world::PLACES.len(),
            _ => self.steps().map_or(0, |steps| steps.count),
        }
    }

    /// Which of its options `v` has. `None` for a value that is none of them
    /// (a light with colors of one's own, a number between two steps).
    pub fn option(self, v: &ShellSettingsValuesV1) -> Option<usize> {
        fn of<T: PartialEq>(all: &[T], now: T) -> Option<usize> {
            all.iter().position(|item| *item == now)
        }
        match self {
            Self::Theme => of(&ShellThemePresetV1::ALL, v.theme.preset),
            Self::Font => of(&ShellFontV1::ALL, v.theme.font),
            Self::Light => of(&ShellLightV1::ALL, v.light),
            Self::Mark => of(&ShellMarkV1::ALL, v.mark),
            Self::PromptArrow => of(&ARROWS, v.prompt.arrow.as_str()),
            Self::Side => of(&SIDES, v.side),
            Self::DockPlace => of(&ShellDockPlaceV1::ALL, v.dock.place),
            Self::DockShow => of(&ShellDockShowV1::ALL, v.dock.show),
            Self::Frame => of(&ShellFrameV1::ALL, v.frame),
            Self::Keyboard => of(&ShellKeyboardV1::ALL, v.keyboard),
            Self::Cursor => of(&ShellCursorV1::ALL, v.cursor),
            Self::Clock => world::of(v.utc_offset_min),
            _ => {
                let steps = self.steps()?;
                let over = self.number(v)? - steps.least;
                (over >= 0 && over % steps.step == 0)
                    .then_some((over / steps.step) as usize)
                    .filter(|at| *at < steps.count)
            }
        }
    }

    /// The value of a setting that is a number.
    fn number(self, v: &ShellSettingsValuesV1) -> Option<i32> {
        Some(i32::from(match self {
            Self::TextSize => v.theme.font_scale,
            Self::SideWidth => v.theme.side_percent,
            Self::DockSize => v.dock.size,
            _ => return None,
        }))
    }

    /// The value a number has at stop `at`.
    fn stop(self, at: usize) -> Option<ShellText> {
        let steps = self.steps().filter(|steps| at < steps.count)?;
        let number = steps.least + steps.step * at as i32;
        let unit = if self == Self::DockSize { "" } else { "%" };
        let mut out = ShellText::EMPTY;
        let _ = write!(out, "{number}{unit}");
        Some(out)
    }

    /// The words on an option of a choice that shows all of them side by
    /// side.
    fn option_label(self, at: usize) -> &'static str {
        match self {
            Self::Theme => ShellThemePresetV1::ALL[at].said(),
            Self::Font => ["Cantarell", "Inter", "Mono"][at],
            Self::Light => ShellLightV1::ALL[at].said(),
            Self::Mark => ShellMarkV1::ALL[at].said(),
            Self::PromptArrow => ["›", ">", "$", "»", "λ", "→", "なし"][at],
            Self::Side => ["右", "左", "隠す"][at],
            Self::DockPlace => ShellDockPlaceV1::ALL[at].said(),
            Self::DockShow => ["いつも", "端に寄せたら", "出さない"][at],
            Self::Frame => ShellFrameV1::ALL[at].said(),
            Self::Keyboard => ["US", "JIS"][at],
            Self::Cursor => ShellCursorV1::ALL[at].label(),
            _ => "",
        }
    }

    /// `cfg` with option `at` of this choice. `None` when it has none there,
    /// or the composition refuses it.
    pub fn picked(self, cfg: ShellConfigV1, at: usize) -> Option<ShellConfigV1> {
        if at >= self.options() {
            return None;
        }
        let dock = |dock: ShellDockSetV1| Some(cfg.with_dock(dock));
        match self {
            Self::Theme => Some(cfg.with_theme_kept(ShellThemePresetV1::ALL[at])),
            Self::Font => cfg.with_theme_token(
                ShellThemeTokenV1::font,
                ShellThemeValueV1::Font(ShellFontV1::ALL[at]),
            ),
            Self::Light => Some(cfg.with_light(ShellLightV1::ALL[at])),
            Self::Mark => Some(cfg.with_mark(ShellMarkV1::ALL[at])),
            Self::PromptArrow => cfg.with_prompt(ShellPromptV1 {
                arrow: ShellPromptTextV1::new(ARROWS[at])?,
                ..cfg.prompt
            }),
            Self::Side => Some(cfg.with_side(SIDES[at])),
            Self::DockPlace => dock(ShellDockSetV1 {
                place: ShellDockPlaceV1::ALL[at],
                ..cfg.dock
            }),
            Self::DockShow => dock(ShellDockSetV1 {
                show: ShellDockShowV1::ALL[at],
                ..cfg.dock
            }),
            Self::Frame => {
                let mut next = cfg;
                next.frame = ShellFrameV1::ALL[at];
                Some(next)
            }
            Self::Keyboard => Some(cfg.with_keyboard(ShellKeyboardV1::ALL[at])),
            Self::Cursor => Some(cfg.with_cursor(ShellCursorV1::ALL[at])),
            Self::Clock => cfg.with_utc_offset(world::PLACES[at].minutes),
            _ => {
                let steps = self.steps()?;
                let value = (steps.least + steps.step * at as i32) as u8;
                match self {
                    Self::TextSize => cfg.with_theme_token(
                        ShellThemeTokenV1::font_scale,
                        ShellThemeValueV1::Number(value),
                    ),
                    Self::SideWidth => cfg.with_theme_token(
                        ShellThemeTokenV1::side_percent,
                        ShellThemeValueV1::Number(value),
                    ),
                    _ => dock(ShellDockSetV1 {
                        size: value.clamp(*SHELL_DOCK_SIZES.start(), *SHELL_DOCK_SIZES.end()),
                        ..cfg.dock
                    }),
                }
            }
        }
    }

    /// `cfg` with this setting stepped once forward (`dir` 1) or back
    /// (`dir` -1): the next value of a choice, the other state of a toggle.
    /// `None` for a setting that does not step, or a value the composition
    /// refuses.
    pub fn stepped(self, cfg: ShellConfigV1, dir: i8) -> Option<ShellConfigV1> {
        let v = ShellSettingsValuesV1::of(&cfg);
        match self.kind() {
            ShellSettingKindV1::Toggle => self.turned(cfg),
            ShellSettingKindV1::Choice => {
                let count = self.options() as i32;
                // A number stops at its ends; the others go round.
                if let (Some(steps), Some(now)) = (self.steps(), self.number(&v)) {
                    let over = now - steps.least;
                    let at = if dir > 0 {
                        over.div_euclid(steps.step) + 1
                    } else {
                        (over - 1).div_euclid(steps.step)
                    };
                    return self.picked(cfg, at.clamp(0, count - 1) as usize);
                }
                let mut at = match self.option(&v) {
                    Some(at) => at as i32,
                    // Between two: on from the closest one on that side.
                    None if self == Self::Clock => {
                        let near = world::nearest(cfg.utc_offset_min);
                        let before = world::PLACES[near].minutes < cfg.utc_offset_min;
                        near as i32 - i32::from(before != (dir > 0)) * i32::from(dir)
                    }
                    None if dir > 0 => -1,
                    None => 0,
                };
                // One the composition cannot do with the rest is passed: the
                // prompt without its name needs its arrow.
                for _ in 0..count {
                    at = (at + i32::from(dir)).rem_euclid(count);
                    if let Some(next) = self
                        .picked(cfg, at as usize)
                        .filter(ShellConfigV1::is_valid)
                    {
                        return Some(next);
                    }
                }
                None
            }
            _ => None,
        }
    }

    /// `cfg` with this toggle in its other state.
    fn turned(self, cfg: ShellConfigV1) -> Option<ShellConfigV1> {
        let prompt = |prompt: ShellPromptV1| cfg.with_prompt(prompt);
        Some(match self {
            Self::Motion => cfg.with_motion(!cfg.motion),
            Self::PromptStatus => prompt(ShellPromptV1 {
                status: !cfg.prompt.status,
                ..cfg.prompt
            })?,
            Self::PromptTime => prompt(ShellPromptV1 {
                time: !cfg.prompt.time,
                ..cfg.prompt
            })?,
            Self::Rail => cfg.with_rail(!cfg.rail),
            Self::DockGrow => cfg.with_dock(ShellDockSetV1 {
                grow: if cfg.dock.grow > 100 {
                    100
                } else {
                    SHELL_DOCK_GROW
                },
                ..cfg.dock
            }),
            Self::DockBlocks => cfg.with_dock(ShellDockSetV1 {
                blocks: !cfg.dock.blocks,
                ..cfg.dock
            }),
            Self::History => cfg.with_history(!cfg.history),
            Self::Toasts => cfg.with_toasts(!cfg.toasts),
            Self::AiBadges => cfg.with_ai(ShellAiV1 {
                badges: !cfg.ai.badges,
                ..cfg.ai
            }),
            Self::AiTerminal => cfg.with_ai(ShellAiV1 {
                terminal: !cfg.ai.terminal,
                ..cfg.ai
            }),
            Self::Tool(tool) => cfg.with_tool(tool, !cfg.tools.contains(&Some(tool)))?,
            Self::Panel(kind) => {
                let shown = ShellSettingsValuesV1::of(&cfg).panel_shown(kind);
                cfg.with_panel_enabled(kind, !shown)
            }
            Self::CursorBlink => cfg.with_cursor_blink(!cfg.cursor_blink),
            _ => return None,
        })
    }

    /// `cfg` with this entry's slot taking `text` (`id definition`), or
    /// given up when `text` is empty; why not, when the composition
    /// cannot take it.
    fn entered(self, cfg: ShellConfigV1, text: &str) -> Result<ShellConfigV1, &'static str> {
        let v = ShellSettingsValuesV1::of(&cfg);
        let text = text.trim();
        let (id, definition) = text.split_once(' ').unwrap_or((text, ""));
        match self {
            Self::App(slot) => {
                let old = v.apps.get(usize::from(slot)).filter(|a| a.is_defined());
                let base = match old {
                    Some(app) if text.is_empty() || app.id.as_str() != id => {
                        cfg.without_app(app.id.as_str()).unwrap_or(cfg)
                    }
                    _ => cfg,
                };
                if text.is_empty() {
                    return Ok(base);
                }
                let app = parse_shell_app(id, definition.trim())?;
                base.with_app(app).ok_or("起動項目は 8 つまでです")
            }
            Self::CustomPanel(slot) => {
                if cfg
                    .trial
                    .is_some_and(|trial| trial.slot() == usize::from(slot))
                {
                    return Err(
                        "試している最中です。端末の shell custom keep か drop で決めてから直します",
                    );
                }
                let old = v.custom.get(usize::from(slot)).filter(|p| p.is_defined());
                let base = match old {
                    Some(panel) if text.is_empty() || panel.id.as_str() != id => {
                        cfg.without_custom(panel.id.as_str()).unwrap_or(cfg)
                    }
                    _ => cfg,
                };
                if text.is_empty() {
                    return Ok(base);
                }
                let mut panel = parse_shell_custom_panel(id, definition.trim())?;
                // The text says how the panel shows its program's numbers:
                // the program it runs stays the one it runs.
                if let Some(old) = old.filter(|old| old.program == panel.program) {
                    panel.code = old.code;
                }
                base.with_custom(panel)
                    .ok_or("その id は組み込みのパネルか、自作パネル 3 つが埋まっています")
            }
            Self::Alias(slot) => {
                let old = v.aliases.get(usize::from(slot)).filter(|a| a.is_defined());
                let base = match old {
                    Some(alias) if text.is_empty() || alias.name.as_str() != id => {
                        cfg.without_alias(alias.name.as_str()).unwrap_or(cfg)
                    }
                    _ => cfg,
                };
                if text.is_empty() {
                    return Ok(base);
                }
                // `ll=fs ls` as `alias` takes it, or `ll fs ls`.
                let (id, definition) = match text.split_once('=') {
                    Some((name, rest)) if !name.contains(' ') => (name, rest),
                    _ => (id, definition),
                };
                let alias = parse_shell_alias(id.trim(), definition.trim())?;
                base.with_alias(alias)
            }
            _ => Err("この項目は、ここでは入力できません"),
        }
    }

    /// Whether the row says something else in `a` than in `b`.
    fn differs(self, a: &ShellSettingsValuesV1, b: &ShellSettingsValuesV1) -> bool {
        self.on(a) != self.on(b) || self.value(a) != self.value(b)
    }

    /// An entry's place nothing is entered in.
    fn is_free(self, v: &ShellSettingsValuesV1) -> bool {
        self.kind() == ShellSettingKindV1::Entry && self.entry(v).is_none()
    }

    /// How well `query` (in small letters, without blanks around it) names
    /// this setting: 0 by its own name, 1 by another word for it, `None` not
    /// at all.
    fn named(self, query: &str) -> Option<u8> {
        if query.is_empty() {
            return None;
        }
        let small = |text: &str| text.to_ascii_lowercase();
        if small(self.label()).contains(query) {
            Some(0)
        } else if self.words().contains(query)
            || small(self.key()).contains(query)
            || (self == Self::Clock && world::named(query).is_some())
        {
            Some(1)
        } else {
            None
        }
    }
}

/// Every setting, section by section.
fn every() -> impl Iterator<Item = (ShellSettingsSectionV1, usize, ShellSettingV1)> {
    ShellSettingsSectionV1::ALL.into_iter().flat_map(|section| {
        section
            .rows()
            .iter()
            .enumerate()
            .map(move |(row, setting)| (section, row, *setting))
    })
}

/// The settings that differ between `a` and `b`.
fn changes(a: &ShellSettingsValuesV1, b: &ShellSettingsValuesV1) -> usize {
    every()
        .filter(|(_, _, setting)| setting.differs(a, b))
        .count()
}

/// The most rows a section has.
const ROWS_MAX: usize = 9;
/// How many settings the list shows that what is typed names.
const FOUND_MAX: usize = 9;

/// The open view: where the keyboard stands, what was typed, and the values
/// now and when it opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellSettingsV1 {
    pub section: ShellSettingsSectionV1,
    pub row: u8,
    /// It is open on a desk, where the keys do other things.
    desk: bool,
    now: ShellSettingsValuesV1,
    /// The values when the view opened: what "back" puts back and what
    /// changes are counted from.
    kept: ShellSettingsValuesV1,
    query: ShellInputTextV1<QUERY_BYTES>,
    /// The prompt's name is being typed; the name it had before.
    editing: Option<ShellPromptTextV1<SHELL_PROMPT_NAME_BYTES>>,
    /// A launch entry or a custom panel being typed whole: the text so far.
    draft: Option<ShellInputTextV1<DRAFT_BYTES>>,
    /// Why the last text Enter gave was not taken.
    refused: Option<&'static str>,
    /// What is composed and not typed yet.
    preedit: ShellInputTextV1<QUERY_BYTES>,
    /// Where the caret stands in the text being typed (the prompt's name or
    /// an entry), in characters from its start.
    caret: u8,
    /// The keyboard is what moves about: the row it stands on is marked. A
    /// press of the pointer needs no mark.
    keyed: bool,
    /// How far the page of the section is scrolled, in the shell's units.
    scroll: i16,
    /// Where the piece of each row stood when a value last changed, in 64ths
    /// of an option, and when that was (0: it stands where it belongs).
    from: [i16; ROWS_MAX],
    moved_ms: u64,
    /// The section shown before this one, and when this one came.
    before: ShellSettingsSectionV1,
    came_ms: u64,
}

impl ShellSettingsV1 {
    /// The view as it opens on `cfg`.
    pub fn open(cfg: &ShellConfigV1) -> Self {
        let values = ShellSettingsValuesV1::of(cfg);
        Self {
            section: ShellSettingsSectionV1::Look,
            row: 0,
            desk: false,
            now: values,
            kept: values,
            query: ShellInputTextV1::EMPTY,
            editing: None,
            draft: None,
            refused: None,
            preedit: ShellInputTextV1::EMPTY,
            caret: 0,
            keyed: false,
            scroll: 0,
            from: [0; ROWS_MAX],
            moved_ms: 0,
            before: ShellSettingsSectionV1::Look,
            came_ms: 0,
        }
    }

    /// Where the caret stands in the text being typed, in characters.
    pub fn caret(&self) -> usize {
        usize::from(self.caret)
    }

    /// Settings that changed since the view opened.
    pub fn changed(&self) -> usize {
        changes(&self.now, &self.kept)
    }

    pub fn setting(&self) -> ShellSettingV1 {
        let rows = self.section.rows();
        rows[usize::from(self.row).min(rows.len() - 1)]
    }

    pub fn is_editing(&self) -> bool {
        self.editing.is_some() || self.draft.is_some()
    }

    /// The text of the entry being typed whole, while it is.
    pub fn draft(&self) -> Option<&str> {
        self.draft.as_ref().map(|draft| draft.as_str())
    }

    /// Why the last entry Enter gave was not taken.
    pub fn refused(&self) -> Option<&'static str> {
        self.refused
    }

    pub fn query(&self) -> &str {
        self.query.as_str()
    }

    /// The same view with `text` composed and not typed yet.
    pub fn with_preedit(mut self, text: &[char]) -> Self {
        self.preedit = ShellInputTextV1::new(text.iter().copied());
        self
    }

    /// The same view turned to `section`, with nothing typed to find another.
    pub fn turned_to(self, section: ShellSettingsSectionV1) -> Self {
        Self {
            query: ShellInputTextV1::EMPTY,
            ..self.at(section, 0)
        }
    }

    /// Whether a row is on its page: of the entries (launch entries, custom
    /// panels, other names of commands) those there are, and the first free
    /// place, to add one.
    pub fn shows(&self, section: ShellSettingsSectionV1, row: usize) -> bool {
        let rows = section.rows();
        let free = |setting: &ShellSettingV1| setting.is_free(&self.now);
        rows.get(row)
            .is_some_and(|setting| !free(setting) || rows.iter().position(free) == Some(row))
    }

    fn at(mut self, section: ShellSettingsSectionV1, row: usize) -> Self {
        if self.section != section {
            self.scroll = 0;
        }
        self.section = section;
        self.row = row.min(section.rows().len() - 1) as u8;
        self
    }

    /// The next row (`dir` 1) or the one before, into the next or the
    /// previous section at either end.
    fn moved(self, dir: i8) -> Self {
        let mut next = self.stepped(dir);
        while !next.shows(next.section, usize::from(next.row)) {
            next = next.stepped(dir);
        }
        next
    }

    fn stepped(self, dir: i8) -> Self {
        let rows = self.section.rows().len() as i32;
        let row = i32::from(self.row) + i32::from(dir);
        let at = self.section.index() as i32;
        let sections = ShellSettingsSectionV1::ALL.len() as i32;
        if row < 0 {
            let section = ShellSettingsSectionV1::at((at - 1).rem_euclid(sections) as usize);
            self.at(section, section.rows().len() - 1)
        } else if row >= rows {
            self.at(
                ShellSettingsSectionV1::at((at + 1).rem_euclid(sections) as usize),
                0,
            )
        } else {
            self.at(self.section, row as usize)
        }
    }

    /// The settings that what was typed names, those it names best first.
    pub fn found(&self) -> alloc::vec::Vec<(ShellSettingsSectionV1, usize, ShellSettingV1)> {
        let query = self.query.as_str().trim().to_ascii_lowercase();
        let named = |rank: u8| {
            let query = &query;
            every().filter(move |(section, row, setting)| {
                setting.named(query) == Some(rank) && self.shows(*section, *row)
            })
        };
        named(0).chain(named(1)).take(FOUND_MAX).collect()
    }

    /// Stands on the first setting that what was typed names, when there is
    /// one.
    fn stands_on_found(self) -> Self {
        match self.found().first() {
            Some((section, row, _)) => self.at(*section, *row),
            None => self,
        }
    }

    /// The same view with `edit` done to what is typed to find a setting.
    fn finding(mut self, edit: impl FnOnce(&mut alloc::string::String)) -> Self {
        let mut query = alloc::string::String::from(self.query.as_str());
        edit(&mut query);
        self.query = ShellInputTextV1::new(query.chars());
        self.keyed = false;
        self.stands_on_found()
    }

    /// Whether what was typed names no setting.
    pub fn not_found(&self) -> bool {
        !self.query.as_str().trim().is_empty() && self.found().is_empty()
    }

    /// Where the piece of a row belongs: 0 or 1 for a switch, the place of
    /// the option for a choice (between two for a number between two), the
    /// hours from UTC for the clock.
    fn goal(&self, row: usize) -> f32 {
        let Some(setting) = self.section.rows().get(row).copied() else {
            return 0.0;
        };
        let v = &self.now;
        if setting == ShellSettingV1::Clock {
            return f32::from(v.utc_offset_min) / 60.0;
        }
        if let Some(on) = setting.on(v) {
            return if on { 1.0 } else { 0.0 };
        }
        if let (Some(steps), Some(now)) = (setting.steps(), setting.number(v)) {
            let most = steps.count as f32 - 1.0;
            return ((now - steps.least) as f32 / steps.step as f32).clamp(0.0, most);
        }
        // A light of one's own stands behind those the shell ships with.
        let own = if setting == ShellSettingV1::Light {
            setting.options()
        } else {
            0
        };
        setting.option(v).unwrap_or(own) as f32
    }

    /// How far the pieces have gone over since a value last changed.
    fn gone(&self, now_ms: u64) -> f32 {
        if now_ms == 0 || self.moved_ms == 0 {
            return 1.0;
        }
        let since = now_ms.saturating_sub(self.moved_ms);
        motion::ease_out(motion::progress(since, motion::MOVE_MS))
    }

    /// Where the piece of a row is drawn at `now_ms` (0 with motion off): on
    /// its way there for a moment after a change.
    fn stands(&self, row: usize, now_ms: u64) -> f32 {
        let goal = self.goal(row);
        let t = self.gone(now_ms);
        if t >= 1.0 || row >= ROWS_MAX {
            return goal;
        }
        let from = f32::from(self.from[row]) / 64.0;
        from + (goal - from) * t
    }
}

/// Notes in `ui` where the pieces of the settings view stood in `before`, and
/// that they go over from there at `now_ms`, when a value changed or another
/// section came. What the pointer draws along itself is where it is drawn to.
pub fn shell_settings_chosen(before: &ShellUiV1, ui: &mut ShellUiV1, now_ms: u64) {
    let (Some(was), Some(is)) = (before.settings, ui.settings.as_mut()) else {
        return;
    };
    let now_ms = now_ms.max(1);
    if was.section != is.section {
        (is.before, is.came_ms, is.moved_ms) = (was.section, now_ms, 0);
        return;
    }
    let rows = is.section.rows().len().min(ROWS_MAX);
    if (0..rows).all(|row| was.goal(row) == is.goal(row)) {
        return;
    }
    let drawn_along = match ui.pressed {
        ShellHitV1::SettingsPick(row, _) => is
            .section
            .rows()
            .get(usize::from(row))
            .is_some_and(|setting| face::follows(*setting)),
        _ => false,
    };
    if drawn_along {
        is.moved_ms = 0;
        return;
    }
    for row in 0..rows {
        let stood = was.stands(row, now_ms) * 64.0;
        is.from[row] = libm::roundf(stood.clamp(-32_000.0, 32_000.0)) as i16;
    }
    is.moved_ms = now_ms;
}

/// True while a piece of the settings view is on its way: it is drawn every
/// frame then.
pub fn shell_settings_moving(snap: &ShellSnapshotV1) -> bool {
    /// Past the end of a motion one frame more shows it at rest.
    const SETTLE_MS: u64 = 34;
    if snap.anim_ms == 0 || snap.ui.view != ShellViewV1::Settings {
        return false;
    }
    let runs = |since: u64, length: u64| {
        since != 0 && snap.anim_ms.saturating_sub(since) < length + SETTLE_MS
    };
    snap.ui.settings.is_some_and(|open| {
        runs(open.moved_ms, motion::MOVE_MS) || runs(open.came_ms, motion::SHOW_MS)
    })
}

/// A key as the settings view understands it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellSettingsKeyV1 {
    Char(char),
    Backspace,
    /// Takes the character after the caret.
    Delete,
    /// The caret to the start of the text being typed, or to its end.
    Home,
    End,
    Up,
    Down,
    Left,
    Right,
    Enter,
    Esc,
    /// The next section, or the one before.
    Tab,
    BackTab,
    /// Ctrl+S.
    Save,
    /// Ctrl+Z, and Ctrl+Shift+Z.
    Undo,
    Redo,
}

/// A button of the view itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellSettingsButtonV1 {
    /// Put back what was in effect when the view opened.
    Revert,
    /// Let go of what was typed to find a setting.
    Clear,
}

/// The pointer state with the settings view's state following what the
/// work area shows: opened on `cfg` when the view is shown and had none,
/// its values brought up to `cfg` while it stays, given up when another
/// view is shown.
pub fn shell_settings_opened(cfg: &ShellConfigV1, mut ui: ShellUiV1) -> ShellUiV1 {
    ui.settings = match (ui.view, ui.settings) {
        (ShellViewV1::Settings, None) => Some(ShellSettingsV1 {
            desk: ui.desk,
            ..ShellSettingsV1::open(cfg)
        }),
        (ShellViewV1::Settings, Some(mut open)) => {
            open.now = ShellSettingsValuesV1::of(cfg);
            open.desk = ui.desk;
            Some(open)
        }
        _ => None,
    };
    ui
}

/// The outcome of a change of the composition from the view: in effect at
/// once, and the view's values with it.
fn changed(cfg: ShellConfigV1, ui: ShellUiV1, next: Option<ShellConfigV1>) -> ShellOutcomeV1 {
    let next = next.filter(ShellConfigV1::is_valid).unwrap_or(cfg);
    ShellOutcomeV1::of(next, shell_settings_opened(&next, ui))
}

/// The dock itself changed how it is set: that is none of the changes the
/// view would put back.
pub fn shell_settings_dock_kept(mut ui: ShellUiV1, dock: ShellDockSetV1) -> ShellUiV1 {
    if let Some(open) = ui.settings.as_mut() {
        open.now.dock = dock;
        open.kept.dock = dock;
    }
    ui
}

/// Saves all of what is in effect, with what was only tried: from now on the
/// changes are counted from it.
fn saved(cfg: ShellConfigV1, mut ui: ShellUiV1) -> ShellOutcomeV1 {
    if let Some(open) = ui.settings.as_mut() {
        open.kept = ShellSettingsValuesV1::of(&cfg);
    }
    ShellOutcomeV1 {
        io: Some(ShellIoV1::Save),
        ..ShellOutcomeV1::of(cfg, ui)
    }
}

/// Puts back what was in effect when the view opened.
fn reverted(cfg: ShellConfigV1, ui: ShellUiV1) -> ShellOutcomeV1 {
    let back = ui.settings.map(|open| open.kept.onto(cfg));
    changed(cfg, ui, back)
}

/// Leaves the view for `to`. What was changed is kept already.
pub fn shell_settings_leave(
    cfg: ShellConfigV1,
    mut ui: ShellUiV1,
    to: ShellViewV1,
) -> ShellOutcomeV1 {
    ui.view = to;
    if to != ShellViewV1::Settings {
        ui.settings = None;
    }
    ShellOutcomeV1 {
        focus: matches!(to, ShellViewV1::Terminal | ShellViewV1::Home)
            .then_some(ShellFocusV1::Terminal),
        ..ShellOutcomeV1::of(cfg, ui)
    }
}

/// Does what the setting the keyboard stands on does when it is chosen:
/// a toggle turns, a choice steps on, a text starts being typed, an action
/// runs.
fn chosen(cfg: ShellConfigV1, mut ui: ShellUiV1) -> ShellOutcomeV1 {
    let Some(open) = ui.settings.as_mut() else {
        return ShellOutcomeV1::of(cfg, ui);
    };
    let setting = open.setting();
    match setting.kind() {
        ShellSettingKindV1::Choice | ShellSettingKindV1::Toggle => {
            changed(cfg, ui, setting.stepped(cfg, 1))
        }
        ShellSettingKindV1::Text => {
            open.editing = Some(cfg.prompt.name);
            open.caret = cfg
                .prompt
                .name
                .as_str()
                .chars()
                .count()
                .min(u8::MAX as usize) as u8;
            ShellOutcomeV1::of(cfg, ui)
        }
        ShellSettingKindV1::Entry => {
            // The whole of it, not what the row has room for: what is left
            // out here would be gone once Enter takes the line.
            let mut now = alloc::string::String::new();
            let _ = setting.write_entry(&open.now, &mut now);
            if now.len() > DRAFT_BYTES {
                open.refused =
                    Some("ここで直すには長すぎます。端末の shell コマンドで直してください");
                return ShellOutcomeV1::of(cfg, ui);
            }
            let draft = ShellInputTextV1::new(now.chars());
            open.caret = draft.as_str().chars().count().min(u8::MAX as usize) as u8;
            open.draft = Some(draft);
            open.refused = None;
            ShellOutcomeV1::of(cfg, ui)
        }
        ShellSettingKindV1::Action => match setting {
            ShellSettingV1::Save => saved(cfg, ui),
            ShellSettingV1::Revert => reverted(cfg, ui),
            ShellSettingV1::DockWhole => {
                let whole = ShellDockSetV1 {
                    order: ShellDockListV1::EMPTY,
                    off: ShellDockListV1::EMPTY,
                    ..cfg.dock
                };
                changed(cfg, ui, Some(cfg.with_dock(whole)))
            }
            _ => {
                let defaults = ShellSettingsValuesV1::of(&ShellConfigV1::DEFAULT).onto(cfg);
                changed(cfg, ui, Some(defaults))
            }
        },
    }
}

/// `text` with the caret at `caret` (in characters) after `key`, by the
/// rules of the terminal's line (`shell/line_edit.rs`): a character goes
/// in at the caret, which ends up behind it; Backspace takes the one before
/// it and Delete the one after; the arrows, Home and End move it. `None`
/// for a key that does not edit text.
pub fn shell_text_edited(
    text: &str,
    caret: usize,
    key: ShellSettingsKeyV1,
) -> Option<(alloc::string::String, usize)> {
    use ShellSettingsKeyV1 as K;
    let mut chars: alloc::vec::Vec<char> = text.chars().collect();
    let caret = caret.min(chars.len());
    let at = match key {
        K::Char(ch) if !ch.is_control() => {
            chars.insert(caret, ch);
            caret + 1
        }
        K::Backspace if caret > 0 => {
            chars.remove(caret - 1);
            caret - 1
        }
        K::Backspace => caret,
        K::Delete => {
            if caret < chars.len() {
                chars.remove(caret);
            }
            caret
        }
        K::Left => caret.saturating_sub(1),
        K::Right => (caret + 1).min(chars.len()),
        K::Home => 0,
        K::End => chars.len(),
        _ => return None,
    };
    Some((chars.into_iter().collect(), at))
}

/// The prompt's name after `key` at the caret: in effect at once. A name
/// the composition does not take leaves everything as it was.
fn typed(cfg: ShellConfigV1, ui: ShellUiV1, key: ShellSettingsKeyV1) -> ShellOutcomeV1 {
    let Some(open) = ui.settings else {
        return ShellOutcomeV1::of(cfg, ui);
    };
    let Some((name, caret)) = shell_text_edited(cfg.prompt.name.as_str(), open.caret(), key) else {
        return ShellOutcomeV1::of(cfg, ui);
    };
    // Blanks at the start do not count: the caret moves with the text.
    let trimmed = name.trim_start();
    let cut = name.chars().count() - trimmed.chars().count();
    let Some(next) = ShellPromptTextV1::new(trimmed)
        .and_then(|name| cfg.with_prompt(ShellPromptV1 { name, ..cfg.prompt }))
    else {
        return ShellOutcomeV1::of(cfg, ui);
    };
    let mut ui = ui;
    if let Some(open) = ui.settings.as_mut() {
        open.caret = caret.saturating_sub(cut).min(u8::MAX as usize) as u8;
    }
    changed(cfg, ui, Some(next))
}

/// What a key does in the open settings view.
pub fn shell_settings_key(
    cfg: ShellConfigV1,
    ui: ShellUiV1,
    key: ShellSettingsKeyV1,
) -> ShellOutcomeV1 {
    use ShellSettingsKeyV1 as K;
    let ui = shell_settings_opened(&cfg, ui);
    let Some(open) = ui.settings else {
        return ShellOutcomeV1::of(cfg, ui);
    };
    let with = |mut ui: ShellUiV1, open: ShellSettingsV1| {
        ui.settings = Some(open);
        ShellOutcomeV1::of(cfg, ui)
    };
    // Typing an entry whole: nothing is in effect until Enter takes it; Esc
    // or moving away lets it go.
    if let Some(draft) = open.draft {
        let mut open = open;
        let text = alloc::string::String::from(draft.as_str());
        if let Some((edited, caret)) = shell_text_edited(&text, open.caret(), key) {
            let kept = ShellInputTextV1::new(edited.chars());
            // A text past the room keeps what fits; the caret stays in it.
            let len = kept.as_str().chars().count();
            open.caret = caret.min(len).min(u8::MAX as usize) as u8;
            if kept.as_str() != text {
                open.refused = None;
            }
            open.draft = Some(kept);
            return with(ui, open);
        }
        return match key {
            K::Enter => match open.setting().entered(cfg, &text) {
                Ok(next) => {
                    open.draft = None;
                    open.refused = None;
                    let mut ui = ui;
                    ui.settings = Some(open);
                    changed(cfg, ui, Some(next))
                }
                Err(why) => {
                    open.refused = Some(why);
                    with(ui, open)
                }
            },
            K::Esc | K::Up | K::Down | K::Tab | K::BackTab => {
                open.draft = None;
                open.refused = None;
                let moved = match key {
                    K::Up => open.moved(-1),
                    K::Down => open.moved(1),
                    _ => open,
                };
                with(ui, moved)
            }
            _ => ShellOutcomeV1::of(cfg, ui),
        };
    }
    // Typing the prompt's name: what is typed goes into it, in effect at
    // once; Enter keeps it and Esc puts the name back as it was.
    if let Some(before) = open.editing {
        let mut done = open;
        done.editing = None;
        return match key {
            K::Char(_) | K::Backspace | K::Delete | K::Left | K::Right | K::Home | K::End => {
                typed(cfg, ui, key)
            }
            K::Enter => with(ui, done),
            K::Esc => {
                let back = cfg.with_prompt(ShellPromptV1 {
                    name: before,
                    ..cfg.prompt
                });
                let mut ui = ui;
                ui.settings = Some(done);
                changed(cfg, ui, back)
            }
            K::Save => saved(cfg, with(ui, done).ui),
            K::Undo | K::Redo => ShellOutcomeV1::of(cfg, ui),
            K::Up | K::Down | K::Tab | K::BackTab => {
                let moved = match key {
                    K::Up => done.moved(-1),
                    K::Down => done.moved(1),
                    K::Tab => done.at(ShellSettingsSectionV1::at(done.section.index() + 1), 0),
                    _ => done.at(
                        ShellSettingsSectionV1::at(done.section.index().saturating_sub(1)),
                        0,
                    ),
                };
                with(ui, moved)
            }
        };
    }
    // While something is typed to find a setting, the list shows what it
    // names: the arrows go through it and Enter takes the one they stand on.
    if !open.query.is_empty() {
        let found = open.found();
        let at = found
            .iter()
            .position(|(section, row, _)| *section == open.section && *row == usize::from(open.row))
            .unwrap_or(0);
        let to = match key {
            K::Up => Some(at.saturating_sub(1)),
            K::Down => Some((at + 1).min(found.len().saturating_sub(1))),
            _ => None,
        };
        if let Some(to) = to {
            return match found.get(to) {
                Some((section, row, _)) => with(ui, open.at(*section, *row)),
                None => with(ui, open),
            };
        }
        if key == K::Enter && !found.is_empty() {
            let mut open = open;
            open.query = ShellInputTextV1::EMPTY;
            open.keyed = true;
            return with(ui, open);
        }
    }
    // From here on the keyboard is at work in the page.
    let mut ui = ui;
    let marked = !matches!(
        key,
        K::Char(_)
            | K::Backspace
            | K::Delete
            | K::Home
            | K::End
            | K::Save
            | K::Undo
            | K::Redo
            | K::Esc
    ) || (key == K::Char(' ') && open.query.is_empty());
    let mut open = open;
    let first = marked && !open.keyed && open.query.is_empty();
    open.keyed |= marked;
    ui.settings = Some(open);
    // The first arrow only shows where the keyboard stands.
    if first && matches!(key, K::Up | K::Down) {
        return ShellOutcomeV1::of(cfg, ui);
    }
    match key {
        K::Up => with(ui, open.moved(-1)),
        K::Down => with(ui, open.moved(1)),
        K::Tab => {
            let next = (open.section.index() + 1) % ShellSettingsSectionV1::ALL.len();
            with(ui, open.turned_to(ShellSettingsSectionV1::at(next)))
        }
        K::BackTab => {
            let n = ShellSettingsSectionV1::ALL.len();
            let next = (open.section.index() + n - 1) % n;
            with(ui, open.turned_to(ShellSettingsSectionV1::at(next)))
        }
        K::Left | K::Right => {
            let setting = open.setting();
            match setting.kind() {
                ShellSettingKindV1::Choice => {
                    let dir = if key == K::Left { -1 } else { 1 };
                    changed(cfg, ui, setting.stepped(cfg, dir))
                }
                // Left is off and right is on, as the knob stands.
                ShellSettingKindV1::Toggle => {
                    if setting.on(&open.now) == Some(key == K::Right) {
                        ShellOutcomeV1::of(cfg, ui)
                    } else {
                        changed(cfg, ui, setting.stepped(cfg, 1))
                    }
                }
                ShellSettingKindV1::Text | ShellSettingKindV1::Entry if key == K::Right => {
                    chosen(cfg, ui)
                }
                _ => ShellOutcomeV1::of(cfg, ui),
            }
        }
        K::Enter => chosen(cfg, ui),
        K::Char(' ') if open.query.is_empty() => chosen(cfg, ui),
        K::Save => saved(cfg, ui),
        K::Undo | K::Redo => ShellOutcomeV1 {
            io: Some(if key == K::Undo {
                ShellIoV1::Undo
            } else {
                ShellIoV1::Redo
            }),
            ..ShellOutcomeV1::of(cfg, ui)
        },
        // Esc first lets go of what was typed to find a setting, then
        // leaves the view.
        K::Esc if !open.query.is_empty() => {
            open.query = ShellInputTextV1::EMPTY;
            with(ui, open)
        }
        K::Esc => shell_settings_leave(cfg, ui, ui.stage()),
        // Anything typed finds a setting by its name.
        K::Char(ch) if !ch.is_control() => with(ui, open.finding(|query| query.push(ch))),
        K::Backspace => with(
            ui,
            open.finding(|query| {
                query.pop();
            }),
        ),
        K::Char(_) | K::Delete | K::Home | K::End => ShellOutcomeV1::of(cfg, ui),
    }
}

/// What a press that was let go on a part of the view does.
pub(super) fn released(cfg: ShellConfigV1, ui: ShellUiV1, hit: ShellHitV1) -> ShellOutcomeV1 {
    let ui = shell_settings_opened(&cfg, ui);
    let Some(mut open) = ui.settings else {
        return ShellOutcomeV1::of(cfg, ui);
    };
    // A press lets go of what was being typed into a row.
    open.editing = None;
    open.draft = None;
    open.refused = None;
    open.keyed = false;
    let mut ui = ui;
    let mut standing = |open: ShellSettingsV1| {
        ui.settings = Some(open);
        ui
    };
    match hit {
        ShellHitV1::SettingsButton(ShellSettingsButtonV1::Revert) => {
            let ui = standing(open);
            reverted(cfg, ui)
        }
        ShellHitV1::SettingsButton(ShellSettingsButtonV1::Clear) => {
            open.query = ShellInputTextV1::EMPTY;
            ShellOutcomeV1::of(cfg, standing(open))
        }
        ShellHitV1::SettingsSection(at) => {
            let to = ShellSettingsSectionV1::at(usize::from(at));
            ShellOutcomeV1::of(cfg, standing(open.turned_to(to)))
        }
        ShellHitV1::SettingsFound(at) => {
            if let Some((section, row, _)) = open.found().get(usize::from(at)) {
                open = open.at(*section, *row);
                open.query = ShellInputTextV1::EMPTY;
                // Marked, so that it is seen among the others.
                open.keyed = true;
            }
            ShellOutcomeV1::of(cfg, standing(open))
        }
        ShellHitV1::SettingsRow(row) => {
            let open = open.at(open.section, usize::from(row));
            let ui = standing(open);
            match open.setting().kind() {
                // A press beside a choice, or beside the button of an
                // action, only stands on it.
                ShellSettingKindV1::Choice | ShellSettingKindV1::Action => {
                    ShellOutcomeV1::of(cfg, ui)
                }
                _ => chosen(cfg, ui),
            }
        }
        ShellHitV1::SettingsPick(row, option) => {
            let open = open.at(open.section, usize::from(row));
            let ui = standing(open);
            let setting = open.setting();
            match setting.kind() {
                ShellSettingKindV1::Choice => {
                    changed(cfg, ui, setting.picked(cfg, usize::from(option)))
                }
                _ => chosen(cfg, ui),
            }
        }
        ShellHitV1::SettingsStep(row, forward) => {
            let open = open.at(open.section, usize::from(row));
            let ui = standing(open);
            changed(
                cfg,
                ui,
                open.setting().stepped(cfg, if forward { 1 } else { -1 }),
            )
        }
        _ => ShellOutcomeV1::of(cfg, standing(open)),
    }
}

/// Whether letting go over `hit` takes what was pressed: the same part, or
/// another stop of the same number.
pub(super) fn takes(ui: &ShellUiV1, pressed: ShellHitV1, hit: ShellHitV1) -> bool {
    match (pressed, hit) {
        (ShellHitV1::SettingsPick(from, _), ShellHitV1::SettingsPick(to, _)) if pressed != hit => {
            from == to
                && ui.settings.is_some_and(|open| {
                    let row = open.section.rows().get(usize::from(to));
                    row.is_some_and(|setting| setting.steps().is_some())
                })
        }
        _ => pressed == hit && is_own(hit),
    }
}

/// The view's own parts the pointer can rest on or press.
pub(super) const fn is_own(hit: ShellHitV1) -> bool {
    matches!(
        hit,
        ShellHitV1::SettingsSection(_)
            | ShellHitV1::SettingsFound(_)
            | ShellHitV1::SettingsRow(_)
            | ShellHitV1::SettingsPick(..)
            | ShellHitV1::SettingsStep(..)
            | ShellHitV1::SettingsButton(_)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a free place shows as an example can be typed as it stands.
    #[test]
    fn an_example_can_be_entered_as_it_is_shown() {
        use ShellSettingV1 as S;
        let cfg = ShellConfigV1::DEFAULT;
        for setting in [S::App(0), S::CustomPanel(0), S::Alias(0)] {
            let shown = setting.value(&ShellSettingsValuesV1::of(&cfg));
            let example = shown.as_str().strip_prefix("例: ").expect("a free place");
            let after = setting.entered(cfg, example);
            let after = after.unwrap_or_else(|why| panic!("{setting:?}: {why}"));
            let now = setting.value(&ShellSettingsValuesV1::of(&after));
            assert_eq!(now.as_str(), example, "{setting:?}");
        }
    }
}
