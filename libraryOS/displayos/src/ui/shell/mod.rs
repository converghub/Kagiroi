//! The workbench shell: what Dawn shows once the system is up.
//!
//! The terminal owns the work area; a side column of panels shows the live
//! system. The composition is data (`ShellConfigV1`) and the layout is a pure
//! function of it, so rendering never hard-codes where a panel sits.
//!
//! Rendering is split so that the 1 Hz refresh stays small: a static base
//! that callers cache, and value layers per region that are redrawn only
//! when the fields they read change. Nothing here touches the terminal's
//! text grid except `render_shell_base`, which paints its empty background.

// Parts of this surface are exercised by the host tests before the product
// build calls them (composition validation, region geometry).
#![allow(dead_code)]

extern crate alloc;

mod aliases;
mod almanac;
mod app_dock;
mod apps;
mod arrangement;
mod bar;
mod boot;
mod carry;
mod command;
#[cfg(all(debug_assertions, feature = "reader-restart"))]
pub mod reader_model;
#[cfg(all(
    debug_assertions,
    feature = "reader-restart",
    not(target_arch = "wasm32")
))]
mod reader_view;
#[allow(unused_imports)]
pub use command::{
    CompositionIo, SHELL_WORD_GROUPS, SHELL_WORDS, shell_composition_command, shell_overview,
    shell_word_about,
};
#[allow(unused_imports)]
pub(crate) use command::{console_theme_alias, shell_word};
mod config;
mod custom;
mod describe;
mod dock_set;
mod dots;
mod draw_list;
mod format;
mod fx;
mod grain_paint;
mod grain_scene;
mod guide;
mod history;
mod input_line;
mod kept;
mod keys;
#[allow(unused_imports)]
pub use boot::{boot_grain_scene, boot_material, boot_table_image};
#[allow(unused_imports)]
#[cfg(not(target_arch = "wasm32"))]
pub use draw_list::shell_draw_list_at;
#[allow(unused_imports)]
pub use draw_list::{
    INK_ATLAS_WIDTH, INK_MAX_DENSITY, ShellDrawList, ShellFrameMotion, shell_boot_draw_list,
    shell_draw_list, shell_draw_list_onto, shell_draw_stage_frame, shell_draw_window,
};
pub mod spatial;
mod stage;
mod stamps;
#[allow(unused_imports)]
pub use grain_scene::{GrainScene, paint_grain_reference};
#[allow(unused_imports)]
pub use stage::{
    SHELL_STAGE_AMBIENT_MS, SHELL_STAGE_SAMPLE_MS, ShellStageAskV1, ShellStageFrameV1, ShellStageV1,
};
#[allow(unused_imports)]
pub use stamps::ShellStampV1;
mod layout;
mod menu;
pub mod motion;
#[allow(unused_imports)]
pub use menu::{
    SHELL_MENU_ITEMS, ShellDockPickV1, ShellDockWindowV1, ShellMenuAboutV1, ShellMenuDoV1,
    ShellMenuItemV1, ShellMenuTargetV1, ShellMenuV1, shell_dock_menu, shell_dock_own_menu,
    shell_menu, shell_menu_target,
};
mod glass;
mod home;
mod mac;
mod notices;
mod overview;
mod paint;
mod palette;
mod panels;
mod panes;
mod parts;
mod pen;
mod pixels;
mod pointer;
mod processes;
mod programs;
mod rates;
mod requests;
mod rise;
mod scale;
#[cfg(test)]
#[allow(unused_imports)]
pub use paint::shell_short_texts_for_tests;
#[cfg(test)]
#[allow(unused_imports)]
pub use scale::set_shell_scale_for_tests;
#[allow(unused_imports)]
pub use scale::{DisplayScale, shell_scale};
mod settings;
mod settings_file;
mod sign;
mod snapshot;
mod start;
mod system;
mod task;
mod theme;
mod toasts;
mod trial;
mod undo;
mod update_art;
mod update_board;
mod update_picture;
mod updates;
mod views;
#[allow(unused_imports)]
pub use task::{TaskAction, TaskDrawer, TaskPage, TaskTab};
mod welcome;
mod widgets;

