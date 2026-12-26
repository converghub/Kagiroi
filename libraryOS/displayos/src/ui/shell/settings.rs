//! The settings view: what the composition says, in sections, changed in
//! place. A change is in effect at once, on the whole desktop, and nothing
//! is written until the user says so: the footer counts what changed since
//! the view opened and offers to save it or to put it back, and leaving the
//! view with changes asks which.
//!
//! Everything here is a pure function, like the palette: a key or a press
//! goes in with the composition and the pointer state, and the composition
//! and the state after it come out (`ShellOutcomeV1`). The values the view
//! edits are kept twice in its state, as they are now and as they were when
//! the view opened or was last saved, so that it can count the changes,
//! draw them and put them back without the composition at hand. Writing the
//! saved composition is the caller's (`ShellIoV1::Save`).

extern crate alloc;

use core::fmt::{self, Write as _};

use super::aliases::{SHELL_ALIAS_SLOTS, ShellAliasV1, parse_shell_alias, write_shell_alias};
use super::apps::{SHELL_APP_SLOTS, ShellAppV1, parse_shell_app, write_shell_app};
use super::config::{
    SHELL_PANEL_KIND_COUNT, SHELL_PROMPT_NAME_BYTES, SHELL_TOOL_SLOTS, ShellAiV1, ShellConfigV1,
    ShellCursorV1, ShellKeyboardV1, ShellLightV1, ShellPanelKindV1, ShellPanelSlotV1,
    ShellPromptTextV1, ShellPromptV1, ShellSideV1,
};
use super::custom::{
    SHELL_CUSTOM_PANELS, ShellCustomPanelV1, parse_shell_custom_panel, write_shell_custom_panel,
};
use super::dots::ShellMarkV1;
use super::format::ShellText;
use super::input_line::ShellInputTextV1;
use super::layout::{ShellLayoutV1, ShellRect};
use super::paint::{self, Rgb, Surface};
use super::palette::{ShellFocusV1, ShellIoV1, ShellOutcomeV1};
use super::pointer::{ShellHitV1, ShellToolV1, ShellUiV1, ShellViewV1};
use super::snapshot::ShellSnapshotV1;
use super::theme::{
    SHELL_TEXT_NOTE, ShellFontV1, ShellThemePresetV1, ShellThemeTokenV1, ShellThemeV1,
    ShellThemeValueV1,
};
use super::trial::ShellTrialV1;
use super::widgets::{self, ButtonLevel, Icon, Touch};
use crate::ui::text::vector::VectorFace;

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

/// A part of the view, as its list at the left names it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ShellSettingsSectionV1 {
    #[default]
    Look,
    Light,
    Terminal,
    Place,
    Panels,
    Custom,
    Apps,
    Aliases,
    Input,
    Ai,
    Save,
}

impl ShellSettingsSectionV1 {
    pub const ALL: [Self; 11] = [
        Self::Look,
        Self::Light,
        Self::Terminal,
        Self::Place,
        Self::Panels,
        Self::Custom,
        Self::Apps,
        Self::Aliases,
        Self::Input,
        Self::Ai,
        Self::Save,
    ];

