//! Cross-platform file-drag source recognition and anti-false-trigger rules
//! for the floating quick-send shelf.
//!
//! Windows has no global "file drag started" broadcast comparable to macOS's
//! drag pasteboard, and self-drawn file managers (such as Arke) defer starting
//! OLE `DoDragDrop` until the pointer crosses a window boundary or an always-on-
//! top window. This module models a three-layer trigger policy so platform hooks
//! stay thin and every rule is unit-tested:
//!
//! 1. **Generic OLE drag signal** (`sys_drag_image_visible`): when the OS shows
//!    a visible `SysDragImage` window during an active left-button drag, pop the
//!    shelf regardless of the source application.
//! 2. **Generic bottom-right hotzone** (optional): dragging from *any* window
//!    into the bottom-right corner hotzone pops the shelf so deferred-OLE apps
//!    immediately hand off to OLE drag-and-drop.
//! 3. **Built-in & user-configured file managers** with non-client chrome and
//!    window-move guards so dragging titlebars or resizing windows never pops
//!    the shelf by mistake.

/// Screen-space rectangle in physical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WindowRect {
    /// Left edge (inclusive).
    pub left: i32,
    /// Top edge (inclusive).
    pub top: i32,
    /// Right edge (exclusive).
    pub right: i32,
    /// Bottom edge (exclusive).
    pub bottom: i32,
}

impl WindowRect {
    /// Width of the rectangle in pixels (clamped to non-negative).
    #[must_use]
    pub const fn width(self) -> i32 {
        let w = self.right - self.left;
        if w > 0 { w } else { 0 }
    }

    /// Height of the rectangle in pixels (clamped to non-negative).
    #[must_use]
    pub const fn height(self) -> i32 {
        let h = self.bottom - self.top;
        if h > 0 { h } else { 0 }
    }
}

/// Snapshot of the window under the pointer when a left-button press begins.
#[derive(Debug, Clone, Copy)]
pub struct DragSourceProbe<'a> {
    /// Window class names walking up from the hit window to its top-level owner.
    pub class_names: &'a [&'a str],
    /// Lower- or mixed-case executable filename (e.g. `"Arke.exe"` or `"arke"`).
    pub process_name: Option<&'a str>,
    /// Outer screen rectangle of the top-level window at button-down.
    pub top_rect: Option<WindowRect>,
    /// Cursor X in physical screen pixels at button-down.
    pub cursor_x: i32,
    /// Cursor Y in physical screen pixels at button-down.
    pub cursor_y: i32,
    /// DPI scale factor (`>= 1.0`) of the source window.
    pub dpi_scale: f32,
}

/// Classification of the window where a drag started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DragSourceKind {
    /// Native Windows Explorer or desktop shell.
    Explorer,
    /// Built-in third-party file manager or user-configured custom entry.
    ThirdPartyFileManager,
    /// Any other application (eligible only via generic OLE drag or hotzone).
    Other,
}

/// Built-in native Windows Explorer / desktop window classes.
const EXPLORER_CLASSES: &[&str] = &[
    "CabinetWClass",
    "ExploreWClass",
    "Progman",
    "WorkerW",
    "SHELLDLL_DefView",
];

/// Built-in third-party file manager window classes.
const THIRD_PARTY_CLASSES: &[&str] = &[
    "ArkeWindow",
    "TTOTAL_CMD",
    "dopus.lister",
    "OneCommander",
    "FreeCommanderXE.SingleInst",
    "Q-Dir",
];

/// Built-in third-party file manager executable stems (lowercase, no `.exe`).
const THIRD_PARTY_PROCESSES: &[&str] = &[
    "arke",
    "totalcmd",
    "totalcmd64",
    "dopus",
    "onecommander",
    "files",
    "xyplorer",
    "doublecmd",
    "freecommander",
    "fpilot",
    "q-dir",
    "q-dir_x64",
    "explorer++",
    "explorerplusplus",
    "multicommander",
    "tablacus",
    "te64",
    "te32",
    "spacedrive",
];