#[allow(unused_imports)]
pub use aliases::{
    SHELL_ALIAS_NAME_MAX, SHELL_ALIAS_SLOTS, SHELL_RESERVED_WORDS, ShellAliasV1, parse_shell_alias,
    shell_alias_expanded, shell_word_is_reserved,
};
#[allow(unused_imports)]
pub use app_dock::{
    SHELL_DOCK_GROWS, SHELL_DOCK_SIZES, ShellAppDockV1, ShellDockBlockV1, ShellDockDoV1,
    ShellDockFaceV1, ShellDockItemV1, ShellDockKeyV1, ShellDockLookV1, ShellDockMoveV1,
    ShellDockNameV1, shell_dock_face,
};
#[allow(unused_imports)]
pub use apps::{
    SHELL_APP_SLOTS, SHELL_COMMAND_MAX, ShellAppV1, ShellCommandV1, ShellOfferV1, parse_shell_app,
    write_shell_app,
};
#[allow(unused_imports)]
pub use arrangement::{
    SHELL_MORE_TERMINALS, ShellArrangementV1, parse_shell_panes, parse_shell_tabs,
    write_shell_arrangement,
};
#[allow(unused_imports)] // the native desktop only
pub use bar::{
    ShellBarAimV1, ShellBarCardV1, ShellBarDoV1, ShellBarPlanV1, ShellBarSignV1, ShellBarStepV1,
    ShellBarUiV1, shell_bar_content, shell_bar_place, shell_bar_plan, shell_bar_sheet,
    shell_bar_sign_at, shell_bar_wash,
};
#[allow(unused_imports)]
pub use boot::{
    SHELL_BOOT_ASSEMBLE_MS, ShellBootFrameV1, render_shell_boot_assembly,
    render_shell_boot_assembly_timed, render_shell_boot_frame, shell_boot_band,
};
#[allow(unused_imports)]
pub use carry::{
    ShellCarryImageV1, ShellCarryKindV1, ShellCarryV1, render_carry_ghost, render_carry_zone,
    shell_carry, zone_rect,
};
#[cfg(target_os = "none")]
pub(crate) use config::shell_history_enabled;
#[allow(unused_imports)]
pub use config::{
    SHELL_CONFIG_FILE, SHELL_PANEL_KIND_COUNT, SHELL_PROMPT_ARROW_BYTES, SHELL_PROMPT_NAME_BYTES,
    SHELL_SETTINGS_FILE, SHELL_TOOL_SLOTS, SHELL_UTC_OFFSET_MIN, ShellAiV1, ShellBlockColorsV1,
    ShellConfigErrorV1, ShellConfigV1, ShellCursorV1, ShellFrameV1, ShellKeyboardV1, ShellLightV1,
    ShellPanelKindV1, ShellPanelSlotV1, ShellPromptTextV1, ShellPromptV1, ShellSideV1, ShellStepV1,
    ShellTerminalColorsV1, apply_shell_config, apply_shell_request, load_shell_config,
    note_saved_programs, note_shell_programs, parse_shell_config, parse_shell_utc_offset,
    set_shell_config, set_shell_config_baseline, set_shell_program_reader,
    shell_arrangement_to_save, shell_block_colors, shell_config, shell_config_generation,
    shell_cursor, shell_custom_before, shell_keyboard, shell_program, shell_save_plan_now,
    shell_terminal_colors, step_shell_config, take_saved_programs, take_shell_arrangement,
    with_shell_changes, write_shell_config,
};
#[allow(unused_imports)]
pub use custom::{
    SHELL_CUSTOM_PANELS, SHELL_CUSTOM_VALUES, ShellCustomPanelV1, ShellCustomValueV1, ShellNameV1,
    ShellSeriesSourceV1, ShellValueSourceV1, parse_shell_custom_panel, shell_program_module,
    write_shell_custom_panel,
};
#[allow(unused_imports)] // the host tests only
pub use describe::shell_sources_json;
#[allow(unused_imports)]
pub use dock_set::{SHELL_DOCK_GROW, ShellDockListV1, ShellDockSetV1, ShellDockShowV1};
#[allow(unused_imports)]
pub use dots::{SHELL_DOT_LIMIT, ShellDotV1, ShellMarkV1, shell_mark_point};
#[allow(unused_imports)]
pub use format::shell_date_line;
#[allow(unused_imports)] // the native terminal's `update` only
pub(crate) use format::{shell_clock_line, shell_version_times};
#[allow(unused_imports)]
pub use fx::{
    SHELL_FX_ENTER_MS, SHELL_FX_LEAVE_MS, SHELL_FX_MAX_GRAINS, SHELL_FX_PLAIN_MS,
    SHELL_FX_SETTLE_MS, ShellFxKindV1, ShellFxLookV1, ShellFxV1, render_shell_fx,
    render_shell_fx_timed, shell_fx_cover, shell_fx_duration_ms, shell_fx_grain_count,
    shell_fx_origin,
};
#[allow(unused_imports)]
pub use glass::{Glass, thinner};
#[allow(unused_imports)]
pub use grain_paint::GrainTiming;
#[allow(unused_imports)] // the native desktop's programs only
pub use guide::shell_panel_guide;
#[allow(unused_imports)]
pub use history::{
    SHELL_HISTORY_MESSAGES, ShellMessagesV1, record_shell_message, shell_message_answers,
    with_shell_messages,
};
#[allow(unused_imports)]
pub use home::{ShellDeskV1, ShellDockPlaceV1, shell_dock_room};
#[allow(unused_imports)]
pub use input_line::{SHELL_INPUT_CANDIDATES, ShellInputTextV1, ShellInputV1};
#[allow(unused_imports)]
pub use kept::shell_config_kept;
#[allow(unused_imports)]
pub use keys::{ShellKeysAskV1, shell_key_rows, shell_keys_asked};
#[allow(unused_imports)]
pub use layout::{
    SHELL_DOCK_SLOTS, SHELL_MIN_H, SHELL_MIN_W, SHELL_TOP_BAR_H, ShellChromeV1, ShellDockRequestV1,
    ShellDockV1, ShellLayoutV1, ShellPanelPlacementV1, ShellPlacesV1, ShellRect, shell_layout,
    shell_layout_between, shell_layout_slides, shell_slide_cover, shell_status_host_slot,
    shell_viewport_layout,
};
#[allow(unused_imports)]
pub use mac::{
    HOST_VIEW_READ_MAX, HostViewEventV1, HostViewIoErrorV1, HostViewIoV1, HostViewReceiverV1,
    Ladder, MacText, Mark, Rung, SHELL_MAC_LANE, Seat, SeatState, Seats, ShellMacChangeV1,
    ShellMacLaneV1, ShellMacNoticeV1, ShellMacV1, ShellSeatFormV1, shell_mac_ask_note,
    shell_mac_ladder, shell_mac_lines, shell_mac_mark_pattern, shell_mac_mark_points,
    shell_mac_seat_form, shell_mac_seats, shell_mac_sentence, shell_mac_shutdown_note,
    shell_mac_stirs, shell_mac_wire,
};
#[allow(unused_imports)]
pub use notices::{
    SHELL_MAX_NOTICES, SHELL_NOTICE_FRESH_MS, ShellNoticeKindV1, ShellNoticeOpenV1,
    ShellNoticeTextV1, ShellNoticeV1, ShellNoticesV1, shell_window_notices,
};
#[allow(unused_imports)]
pub use overview::{
    ShellOverviewAtV1, ShellOverviewHitV1, ShellOverviewV1, ShellViewedV1, shell_overview_image,
};
#[allow(unused_imports)]
pub use palette::search::{
    ShellEntrySignV1, shell_search_image, shell_search_rect, shell_search_signs,
};
#[allow(unused_imports)]
pub use palette::{
    SHELL_MESSAGE_ROWS, SHELL_PALETTE_ROWS, ShellActionV1, ShellFileSearchV1, ShellFocusV1,
    ShellIoV1, ShellMemoV1, ShellOutcomeV1, ShellPaletteKeyV1, ShellPaletteRowV1, ShellPaletteV1,
    ShellSheetV1, shell_act, shell_keys_toggled, shell_mac_sheet, shell_messages_toggled,
    shell_palette_entries, shell_palette_key, shell_palette_toggled, shell_view_title,
};
#[allow(unused_imports)]
pub use panes::{
    SHELL_MAX_PANES, ShellDividerV1, ShellPanePlaceV1, ShellPaneV1, ShellPanesV1, ShellSplitSideV1,
};
#[allow(unused_imports)]
pub use parts::SPRING as SHELL_PARTS_SPRING;
#[allow(unused_imports)]
pub use parts::motion::spring::{Spring as ShellSpringV1, SpringParams as ShellSpringParamsV1};
#[allow(unused_imports)]
pub use parts::{
    ShellPartGroupV1, ShellPartInfoV1, ShellPartProbeV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsKeyV1, ShellPartsPendingV1, ShellPartsTextV1, ShellPartsTryV1, ShellPartsV1,
    shell_draw_comparison, shell_part_controls, shell_part_draw, shell_part_moving,
    shell_part_press, shell_part_size, shell_part_try_state, shell_parts_checklist,
    shell_parts_composed, shell_parts_key, shell_parts_opened, shell_parts_pointer,
    shell_parts_registered, shell_parts_stamped, shell_parts_typing, shell_parts_wheel,
};
#[allow(unused_imports)]
pub use pixels::{Image, Place, mix, reduced};
#[allow(unused_imports)] // the native desktop's window of the files only
pub(crate) use pixels::{Round, between, dimmed, laid, over, spread};
#[cfg(target_os = "none")]
pub(crate) use pointer::active_navigation;
#[allow(unused_imports)]
pub use pointer::{
    ShellGripMomentV1, ShellGripPhaseV1, ShellHitV1, ShellPressV1, ShellSlideV1, ShellToolV1,
    ShellUiV1, ShellViewV1, scroll_back_at, set_shell_ui, shell_chosen_moment, shell_chosen_row,
    shell_chosen_sliding, shell_click, shell_grip_moment, shell_grip_moving, shell_hit, shell_look,
    shell_release, shell_slide_ticked, shell_ui,
};
#[allow(unused_imports)]
pub use processes::{
    SHELL_PROCESS_ROWS, ShellProcessKindV1, ShellProcessListV1, ShellProcessSeenV1, ShellProcessV1,
    set_shell_processes,
};
#[allow(unused_imports)] // the native desktop's store only
pub use programs::{
    SHELL_PROGRAM_FILES, SHELL_PROGRAM_FUEL, SHELL_PROGRAM_MEMORY_MAX, SHELL_PROGRAM_MODULE_MAX,
    SHELL_PROGRAM_SAVED_MAX, ShellCodeV1, ShellModulesV1, ShellSavePlanV1, ShellSaveRefusedV1,
    ShellSavedV1, ShellStoredV1, ShellUnpairedV1, shell_program_file, shell_save_plan,
    shell_saved_whole,
};
#[allow(unused_imports)] // the native desktop's feed only
pub use rates::ShellRateMeterV1;
#[allow(unused_imports)] // the native desktop only
pub use requests::{
    SHELL_ASK_TEXT_MAX, SHELL_FIX_MAX, SHELL_TRY_DROPPED_MS, SHELL_TRY_EVERY_MS, ShellAskDeskV1,
    ShellAskRefusedV1, ShellAskedV1, ShellAskerV1, ShellAsksV1, ShellShownV1, ShellTriedWatchV1,
    ShellTryV1,
};
#[allow(unused_imports)]
pub use rise::{
    ShellPoseV1, ShellRiseOfV1, ShellRiseSeenV1, ShellRiseStartV1, ShellRiseV1, ShellRisesV1,
    ShellRisingV1, ShellStandsV1, ShellTrailV1, ShellWentV1, shell_went,
};
#[allow(unused_imports)]
pub use settings::{
    ShellSettingKindV1, ShellSettingV1, ShellSettingsButtonV1, ShellSettingsKeyV1,
    ShellSettingsSectionV1, ShellSettingsV1, ShellSettingsValuesV1, shell_settings_chosen,
    shell_settings_dock_kept, shell_settings_dragged, shell_settings_in_view, shell_settings_key,
    shell_settings_leave, shell_settings_moving, shell_settings_opened, shell_settings_wheel,
    shell_text_edited,
};
#[allow(unused_imports)]
pub use settings_file::{
    SHELL_SETTINGS_FORMAT, parse_shell_saved, parse_shell_settings, parse_shell_settings_json,
    write_shell_settings_json,
};
#[allow(unused_imports)]
pub use sign::{SIGN_MAX_BYTES, SIGN_MAX_PARTS, Sign};
#[allow(unused_imports)]
pub use snapshot::{
    SHELL_HISTORY_LEN, SHELL_MAX_EVENTS, SHELL_MAX_WINDOWS, SHELL_PROGRAM_OUTPUTS,
    SHELL_START_NOTES, SHELL_START_PROGRAMS, SHELL_STARTUP_STEPS, SHELL_TOTALS, ShellDiskV1,
    ShellEventV1, ShellInputLatencyV1, ShellLinuxV1, ShellNetV1, ShellNoteV1, ShellPaceV1,
    ShellProgramStateV1, ShellProgramV1, ShellPulseV1, ShellSnapshotV1, ShellStartV1,
    ShellStartupV1, ShellTermLinesV1, ShellWindowV1, ShellWorkV1, shell_storage_label,
};
#[allow(unused_imports)]
pub use start::ShellOpenV1;
#[allow(unused_imports)]
pub use system::{
    ShellSystemPageV1, ShellSystemUiV1, shell_system_came, shell_system_key, shell_system_moving,
};
#[allow(unused_imports)]
pub use theme::{
    SHELL_TEXT_BODY, SHELL_TEXT_NOTE, SHELL_TEXT_STRONG, SHELL_TEXT_TITLE, ShellFontV1,
    ShellLightColorsV1, ShellLightPartV1, ShellRgbV1, ShellThemePresetV1, ShellThemeTokenV1,
    ShellThemeV1, ShellThemeValueV1, parse_shell_color,
};
#[allow(unused_imports)]
pub use toasts::{
    SHELL_HUNG_EDGE, SHELL_TOAST_AGAIN, SHELL_TOAST_ASK_LIFE_MS, SHELL_TOAST_BACK,
    SHELL_TOAST_LATER, SHELL_TOAST_LIFE_MS, SHELL_TOAST_MARGIN, SHELL_TOAST_OPEN, SHELL_TOAST_W,
    SHELL_TOASTS_SHOWN, ShellHungV1, ShellToastHitV1, ShellToastV1, ShellToastsV1,
    shell_toast_lines,
};
#[allow(unused_imports)]
pub use trial::{SHELL_TRIAL_UNSEEN, ShellTrialV1, ShellWorkedV1};
#[allow(unused_imports)]
pub use undo::{
    SHELL_CHANGE_ROWS, SHELL_UNDO_DEPTH, ShellChangeSourceV1, ShellChangeV1, ShellChangesV1,
    ShellUndoRefusedV1,
};
#[allow(unused_imports)] // the native desktop's package store only
pub use update_board::{
    ShellMomentV1, ShellPackageStateV1, ShellPackageV1, ShellReachV1, ShellShelfItemV1,
    ShellShelfStandV1, ShellStoreyV1, ShellUpdateChangeV1, ShellUpdateMakingV1,
    ShellUpdateWaitingV1, ShellUpdateWayV1, ShellUpdatesV1,
};
#[allow(unused_imports)] // as above
pub use update_picture::{ShellInstalledV1, ShellPictureV1, shell_emblem, shell_picture};
#[allow(unused_imports)] // as above
pub use updates::{
    ShellUpdatesKeyV1, ShellUpdatesPressV1, ShellUpdatesUiV1, set_shell_updates,
    shell_updates_chosen, shell_updates_key, shell_updates_moving, shell_updates_stir,
};
pub use views::shell_tab_order_moved;
#[allow(unused_imports)] // the native desktop's first start only
pub use welcome::{
    ShellWelcomeAskV1, ShellWelcomeCardV1, ShellWelcomeDoV1, ShellWelcomeKeyV1, ShellWelcomePageV1,
    ShellWelcomePlanV1, ShellWelcomeV1, shell_welcome_foot, shell_welcome_over_dock,
    shell_welcome_page, shell_welcome_place, shell_welcome_rings, shell_welcome_sheet,
};
#[allow(unused_imports)]
pub use widgets::ButtonLevel as ShellButtonLevelV1;
// The buttons of a window's title band: only a display with a window
// manager to answer them draws them.
#[cfg(not(target_arch = "wasm32"))]
pub use views::{ShellWindowMarkV1, draw_window_mark, draw_window_title};

