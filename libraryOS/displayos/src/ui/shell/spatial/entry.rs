//! Task used to consume F4 even with the workbench in front. Release that
//! key to the normal menu, arranging and spatial handlers. They still check
//! the actual focus and editing state before changing the view. Do not
//! intercept a tty's input or change the existing Memo exception.

use super::{ShellUiV1, ShellViewV1};

pub(crate) fn task_owns_key(
    ui: &ShellUiV1,
    f4: bool,
    memo_has_keys: impl FnOnce() -> bool,
    shell_has_keys: impl FnOnce() -> bool,
) -> bool {
    ui.palette.is_none()
        && ui.view == ShellViewV1::Task
        && !(f4 && (memo_has_keys() || (!ui.edit && shell_has_keys())))
}

#[test]
fn only_a_foreground_f4_is_released_from_task_with_the_memo_exception_unchanged() {
    use super::super::{ShellConfigV1, ShellPaletteV1};
    let mut ui = ShellUiV1::REST;
    for view in [ShellViewV1::Task, ShellViewV1::Terminal, ShellViewV1::City] {
        ui.view = view;
        for open in [false, true] {
            ui.palette = open.then(|| ShellPaletteV1::open(&ShellConfigV1::DEFAULT, &ui));
            for edit in [false, true] {
                ui.edit = edit;
                for memo in [false, true] {
                    for shell in [false, true] {
                        for f4 in [false, true] {
                            let task = view == ShellViewV1::Task && !open;
                            let prior = task && !(memo && f4);
                            let now = task_owns_key(&ui, f4, || memo, || shell);
                            let changed = task && f4 && !memo && shell && !edit;
                            assert_eq!(prior != now, changed);
                            assert!(!changed || !now);
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn ordinary_task_keys_do_not_consult_the_compositor() {
    let ui = ShellUiV1 {
        view: ShellViewV1::Task,
        ..ShellUiV1::REST
    };
    assert!(task_owns_key(&ui, false, || panic!(), || panic!()));
    assert!(!task_owns_key(&ui, true, || true, || panic!()));
}