const TITLEBAR_MARGIN_DIPS: f32 = 36.0;
const RESIZE_EDGE_MARGIN_DIPS: f32 = 8.0;
const DRAG_THRESHOLD_PX: i64 = 6;
const HOTZONE_WIDTH_DIPS: f32 = 180.0;
const HOTZONE_HEIGHT_DIPS: f32 = 150.0;

/// Normalizes a user-provided class name or process name for matching.
#[must_use]
fn normalize_token(raw: &str) -> String {
    let trimmed = raw.trim().to_ascii_lowercase();
    trimmed
        .strip_suffix(".exe")
        .unwrap_or(&trimmed)
        .trim()
        .to_owned()
}

/// Splits a comma/semicolon/newline-separated string from Settings into
/// deduplicated non-empty custom drag source tokens.
#[must_use]
pub fn parse_custom_sources(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    for piece in raw.split([',', '，', ';', '；', '\n', '\r']) {
        let trimmed = piece.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !out
            .iter()
            .any(|existing: &String| existing.eq_ignore_ascii_case(trimmed))
        {
            out.push(trimmed.to_owned());
        }
    }
    out
}

/// Formats custom drag source tokens back into a compact display string.
#[must_use]
pub fn format_custom_sources(sources: &[String]) -> String {
    sources.join(", ")
}

/// Classifies the drag source window against Explorer, built-in third-party
/// file managers, and user-configured custom entries.
#[must_use]
pub fn classify_drag_source(
    class_names: &[&str],
    process_name: Option<&str>,
    custom_sources: &[String],
) -> DragSourceKind {
    if class_names
        .iter()
        .any(|class| EXPLORER_CLASSES.contains(class))
    {
        return DragSourceKind::Explorer;
    }

    if class_names.iter().any(|class| {
        THIRD_PARTY_CLASSES
            .iter()
            .any(|known| class.eq_ignore_ascii_case(known))
    }) {
        return DragSourceKind::ThirdPartyFileManager;
    }

    let proc_stem = process_name.map(normalize_token);
    if let Some(stem) = proc_stem.as_deref()
        && THIRD_PARTY_PROCESSES.contains(&stem)
    {
        return DragSourceKind::ThirdPartyFileManager;
    }

    for custom in custom_sources {
        let trimmed = custom.trim();
        if trimmed.is_empty() {
            continue;
        }
        if class_names
            .iter()
            .any(|class| class.eq_ignore_ascii_case(trimmed))
        {
            return DragSourceKind::ThirdPartyFileManager;
        }
        let custom_stem = normalize_token(trimmed);
        if !custom_stem.is_empty() && proc_stem.as_deref() == Some(custom_stem.as_str()) {
            return DragSourceKind::ThirdPartyFileManager;
        }
    }

    DragSourceKind::Other
}

/// Returns whether `(x, y)` lies on a window's titlebar or outer resize border
/// where a left-button drag is almost certainly moving or resizing the window.
#[must_use]
#[allow(clippy::cast_possible_truncation)]
pub fn is_in_window_chrome_margin(rect: WindowRect, x: i32, y: i32, dpi_scale: f32) -> bool {
    if rect.width() <= 0 || rect.height() <= 0 {
        return false;
    }
    let scale = dpi_scale.max(1.0);
    let title_h = (TITLEBAR_MARGIN_DIPS * scale).round() as i32;
    let edge = (RESIZE_EDGE_MARGIN_DIPS * scale).round() as i32;
    y < rect.top + title_h
        || y >= rect.bottom - edge
        || x < rect.left + edge
        || x >= rect.right - edge
}