use paint::Surface;

/// Number of independently refreshed regions: top bar state, clock, status
/// bar, top bar tools, rail, tabs, the view in the work area, the mark, the
/// terminal's frame and scrollbar, the Mac's mark, then one per panel kind in
/// `ShellPanelKindV1::ALL` order.
pub const SHELL_REGION_COUNT: usize = panels::REGION_COUNT;
/// The region of the view in the work area, when it is not the terminal.
pub const SHELL_REGION_VIEW: usize = panels::REGION_VIEW;

/// The surface a layout was made for, over its pixels in `buf`. `layout` is
/// the layout as callers hold it; what is drawn on the surface is drawn from
/// `layout.in_units()`.
fn surface_of<'a>(buf: &'a mut [u32], layout: &ShellLayoutV1) -> Option<Surface<'a>> {
    let (w, h) = (layout.w.max(0) as usize, layout.h.max(0) as usize);
    if w == 0 || h == 0 {
        return None;
    }
    Surface::over(buf, w, h, layout.theme)
}

/// A plain surface over the `w` x `h` pixels of `buf`, in the look `th`.
fn plain_surface(buf: &mut [u32], w: i32, h: i32, th: ShellThemeV1) -> Option<Surface<'_>> {
    Surface::over(buf, w.max(0) as usize, h.max(0) as usize, th)
}