    pub const fn title(self) -> &'static str {
        match self {
            Self::Look => "見た目",
            Self::Light => "光と動き",
            Self::Terminal => "端末",
            Self::Place => "配置",
            Self::Panels => "パネル",
            Self::Custom => "自作パネル",
            Self::Apps => "起動項目",
            Self::Aliases => "コマンドの別名",
            Self::Input => "入力と時計",
            Self::Ai => "外部AI",
            Self::Save => "保存",
        }
    }

    const fn note(self) -> &'static str {
        match self {
            Self::Look => "テーマ、書体、文字の大きさ。細かい値は shell theme で変えられます",
            Self::Light => "画面の下から差す光、上のバーの印、値の動き、知らせの札",
            Self::Terminal => {
                "プロンプトの名前と矢印、直前のコマンドの結果と時間、入力の履歴、カーソル"
            }
            Self::Place => "側列とレール、上のバーのボタン",
            Self::Panels => "側列に出すパネル。並べ替えはパネルの編集で",
            Self::Custom => {
                "id のあとに「題名 | 名前: 値 | chart: 値」。Enter で決め、空にすると外す"
            }
            Self::Apps => "id のあとに「題名 | コマンド」。パレットの先頭に並ぶ。空にすると外す",
            Self::Aliases => {
                "名前のあとに、代わりに実行するコマンド（端末の alias と同じ）。空にすると外す"
            }
            Self::Input => "キー配列と、デスクトップの時計",
            Self::Ai => "Mac側の写しの見せ方だけ。迎える・許す・取り消すのは、Macの作業画面です",
            Self::Save => "保存すると、次の起動でもこのままになります（shell.json）",
        }
    }

    pub const fn rows(self) -> &'static [ShellSettingV1] {
        use ShellSettingV1 as S;
        match self {
            Self::Look => &[S::Theme, S::Font, S::TextSize],
            Self::Light => &[S::Light, S::Mark, S::Motion, S::Toasts],
            Self::Terminal => &[
                S::PromptName,
                S::PromptArrow,
                S::PromptStatus,
                S::PromptTime,
                S::History,
                S::Cursor,
                S::CursorBlink,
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
            Self::Input => &[S::Keyboard, S::Clock],
            Self::Ai => &[S::AiBadges, S::AiTerminal],
            Self::Save => &[S::Save, S::Revert, S::Defaults],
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
const ARROWS: [&str; 7] = ["›", ">", "$", "❯", "λ", "→", ""];
/// The clocks offered, in minutes from UTC.
const CLOCKS: [i16; 9] = [0, 540, 60, 120, 330, 480, 600, -300, -480];
/// The step of the text size and of the column's width.
const SCALE_STEP: i32 = 5;
const WIDTH_STEP: i32 = 2;

fn capitalized(name: &str) -> ShellText {
    let mut out = ShellText::EMPTY;
    let mut chars = name.chars();
    if let Some(first) = chars.next() {
        let _ = write!(out, "{}{}", first.to_ascii_uppercase(), chars.as_str());
    }
    out
}

fn cycled<T: Copy + PartialEq>(list: &[T], now: T, dir: i8) -> T {
    let at = list.iter().position(|item| *item == now);
    let n = list.len() as i32;
    let next = match at {
        Some(at) => (at as i32 + i32::from(dir)).rem_euclid(n),
        None => 0,
    };
    list[next as usize]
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
            | Self::Clock => ShellSettingKindV1::Choice,
            Self::Motion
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
            Self::Save | Self::Revert | Self::Defaults => ShellSettingKindV1::Action,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Theme => "テーマ",
            Self::Font => "書体",
            Self::TextSize => "文字の大きさ",
            Self::Light => "光",
            Self::Mark => "上のバーの印",
            Self::Motion => "値の動き",
            Self::PromptName => "プロンプトの名前",
            Self::PromptArrow => "プロンプトの矢印",
            Self::PromptStatus => "直前のコマンドの結果",
            Self::PromptTime => "直前のコマンドの時間",
            Self::History => "入力の履歴を次の起動にも残す",
            Self::Toasts => "知らせを札で出す",
            Self::Side => "側列",
            Self::SideWidth => "側列の幅",
            Self::Rail => "左のレール",
            Self::Tool(tool) => match tool {
                ShellToolV1::Light => "上のバーのボタン：光",
                ShellToolV1::Side => "上のバーのボタン：側列",
                ShellToolV1::Edit => "上のバーのボタン：パネルの編集",
                ShellToolV1::Motion => "上のバーのボタン：動き",
                ShellToolV1::Theme => "上のバーのボタン：テーマ",
                ShellToolV1::Palette => "上のバーのボタン：パレット",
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
            Self::Keyboard => "キー配列",
            Self::Cursor => "カーソルの形",
            Self::CursorBlink => "カーソルを点滅させる",
            Self::Clock => "時計",
            Self::AiBadges => "上のバーの札",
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
            Self::Save => "保存する",
            Self::Revert => "開いたときに戻す",
            Self::Defaults => "既定の値にする",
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
            Self::Theme => return capitalized(v.theme.preset.name()),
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
            Self::Light => return capitalized(v.light.name()),
            Self::Mark => return capitalized(v.mark.name()),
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
            Self::Cursor => {
                let _ = out.write_str(v.cursor.label());
            }
            Self::Keyboard => {
                let _ = out.write_str(match v.keyboard {
                    ShellKeyboardV1::Us => "US",
                    ShellKeyboardV1::Jis => "JIS",
                });
            }
            Self::Clock => {
                let m = v.utc_offset_min;
                if m == 0 {
                    let _ = out.write_str("UTC");
                } else {
                    let sign = if m < 0 { '-' } else { '+' };
                    let a = m.unsigned_abs();
                    let _ = write!(out, "UTC{sign}{:02}:{:02}", a / 60, a % 60);
                    if m == 540 {
                        let _ = out.write_str("（日本）");
                    }
                }
            }
            Self::App(_) | Self::CustomPanel(_) | Self::Alias(_) => match self.entry(v) {
                Some(text) => return text,
                None => {
                    let _ = out.write_str("（空き）");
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

    /// `cfg` with this setting stepped once forward (`dir` 1) or back
    /// (`dir` -1): the next value of a choice, the other state of a toggle.
    /// `None` for a setting that does not step, or a value the composition
    /// refuses.
    pub fn stepped(self, cfg: ShellConfigV1, dir: i8) -> Option<ShellConfigV1> {
        let number = |token: ShellThemeTokenV1, now: u8, step: i32, lo: i32, hi: i32| {
            let next = (i32::from(now) + step * i32::from(dir)).clamp(lo, hi);
            cfg.with_theme_token(token, ShellThemeValueV1::Number(next as u8))
        };
        let prompt = |prompt: ShellPromptV1| cfg.with_prompt(prompt);
        match self {
            Self::Theme => {
                Some(cfg.with_theme_kept(cycled(&ShellThemePresetV1::ALL, cfg.theme.preset, dir)))
            }
            Self::Font => cfg.with_theme_token(
                ShellThemeTokenV1::font,
                ShellThemeValueV1::Font(cycled(&ShellFontV1::ALL, cfg.theme.font, dir)),
            ),
            Self::TextSize => number(
                ShellThemeTokenV1::font_scale,
                cfg.theme.font_scale,
                SCALE_STEP,
                85,
                120,
            ),
            Self::Light => Some(cfg.with_light(cycled(&ShellLightV1::ALL, cfg.light, dir))),
            Self::Mark => Some(cfg.with_mark(cycled(&ShellMarkV1::ALL, cfg.mark, dir))),
            Self::Motion => Some(cfg.with_motion(!cfg.motion)),
            Self::PromptArrow => {
                // An arrow the prompt cannot do without (no name) is passed.
                let mut arrow = cfg.prompt.arrow.as_str();
                for _ in 0..ARROWS.len() {
                    arrow = cycled(&ARROWS, arrow, dir);
                    let next = ShellPromptV1 {
                        arrow: ShellPromptTextV1::new(arrow)?,
                        ..cfg.prompt
                    };
                    if next.is_valid() {
                        return prompt(next);
                    }
                }
                None
            }
            Self::PromptStatus => prompt(ShellPromptV1 {
                status: !cfg.prompt.status,
                ..cfg.prompt
            }),
            Self::PromptTime => prompt(ShellPromptV1 {
                time: !cfg.prompt.time,
                ..cfg.prompt
            }),
            Self::Side => Some(cfg.with_side(cycled(
                &[ShellSideV1::Right, ShellSideV1::Left, ShellSideV1::Hidden],
                cfg.side,
                dir,
            ))),
            Self::SideWidth => number(
                ShellThemeTokenV1::side_percent,
                cfg.theme.side_percent,
                WIDTH_STEP,
                18,
                40,
            ),
            Self::Rail => Some(cfg.with_rail(!cfg.rail)),
            Self::History => Some(cfg.with_history(!cfg.history)),
            Self::Toasts => Some(cfg.with_toasts(!cfg.toasts)),
            Self::AiBadges => Some(cfg.with_ai(ShellAiV1 {
                badges: !cfg.ai.badges,
                ..cfg.ai
            })),
            Self::AiTerminal => Some(cfg.with_ai(ShellAiV1 {
                terminal: !cfg.ai.terminal,
                ..cfg.ai
            })),
            Self::Tool(tool) => cfg.with_tool(tool, !cfg.tools.contains(&Some(tool))),
            Self::Panel(kind) => {
                let shown = ShellSettingsValuesV1::of(&cfg).panel_shown(kind);
                Some(cfg.with_panel_enabled(kind, !shown))
            }
            Self::Keyboard => {
                Some(cfg.with_keyboard(cycled(&ShellKeyboardV1::ALL, cfg.keyboard, dir)))
            }
            Self::Cursor => Some(cfg.with_cursor(cycled(&ShellCursorV1::ALL, cfg.cursor, dir))),
            Self::CursorBlink => Some(cfg.with_cursor_blink(!cfg.cursor_blink)),
            Self::Clock => cfg.with_utc_offset(cycled(&CLOCKS, cfg.utc_offset_min, dir)),
            Self::PromptName
            | Self::App(_)
            | Self::CustomPanel(_)
            | Self::Alias(_)
            | Self::Save
            | Self::Revert
            | Self::Defaults => None,
        }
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
                base.with_app(app).ok_or("all 8 launch entries are taken")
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
            _ => Err("this setting is not typed whole"),
        }
    }

    /// Whether the row says something else in `a` than in `b`.
    fn differs(self, a: &ShellSettingsValuesV1, b: &ShellSettingsValuesV1) -> bool {
        self.on(a) != self.on(b) || self.value(a) != self.value(b)
    }

    /// Whether `query` names this setting: in its words or in the text
    /// form's.
    fn named(self, query: &str) -> bool {
        let query = query.trim();
        if query.is_empty() {
            return false;
        }
        let ascii = |text: &str| {
            text.to_ascii_lowercase()
                .contains(query.to_ascii_lowercase().as_str())
        };
        self.label().contains(query) || ascii(self.key()) || ascii(self.label())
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

/// The open view: where the keyboard stands, what was typed, and the values
/// now and when it opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellSettingsV1 {
    pub section: ShellSettingsSectionV1,
    pub row: u8,
    now: ShellSettingsValuesV1,
    /// The values when the view opened or was last saved: what "back"
    /// puts back and what changes are counted from.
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
    /// Asked to leave with changes not saved: where to after the answer.
    leaving: Option<ShellViewV1>,
    /// Saved, and nothing changed since.
    saved: bool,
}

impl ShellSettingsV1 {
    /// The view as it opens on `cfg`.
    pub fn open(cfg: &ShellConfigV1) -> Self {
        let values = ShellSettingsValuesV1::of(cfg);
        Self {
            section: ShellSettingsSectionV1::Look,
            row: 0,
            now: values,
            kept: values,
            query: ShellInputTextV1::EMPTY,
            editing: None,
            draft: None,
            refused: None,
            preedit: ShellInputTextV1::EMPTY,
            caret: 0,
            leaving: None,
            saved: false,
        }
    }

    /// Where the caret stands in the text being typed, in characters.
    pub fn caret(&self) -> usize {
        usize::from(self.caret)
    }

    /// Settings that changed since the view opened or was saved.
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

    pub fn leaving(&self) -> Option<ShellViewV1> {
        self.leaving
    }

    pub fn query(&self) -> &str {
        self.query.as_str()
    }

    /// The same view with `text` composed and not typed yet.
    pub fn with_preedit(mut self, text: &[char]) -> Self {
        self.preedit = ShellInputTextV1::new(text.iter().copied());
        self
    }

    fn at(mut self, section: ShellSettingsSectionV1, row: usize) -> Self {
        self.section = section;
        self.row = row.min(section.rows().len() - 1) as u8;
        self
    }

    /// The next row (`dir` 1) or the one before, into the next or the
    /// previous section at either end.
    fn moved(self, dir: i8) -> Self {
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

    /// Stands on the first setting `query` names, when there is one.
    fn found(self) -> Self {
        match every().find(|(_, _, setting)| setting.named(self.query.as_str())) {
            Some((section, row, _)) => self.at(section, row),
            None => self,
        }
    }

    /// Whether what was typed names no setting.
    pub fn not_found(&self) -> bool {
        !self.query.is_empty() && !every().any(|(_, _, s)| s.named(self.query.as_str()))
    }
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
}

/// A button of the footer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellSettingsButtonV1 {
    /// Save what is in effect.
    Save,
    /// Put back what was in effect when the view opened.
    Revert,
    /// Leaving with changes: save them and leave.
    ConfirmSave,
    /// Leaving with changes: put them back and leave.
    ConfirmDiscard,
    /// Leaving with changes: stay.
    ConfirmStay,
}

/// The pointer state with the settings view's state following what the
/// work area shows: opened on `cfg` when the view is shown and had none,
/// its values brought up to `cfg` while it stays, given up when another
/// view is shown.
pub fn shell_settings_opened(cfg: &ShellConfigV1, mut ui: ShellUiV1) -> ShellUiV1 {
    ui.settings = match (ui.view, ui.settings) {
        (ShellViewV1::Settings, None) => Some(ShellSettingsV1::open(cfg)),
        (ShellViewV1::Settings, Some(mut open)) => {
            let now = ShellSettingsValuesV1::of(cfg);
            if now != open.now {
                open.saved = false;
            }
            open.now = now;
            Some(open)
        }
        _ => None,
    };
    ui
}

/// The outcome of a change of the composition from the view: in effect at
/// once, and the view's values with it.
fn changed(cfg: ShellConfigV1, mut ui: ShellUiV1, next: Option<ShellConfigV1>) -> ShellOutcomeV1 {
    let next = next.filter(ShellConfigV1::is_valid).unwrap_or(cfg);
    if let Some(open) = ui.settings.as_mut() {
        open.leaving = None;
    }
    ShellOutcomeV1::of(next, shell_settings_opened(&next, ui))
}

/// Saves what is in effect: from now on the changes are counted from it.
fn saved(cfg: ShellConfigV1, mut ui: ShellUiV1) -> ShellOutcomeV1 {
    if let Some(open) = ui.settings.as_mut() {
        open.kept = ShellSettingsValuesV1::of(&cfg);
        open.saved = true;
        open.leaving = None;
    }
    ShellOutcomeV1 {
        io: Some(ShellIoV1::Save),
        ..ShellOutcomeV1::of(cfg, ui)
    }
}

/// Puts back what was in effect when the view opened or was saved.
fn reverted(cfg: ShellConfigV1, ui: ShellUiV1) -> ShellOutcomeV1 {
    let back = ui.settings.map(|open| open.kept.onto(cfg));
    changed(cfg, ui, back)
}

/// Shows `to` in the work area instead of the settings.
fn gone(cfg: ShellConfigV1, mut ui: ShellUiV1, to: ShellViewV1) -> ShellOutcomeV1 {
    ui.view = to;
    ui.settings = None;
    ShellOutcomeV1 {
        focus: (to == ShellViewV1::Terminal).then_some(ShellFocusV1::Terminal),
        ..ShellOutcomeV1::of(cfg, ui)
    }
}

/// Leaves the view for `to`: at once when nothing changed, else after
/// asking whether to save the changes.
pub fn shell_settings_leave(
    cfg: ShellConfigV1,
    mut ui: ShellUiV1,
    to: ShellViewV1,
) -> ShellOutcomeV1 {
    match ui.settings.as_mut() {
        Some(open) if open.changed() > 0 && to != ShellViewV1::Settings => {
            open.leaving = Some(to);
            open.editing = None;
            ShellOutcomeV1::of(cfg, ui)
        }
        _ => gone(cfg, ui, to),
    }
}

/// The answer to "save the changes?" when leaving.
fn answered(cfg: ShellConfigV1, ui: ShellUiV1, button: ShellSettingsButtonV1) -> ShellOutcomeV1 {
    let Some(to) = ui.settings.and_then(|open| open.leaving) else {
        return ShellOutcomeV1::of(cfg, ui);
    };
    match button {
        ShellSettingsButtonV1::ConfirmSave | ShellSettingsButtonV1::Save => {
            let out = saved(cfg, ui);
            ShellOutcomeV1 {
                io: out.io,
                ..gone(out.cfg, out.ui, to)
            }
        }
        ShellSettingsButtonV1::ConfirmDiscard | ShellSettingsButtonV1::Revert => {
            let out = reverted(cfg, ui);
            gone(out.cfg, out.ui, to)
        }
        ShellSettingsButtonV1::ConfirmStay => {
            let mut ui = ui;
            if let Some(open) = ui.settings.as_mut() {
                open.leaving = None;
            }
            ShellOutcomeV1::of(cfg, ui)
        }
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
            _ => {
                let defaults = ShellSettingsValuesV1::of(&ShellConfigV1::DEFAULT).onto(cfg);
                changed(cfg, ui, Some(defaults))
            }
        },
    }
}

/// The prompt's name with `edit` done to it, in effect at once when the
/// composition takes it.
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
    // Asked whether to save: Enter or `y` saves, `n` puts back, Esc stays.
    if open.leaving.is_some() {
        let button = match key {
            K::Enter | K::Save | K::Char('y' | 'Y' | 's' | 'S') => {
                ShellSettingsButtonV1::ConfirmSave
            }
            K::Char('n' | 'N' | 'd' | 'D') => ShellSettingsButtonV1::ConfirmDiscard,
            K::Esc => ShellSettingsButtonV1::ConfirmStay,
            _ => return ShellOutcomeV1::of(cfg, ui),
        };
        return answered(cfg, ui, button);
    }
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
    match key {
        K::Up => with(ui, open.moved(-1)),
        K::Down => with(ui, open.moved(1)),
        K::Tab => {
            let next = (open.section.index() + 1) % ShellSettingsSectionV1::ALL.len();
            with(ui, open.at(ShellSettingsSectionV1::at(next), 0))
        }
        K::BackTab => {
            let n = ShellSettingsSectionV1::ALL.len();
            let next = (open.section.index() + n - 1) % n;
            with(ui, open.at(ShellSettingsSectionV1::at(next), 0))
        }
        K::Left | K::Right => {
            let setting = open.setting();
            match setting.kind() {
                ShellSettingKindV1::Choice | ShellSettingKindV1::Toggle => {
                    let dir = if key == K::Left { -1 } else { 1 };
                    changed(cfg, ui, setting.stepped(cfg, dir))
                }
                ShellSettingKindV1::Text | ShellSettingKindV1::Entry if key == K::Right => {
                    chosen(cfg, ui)
                }
                _ => ShellOutcomeV1::of(cfg, ui),
            }
        }
        K::Enter => chosen(cfg, ui),
        K::Save => saved(cfg, ui),
        // Esc first lets go of what was typed to find a setting, then
        // leaves the view.
        K::Esc if !open.query.is_empty() => {
            let mut open = open;
            open.query = ShellInputTextV1::EMPTY;
            with(ui, open)
        }
        K::Esc => shell_settings_leave(cfg, ui, ShellViewV1::Terminal),
        // Anything typed finds a setting by its name.
        K::Char(ch) if !ch.is_control() => {
            let mut open = open;
            let mut query = alloc::string::String::from(open.query.as_str());
            query.push(ch);
            open.query = ShellInputTextV1::new(query.chars());
            with(ui, open.found())
        }
        K::Backspace => {
            let mut open = open;
            let mut query = alloc::string::String::from(open.query.as_str());
            query.pop();
            open.query = ShellInputTextV1::new(query.chars());
            with(ui, open.found())
        }
        K::Char(_) | K::Delete | K::Home | K::End => ShellOutcomeV1::of(cfg, ui),
    }
}

/// What a press that was let go on a part of the view does.
pub(super) fn released(cfg: ShellConfigV1, ui: ShellUiV1, hit: ShellHitV1) -> ShellOutcomeV1 {
    let ui = shell_settings_opened(&cfg, ui);
    let Some(mut open) = ui.settings else {
        return ShellOutcomeV1::of(cfg, ui);
    };
    if let ShellHitV1::SettingsButton(button) = hit {
        return match button {
            ShellSettingsButtonV1::Save => saved(cfg, ui),
            ShellSettingsButtonV1::Revert => reverted(cfg, ui),
            _ => answered(cfg, ui, button),
        };
    }
    // A press anywhere else answers "stay" to the question of leaving, and
    // lets go of what was being typed.
    open.leaving = None;
    open.editing = None;
    open.draft = None;
    open.refused = None;
    let mut ui = ui;
    match hit {
        ShellHitV1::SettingsSection(at) => {
            ui.settings = Some(open.at(ShellSettingsSectionV1::at(usize::from(at)), 0));
            ShellOutcomeV1::of(cfg, ui)
        }
        ShellHitV1::SettingsRow(row) => {
            let open = open.at(open.section, usize::from(row));
            ui.settings = Some(open);
            match open.setting().kind() {
                // A press on a choice only stands on it: its arrows change it.
                ShellSettingKindV1::Choice => ShellOutcomeV1::of(cfg, ui),
                _ => chosen(cfg, ui),
            }
        }
        ShellHitV1::SettingsStep(row, forward) => {
            let open = open.at(open.section, usize::from(row));
            ui.settings = Some(open);
            changed(
                cfg,
                ui,
                open.setting().stepped(cfg, if forward { 1 } else { -1 }),
            )
        }
        _ => {
            ui.settings = Some(open);
            ShellOutcomeV1::of(cfg, ui)
        }
    }
}

// ---- geometry -------------------------------------------------------------------

const PAD: i32 = 22;
const TITLE_H: i32 = 64;
const NAV_W: i32 = 190;
const NAV_ROW_H: i32 = 32;
const SEARCH_H: i32 = 30;
const ROW_H: i32 = 44;
const HEAD_H: i32 = 52;
const PREVIEW_H: i32 = 46;
const FOOT_H: i32 = 52;
const STEP_W: i32 = 24;
const VALUE_W: i32 = 150;
const FIELD_W: i32 = 230;
const BUTTON_H: i32 = 30;

fn nav(layout: &ShellLayoutV1) -> ShellRect {
    let main = layout.main;
    ShellRect {
        x: main.x + PAD,
        y: main.y + TITLE_H,
        w: NAV_W.min(main.w / 3),
        h: (main.h - TITLE_H - PAD).max(0),
    }
}

fn search_rect(layout: &ShellLayoutV1) -> ShellRect {
    let nav = nav(layout);
    ShellRect { h: SEARCH_H, ..nav }
}

fn section_rect(layout: &ShellLayoutV1, at: usize) -> ShellRect {
    let nav = nav(layout);
    ShellRect {
        x: nav.x,
        y: nav.y + SEARCH_H + 12 + at as i32 * NAV_ROW_H,
        w: nav.w,
        h: NAV_ROW_H - 2,
    }
}

fn pane(layout: &ShellLayoutV1) -> ShellRect {
    let main = layout.main;
    let nav = nav(layout);
    let x = nav.right() + 28;
    ShellRect {
        x,
        y: main.y + TITLE_H - 6,
        w: (main.right() - PAD - x).max(0),
        h: (main.bottom() - FOOT_H - (main.y + TITLE_H - 6)).max(0),
    }
}

fn head_h(section: ShellSettingsSectionV1) -> i32 {
    HEAD_H
        + if section == ShellSettingsSectionV1::Terminal {
            PREVIEW_H
        } else {
            0
        }
}

/// Where the row the keyboard is on stands in the view.
pub(super) fn chosen_rect(layout: &ShellLayoutV1, open: &ShellSettingsV1) -> Option<ShellRect> {
    let r = row_rect(layout, open.section, usize::from(open.row));
    (usize::from(open.row) < open.section.rows().len() && r.bottom() <= pane(layout).bottom())
        .then_some(r)
}

fn row_rect(layout: &ShellLayoutV1, section: ShellSettingsSectionV1, row: usize) -> ShellRect {
    let pane = pane(layout);
    ShellRect {
        x: pane.x,
        y: pane.y + head_h(section) + row as i32 * ROW_H,
        w: pane.w,
        h: ROW_H,
    }
}

/// The arrows around a choice's value: the one back and the one on.
fn step_rects(row: ShellRect) -> (ShellRect, ShellRect) {
    let cy = row.y + row.h / 2;
    let right = ShellRect {
        x: row.right() - 8 - STEP_W,
        y: cy - STEP_W / 2,
        w: STEP_W,
        h: STEP_W,
    };
    let left = ShellRect {
        x: right.x - VALUE_W - STEP_W,
        ..right
    };
    (left, right)
}

fn foot(layout: &ShellLayoutV1) -> ShellRect {
    let main = layout.main;
    let pane = pane(layout);
    ShellRect {
        x: pane.x,
        y: main.bottom() - FOOT_H,
        w: pane.w,
        h: FOOT_H,
    }
}

/// The footer's buttons, right to left, with what each does.
fn buttons(
    layout: &ShellLayoutV1,
    open: &ShellSettingsV1,
) -> [(ShellRect, ShellSettingsButtonV1, &'static str); 3] {
    use ShellSettingsButtonV1 as B;
    let foot = foot(layout);
    let cy = foot.y + foot.h / 2;
    let at = |right: i32, w: i32| ShellRect {
        x: right - w,
        y: cy - BUTTON_H / 2,
        w,
        h: BUTTON_H,
    };
    let right = foot.right() - 4;
    if open.leaving.is_some() {
        let save = at(right, 120);
        let discard = at(save.x - 8, 120);
        let stay = at(discard.x - 8, 90);
        [
            (save, B::ConfirmSave, "保存する"),
            (discard, B::ConfirmDiscard, "保存しない"),
            (stay, B::ConfirmStay, "続ける"),
        ]
    } else {
        let save = at(right, 120);
        let revert = at(save.x - 8, 120);
        [
            (save, B::Save, "保存する"),
            (revert, B::Revert, "元に戻す"),
            (ShellRect::EMPTY, B::ConfirmStay, ""),
        ]
    }
}

/// The part of the view at a point.
pub(super) fn hit(
    layout: &ShellLayoutV1,
    snap: &ShellSnapshotV1,
    x: i32,
    y: i32,
) -> Option<ShellHitV1> {
    let open = snap.ui.settings?;
    if !layout.main.contains(x, y) {
        return None;
    }
    for (r, button, label) in buttons(layout, &open) {
        let shown = open.changed() > 0 || open.leaving.is_some();
        if !label.is_empty() && shown && r.contains(x, y) {
            return Some(ShellHitV1::SettingsButton(button));
        }
    }
    for at in 0..ShellSettingsSectionV1::ALL.len() {
        if section_rect(layout, at).contains(x, y) {
            return Some(ShellHitV1::SettingsSection(at as u8));
        }
    }
    let pane = pane(layout);
    for (row, setting) in open.section.rows().iter().enumerate() {
        let r = row_rect(layout, open.section, row);
        if r.bottom() > pane.bottom() || !r.contains(x, y) {
            continue;
        }
        if setting.kind() == ShellSettingKindV1::Choice {
            let (back, on) = step_rects(r);
            if back.contains(x, y) {
                return Some(ShellHitV1::SettingsStep(row as u8, false));
            }
            if on.contains(x, y) {
                return Some(ShellHitV1::SettingsStep(row as u8, true));
            }
        }
        return Some(ShellHitV1::SettingsRow(row as u8));
    }
    None
}

/// The view's own parts the pointer can rest on or press.
pub(super) const fn is_own(hit: ShellHitV1) -> bool {
    matches!(
        hit,
        ShellHitV1::SettingsSection(_)
            | ShellHitV1::SettingsRow(_)
            | ShellHitV1::SettingsStep(..)
            | ShellHitV1::SettingsButton(_)
    )
}

// ---- drawing --------------------------------------------------------------------

fn mono(th: &ShellThemeV1, px: u16, color: Rgb) -> crate::ui::text::vector::VectorTextStyle {
    th.text(px, color).face(VectorFace::FiraMono)
}

/// A button of the view at `level`: the one primary action of the face is
/// saving (`widgets::ButtonLevel`).
fn button(surface: &mut Surface<'_>, r: ShellRect, label: &str, level: ButtonLevel, touch: Touch) {
    let lit = widgets::touch_amount(touch, None, false);
    widgets::button(surface, r, label, level, lit, touch == Touch::Pressed);
}

fn toggle(surface: &mut Surface<'_>, right: i32, cy: i32, on: bool, live: Rgb) {
    let th = surface.th;
    let r = ShellRect {
        x: right - 34,
        y: cy - 9,
        w: 34,
        h: 18,
    };
    let (fill, alpha) = if on { (live, 235) } else { (th.line, 46) };
    paint::fill_round_rect(surface, r, 9, fill, alpha);
    let knob_x = if on { r.right() - 9 } else { r.x + 9 };
    paint::fill_circle(
        surface,
        knob_x as f32,
        cy as f32,
        6.5,
        if on { th.card } else { th.ink_soft },
        255,
    );
}

/// The prompt as the terminal would draw it after a command that ended
/// well in 2.3 seconds, in the look's colors.
fn draw_preview(surface: &mut Surface<'_>, r: ShellRect, v: &ShellSettingsValuesV1, live: Rgb) {
    let th = surface.th;
    paint::fill_round_rect(surface, r, 7, th.tile, 255);
    paint::stroke_round_rect(surface, r, 7, th.line, th.line_alpha.max(30));
    let cy = r.y + r.h / 2;
    let mut x = r.x + 14;
    let mut part = |surface: &mut Surface<'_>, text: &str, color: Rgb| {
        if text.is_empty() {
            return;
        }
        let style = mono(&th, 13, color);
        let w = paint::text(surface, x, th.text_top(cy, 13), style, text, r.right() - x);
        x += w + paint::measure(" ", style);
    };
    if v.prompt.status {
        part(surface, "✓", th.ok);
    }
    if v.prompt.time {
        part(surface, "2.3秒", th.ink_faint);
    }
    part(surface, v.prompt.name.as_str(), th.term_prompt);
    part(surface, v.prompt.arrow.as_str(), live);
    paint::fill_rect(
        surface,
        ShellRect {
            x,
            y: cy - 7,
            w: 2,
            h: 14,
        },
        live,
    );
    let _ = paint::text_right(
        surface,
        r.right() - 14,
        th.text_top(cy, 11),
        th.text(11, th.ink_faint),
        "見本：0 で終わって 2.3 秒かかった後",
        r.w / 2,
    );
}

/// The words of a field being typed in `field`, `px` high: `text` with what
/// is composed at the caret (`caret` characters in), underlined in `live`,
/// and the caret as the terminal draws it, a line 1px wide. A text longer
/// than the field moves left so that the caret stays in view.
#[allow(clippy::too_many_arguments)]
fn field_text(
    surface: &mut Surface<'_>,
    field: ShellRect,
    cy: i32,
    px: u16,
    text: &str,
    caret: usize,
    preedit: &str,
    live: Rgb,
) {
    let th = surface.th;
    let style = mono(&th, px, th.ink);
    let composing = mono(&th, px, live);
    let split = text
        .char_indices()
        .nth(caret)
        .map_or(text.len(), |(at, _)| at);
    let (before, after) = text.split_at(split);
    let pre_w = paint::measure(preedit, composing);
    let to_caret = paint::measure(before, style) + pre_w;
    let left = field.x + 10;
    let right = field.right() - 10;
    let x = left - (to_caret + CARET_W + 2 - (right - left)).max(0);
    let top = th.text_top(cy, px);
    let mut at = x + paint::text(surface, x, top, style, before, (right - x).max(0));
    if !preedit.is_empty() {
        let w = paint::text(surface, at, top, composing, preedit, (right - at).max(0));
        paint::fill_rect(
            surface,
            ShellRect {
                x: at,
                y: cy + 9,
                w,
                h: 1,
            },
            live,
        );
        at += w;
    }
    let caret_x = at;
    let _ = paint::text(surface, at, top, style, after, (right - at).max(0));
    paint::fill_rect(
        surface,
        ShellRect {
            x: caret_x.min(right),
            y: cy - 8,
            w: CARET_W,
            h: 16,
        },
        live,
    );
}

/// Width of the caret in a field: the terminal's.
const CARET_W: i32 = 1;

fn draw_row(
    surface: &mut Surface<'_>,
    r: ShellRect,
    setting: ShellSettingV1,
    open: &ShellSettingsV1,
    focused: bool,
    snap: &ShellSnapshotV1,
    row: u8,
    live: Rgb,
) {
    let th = surface.th;
    let v = &open.now;
    let cy = r.y + r.h / 2;
    paint::fill_rect(
        surface,
        ShellRect {
            x: r.x,
            y: r.y,
            w: r.w,
            h: 1,
        },
        paint::mix(th.card, th.line, 0.08),
    );
    let touch = snap.ui.touch(ShellHitV1::SettingsRow(row));
    // The chosen row's wash is drawn under all rows (`draw`).
    if !focused && touch != Touch::Rest {
        paint::fill_round_rect(surface, r, 7, th.line, touch.wash());
    }
    // Changed since the view opened: a dot before the name.
    if setting.differs(&open.now, &open.kept) {
        paint::fill_circle(
            surface,
            (r.x + 9) as f32,
            (cy - 6) as f32,
            3.0,
            th.attention,
            255,
        );
    }
    let _ = paint::text(
        surface,
        r.x + 18,
        th.text_top(cy - 7, 13),
        th.text(13, th.ink),
        setting.label(),
        r.w / 2,
    );
    // Under the name, the key of the text form; while an entry Enter gave
    // was not taken, why not.
    let (below, below_style) = match open.refused.filter(|_| focused) {
        Some(why) => (why, th.text(SHELL_TEXT_NOTE, th.attention)),
        None => (setting.key(), mono(&th, SHELL_TEXT_NOTE, th.ink_faint)),
    };
    let _ = paint::text(
        surface,
        r.x + 18,
        th.text_top(cy + 10, SHELL_TEXT_NOTE),
        below_style,
        below,
        if open.refused.is_some() && focused {
            r.w - 36
        } else {
            r.w / 2
        },
    );
    let right = r.right() - 8;
    match setting.kind() {
        ShellSettingKindV1::Toggle => {
            toggle(surface, right, cy, setting.on(v).unwrap_or(false), live);
        }
        ShellSettingKindV1::Choice => {
            let (back, on) = step_rects(r);
            for (arrow, rect, forward) in [("‹", back, false), ("›", on, true)] {
                let t = snap.ui.touch(ShellHitV1::SettingsStep(row, forward));
                paint::fill_round_rect(surface, rect, 6, th.line, 14 + t.wash());
                let style = th.text(15, th.ink);
                let w = paint::measure(arrow, style);
                let _ = paint::text(
                    surface,
                    rect.x + (rect.w - w) / 2,
                    th.text_top(rect.y + rect.h / 2, 15),
                    style,
                    arrow,
                    rect.w,
                );
            }
            let value = setting.value(v);
            let mut value_x = back.right() + 4;
            if setting == ShellSettingV1::Theme {
                // The look's ground with its card and its accent.
                let look = v.theme.preset.theme();
                let sw = ShellRect {
                    x: value_x + 4,
                    y: cy - 8,
                    w: 26,
                    h: 16,
                };
                paint::fill_round_rect(surface, sw, 4, look.ground, 255);
                paint::fill_round_rect(
                    surface,
                    ShellRect {
                        x: sw.x + 10,
                        y: sw.y + 4,
                        w: 13,
                        h: 9,
                    },
                    2,
                    look.card,
                    255,
                );
                paint::stroke_round_rect(surface, sw, 4, th.line, 60);
                value_x += 34;
            }
            let style = if setting == ShellSettingV1::PromptArrow {
                mono(&th, 14, th.ink)
            } else {
                th.text(13, th.ink)
            };
            let room = on.x - 4 - value_x;
            let w = paint::measure(value.as_str(), style).min(room);
            let _ = paint::text(
                surface,
                value_x + (room - w) / 2,
                th.text_top(cy, 13),
                style,
                value.as_str(),
                room,
            );
        }
        ShellSettingKindV1::Text => {
            let field = ShellRect {
                x: right - FIELD_W,
                y: cy - 14,
                w: FIELD_W,
                h: 28,
            };
            let editing = focused && open.editing.is_some();
            paint::fill_round_rect(surface, field, 6, th.tile, 255);
            paint::stroke_round_rect(
                surface,
                field,
                6,
                if editing { live } else { th.line },
                if editing { 220 } else { th.line_alpha.max(46) },
            );
            let name = v.prompt.name.as_str();
            if editing {
                field_text(
                    surface,
                    field,
                    cy,
                    13,
                    name,
                    open.caret(),
                    open.preedit.as_str(),
                    live,
                );
            } else {
                let shown = if name.is_empty() {
                    "（なし）"
                } else {
                    name
                };
                let _ = paint::text(
                    surface,
                    field.x + 10,
                    th.text_top(cy, 13),
                    mono(&th, 13, th.ink),
                    shown,
                    field.w - 20,
                );
                if focused {
                    let _ = widgets::key_cap(surface, field.x - 10, cy, "Enter");
                }
            }
        }
        ShellSettingKindV1::Entry => {
            // The entry as it is typed: wide, from the middle of the row.
            let field = ShellRect {
                x: r.x + r.w * 2 / 5,
                y: cy - 14,
                w: right - (r.x + r.w * 2 / 5),
                h: 28,
            };
            let draft = open.draft.filter(|_| focused);
            let editing = draft.is_some();
            paint::fill_round_rect(surface, field, 6, th.tile, 255);
            paint::stroke_round_rect(
                surface,
                field,
                6,
                if editing { live } else { th.line },
                if editing { 220 } else { th.line_alpha.max(46) },
            );
            let value = setting.value(v);
            if let Some(draft) = &draft {
                field_text(
                    surface,
                    field,
                    cy,
                    12,
                    draft.as_str(),
                    open.caret(),
                    open.preedit.as_str(),
                    live,
                );
            } else {
                let ink = if setting.entry(v).is_some() {
                    th.ink
                } else {
                    th.ink_faint
                };
                let _ = paint::text(
                    surface,
                    field.x + 10,
                    th.text_top(cy, 12),
                    mono(&th, 12, ink),
                    value.as_str(),
                    field.w - 20,
                );
                if focused {
                    let _ = widgets::key_cap(surface, field.x - 10, cy, "Enter");
                }
            }
        }
        ShellSettingKindV1::Action => {
            let b = ShellRect {
                x: right - 150,
                y: cy - BUTTON_H / 2,
                w: 150,
                h: BUTTON_H,
            };
            // The footer holds the face's primary action while something
            // changed; these rows are ordinary, and the defaults beside the
            // point.
            let level = if setting == ShellSettingV1::Defaults {
                ButtonLevel::Quiet
            } else {
                ButtonLevel::Normal
            };
            button(surface, b, setting.label(), level, touch);
        }
    }
}

/// Draws the settings view in the work area.
pub(super) fn draw(
    surface: &mut Surface<'_>,
    layout: &ShellLayoutV1,
    snap: &ShellSnapshotV1,
    live: Rgb,
) {
    let Some(open) = snap.ui.settings else {
        return;
    };
    let th = surface.th;
    let main = layout.main;
    // The title, and what the view does.
    let cy = main.y + 34;
    let w = paint::text(
        surface,
        main.x + PAD,
        th.text_top(cy, 18),
        th.text(18, th.ink).semibold(),
        "設定",
        main.w / 2,
    );
    let _ = paint::text(
        surface,
        main.x + PAD + w + 14,
        th.text_top(cy + 1, 12),
        th.text(12, th.ink_faint),
        "変えた値はすぐ画面に出ます。保存するかどうかは最後に決めます",
        main.w - PAD * 2 - w - 14,
    );
    // The field that finds a setting by what is typed.
    let search = search_rect(layout);
    let finding = !open.query.is_empty();
    paint::fill_round_rect(surface, search, 7, th.tile, 255);
    paint::stroke_round_rect(
        surface,
        search,
        7,
        if finding { live } else { th.line },
        if finding { 200 } else { th.line_alpha.max(40) },
    );
    widgets::icon(
        surface,
        Icon::Search,
        search.x + 15,
        search.y + search.h / 2,
        th.ink_faint,
    );
    let (text, color) = if finding {
        (
            open.query.as_str(),
            if open.not_found() {
                th.attention
            } else {
                th.ink
            },
        )
    } else {
        ("打って探す（例：矢印、時計）", th.ink_faint)
    };
    let _ = paint::text(
        surface,
        search.x + 30,
        th.text_top(search.y + search.h / 2, 12),
        th.text(12, color),
        text,
        search.w - 38,
    );
    // The sections, each with a dot when something in it changed.
    for (at, section) in ShellSettingsSectionV1::ALL.into_iter().enumerate() {
        let r = section_rect(layout, at);
        if r.bottom() > nav(layout).bottom() {
            break;
        }
        let shown = open.section == section;
        let touch = snap.ui.touch(ShellHitV1::SettingsSection(at as u8));
        if shown {
            paint::fill_round_rect(surface, r, 7, th.line, 24 + touch.wash() / 2);
        } else if touch != Touch::Rest {
            paint::fill_round_rect(surface, r, 7, th.line, touch.wash());
        }
        let _ = paint::text(
            surface,
            r.x + 12,
            th.text_top(r.y + r.h / 2, 13),
            th.text(13, if shown { th.ink } else { th.ink_soft }),
            section.title(),
            r.w - 36,
        );
        if section
            .rows()
            .iter()
            .any(|setting| setting.differs(&open.now, &open.kept))
        {
            paint::fill_circle(
                surface,
                (r.right() - 14) as f32,
                (r.y + r.h / 2) as f32,
                3.0,
                th.attention,
                255,
            );
        }
    }
    // The keys, under the sections.
    let keys_y = section_rect(layout, ShellSettingsSectionV1::ALL.len()).y + 14;
    for (at, (cap, what)) in [
        ("↑↓", "選ぶ"),
        ("←→", "変える"),
        ("Enter", "入れる"),
        ("Esc", "閉じる"),
    ]
    .into_iter()
    .enumerate()
    {
        let y = keys_y + at as i32 * 24;
        if y + 20 > nav(layout).bottom() {
            break;
        }
        let nav = nav(layout);
        let left = nav.x + 4 + widgets::key_cap_width(surface, "Enter");
        let _ = widgets::key_cap(surface, left, y + 10, cap);
        let _ = paint::text(
            surface,
            left + 10,
            th.text_top(y + 10, 11),
            th.text(11, th.ink_faint),
            what,
            nav.w - (left - nav.x) - 10,
        );
    }
    // The section: its name, what it holds, a sample of the prompt for the
    // terminal's, and its rows.
    let pane = pane(layout);
    let _ = paint::text(
        surface,
        pane.x,
        th.text_top(pane.y + 16, 15),
        th.text(15, th.ink).semibold(),
        open.section.title(),
        pane.w,
    );
    let _ = paint::text(
        surface,
        pane.x,
        th.text_top(pane.y + 38, 11),
        th.text(11, th.ink_faint),
        open.section.note(),
        pane.w,
    );
    if open.section == ShellSettingsSectionV1::Terminal {
        draw_preview(
            surface,
            ShellRect {
                x: pane.x,
                y: pane.y + HEAD_H,
                w: pane.w,
                h: PREVIEW_H - 10,
            },
            &open.now,
            live,
        );
    }
    // The wash of the row the keyboard is on, under the rows: it slides
    // over those between.
    if let Some(r) = chosen_rect(layout, &open) {
        let touch = snap.ui.touch(ShellHitV1::SettingsRow(open.row));
        widgets::chosen_row(
            surface,
            super::pointer::chosen_drawn(&snap.ui, r),
            live,
            touch,
        );
    }
    for (row, setting) in open.section.rows().iter().enumerate() {
        let r = row_rect(layout, open.section, row);
        if r.bottom() > pane.bottom() {
            break;
        }
        let focused = usize::from(open.row) == row;
        draw_row(surface, r, *setting, &open, focused, snap, row as u8, live);
    }
    // The footer: what changed and what can be done with it.
    let foot = foot(layout);
    paint::fill_rect(
        surface,
        ShellRect {
            x: foot.x,
            y: foot.y,
            w: foot.w,
            h: 1,
        },
        paint::mix(th.card, th.line, 0.1),
    );
    let fcy = foot.y + foot.h / 2;
    let count = open.changed();
    let mut status = ShellText::EMPTY;
    let (dot, words) = if open.leaving.is_some() {
        let _ = write!(status, "変更が {count} 件あります。保存しますか？");
        (Some(th.attention), status.as_str())
    } else if count > 0 {
        let _ = write!(status, "保存していない変更が {count} 件あります");
        (Some(th.attention), status.as_str())
    } else if open.saved {
        (Some(th.ok), "保存しました。次の起動でもこのままです")
    } else {
        (None, "開いたときから変えていません")
    };
    let mut x = foot.x + 4;
    if let Some(color) = dot {
        paint::fill_circle(surface, (x + 4) as f32, fcy as f32, 4.0, color, 255);
        x += 16;
    }
    let _ = paint::text(
        surface,
        x,
        th.text_top(fcy, 13),
        th.text(13, if dot.is_some() { th.ink } else { th.ink_faint }),
        words,
        foot.w / 2,
    );
    if count > 0 || open.leaving.is_some() {
        for (r, which, label) in buttons(layout, &open) {
            if label.is_empty() {
                continue;
            }
            let level = match which {
                ShellSettingsButtonV1::Save | ShellSettingsButtonV1::ConfirmSave => {
                    ButtonLevel::Primary
                }
                ShellSettingsButtonV1::ConfirmStay => ButtonLevel::Quiet,
                _ => ButtonLevel::Normal,
            };
            let touch = snap.ui.touch(ShellHitV1::SettingsButton(which));
            button(surface, r, label, level, touch);
        }
    }
}