/// Returns whether `(x, y)` is inside the bottom-right quick-send hotzone of
/// `work_area`.
#[must_use]
#[allow(clippy::cast_possible_truncation)]
pub fn is_in_shelf_hotzone(x: i32, y: i32, work_area: WindowRect, dpi_scale: f32) -> bool {
    if work_area.width() <= 0 || work_area.height() <= 0 {
        return false;
    }
    let scale = dpi_scale.max(1.0);
    let hot_w = (HOTZONE_WIDTH_DIPS * scale).round() as i32;
    let hot_h = (HOTZONE_HEIGHT_DIPS * scale).round() as i32;
    x >= work_area.right - hot_w
        && x <= work_area.right
        && y >= work_area.bottom - hot_h
        && y <= work_area.bottom
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum DragPhase {
    #[default]
    Idle,
    Armed(DragSourceKind),
    Triggered,
    Disarmed,
}

/// Platform-independent state machine for deciding when an active left-button
/// drag should pop the floating quick-send shelf.
#[derive(Debug, Default, Clone)]
pub struct GlobalDragStateMachine {
    phase: DragPhase,
    start_x: i32,
    start_y: i32,
    initial_top_rect: Option<WindowRect>,
    hotzone_enabled: bool,
}

impl GlobalDragStateMachine {
    /// Creates an idle state machine.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            phase: DragPhase::Idle,
            start_x: 0,
            start_y: 0,
            initial_top_rect: None,
            hotzone_enabled: false,
        }
    }

    /// Starts tracking a left-button press from `probe`.
    pub fn on_button_down(
        &mut self,
        probe: &DragSourceProbe<'_>,
        custom_sources: &[String],
        hotzone_enabled: bool,
    ) {
        let kind = classify_drag_source(probe.class_names, probe.process_name, custom_sources);
        let in_chrome = probe.top_rect.is_some_and(|rect| {
            is_in_window_chrome_margin(rect, probe.cursor_x, probe.cursor_y, probe.dpi_scale)
        });
        self.phase = if kind != DragSourceKind::Explorer && in_chrome {
            DragPhase::Disarmed
        } else {
            DragPhase::Armed(kind)
        };
        self.start_x = probe.cursor_x;
        self.start_y = probe.cursor_y;
        self.initial_top_rect = probe.top_rect;
        self.hotzone_enabled = hotzone_enabled;
    }

    /// Returns whether the pointer has crossed the minimum drag threshold and
    /// is still eligible to query OS signals (`SysDragImage` / `GetWindowRect`).
    #[must_use]
    pub fn should_probe_move(&self, x: i32, y: i32) -> bool {
        if !matches!(self.phase, DragPhase::Armed(_)) {
            return false;
        }
        let dx = i64::from(x - self.start_x);
        let dy = i64::from(y - self.start_y);
        dx * dx + dy * dy >= DRAG_THRESHOLD_PX * DRAG_THRESHOLD_PX
    }

    /// Evaluates a pointer move once the drag threshold has been crossed.
    ///
    /// Returns `true` at most once per drag gesture, when the shelf should pop.
    pub fn on_move(
        &mut self,
        x: i32,
        y: i32,
        current_top_rect: Option<WindowRect>,
        sys_drag_image_visible: bool,
        work_area: Option<WindowRect>,
        dpi_scale: f32,
    ) -> bool {
        let DragPhase::Armed(kind) = self.phase else {
            return false;
        };
        if !self.should_probe_move(x, y) {
            return false;
        }

        // If the source window moved or resized, the user is dragging the
        // window itself rather than dragging a file.
        if kind != DragSourceKind::Explorer
            && let (Some(initial), Some(current)) = (self.initial_top_rect, current_top_rect)
            && initial != current
        {
            self.phase = DragPhase::Disarmed;
            return false;
        }

        let should_show = match kind {
            DragSourceKind::ThirdPartyFileManager => true,
            DragSourceKind::Explorer | DragSourceKind::Other => {
                sys_drag_image_visible
                    || (self.hotzone_enabled
                        && work_area.is_some_and(|area| is_in_shelf_hotzone(x, y, area, dpi_scale)))
            }
        };

        if should_show {
            self.phase = DragPhase::Triggered;
        }
        should_show
    }

    /// Finishes the current left-button gesture and returns whether the shelf
    /// was shown during this drag.
    pub fn on_button_up(&mut self) -> bool {
        let released = self.phase == DragPhase::Triggered;
        self.phase = DragPhase::Idle;
        self.initial_top_rect = None;
        released
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_work_area() -> WindowRect {
        WindowRect {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        }
    }

    fn sample_window_rect() -> WindowRect {
        WindowRect {
            left: 100,
            top: 100,
            right: 1100,
            bottom: 800,
        }
    }

    #[test]
    fn classifies_explorer_builtin_and_custom_file_managers() {
        assert_eq!(
            classify_drag_source(
                &["DirectUIHWND", "CabinetWClass"],
                Some("explorer.exe"),
                &[]
            ),
            DragSourceKind::Explorer
        );
        assert_eq!(
            classify_drag_source(&["ArkeWindow"], Some("Arke.exe"), &[]),
            DragSourceKind::ThirdPartyFileManager
        );
        assert_eq!(
            classify_drag_source(&["CustomHost"], Some("Files.exe"), &[]),
            DragSourceKind::ThirdPartyFileManager
        );
        let custom = parse_custom_sources("MyFileMgrWindow, CustomFM.exe; my_other");
        assert_eq!(custom, vec!["MyFileMgrWindow", "CustomFM.exe", "my_other"]);
        assert_eq!(
            classify_drag_source(&["MyFileMgrWindow"], Some("foo.exe"), &custom),
            DragSourceKind::ThirdPartyFileManager
        );
        assert_eq!(
            classify_drag_source(&["Chrome_WidgetWin_1"], Some("customfm.exe"), &custom),
            DragSourceKind::ThirdPartyFileManager
        );
        assert_eq!(
            classify_drag_source(&["Notepad"], Some("notepad.exe"), &custom),
            DragSourceKind::Other
        );
    }

    #[test]
    fn third_party_titlebar_and_window_move_do_not_false_trigger() {
        let mut sm = GlobalDragStateMachine::new();
        let rect = sample_window_rect();

        // Starting inside the titlebar (top + 12px) is disarmed immediately.
        sm.on_button_down(
            &DragSourceProbe {
                class_names: &["ArkeWindow"],
                process_name: Some("Arke.exe"),
                top_rect: Some(rect),
                cursor_x: 300,
                cursor_y: rect.top + 12,
                dpi_scale: 1.0,
            },
            &[],
            true,
        );
        assert!(!sm.on_move(
            340,
            rect.top + 12,
            Some(rect),
            false,
            Some(sample_work_area()),
            1.0
        ));
        assert!(!sm.on_button_up());

        // Starting inside the content area, but moving the window rect disarms.
        sm.on_button_down(
            &DragSourceProbe {
                class_names: &["ArkeWindow"],
                process_name: Some("Arke.exe"),
                top_rect: Some(rect),
                cursor_x: 300,
                cursor_y: 300,
                dpi_scale: 1.0,
            },
            &[],
            true,
        );
        let moved_rect = WindowRect {
            left: rect.left + 20,
            right: rect.right + 20,
            ..rect
        };
        assert!(!sm.on_move(
            320,
            300,
            Some(moved_rect),
            false,
            Some(sample_work_area()),
            1.0
        ));
        assert!(!sm.on_button_up());

        // Dragging a file inside Arke content without moving the window triggers immediately.
        sm.on_button_down(
            &DragSourceProbe {
                class_names: &["ArkeWindow"],
                process_name: Some("Arke.exe"),
                top_rect: Some(rect),
                cursor_x: 300,
                cursor_y: 300,
                dpi_scale: 1.0,
            },
            &[],
            true,
        );
        assert!(sm.on_move(320, 310, Some(rect), false, Some(sample_work_area()), 1.0));
        assert!(!sm.on_move(340, 320, Some(rect), false, Some(sample_work_area()), 1.0));
        assert!(sm.on_button_up());
    }

    #[test]
    fn unknown_app_triggers_via_sys_drag_image_or_hotzone() {
        let mut sm = GlobalDragStateMachine::new();
        let rect = sample_window_rect();
        let area = sample_work_area();

        // Unknown app without SysDragImage and outside hotzone does NOT trigger.
        sm.on_button_down(
            &DragSourceProbe {
                class_names: &["UnknownApp"],
                process_name: Some("unknown.exe"),
                top_rect: Some(rect),
                cursor_x: 400,
                cursor_y: 400,
                dpi_scale: 1.0,
            },
            &[],
            true,
        );
        assert!(!sm.on_move(430, 420, Some(rect), false, Some(area), 1.0));
        // Once OS shows SysDragImage, triggers immediately without any whitelist.
        assert!(sm.on_move(440, 420, Some(rect), true, Some(area), 1.0));
        assert!(sm.on_button_up());

        // Unknown app without SysDragImage triggers upon entering bottom-right hotzone.
        sm.on_button_down(
            &DragSourceProbe {
                class_names: &["UnknownApp"],
                process_name: Some("unknown.exe"),
                top_rect: Some(rect),
                cursor_x: 400,
                cursor_y: 400,
                dpi_scale: 1.0,
            },
            &[],
            true,
        );
        assert!(!sm.on_move(800, 600, Some(rect), false, Some(area), 1.0));
        assert!(sm.on_move(1850, 960, Some(rect), false, Some(area), 1.0));
        assert!(sm.on_button_up());

        // When hotzone is disabled, entering bottom-right without SysDragImage does not trigger.
        sm.on_button_down(
            &DragSourceProbe {
                class_names: &["UnknownApp"],
                process_name: Some("unknown.exe"),
                top_rect: Some(rect),
                cursor_x: 400,
                cursor_y: 400,
                dpi_scale: 1.0,
            },
            &[],
            false,
        );
        assert!(!sm.on_move(1850, 960, Some(rect), false, Some(area), 1.0));
        assert!(!sm.on_button_up());
    }

    #[test]
    fn explorer_and_desktop_marquee_do_not_trigger_without_sys_drag_image() {
        let mut sm = GlobalDragStateMachine::new();
        let desktop_rect = sample_work_area();

        // Desktop selection marquee (Progman/SHELLDLL_DefView) without SysDragImage
        // must NOT pop the shelf, even when hotzone is off.
        sm.on_button_down(
            &DragSourceProbe {
                class_names: &["SysListView32", "SHELLDLL_DefView", "Progman"],
                process_name: Some("explorer.exe"),
                top_rect: Some(desktop_rect),
                cursor_x: 500,
                cursor_y: 400,
                dpi_scale: 1.0,
            },
            &[],
            false,
        );
        assert!(!sm.on_move(800, 600, Some(desktop_rect), false, Some(desktop_rect), 1.0));
        assert!(!sm.on_move(
            1850,
            960,
            Some(desktop_rect),
            false,
            Some(desktop_rect),
            1.0
        ));
        assert!(!sm.on_button_up());

        // Real file drag on the desktop or in Explorer shows SysDragImage and triggers.
        sm.on_button_down(
            &DragSourceProbe {
                class_names: &["DirectUIHWND", "CabinetWClass"],
                process_name: Some("explorer.exe"),
                top_rect: Some(sample_window_rect()),
                cursor_x: 500,
                cursor_y: 400,
                dpi_scale: 1.0,
            },
            &[],
            false,
        );
        assert!(!sm.on_move(
            540,
            420,
            Some(sample_window_rect()),
            false,
            Some(desktop_rect),
            1.0
        ));
        assert!(sm.on_move(
            560,
            430,
            Some(sample_window_rect()),
            true,
            Some(desktop_rect),
            1.0
        ));
        assert!(sm.on_button_up());
    }
}