/// Draws a button saying `label` at `level` filling a `w` x `h` surface:
/// the part every face of the shell draws its buttons with. `lit` is how
/// far the pointer's touch has come, 0.0 to 1.0.
#[allow(clippy::too_many_arguments)]
pub fn render_shell_button(
    buf: &mut [u32],
    w: i32,
    h: i32,
    th: ShellThemeV1,
    label: &str,
    level: ShellButtonLevelV1,
    lit: f32,
    pressed: bool,
) {
    if let Some(mut surface) = plain_surface(buf, w, h, th) {
        let r = ShellRect {
            x: 0,
            y: 0,
            w: surface.w as i32,
            h: surface.h as i32,
        };
        widgets::button(&mut surface, r, label, level, lit, pressed);
    }
}

/// Draws a strip of underlined tabs filling a `w` x `h` surface: `chosen`
/// in ink with the accent's line under it, sliding from `from` (the tab and
/// how far along, 0.0 to 1.0) while it moves. Returns each tab's left and
/// width; a strip too narrow for all is moved along to show `chosen`.
#[allow(clippy::too_many_arguments)]
pub fn render_shell_tabs(
    buf: &mut [u32],
    w: i32,
    h: i32,
    th: ShellThemeV1,
    accent: ShellRgbV1,
    labels: &[&str],
    chosen: usize,
    from: Option<(usize, f32)>,
) -> alloc::vec::Vec<(i32, i32)> {
    match plain_surface(buf, w, h, th) {
        Some(mut surface) => {
            let strip = ShellRect {
                x: 0,
                y: 0,
                w: surface.w as i32,
                h: surface.h as i32,
            };
            let tabs = widgets::tabs(&mut surface, strip, labels, chosen, from, accent);
            // Callers place what they draw beside a tab in the strip's pixels.
            tabs.into_iter()
                .map(|(x, w)| {
                    let r = surface.place(ShellRect { x, y: 0, w, h: 1 });
                    (r.x, r.w)
                })
                .collect()
        }
        None => alloc::vec::Vec::new(),
    }
}

/// Static layer for the whole surface, including the empty terminal
/// background. Callers cache it and restore from it.
pub fn render_shell_base(buf: &mut [u32], layout: &ShellLayoutV1) {
    render_shell_base_with_backdrop(buf, layout, None);
}

pub fn render_shell_base_with_backdrop(
    buf: &mut [u32],
    layout: &ShellLayoutV1,
    backdrop: Option<(usize, &[u8])>,
) {
    if let Some(mut surface) = surface_of(buf, layout) {
        panels::draw_base(&mut surface, &layout.in_units(), backdrop);
    }
}

