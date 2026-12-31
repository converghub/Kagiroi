//! One change put onto the saved composition. What a person changes where
//! things are changed by hand (the settings, a desk's search and menus) stays
//! changed at the next start without being asked for. What was only tried at
//! the terminal, or by a program, and not saved does not go along: of the
//! composition in effect, only what this one change touched is taken.

use super::config::{ShellConfigV1, ShellPanelKindV1, ShellPanelSlotV1};
use super::pointer::ShellToolV1;
use super::theme::ShellThemeTokenV1;

/// `saved` with what differs between `before` and `after`. `None` when that
/// changes nothing of it, or when the two do not go together.
pub fn shell_config_kept(
    saved: ShellConfigV1,
    before: &ShellConfigV1,
    after: &ShellConfigV1,
) -> Option<ShellConfigV1> {
    let mut next = saved;
    macro_rules! values {
        ($($name:ident)*) => {
            $( if before.$name != after.$name { next.$name = after.$name; } )*
        };
    }
    values!(
        frame side light light_custom motion mark keyboard rail utc_offset_min prompt ai history
        toasts cursor cursor_blink dock
    );
    if before.theme.preset != after.theme.preset {
        next.theme.preset = after.theme.preset;
    }
    for token in ShellThemeTokenV1::ALL {
        let now = token.get(&after.theme);
        if token.get(&before.theme) != now {
            let _ = token.set(&mut next.theme, now);
        }
    }
    for tool in ShellToolV1::ALL {
        let shown = after.tools.contains(&Some(tool));
        if before.tools.contains(&Some(tool)) != shown {
            next = next.with_tool(tool, shown)?;
        }
    }
    next = customs(next, before, after)?;
    next = panels(next, before, after);
    for app in before.apps() {
        if after.apps().all(|other| other.id != app.id) {
            next = next.without_app(app.id.as_str()).unwrap_or(next);
        }
    }
    for app in after.apps() {
        if before.apps().all(|other| other != app) {
            next = next.with_app(*app)?;
        }
    }
    for alias in before.aliases() {
        if after.aliases().all(|other| other.name != alias.name) {
            next = next.without_alias(alias.name.as_str()).unwrap_or(next);
        }
    }
    for alias in after.aliases() {
        if before.aliases().all(|other| other != alias) {
            next = next.with_alias(*alias).ok()?;
        }
    }
    (next != saved && next.is_valid()).then_some(next)
}

/// The panels a person defined. One that is being tried out is not kept
/// before the person says so; when the trial ends, what it ended in is.
fn customs(
    mut next: ShellConfigV1,
    before: &ShellConfigV1,
    after: &ShellConfigV1,
) -> Option<ShellConfigV1> {
    let slot = |cfg: &ShellConfigV1| cfg.trial.map(|trial| trial.slot());
    let ended = slot(before).filter(|_| after.trial.is_none());
    for (at, (was, now)) in before.custom.iter().zip(&after.custom).enumerate() {
        if slot(after) == Some(at) || (was == now && ended != Some(at)) {
            continue;
        }
        if was.is_defined() && was.id != now.id {
            next = next.without_custom(was.id.as_str()).unwrap_or(next);
        }
        if now.is_defined() {
            next = next.with_custom(*now)?;
        }
    }
    Some(next)
}

/// Which panels the column shows, and their order when that was changed.
fn panels(mut next: ShellConfigV1, before: &ShellConfigV1, after: &ShellConfigV1) -> ShellConfigV1 {
    let shown = |cfg: &ShellConfigV1, kind: ShellPanelKindV1| {
        cfg.panels
            .iter()
            .any(|slot| slot.kind == kind && slot.enabled)
    };
    for slot in after.panels {
        let there = slot
            .kind
            .custom_slot()
            .is_none_or(|at| next.custom[at].is_defined());
        if shown(before, slot.kind) != slot.enabled && (there || !slot.enabled) {
            next = next.with_panel_enabled(slot.kind, slot.enabled);
        }
    }
    let order = |cfg: &ShellConfigV1| cfg.panels.map(|slot| slot.kind);
    if order(before) != order(after) {
        next.panels = order(after).map(|kind| ShellPanelSlotV1 {
            kind,
            enabled: shown(&next, kind),
        });
    }
    next
}
