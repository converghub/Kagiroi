//! Only the state that a view normally relinquishes on closing. The running
//! terminal, theme, configuration and service snapshots remain live in Dawn.
use super::super::{
    ShellConfigV1, ShellPaneV1, ShellPanesV1, ShellPartsV1, ShellSettingsV1, ShellUiV1,
    ShellViewV1, shell_parts_opened, shell_settings_opened, task::retained::Retained,
};

pub(crate) struct Desktop {
    panes: Option<ShellPanesV1>,
    settings: Option<ShellSettingsV1>,
    parts: Option<ShellPartsV1>,
    task: Option<Retained>,
}

impl Desktop {
    pub fn retain(ui: &ShellUiV1) -> Self {
        Self {
            panes: ui.panes,
            // A save/discard decision took effect before the trip began.
            settings: ui.settings.filter(|s| s.leaving().is_none()),
            parts: ui.parts,
            // Register only the view being covered, never a hidden page.
            task: (ui.view == ShellViewV1::Task).then(|| Retained::capture(ui.task)),
        }
    }

    pub fn restore(
        mut self,
        ui: &mut ShellUiV1,
        cfg: &ShellConfigV1,
        still_shown: impl Fn(u16) -> bool,
    ) {
        // A tile may have closed while obscured, or its old id may now
        // describe an unrelated client. Only restore surviving panes.
        while let Some(panes) = self.panes {
            let Some(index) = panes
                .leaves()
                .iter()
                .position(|p| matches!(p, Some(ShellPaneV1::Window(id)) if !still_shown(*id)))
            else {
                break;
            };
            self.panes = panes.without(index);
        }
        ui.panes = self.panes;
        ui.settings = self.settings;
        ui.parts = self.parts;
        if ui.view == ShellViewV1::Task
            && let Some(saved) = self.task
        {
            ui.task = saved.restore();
        }
        *ui = shell_parts_opened(shell_settings_opened(cfg, *ui));
    }
}