/// Draws the values of one region, kept inside the region's own pixels on a
/// display with a scale: there a stroke at a region's edge may round a pixel
/// past it, and what is redrawn region by region must not reach a neighbor.
fn draw_region(
    surface: &mut Surface<'_>,
    own: &ShellLayoutV1,
    region: usize,
    snapshot: &ShellSnapshotV1,
    motion: panels::Motion<'_>,
) {
    surface.keep_inside(Some(panels::region_rect(own, region)));
    panels::draw_region_values(surface, own, region, snapshot, motion);
    surface.keep_inside(None);
}

/// Value layers of every region; expects the base layer underneath.
pub fn render_shell_values(buf: &mut [u32], layout: &ShellLayoutV1, snapshot: &ShellSnapshotV1) {
    if let Some(mut surface) = surface_of(buf, layout) {
        let own = layout.in_units();
        for region in 0..SHELL_REGION_COUNT {
            draw_region(&mut surface, &own, region, snapshot, panels::Motion::NONE);
        }
    }
}

/// `render_shell_values` for the scene that assembles the desktop: the dots
/// that carry quantities are not drawn but returned, in the order they were
/// placed, so that the scene can fly each one to its place. Drawing the
/// returned dots where they stand gives exactly `render_shell_values`.
pub fn render_shell_values_without_dots(
    buf: &mut [u32],
    layout: &ShellLayoutV1,
    snapshot: &ShellSnapshotV1,
) -> alloc::vec::Vec<ShellDotV1> {
    let mut taken = alloc::vec::Vec::new();
    if taken.try_reserve_exact(SHELL_DOT_LIMIT).is_err() {
        // Without memory for them the dots are drawn in place.
        render_shell_values(buf, layout, snapshot);
        return taken;
    }
    if let Some(mut surface) = surface_of(buf, layout) {
        surface.dots = Some(&mut taken);
        let own = layout.in_units();
        for region in 0..SHELL_REGION_COUNT {
            draw_region(&mut surface, &own, region, snapshot, panels::Motion::NONE);
        }
    }
    taken
}

/// How long a notice takes to arrive in the bottom bar: while it does the
/// shell is drawn every frame.
pub const SHELL_NOTICE_ARRIVE_MS: u64 = panels::NOTICE_ARRIVE_MS;
/// What the shell's own terminal is called: the title of its card, its
/// tab in the top bar, its row among the windows.
pub const SHELL_TERMINAL_TITLE: &str = SHELL_TERMINAL_TITLES[0];
/// What the terminals are called, the first one first.
pub const SHELL_TERMINAL_TITLES: [&str; 1 + SHELL_MORE_TERMINALS] =
    ["端末", "端末 2", "端末 3", "端末 4"];
/// Room between the bottom bar's hint of the keys and what stands right of it.
#[allow(dead_code)]
pub const SHELL_STATUS_HINT_GAP: i32 = panels::SHELL_STATUS_HINT_GAP;

/// Draws the command palette over a finished surface; nothing while it is
/// closed. The sheet lies inside the work area, over the terminal's text,
/// so the caller holds the terminal while it is open and puts the text back
/// when it closes.
pub fn render_shell_palette(buf: &mut [u32], layout: &ShellLayoutV1, snapshot: &ShellSnapshotV1) {
    if let Some(mut surface) = surface_of(buf, layout) {
        palette::draw(&mut surface, &layout.in_units(), snapshot);
    }
}

/// The part of the surface the open palette covers, scrim included: the
/// work area.
pub fn shell_palette_cover(layout: &ShellLayoutV1) -> ShellRect {
    layout.main
}

/// The palette's sheet with its shadow, for callers that damage only what
/// changed while it stays open.
pub fn shell_palette_sheet(layout: &ShellLayoutV1) -> ShellRect {
    let sheet = palette::sheet_cover(&layout.in_units());
    layout.pixels().place(ShellRect {
        x: sheet.x - 12,
        y: sheet.y - 12,
        w: sheet.w + 24,
        h: sheet.h + 32,
    })
}

/// Which regions render differently between two snapshots. A custom panel
/// changes with the values its definition in `layout` names.
pub fn shell_region_changes(
    layout: &ShellLayoutV1,
    prev: &ShellSnapshotV1,
    next: &ShellSnapshotV1,
) -> [bool; SHELL_REGION_COUNT] {
    panels::region_changes(&layout.in_units(), prev, next)
}

/// Surface rectangle of a region; empty for a panel that is not placed.
pub fn shell_region_rect(layout: &ShellLayoutV1, region: usize) -> ShellRect {
    if region < SHELL_REGION_COUNT {
        layout
            .pixels()
            .place(panels::region_rect(&layout.in_units(), region))
    } else {
        ShellRect::EMPTY
    }
}

/// Background sampling must not copy the uncovered work area from its
/// scratch frame over the modal sheet already on screen.
pub fn shell_visible_refresh_regions(
    layout: &ShellLayoutV1,
    ui: &ShellUiV1,
    changed: &mut [bool; SHELL_REGION_COUNT],
) {
    if ui.palette.is_some() {
        for (region, dirty) in changed.iter_mut().enumerate() {
            if shell_region_rect(layout, region).intersects(layout.main) {
                *dirty = false;
            }
        }
    }
}

/// Names of the panels the composition shows but the column has no room
/// for, in composition order.
pub fn shell_unplaced_panels<'a>(
    layout: &ShellLayoutV1,
    cfg: &'a ShellConfigV1,
) -> impl Iterator<Item = &'a str> + 'a {
    let placed = layout.panels;
    cfg.panels
        .iter()
        .filter(move |slot| without_room(&placed, cfg, slot.kind, slot.enabled))
        .map(|slot| cfg.panel_name(slot.kind))
}

/// The shown panels a change of the composition from `before` to `after`
/// leaves without room in the column, on a `size` surface with the
/// terminal's `cell`: those with room before it, or not shown before it.
/// A panel that had no room before the change is not named again, so a
/// change of the light says nothing about a panel the size never fits.
pub fn shell_newly_unplaced_panels<'a>(
    size: (usize, usize),
    console: bool,
    cell: (usize, usize),
    before: &ShellConfigV1,
    after: &'a ShellConfigV1,
) -> impl Iterator<Item = &'a str> + 'a {
    let layout = |cfg: &ShellConfigV1| shell_layout(size.0, size.1, cfg, console, cell.0, cell.1);
    let mut had_no_room = [false; SHELL_PANEL_KIND_COUNT];
    if let Some(was) = layout(before) {
        for slot in before.panels.iter() {
            had_no_room[slot.kind.index()] =
                without_room(&was.panels, before, slot.kind, slot.enabled);
        }
    }
    let now = layout(after).map(|now| now.panels);
    after
        .panels
        .iter()
        .filter(move |slot| {
            now.is_some_and(|placed| without_room(&placed, after, slot.kind, slot.enabled))
                && !had_no_room[slot.kind.index()]
        })
        .map(|slot| after.panel_name(slot.kind))
}

/// Whether the shown panel `kind` of `cfg` is on the screen.
pub fn shell_panel_has_room(
    size: (usize, usize),
    console: bool,
    cell: (usize, usize),
    cfg: &ShellConfigV1,
    kind: ShellPanelKindV1,
) -> bool {
    shell_layout(size.0, size.1, cfg, console, cell.0, cell.1)
        .is_some_and(|layout| layout.panels.iter().flatten().any(|p| p.kind == kind))
}

/// True when a shown panel of `cfg` has no place among `placed`.
fn without_room(
    placed: &[Option<ShellPanelPlacementV1>; SHELL_PANEL_KIND_COUNT],
    cfg: &ShellConfigV1,
    kind: ShellPanelKindV1,
    enabled: bool,
) -> bool {
    enabled && cfg.side != ShellSideV1::Hidden && !placed.iter().flatten().any(|p| p.kind == kind)
}

/// How long a changed value takes to settle, in milliseconds.
pub const SHELL_MOTION_MS: u64 = panels::MOTION_MS;

/// How long the parts of the shell take to move to a new layout: as long
/// as any part takes to move (`motion::MOVE_MS`), so panels that make room
/// for a carried one move like everything else.
pub const SHELL_SLIDE_MS: u64 = motion::MOVE_MS;

/// Where a movement that is `permille` of its time along stands, eased so
/// that it starts fast and settles gently (`motion::ease_out`); 0.0 at the
/// start, 1.0 at the end.
pub fn shell_slide_progress(permille: u32) -> f32 {
    motion::ease_out(permille.min(1000) as f32 / 1000.0)
}

/// True for a region whose values move when they change.
pub fn shell_region_animates(region: usize) -> bool {
    region < SHELL_REGION_COUNT && panels::region_animates(region)
}

/// Brings `frame` (base plus the values of an earlier snapshot) up to
/// `snapshot`: restores the cached base under each changed region and redraws
/// only that region's values. Returns how many regions were redrawn.
pub fn shell_redraw_regions(
    frame: &mut [u32],
    base: &[u32],
    layout: &ShellLayoutV1,
    snapshot: &ShellSnapshotV1,
    changed: &[bool; SHELL_REGION_COUNT],
) -> usize {
    shell_redraw_regions_in_motion(frame, base, layout, None, snapshot, changed, 1000)
}

/// `shell_redraw_regions` for one frame of the change from `prev` to
/// `snapshot`: `permille` is 0 at `prev` and 1000 at `snapshot`. Regions that
/// do not animate show `snapshot` at once.
pub fn shell_redraw_regions_in_motion(
    frame: &mut [u32],
    base: &[u32],
    layout: &ShellLayoutV1,
    prev: Option<&ShellSnapshotV1>,
    snapshot: &ShellSnapshotV1,
    changed: &[bool; SHELL_REGION_COUNT],
    permille: u32,
) -> usize {
    let motion = panels::Motion {
        prev,
        t: permille.min(1000) as f32 / 1000.0,
    };
    let Some(mut surface) = surface_of(frame, layout) else {
        return 0;
    };
    if base.len() < surface.buf.len() {
        return 0;
    }
    let (own, map) = (layout.in_units(), layout.pixels());
    let stride = surface.pixels().0;
    let mut redrawn = 0usize;
    for region in 0..SHELL_REGION_COUNT {
        if !changed[region] {
            continue;
        }
        let r = map.place(panels::region_rect(&own, region));
        let x0 = r.x.clamp(0, layout.w) as usize;
        let x1 = r.right().clamp(0, layout.w) as usize;
        let y0 = r.y.clamp(0, layout.h) as usize;
        let y1 = r.bottom().clamp(0, layout.h) as usize;
        if x0 >= x1 || y0 >= y1 {
            continue;
        }
        if region != SHELL_REGION_VIEW || !spatial::covers_view(&own) {
            for y in y0..y1 {
                let row = y * stride;
                surface.buf[row + x0..row + x1].copy_from_slice(&base[row + x0..row + x1]);
            }
        }
        draw_region(&mut surface, &own, region, snapshot, motion);
        redrawn += 1;
    }
    redrawn
}

/// One frame of a move that keeps the work area in place, drawn into
/// `frame` without drawing the whole surface: inside `cover` (see
/// `shell_slide_cover`) the `ground` is put back, then the panels of
/// `layout` and the values of every region that lies there are drawn over
/// it. `ground` is the static layer of the layout the move ends in, drawn
/// without its panels. The result is, pixel for pixel, a full render of
/// `layout`, provided `frame` showed a frame of the same move before.
pub fn shell_redraw_cover(
    frame: &mut [u32],
    ground: &[u32],
    layout: &ShellLayoutV1,
    snapshot: &ShellSnapshotV1,
    cover: &[ShellRect; 2],
) {
    let Some(mut surface) = surface_of(frame, layout) else {
        return;
    };
    if ground.len() < surface.buf.len() {
        return;
    }
    let (own, map) = (layout.in_units(), layout.pixels());
    let stride = surface.pixels().0;
    for r in cover {
        let x0 = r.x.clamp(0, layout.w) as usize;
        let x1 = r.right().clamp(0, layout.w) as usize;
        let y0 = r.y.clamp(0, layout.h) as usize;
        let y1 = r.bottom().clamp(0, layout.h) as usize;
        if x0 >= x1 {
            continue;
        }
        for y in y0..y1 {
            let row = y * stride;
            surface.buf[row + x0..row + x1].copy_from_slice(&ground[row + x0..row + x1]);
        }
    }
    panels::draw_cards(&mut surface, &own);
    for region in 0..SHELL_REGION_COUNT {
        let r = map.place(panels::region_rect(&own, region));
        if cover.iter().any(|c| c.intersects(r)) {
            draw_region(&mut surface, &own, region, snapshot, panels::Motion::NONE);
        }
    }
}

/// Copies `src` over `dst` everywhere except the terminal's text grid, whose
/// pixels belong to the terminal once the surface exists.
pub fn shell_copy_outside_terminal(dst: &mut [u32], src: &[u32], layout: &ShellLayoutV1) {
    let (w, h) = (layout.w.max(0) as usize, layout.h.max(0) as usize);
    let len = w.saturating_mul(h).min(dst.len()).min(src.len());
    let hole = layout.term.unwrap_or(ShellRect::EMPTY);
    let hx0 = hole.x.clamp(0, layout.w) as usize;
    let hx1 = hole.right().clamp(0, layout.w) as usize;
    for y in 0..h {
        let row = y * w;
        if row + w > len {
            break;
        }
        let in_hole = !hole.is_empty() && (y as i32) >= hole.y && (y as i32) < hole.bottom();
        if in_hole && hx0 < hx1 {
            dst[row..row + hx0].copy_from_slice(&src[row..row + hx0]);
            dst[row + hx1..row + w].copy_from_slice(&src[row + hx1..row + w]);
        } else {
            dst[row..row + w].copy_from_slice(&src[row..row + w]);
        }
    }
}

/// Copies the changed part of each flagged region from `src` (the off-screen
/// frame) to `dst` (the surface). Returns the copied rectangles, their count
/// and the pixels they cover. Pixels outside the flagged regions are neither
/// compared nor written, and neither are those of the terminal's text grid,
/// even where a region spans it (the frame of the terminal's pane does), so
/// the terminal's text grid is never touched.
pub fn shell_commit_regions(
    dst: &mut [u32],
    src: &[u32],
    layout: &ShellLayoutV1,
    changed: &[bool; SHELL_REGION_COUNT],
) -> ([ShellRect; SHELL_REGION_COUNT], usize, usize) {
    let mut rects = [ShellRect::EMPTY; SHELL_REGION_COUNT];
    let mut count = 0usize;
    let mut dirty_px = 0usize;
    let (w, h) = (layout.w.max(0) as usize, layout.h.max(0) as usize);
    if w.saturating_mul(h) > dst.len().min(src.len()) {
        return (rects, 0, 0);
    }
    let hole = layout.term.unwrap_or(ShellRect::EMPTY);
    let hx0 = hole.x.clamp(0, layout.w) as usize;
    let hx1 = hole.right().clamp(0, layout.w) as usize;
    // The columns `x0..x1` of row `y` that lie outside the grid.
    let outside = |y: usize, x0: usize, x1: usize| -> [(usize, usize); 2] {
        if hx0 < hx1 && (hole.y..hole.bottom()).contains(&(y as i32)) {
            [(x0, x1.min(hx0)), (x0.max(hx1), x1)]
        } else {
            [(x0, x1), (x1, x1)]
        }
    };
    let (own, map) = (layout.in_units(), layout.pixels());
    for region in 0..SHELL_REGION_COUNT {
        if !changed[region] {
            continue;
        }
        let r = map.place(panels::region_rect(&own, region));
        let x0 = r.x.clamp(0, layout.w) as usize;
        let x1 = r.right().clamp(0, layout.w) as usize;
        let y0 = r.y.clamp(0, layout.h) as usize;
        let y1 = r.bottom().clamp(0, layout.h) as usize;
        // Bounding box of the pixels that differ inside the region.
        let (mut bx0, mut bx1, mut by0, mut by1) = (x1, x0, y1, y0);
        for y in y0..y1 {
            let row = y * w;
            for (a, b) in outside(y, x0, x1) {
                if a >= b {
                    continue;
                }
                let (p, q) = (&dst[row + a..row + b], &src[row + a..row + b]);
                let Some(first) = p.iter().zip(q).position(|(p, q)| p != q) else {
                    continue;
                };
                let last = p.iter().zip(q).rposition(|(p, q)| p != q).unwrap_or(first);
                bx0 = bx0.min(a + first);
                bx1 = bx1.max(a + last + 1);
                by0 = by0.min(y);
                by1 = y + 1;
            }
        }
        if bx0 >= bx1 || by0 >= by1 {
            continue;
        }
        for y in by0..by1 {
            let row = y * w;
            for (a, b) in outside(y, bx0, bx1) {
                if a < b {
                    dst[row + a..row + b].copy_from_slice(&src[row + a..row + b]);
                }
            }
        }
        rects[count] = ShellRect {
            x: bx0 as i32,
            y: by0 as i32,
            w: (bx1 - bx0) as i32,
            h: (by1 - by0) as i32,
        };
        count += 1;
        dirty_px += (bx1 - bx0) * (by1 - by0);
    }
    (rects, count, dirty_px)
}

/// Copies the changed part of each of `rects` from `src` (the off-screen
/// frame) to `dst` (the surface), like `shell_commit_regions` does for
/// regions: pixels outside them are neither compared nor written, and
/// neither are those of the terminal's text grid. Returns the copied
/// rectangles, their count and the pixels they cover.
pub fn shell_commit_rects(
    dst: &mut [u32],
    src: &[u32],
    layout: &ShellLayoutV1,
    rects: &[ShellRect],
) -> (alloc::vec::Vec<ShellRect>, usize) {
    let mut out = alloc::vec::Vec::new();
    let mut dirty_px = 0usize;
    let (w, h) = (layout.w.max(0) as usize, layout.h.max(0) as usize);
    if w.saturating_mul(h) > dst.len().min(src.len()) {
        return (out, 0);
    }
    let hole = layout.term.unwrap_or(ShellRect::EMPTY);
    let hx0 = hole.x.clamp(0, layout.w) as usize;
    let hx1 = hole.right().clamp(0, layout.w) as usize;
    // The columns `x0..x1` of row `y` that lie outside the grid.
    let outside = |y: usize, x0: usize, x1: usize| -> [(usize, usize); 2] {
        if hx0 < hx1 && (hole.y..hole.bottom()).contains(&(y as i32)) {
            [(x0, x1.min(hx0)), (x0.max(hx1), x1)]
        } else {
            [(x0, x1), (x1, x1)]
        }
    };
    for r in rects {
        let x0 = r.x.clamp(0, layout.w) as usize;
        let x1 = r.right().clamp(0, layout.w) as usize;
        let y0 = r.y.clamp(0, layout.h) as usize;
        let y1 = r.bottom().clamp(0, layout.h) as usize;
        let (mut bx0, mut bx1, mut by0, mut by1) = (x1, x0, y1, y0);
        for y in y0..y1 {
            let row = y * w;
            for (a, b) in outside(y, x0, x1) {
                if a >= b {
                    continue;
                }
                let (p, q) = (&dst[row + a..row + b], &src[row + a..row + b]);
                let Some(first) = p.iter().zip(q).position(|(p, q)| p != q) else {
                    continue;
                };
                let last = p.iter().zip(q).rposition(|(p, q)| p != q).unwrap_or(first);
                bx0 = bx0.min(a + first);
                bx1 = bx1.max(a + last + 1);
                by0 = by0.min(y);
                by1 = y + 1;
            }
        }
        if bx0 >= bx1 || by0 >= by1 {
            continue;
        }
        for y in by0..by1 {
            let row = y * w;
            for (a, b) in outside(y, bx0, bx1) {
                if a < b {
                    dst[row + a..row + b].copy_from_slice(&src[row + a..row + b]);
                }
            }
        }
        out.push(ShellRect {
            x: bx0 as i32,
            y: by0 as i32,
            w: (bx1 - bx0) as i32,
            h: (by1 - by0) as i32,
        });
        dirty_px += (bx1 - bx0) * (by1 - by0);
    }
    (out, dirty_px)
}

/// For the host tests: the inside of every cell the parts view shows, with
/// the part's name in the checklist and whether it moves at
/// `snapshot.anim_ms`.
pub fn shell_parts_cells(
    layout: &ShellLayoutV1,
    snapshot: &ShellSnapshotV1,
) -> alloc::vec::Vec<(ShellRect, &'static str, bool)> {
    let mut cells = parts::shown_cells(&layout.in_units(), snapshot);
    let map = layout.pixels();
    for (rect, _, _) in &mut cells {
        *rect = map.place(*rect);
    }
    cells
}

/// In the same surface units as the other parts test helpers.
#[cfg(test)]
pub(super) fn shell_parts_replay_rect(layout: &ShellLayoutV1) -> ShellRect {
    layout
        .pixels()
        .place(parts::replay_rect(&layout.in_units()))
}

/// For the host tests: what the values of a custom panel read, with their
/// units: "42 /s".
#[cfg(test)]
pub(super) fn shell_custom_readings(
    panel: &ShellCustomPanelV1,
    snapshot: &ShellSnapshotV1,
) -> alloc::vec::Vec<alloc::string::String> {
    let read = |value: &ShellCustomValueV1| {
        let (text, unit) = value.read(snapshot, &snapshot.programs[0]);
        alloc::format!("{} {unit}", text.as_str())
    };
    panel.values().iter().map(read).collect()
}

/// For the host tests: where the parts view draws the sample to try of the
/// part `id`, if it shows it.
pub fn shell_parts_try_cell(
    layout: &ShellLayoutV1,
    snapshot: &ShellSnapshotV1,
    id: &str,
) -> Option<ShellRect> {
    parts::try_cell(&layout.in_units(), snapshot, id).map(|cell| layout.pixels().place(cell))
}

/// True while a part the parts view shows moves at `snapshot.anim_ms`: the
/// shell is drawn every frame while it does.
pub fn shell_parts_moving(layout: &ShellLayoutV1, snapshot: &ShellSnapshotV1) -> bool {
    parts::moving_at(layout, snapshot)
}

/// Brings `frame`, which shows the parts view at `prev`, up to `snapshot`,
/// which differs from it only in the motion clock: draws again the inside
/// of each cell whose part moved, and nothing else. Returns the rectangles
/// it drew; empty when the work area shows no parts view or nothing moved.
pub fn shell_redraw_parts(
    frame: &mut [u32],
    layout: &ShellLayoutV1,
    prev: &ShellSnapshotV1,
    snapshot: &ShellSnapshotV1,
) -> alloc::vec::Vec<ShellRect> {
    match surface_of(frame, layout) {
        Some(mut surface) => {
            let mut dirty = parts::redraw_moving(&mut surface, &layout.in_units(), prev, snapshot);
            for rect in &mut dirty {
                *rect = surface.place(*rect);
            }
            dirty
        }
        None => alloc::vec::Vec::new(),
    }
}

/// Carries the terminal's text along when its grid moves on the surface
/// (the column changed sides, a panel set changed the width). The terminal
/// keeps no copy of what it drew, so the pixels themselves are moved: the
/// part both grids can hold goes to the new place, anchored top left, and
/// the rest of the new grid is cleared. Returns false, with the surface
/// untouched, when there is no memory to hold the text during the move.
pub fn shell_move_terminal_grid(
    buf: &mut [u32],
    w: usize,
    h: usize,
    from: ShellRect,
    to: ShellRect,
    background: [u8; 3],
) -> bool {
    let inside = |r: ShellRect| {
        r.x >= 0 && r.y >= 0 && r.right() as usize <= w && r.bottom() as usize <= h && !r.is_empty()
    };
    if !inside(from) || !inside(to) || w.saturating_mul(h) > buf.len() {
        return false;
    }
    let (cw, ch) = (from.w.min(to.w) as usize, from.h.min(to.h) as usize);
    // Move overlapping rows in memmove order, then clear only newly exposed cells.
    for step in 0..ch {
        let row = if to.y > from.y { ch - 1 - step } else { step };
        let src = (from.y as usize + row) * w + from.x as usize;
        let dst = (to.y as usize + row) * w + to.x as usize;
        buf.copy_within(src..src + cw, dst);
    }
    let clear = paint::pack(background);
    for row in 0..to.h as usize {
        let dst = (to.y as usize + row) * w + to.x as usize;
        let kept = if row < ch { cw } else { 0 };
        buf[dst + kept..dst + to.w as usize].fill(clear);
    }
    true
}

/// Header-only picking on press and full-panel picking on release.
pub fn shell_panel_at(
    layout: &ShellLayoutV1,
    x: i32,
    y: i32,
    header: bool,
) -> Option<ShellPanelKindV1> {
    // The header is the top 32 units of a card.
    let head = layout.pixels().len(32);
    layout.panels.iter().flatten().find_map(|panel| {
        let r = panel.rect;
        (x >= r.x && x < r.right() && y >= r.y && y < r.bottom() && (!header || y < r.y + head))
            .then_some(panel.kind)
    })
}
