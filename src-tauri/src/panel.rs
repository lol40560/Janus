use crate::{db::ShelfStore, fs_ops::Incoming};
use serde::{Deserialize, Serialize};
use std::{
    cell::RefCell,
    ffi::c_void,
    ptr::NonNull,
    time::{Duration, Instant},
};
use tauri::{AppHandle, DragDropEvent, Emitter, Manager, PhysicalPosition, Runtime, State, Wry};
use tauri_plugin_global_shortcut::{Code, GlobalShortcutExt, Modifiers, Shortcut, ShortcutState};

pub const LABEL: &str = "rail";
const IDLE_WIDTH: f64 = 6.0;
const PULL_TAB_PANEL_WIDTH: f64 = 32.0;
const PULL_TAB_HIT_WIDTH: f64 = 26.0;
const PULL_TAB_HIT_HEIGHT: f64 = 80.0;
const PULL_TAB_ARM_DELAY: Duration = Duration::from_millis(70);
const PULL_TAB_LEAVE_DISTANCE: f64 = 44.0;
const PULL_TAB_LEAVE_GRACE: Duration = Duration::from_millis(200);
const OPEN_WIDTH: f64 = 332.0;
const WIDE_WIDTH: f64 = 460.0;
const WIDTH_DURATION: Duration = Duration::from_millis(170);
const TIMELINE_ENTER_WIDTH: f64 = 28.0;
const TIMELINE_EXIT_WIDTH: f64 = 76.0;
const OPEN_DISTANCE: f64 = 4.0;
const ARM_TOLERANCE: f64 = 12.0;
const CLOSE_BUFFER: f64 = 24.0;
const CLOSE_GRACE: Duration = Duration::from_millis(180);
const SLIDE_WATCHDOG: Duration = Duration::from_millis(360);
const DRAG_EXIT_GRACE: Duration = Duration::from_millis(220);
pub(crate) const DEFAULT_HOVER_DELAY_MS: u64 = 120;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct ScreenSample {
    pub(crate) id: u32,
    pub(crate) right: f64,
    pub(crate) bottom: f64,
    pub(crate) height: f64,
    pub(crate) display_right: f64,
    pub(crate) pointer_x: f64,
    pub(crate) pointer_y: f64,
    pub(crate) left_down: bool,
    pub(crate) reduce_motion: bool,
    pub(crate) active_width: f64,
}

impl ScreenSample {
    fn inside_height(self) -> bool {
        self.pointer_y >= self.bottom && self.pointer_y < self.bottom + self.height
    }

    fn near_edge(self, distance: f64) -> bool {
        self.inside_height()
            && self.pointer_x >= self.right - distance
            && self.pointer_x <= self.display_right
    }

    fn timeline_hover(self, previous_display: Option<u32>) -> bool {
        let x = self.pointer_x - (self.right - self.active_width);
        let threshold = if previous_display == Some(self.id) {
            TIMELINE_EXIT_WIDTH
        } else {
            TIMELINE_ENTER_WIDTH
        };
        self.inside_height() && (0.0..=threshold).contains(&x)
    }

    fn outside(self, buffer: f64) -> bool {
        !self.inside_height()
            || self.pointer_x < self.right - self.active_width - buffer
            || self.pointer_x > self.right + buffer
    }

    fn pull_tab_strip_rect(self) -> [f64; 4] {
        let x = self.right - IDLE_WIDTH;
        let width = (self.display_right - x).max(IDLE_WIDTH);
        [x, self.bottom, width, self.height]
    }

    fn pull_tab_hit_rect(self) -> [f64; 4] {
        let x = self.right - PULL_TAB_HIT_WIDTH;
        let width = (self.display_right - x).max(PULL_TAB_HIT_WIDTH);
        let mid_y = self.bottom + self.height * 0.5;
        let y = mid_y - PULL_TAB_HIT_HEIGHT * 0.5;
        [x, y, width, PULL_TAB_HIT_HEIGHT]
    }

    fn in_rect_inclusive_right(self, rect: [f64; 4]) -> bool {
        self.pointer_x >= rect[0]
            && self.pointer_x <= rect[0] + rect[2]
            && self.pointer_y >= rect[1]
            && self.pointer_y < rect[1] + rect[3]
    }

    fn in_pull_tab_rect(self) -> bool {
        self.in_rect_inclusive_right(self.pull_tab_hit_rect())
    }

    #[cfg_attr(not(test), allow(dead_code))]
    fn in_pull_tab_hit_zone(self) -> bool {
        self.near_edge(IDLE_WIDTH) || self.in_pull_tab_rect()
    }

    fn outside_pull_tab_zone(self) -> bool {
        !self.inside_height()
            || self.pointer_x < self.right - PULL_TAB_LEAVE_DISTANCE
            || self.pointer_x > self.display_right
    }
}

#[repr(C)]
struct NativeEntry {
    kind: u32,
    bytes: *const u8,
    length: usize,
}

#[cfg(target_os = "macos")]
extern "C" {
    fn rail_panel_create(
        webview: *mut c_void,
        event: extern "C" fn(u32),
        drop: unsafe extern "C" fn(*const NativeEntry, usize) -> bool,
    ) -> *mut c_void;
    fn rail_panel_destroy(panel: *mut c_void);
    fn rail_panel_sample(anchor: u32, preferred: u32, sample: *mut ScreenSample) -> bool;
    fn rail_panel_frame(
        panel: *mut c_void,
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        shell_width: f64,
    );
    fn rail_panel_animate_width(panel: *mut c_void, active: bool);
    fn rail_panel_attach_browser(panel: *mut c_void, browser: *mut c_void);
    fn rail_panel_browser_bounds(
        panel: *mut c_void,
        browser: *mut c_void,
        x: f64,
        y: f64,
        width: f64,
        height: f64,
    );
    fn rail_panel_active_browser(panel: *mut c_void, browser: *mut c_void);
    fn rail_panel_arm_media_drag(
        panel: *mut c_void,
        path: *const std::ffi::c_char,
        poster: *const std::ffi::c_char,
        x: f64,
        y: f64,
    );

    fn rail_panel_set_text_editing(panel: *mut c_void, editing: bool);
    fn rail_panel_is_key(panel: *mut c_void) -> bool;
    fn rail_panel_ignore_mouse(panel: *mut c_void, ignore: bool);
    fn rail_panel_set_pull_tab_hit_zone(
        panel: *mut c_void,
        active: bool,
        strip_x: f64,
        strip_y: f64,
        strip_w: f64,
        strip_h: f64,
        tab_x: f64,
        tab_y: f64,
        tab_w: f64,
        tab_h: f64,
    );
    fn rail_panel_set_drop_target(panel: *mut c_void, active: bool);
    fn rail_panel_visible(panel: *mut c_void, visible: bool);
}

#[cfg(target_os = "windows")]
unsafe fn rail_panel_create(
    hwnd: *mut c_void,
    event: extern "C" fn(u32),
    _drop: unsafe extern "C" fn(*const NativeEntry, usize) -> bool,
) -> *mut c_void {
    crate::windows_panel::create(hwnd, event)
}

#[cfg(target_os = "windows")]
unsafe fn rail_panel_destroy(panel: *mut c_void) {
    crate::windows_panel::destroy(panel);
}

#[cfg(target_os = "windows")]
unsafe fn rail_panel_sample(anchor: u32, preferred: u32, sample: *mut ScreenSample) -> bool {
    if sample.is_null() {
        return false;
    }
    crate::windows_panel::sample(anchor, preferred, &mut *sample)
}

#[cfg(target_os = "windows")]
unsafe fn rail_panel_frame(
    panel: *mut c_void,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    shell_width: f64,
) {
    crate::windows_panel::set_frame(panel, x, y, width, height, shell_width);
}

#[cfg(target_os = "windows")]
unsafe fn rail_panel_animate_width(panel: *mut c_void, active: bool) {
    crate::windows_panel::animate_width(panel, active);
}

#[cfg(target_os = "windows")]
unsafe fn rail_panel_attach_browser(_panel: *mut c_void, _browser: *mut c_void) {}

#[cfg(target_os = "windows")]
unsafe fn rail_panel_browser_bounds(
    _panel: *mut c_void,
    _browser: *mut c_void,
    _x: f64,
    _y: f64,
    _width: f64,
    _height: f64,
) {
}

#[cfg(target_os = "windows")]
unsafe fn rail_panel_active_browser(panel: *mut c_void, browser: *mut c_void) {
    crate::windows_panel::set_browser_active(panel, !browser.is_null());
}

#[cfg(target_os = "windows")]
unsafe fn rail_panel_arm_media_drag(
    _panel: *mut c_void,
    _path: *const std::ffi::c_char,
    _poster: *const std::ffi::c_char,
    _x: f64,
    _y: f64,
) {
}

#[cfg(target_os = "windows")]
unsafe fn rail_panel_set_text_editing(panel: *mut c_void, editing: bool) {
    crate::windows_panel::set_text_editing(panel, editing);
}

#[cfg(target_os = "windows")]
unsafe fn rail_panel_is_key(panel: *mut c_void) -> bool {
    crate::windows_panel::is_key(panel)
}

#[cfg(target_os = "windows")]
unsafe fn rail_panel_ignore_mouse(panel: *mut c_void, ignore: bool) {
    crate::windows_panel::ignore_mouse(panel, ignore);
}

#[cfg(target_os = "windows")]
#[allow(clippy::too_many_arguments)]
unsafe fn rail_panel_set_pull_tab_hit_zone(
    panel: *mut c_void,
    active: bool,
    strip_x: f64,
    strip_y: f64,
    strip_w: f64,
    strip_h: f64,
    tab_x: f64,
    tab_y: f64,
    tab_w: f64,
    tab_h: f64,
) {
    crate::windows_panel::set_pull_tab_hit_zone(
        panel, active, strip_x, strip_y, strip_w, strip_h, tab_x, tab_y, tab_w, tab_h,
    );
}

#[cfg(target_os = "windows")]
unsafe fn rail_panel_set_drop_target(panel: *mut c_void, active: bool) {
    crate::windows_panel::set_drop_target(panel, active);
}

#[cfg(target_os = "windows")]
unsafe fn rail_panel_visible(panel: *mut c_void, visible: bool) {
    crate::windows_panel::set_visible(panel, visible);
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OpenMode {
    #[default]
    PullTab,
    InstantHover,
}

impl OpenMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PullTab => "pull_tab",
            Self::InstantHover => "instant_hover",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim().trim_matches('"').trim_matches('\'');
        match trimmed {
            "pull_tab" => Some(Self::PullTab),
            "instant_hover" => Some(Self::InstantHover),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PanelState {
    #[default]
    Collapsed,
    PullTab,
    Expanded,
    Pinned,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Phase {
    #[default]
    Collapsed,
    HoverArming(Instant),
    PullTabVisible,
    Expanded,
    Pinned,
}

#[derive(Default)]
struct PanelMachine {
    phase: Phase,
    interaction_lock: bool,
    outside_since: Option<Instant>,
    wait_for_edge_exit: bool,
}

impl PanelMachine {
    fn expanded(&self) -> bool {
        matches!(self.phase, Phase::Expanded | Phase::Pinned)
    }

    fn is_pull_tab_visible(&self) -> bool {
        self.phase == Phase::PullTabVisible
    }

    fn panel_state(&self) -> PanelState {
        match self.phase {
            Phase::Collapsed | Phase::HoverArming(_) => PanelState::Collapsed,
            Phase::PullTabVisible => PanelState::PullTab,
            Phase::Expanded => PanelState::Expanded,
            Phase::Pinned => PanelState::Pinned,
        }
    }

    fn anchored(&self) -> bool {
        self.phase != Phase::Collapsed
    }

    fn open(&mut self) {
        if !self.expanded() {
            self.phase = Phase::Expanded;
        }
        self.outside_since = None;
    }

    fn close(&mut self, explicit_toggle: bool) {
        if (self.expanded()
            && (self.phase != Phase::Pinned || explicit_toggle)
            && !self.interaction_lock)
            || self.phase == Phase::PullTabVisible
        {
            self.phase = Phase::Collapsed;
            self.outside_since = None;
            self.wait_for_edge_exit = true;
        }
    }

    fn set_lock(&mut self, locked: bool, pointer: Option<ScreenSample>) {
        if locked == self.interaction_lock {
            return;
        }
        self.interaction_lock = locked;
        self.outside_since = None;
        if !locked && pointer.is_some_and(|sample| sample.outside(0.0)) {
            self.close(false);
        }
    }

    fn sample(
        &mut self,
        pointer: ScreenSample,
        now: Instant,
        delay: Duration,
        mode: OpenMode,
        immediate_drag: bool,
    ) {
        match self.phase {
            Phase::Pinned => {}
            Phase::Expanded => {
                if self.interaction_lock || !pointer.outside(CLOSE_BUFFER) {
                    self.outside_since = None;
                } else {
                    let started = *self.outside_since.get_or_insert(now);
                    if now.duration_since(started) >= CLOSE_GRACE {
                        self.close(false);
                    }
                }
            }
            Phase::PullTabVisible => {
                if immediate_drag && (pointer.near_edge(OPEN_DISTANCE) || pointer.in_pull_tab_rect())
                {
                    self.open();
                } else if !pointer.outside_pull_tab_zone() {
                    self.outside_since = None;
                } else {
                    let started = *self.outside_since.get_or_insert(now);
                    if now.duration_since(started) >= PULL_TAB_LEAVE_GRACE {
                        self.phase = Phase::Collapsed;
                        self.outside_since = None;
                        self.wait_for_edge_exit = false;
                    }
                }
            }
            Phase::Collapsed | Phase::HoverArming(_) => {
                if immediate_drag && pointer.near_edge(OPEN_DISTANCE) {
                    self.open();
                } else if !pointer.near_edge(ARM_TOLERANCE) {
                    self.phase = Phase::Collapsed;
                    self.wait_for_edge_exit = false;
                } else if !self.wait_for_edge_exit {
                    if self.phase == Phase::Collapsed && pointer.near_edge(OPEN_DISTANCE) {
                        self.phase = Phase::HoverArming(now);
                    }
                    if let Phase::HoverArming(started) = self.phase {
                        match mode {
                            OpenMode::PullTab => {
                                if now.duration_since(started) >= PULL_TAB_ARM_DELAY {
                                    self.phase = Phase::PullTabVisible;
                                    self.outside_since = None;
                                }
                            }
                            OpenMode::InstantHover => {
                                if now.duration_since(started) >= delay {
                                    self.open();
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RailState {
    expanded: bool,
    pinned: bool,
    dragging: bool,
    hover_delay_ms: u64,
    open_mode: OpenMode,
    panel_state: PanelState,
    close_id: Option<u32>,
    reduce_motion: bool,
    timeline_hovered: bool,
    local_model_state: crate::llm::LocalModelState,
}

struct PendingClose {
    id: u32,
    deadline: Instant,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Layout {
    #[default]
    Day,
    Shelf,
    Music,
    Web,
    Month,
}

impl Layout {
    fn width(self) -> f64 {
        match self {
            Self::Day | Self::Shelf | Self::Music => OPEN_WIDTH,
            Self::Web | Self::Month => WIDE_WIDTH,
        }
    }

    fn timeline(self) -> bool {
        matches!(self, Self::Day | Self::Shelf)
    }
}

struct WidthMotion {
    start: Instant,
    from: f64,
    to: f64,
}

impl WidthMotion {
    fn at(&self, now: Instant) -> f64 {
        let progress = (now.saturating_duration_since(self.start).as_secs_f64()
            / WIDTH_DURATION.as_secs_f64())
        .min(1.0);
        let eased = 1.0 - (1.0 - progress).powi(3);
        self.from + (self.to - self.from) * eased
    }
}

struct Rail {
    native: NonNull<c_void>,
    app: AppHandle,
    machine: PanelMachine,
    hover_delay_ms: u64,
    open_mode: OpenMode,
    screen: Option<ScreenSample>,
    frame: Option<[f64; 5]>,
    layout: Layout,
    width_motion: Option<WidthMotion>,
    closing_width: f64,
    pending_close: Option<PendingClose>,
    close_serial: u32,
    ui_locked: bool,
    text_editing: bool,
    timeline_hover_display: Option<u32>,
    shelf_drag: bool,
    pointer_drag: bool,
    external_press: bool,
    quick_focus_hold: Option<Instant>,
    drag_exit_at: Option<Instant>,
    escape_registered: bool,
    paste_registered: bool,
    paste_requested: bool,
    shelf_active: bool,
    capture_hidden: bool,
    drop_target: bool,
}

thread_local! {
    static RAIL: RefCell<Option<Rail>> = const { RefCell::new(None) };
}

fn with_rail<T>(f: impl FnOnce(&mut Rail) -> T) -> Option<T> {
    RAIL.with(|rail| rail.try_borrow_mut().ok()?.as_mut().map(f))
}

pub fn install(app: AppHandle, webview: *mut c_void) -> Result<(), String> {
    let store = app.state::<ShelfStore>();
    let hover_delay_ms = store.hover_delay()?;
    let open_mode = store.open_mode()?;
    // AppKit / Win32 and the state machine share the main run loop.
    let native = NonNull::new(unsafe { rail_panel_create(webview, native_event, native_drop) })
        .ok_or_else(|| "Could not create native rail panel".to_owned())?;
    let shortcuts = app.global_shortcut();
    for (name, key) in [
        ("toggle", toggle_key()),
        ("capture", capture_key()),
        ("focus", focus_key()),
    ] {
        if let Err(error) = shortcuts.register(key) {
            eprintln!("Janus could not register {name} shortcut: {error}");
        }
    }
    RAIL.with(|rail| {
        *rail.borrow_mut() = Some(Rail {
            native,
            app,
            machine: PanelMachine::default(),
            hover_delay_ms,
            open_mode,
            screen: None,
            frame: None,
            layout: Layout::Day,
            width_motion: None,
            closing_width: OPEN_WIDTH,
            pending_close: None,
            close_serial: 0,
            ui_locked: false,
            text_editing: false,
            timeline_hover_display: None,
            shelf_drag: false,
            pointer_drag: false,
            external_press: false,
            quick_focus_hold: None,
            drag_exit_at: None,
            escape_registered: false,
            paste_registered: false,
            paste_requested: false,
            shelf_active: false,
            capture_hidden: false,
            drop_target: true,
        });
    });
    with_rail(|rail| rail.tick(false));
    Ok(())
}

pub fn reveal() {
    with_rail(Rail::open);
}

pub fn toggle() {
    with_rail(|rail| {
        if rail.machine.expanded() {
            rail.close(true);
        } else {
            rail.open();
        }
    });
}

pub fn capture_visibility(hidden: bool, show: bool) {
    with_rail(|rail| {
        rail.capture_hidden = hidden;
        if hidden {
            crate::web_apps::hide_visible(None, rail.native.as_ptr());
        }
        rail.update_escape_registration();
        rail.update_paste_registration();
        unsafe { rail_panel_visible(rail.native.as_ptr(), !hidden) };
        if !hidden && show {
            rail.open();
        }
        if !hidden {
            let _ = rail.app.emit_to(LABEL, "web:resume", ());
        }
    });
}

pub fn notify_local_model_state(app: &AppHandle) {
    let _ = app.run_on_main_thread(|| {
        with_rail(|rail| {
            let _ = rail.app.emit_to(LABEL, "rail:state", rail.state());
        });
    });
}

pub fn uninstall() {
    if let Some(rail) = RAIL.with(|rail| rail.borrow_mut().take()) {
        unsafe { rail_panel_destroy(rail.native.as_ptr()) };
    }
}

fn primary_modifiers() -> Modifiers {
    #[cfg(target_os = "macos")]
    {
        Modifiers::SUPER | Modifiers::SHIFT
    }
    #[cfg(not(target_os = "macos"))]
    {
        Modifiers::CONTROL | Modifiers::ALT
    }
}

fn paste_modifiers() -> Modifiers {
    #[cfg(target_os = "macos")]
    {
        Modifiers::SUPER
    }
    #[cfg(not(target_os = "macos"))]
    {
        Modifiers::CONTROL
    }
}

fn toggle_key() -> Shortcut {
    Shortcut::new(Some(primary_modifiers()), Code::KeyE)
}

fn escape_key() -> Shortcut {
    Shortcut::new(None, Code::Escape)
}

fn capture_key() -> Shortcut {
    Shortcut::new(Some(primary_modifiers()), Code::KeyS)
}

fn focus_key() -> Shortcut {
    Shortcut::new(Some(primary_modifiers()), Code::KeyF)
}

fn paste_key() -> Shortcut {
    Shortcut::new(Some(paste_modifiers()), Code::KeyV)
}

pub fn shortcuts() -> tauri::plugin::TauriPlugin<Wry> {
    tauri_plugin_global_shortcut::Builder::new()
        .with_handler(|app, shortcut, event| {
            if event.state() != ShortcutState::Pressed {
                return;
            }
            if *shortcut == capture_key() {
                crate::capture::start(app.clone());
                return;
            }
            let shortcut = *shortcut;
            let _ = app.run_on_main_thread(move || {
                if shortcut == toggle_key() {
                    toggle();
                } else if shortcut == focus_key() {
                    with_rail(|rail| {
                        if rail.capture_hidden {
                            return;
                        }
                        rail.quick_focus_hold = Some(Instant::now() + Duration::from_millis(950));
                        rail.open();
                        rail.sync_lock();
                        let _ = rail.app.emit_to(LABEL, "focus:quick-start", ());
                    });
                } else if shortcut == paste_key() {
                    with_rail(|rail| {
                        if rail.wants_paste() {
                            if let Some(item) = crate::fs_ops::clipboard() {
                                ingest(rail.app.clone(), vec![item]);
                            }
                        }
                    });
                } else {
                    with_rail(Rail::dismiss_or_close);
                }
            });
        })
        .build()
}

impl Rail {
    fn state(&self) -> RailState {
        RailState {
            expanded: self.machine.expanded(),
            pinned: self.machine.phase == Phase::Pinned,
            dragging: self.shelf_drag,
            hover_delay_ms: self.hover_delay_ms,
            open_mode: self.open_mode,
            panel_state: self.machine.panel_state(),
            close_id: self.pending_close.as_ref().map(|close| close.id),
            reduce_motion: self.screen.is_some_and(|screen| screen.reduce_motion),
            timeline_hovered: self.timeline_hover_display.is_some(),
            local_model_state: self.app.state::<crate::llm::RemoteAi>().local_model_state(),
        }
    }

    fn publish_if_changed(&self, previous: RailState) {
        let state = self.state();
        if state != previous {
            let _ = self.app.emit_to(LABEL, "rail:state", state);
        }
        if state.panel_state != previous.panel_state {
            #[cfg(debug_assertions)]
            eprintln!(
                "[edge-rail] panel-state-change: {:?} (open_mode={:?}, frame={:?})",
                state.panel_state, self.open_mode, self.frame
            );
            let _ = self
                .app
                .emit_to(LABEL, "panel-state-change", state.panel_state);
        }
    }

    fn read_screen(&self) -> Option<ScreenSample> {
        let preferred = self.screen.map_or(0, |screen| screen.id);
        let anchor = if self.machine.anchored() || self.pending_close.is_some() {
            preferred
        } else {
            0
        };
        let mut sample = ScreenSample::default();
        unsafe { rail_panel_sample(anchor, preferred, &mut sample) }.then(|| {
            sample.active_width = self.active_width(Instant::now());
            sample
        })
    }

    fn open(&mut self) {
        if self.capture_hidden {
            return;
        }
        let previous = self.state();
        self.screen = self.read_screen().or(self.screen);
        self.machine.open();
        self.reconcile(previous);
    }

    fn close(&mut self, explicit_toggle: bool) {
        let previous = self.state();
        self.machine.close(explicit_toggle);
        self.reconcile(previous);
    }

    fn dismiss_or_close(&mut self) {
        if self.machine.expanded() && self.ui_locked {
            let _ = self.app.emit_to(LABEL, "rail:dismiss-popover", ());
        }
        self.close(false);
    }

    fn set_ui_lock(&mut self, locked: bool, editing_text: bool) {
        let previous = self.state();
        self.quick_focus_hold = None;
        let editing_text = editing_text && previous.expanded && !self.capture_hidden;
        self.ui_locked = (locked || editing_text) && previous.expanded;
        if self.text_editing != editing_text {
            self.text_editing = editing_text;
            unsafe { rail_panel_set_text_editing(self.native.as_ptr(), editing_text) };
            self.update_escape_registration();
        }
        self.screen = self.read_screen().or(self.screen);
        self.sync_lock();
        self.reconcile(previous);
    }

    fn sync_lock(&mut self) {
        self.machine.set_lock(
            self.ui_locked
                || self.shelf_drag
                || self.pointer_drag
                || self.quick_focus_hold.is_some(),
            self.screen,
        );
    }

    fn sync_mouse_behavior(&mut self) {
        let expanded = self.machine.expanded();
        let pull_tab = self.machine.is_pull_tab_visible();
        let external_drag_active = self.shelf_drag || self.pointer_drag || self.external_press;
        let drop_target = if expanded {
            self.shelf_drag || self.pointer_drag
        } else if pull_tab {
            external_drag_active
        } else {
            self.pending_close.is_none() || self.shelf_drag || self.pointer_drag
        };
        if self.drop_target != drop_target {
            self.drop_target = drop_target;
            unsafe { rail_panel_set_drop_target(self.native.as_ptr(), drop_target) };
        }
        if pull_tab && !drop_target {
            if let Some(screen) = self.screen {
                let strip = screen.pull_tab_strip_rect();
                let tab = screen.pull_tab_hit_rect();
                unsafe {
                    rail_panel_set_pull_tab_hit_zone(
                        self.native.as_ptr(),
                        true,
                        strip[0],
                        strip[1],
                        strip[2],
                        strip[3],
                        tab[0],
                        tab[1],
                        tab[2],
                        tab[3],
                    )
                };
                return;
            }
        }
        unsafe {
            rail_panel_set_pull_tab_hit_zone(
                self.native.as_ptr(),
                false,
                0.0,
                0.0,
                0.0,
                0.0,
                0.0,
                0.0,
                0.0,
                0.0,
            );
            rail_panel_ignore_mouse(
                self.native.as_ptr(),
                !expanded && !pull_tab && self.pending_close.is_some(),
            );
        }
    }

    fn reconcile(&mut self, previous: RailState) {
        let expanded = self.machine.expanded();
        if expanded {
            self.pending_close = None;
            self.sync_frame();
        } else if previous.expanded {
            self.closing_width = self.active_width(Instant::now());
            self.stop_width_motion();
            crate::web_apps::hide_visible(None, self.native.as_ptr());
            self.close_serial = self.close_serial.wrapping_add(1);
            self.pending_close = Some(PendingClose {
                id: self.close_serial,
                deadline: Instant::now() + SLIDE_WATCHDOG,
            });
        } else {
            if self.machine.is_pull_tab_visible() {
                self.pending_close = None;
            }
            self.sync_frame();
        }
        self.timeline_hover_display = self
            .screen
            .filter(|screen| {
                expanded
                    && self.layout.timeline()
                    && screen.timeline_hover(self.timeline_hover_display)
            })
            .map(|screen| screen.id);
        if previous.expanded != expanded || previous.pinned != self.state().pinned {
            self.update_escape_registration();
        }
        self.sync_mouse_behavior();
        self.update_paste_registration();
        self.publish_if_changed(previous);
    }

    fn finish_close(&mut self, id: u32) {
        if !self
            .pending_close
            .as_ref()
            .is_some_and(|close| close.id == id)
        {
            return;
        }
        let previous = self.state();
        self.pending_close = None;
        self.sync_frame();
        self.sync_mouse_behavior();
        self.publish_if_changed(previous);
    }

    fn active_width(&self, now: Instant) -> f64 {
        self.width_motion
            .as_ref()
            .map_or_else(|| self.layout.width(), |motion| motion.at(now))
    }

    fn stop_width_motion(&mut self) {
        if self.width_motion.take().is_some() {
            unsafe { rail_panel_animate_width(self.native.as_ptr(), false) };
        }
    }

    fn set_layout(&mut self, layout: Layout) {
        if self.layout == layout {
            return;
        }
        let previous = self.state();
        let now = Instant::now();
        let from = self.active_width(now);
        if layout != Layout::Web {
            crate::web_apps::hide_visible(None, self.native.as_ptr());
        }
        self.layout = layout;
        let to = layout.width();
        if self.machine.expanded()
            && (from - to).abs() > 0.5
            && !self.screen.is_some_and(|screen| screen.reduce_motion)
        {
            self.width_motion = Some(WidthMotion {
                start: now,
                from,
                to,
            });
            unsafe { rail_panel_animate_width(self.native.as_ptr(), true) };
        } else {
            self.stop_width_motion();
        }
        self.screen = self.read_screen().or(self.screen);
        self.reconcile(previous);
    }

    fn sync_frame(&mut self) {
        if self.capture_hidden {
            return;
        }
        let Some(screen) = self.screen else { return };
        let shell_width = if self.pending_close.is_some() {
            self.closing_width
        } else {
            self.active_width(Instant::now())
        };
        let width = if self.machine.expanded() || self.pending_close.is_some() {
            shell_width
        } else if self.machine.is_pull_tab_visible() {
            PULL_TAB_PANEL_WIDTH
        } else {
            IDLE_WIDTH
        };
        let frame = [
            screen.right - width,
            screen.bottom,
            width,
            screen.height,
            shell_width,
        ];
        if self.frame != Some(frame) {
            unsafe {
                rail_panel_frame(
                    self.native.as_ptr(),
                    frame[0],
                    frame[1],
                    frame[2],
                    frame[3],
                    frame[4],
                )
            };
            self.frame = Some(frame);
        }
    }

    fn update_escape_registration(&mut self) {
        let wanted = !self.capture_hidden
            && self.machine.phase == Phase::Expanded
            && !unsafe { rail_panel_is_key(self.native.as_ptr()) };
        if wanted == self.escape_registered {
            return;
        }
        let shortcuts = self.app.global_shortcut();
        let result = if wanted {
            shortcuts.register(escape_key())
        } else {
            shortcuts.unregister(escape_key())
        };
        match result {
            Ok(()) => self.escape_registered = wanted,
            Err(error) => eprintln!("Janus could not update Escape shortcut: {error}"),
        }
    }

    fn wants_paste(&self) -> bool {
        self.shelf_active
            && !self.capture_hidden
            && self.machine.expanded()
            && !self.machine.interaction_lock
            && self.screen.is_some_and(|screen| !screen.outside(0.0))
    }

    fn update_paste_registration(&mut self) {
        let wanted = self.wants_paste();
        if wanted == self.paste_requested {
            return;
        }
        self.paste_requested = wanted;
        let manager = self.app.global_shortcut();
        if wanted {
            self.paste_registered = manager.register(paste_key()).is_ok();
        } else if self.paste_registered && manager.unregister(paste_key()).is_ok() {
            self.paste_registered = false;
        }
    }

    fn tick(&mut self, native_drag_event: bool) {
        if self.capture_hidden {
            return;
        }
        let now = Instant::now();
        if self.quick_focus_hold.is_some_and(|until| now >= until) {
            self.quick_focus_hold = None;
        }
        if self
            .width_motion
            .as_ref()
            .is_some_and(|motion| now.duration_since(motion.start) >= WIDTH_DURATION)
        {
            self.stop_width_motion();
        }
        let Some(pointer) = self.read_screen() else {
            return;
        };
        let previous = self.state();
        if !pointer.left_down {
            self.external_press = false;
        } else if self.screen.is_none_or(|last| !last.left_down) {
            let on_pull_tab = self.machine.is_pull_tab_visible() && pointer.in_pull_tab_rect();
            self.external_press |=
                (!previous.expanded && !on_pull_tab) || (previous.expanded && pointer.outside(0.0));
        }
        let moved_while_pressed = pointer.left_down
            && self.screen.is_some_and(|last| {
                last.left_down
                    && (pointer.pointer_x, pointer.pointer_y) != (last.pointer_x, last.pointer_y)
            });
        self.screen = Some(pointer);

        if !pointer.left_down || (self.machine.expanded() && pointer.outside(0.0)) {
            self.pointer_drag = false;
        } else if (native_drag_event || (self.external_press && moved_while_pressed))
            && self.machine.expanded()
        {
            self.pointer_drag = true;
        }
        if self.drag_exit_at.is_some_and(|at| now >= at) {
            self.shelf_drag = false;
            self.drag_exit_at = None;
        }
        self.sync_lock();

        if !previous.expanded || self.machine.expanded() {
            let drag_hit = pointer.near_edge(OPEN_DISTANCE)
                || (self.machine.is_pull_tab_visible() && pointer.in_pull_tab_rect());
            let drag_at_edge =
                (native_drag_event || (self.external_press && moved_while_pressed)) && drag_hit;
            if !self.machine.expanded() && drag_at_edge {
                self.pointer_drag = true;
                self.sync_lock();
            }
            self.machine.sample(
                pointer,
                now,
                Duration::from_millis(self.hover_delay_ms),
                self.open_mode,
                drag_at_edge,
            );
        }
        self.reconcile(previous);
        if let Some(close) = &self.pending_close {
            if now >= close.deadline {
                self.finish_close(close.id);
            }
        }
    }

    fn begin_drag(&mut self) {
        self.drag_exit_at = None;
        if self.shelf_drag {
            return;
        }
        let previous = self.state();
        self.screen = self.read_screen().or(self.screen);
        self.shelf_drag = true;
        crate::web_apps::hide_visible(None, self.native.as_ptr());
        self.sync_lock();
        self.machine.open();
        self.reconcile(previous);
    }

    fn handle_drop_event(&mut self, event: &DragDropEvent) {
        if self.capture_hidden {
            return;
        }
        match event {
            DragDropEvent::Enter { .. } | DragDropEvent::Over { .. } => self.begin_drag(),
            DragDropEvent::Leave => {
                if self.shelf_drag {
                    self.drag_exit_at = Some(Instant::now() + DRAG_EXIT_GRACE);
                }
            }
            DragDropEvent::Drop { paths, .. } => {
                self.finish_drag();
                ingest(
                    self.app.clone(),
                    paths.iter().cloned().map(Incoming::Path).collect(),
                );
            }
            _ => {}
        }
    }

    fn finish_drag(&mut self) {
        let previous = self.state();
        self.screen = self.read_screen().or(self.screen);
        self.drag_exit_at = None;
        self.shelf_drag = false;
        self.pointer_drag = false;
        self.sync_lock();
        self.reconcile(previous);
    }
}

extern "C" fn native_event(event: u32) {
    with_rail(|rail| {
        if rail.capture_hidden {
            return;
        }
        let position = rail
            .screen
            .map(|screen| {
                PhysicalPosition::new(
                    screen.pointer_x - (screen.right - screen.active_width),
                    screen.bottom + screen.height - screen.pointer_y,
                )
            })
            .unwrap_or_else(|| PhysicalPosition::new(0.0, 0.0));
        match event {
            0 => rail.tick(false),
            1 => {
                rail.external_press = true;
                rail.dismiss_or_close();
            }
            2 => rail.handle_drop_event(&DragDropEvent::Enter {
                paths: vec![],
                position,
            }),
            3 => rail.handle_drop_event(&DragDropEvent::Leave),
            4 => rail.update_escape_registration(),
            5 => rail.open(),
            6 => rail.tick(true),
            7 => rail.handle_drop_event(&DragDropEvent::Over { position }),
            8 => rail.close(false),
            _ => {}
        }
    });
}
unsafe extern "C" fn native_drop(entries: *const NativeEntry, count: usize) -> bool {
    if entries.is_null() || count == 0 {
        return false;
    }
    let dropped: Vec<_> = std::slice::from_raw_parts(entries, count)
        .iter()
        .filter(|entry| !entry.bytes.is_null() && entry.length > 0)
        .filter_map(|entry| {
            let bytes = std::slice::from_raw_parts(entry.bytes, entry.length);
            match entry.kind {
                0 => {
                    #[cfg(unix)]
                    {
                        use std::os::unix::ffi::OsStrExt;
                        Some(Incoming::Path(std::ffi::OsStr::from_bytes(bytes).into()))
                    }
                    #[cfg(not(unix))]
                    {
                        Some(Incoming::Path(
                            String::from_utf8_lossy(bytes).into_owned().into(),
                        ))
                    }
                }
                1 => String::from_utf8(bytes.to_vec()).ok().map(Incoming::Text),
                2 => Some(Incoming::Image(bytes.to_vec())),
                _ => None,
            }
        })
        .collect();
    if dropped.is_empty() {
        return false;
    }

    with_rail(|rail| {
        if let [Incoming::Path(_), ..] = dropped.as_slice() {
            let paths = dropped
                .into_iter()
                .filter_map(|item| match item {
                    Incoming::Path(path) => Some(path),
                    _ => None,
                })
                .collect();
            rail.handle_drop_event(&DragDropEvent::Drop {
                paths,
                position: PhysicalPosition::new(0.0, 0.0),
            });
        } else {
            rail.finish_drag();
            ingest(rail.app.clone(), dropped);
        }
    })
    .is_some()
}

pub fn window_drag(event: &DragDropEvent) {
    with_rail(|rail| rail.handle_drop_event(event));
}

fn ingest(app: AppHandle, dropped: Vec<Incoming>) {
    if dropped.is_empty() {
        return;
    }
    tauri::async_runtime::spawn_blocking(move || {
        if let Err(error) = save_shelf_items(&app, dropped) {
            let _ = app.emit_to(LABEL, "shelf:error", error);
        }
    });
}

fn save_shelf_items(app: &AppHandle, dropped: Vec<Incoming>) -> Result<(), String> {
    let items = app.state::<ShelfStore>().ingest(dropped)?;
    let _ = app.emit_to(LABEL, "shelf:ingested", &items);
    Ok(())
}

#[tauri::command]
pub fn shelf_active(active: bool) {
    with_rail(|rail| {
        rail.shelf_active = active;
        rail.update_paste_registration();
    });
}

pub fn arm_media_drag(path: &std::ffi::CStr, poster: &std::ffi::CStr, x: f64, y: f64) {
    if !(x.is_finite() && y.is_finite()) {
        return;
    }
    let panel = with_rail(|rail| {
        (rail.shelf_active && rail.machine.expanded() && !rail.shelf_drag && !rail.capture_hidden)
            .then_some(rail.native)
    })
    .flatten();
    if let Some(panel) = panel {
        unsafe { rail_panel_arm_media_drag(panel.as_ptr(), path.as_ptr(), poster.as_ptr(), x, y) }
    }
}

#[tauri::command]
pub fn shelf_paste(app: AppHandle) -> Result<(), String> {
    let item = crate::fs_ops::clipboard()
        .ok_or_else(|| "The clipboard has no text or image to save".to_owned())?;
    ingest(app, vec![item]);
    Ok(())
}

#[tauri::command]
pub async fn shelf_save_text(app: AppHandle, text: String) -> Result<(), String> {
    if text.trim().is_empty() || text.len() > 1024 * 1024 {
        return Err("This text cannot be saved".into());
    }
    tauri::async_runtime::spawn_blocking(move || save_shelf_items(&app, vec![Incoming::Text(text)]))
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn clipboard_text(text: String) -> Result<(), String> {
    crate::fs_ops::copy_text(text.as_bytes())
}

#[tauri::command]
pub fn rail_layout(layout: Layout) {
    with_rail(|rail| rail.set_layout(layout));
}

pub fn browser_panel() -> Option<*mut c_void> {
    with_rail(|rail| rail.native.as_ptr())
}

pub fn browser_can_show() -> bool {
    with_rail(|rail| {
        rail.layout == Layout::Web
            && rail.machine.expanded()
            && !rail.capture_hidden
            && !rail.shelf_drag
    })
    .unwrap_or(false)
}

pub(crate) unsafe fn attach_browser(panel: *mut c_void, browser: *mut c_void) {
    rail_panel_attach_browser(panel, browser);
}

pub(crate) unsafe fn show_browser(panel: *mut c_void, browser: *mut c_void, bounds: [f64; 4]) {
    rail_panel_browser_bounds(panel, browser, bounds[0], bounds[1], bounds[2], bounds[3]);
    rail_panel_active_browser(panel, browser);
}

pub(crate) fn reset_browser_focus(panel: *mut c_void) {
    unsafe { rail_panel_active_browser(panel, std::ptr::null_mut()) };
}

#[tauri::command]
pub fn rail_state() -> Result<RailState, String> {
    with_rail(|rail| rail.state()).ok_or_else(|| "The panel is still starting".into())
}

#[tauri::command]
pub fn set_pin(pinned: bool) -> Result<(), String> {
    with_rail(|rail| {
        let previous = rail.state();
        if rail.machine.expanded() {
            rail.machine.phase = if pinned {
                Phase::Pinned
            } else {
                Phase::Expanded
            };
            rail.machine.outside_since = None;
            rail.reconcile(previous);
        }
    })
    .ok_or_else(|| "The panel is still starting".into())
}

#[tauri::command]
pub fn set_hover_delay(store: State<'_, ShelfStore>, milliseconds: u64) -> Result<(), String> {
    if milliseconds > 1000 {
        return Err("Hover delay must be between 0 and 1000 ms".into());
    }
    store.set_hover_delay(milliseconds)?;
    with_rail(|rail| {
        let previous = rail.state();
        rail.hover_delay_ms = milliseconds;
        rail.reconcile(previous);
    })
    .ok_or_else(|| "The panel is still starting".into())
}

#[tauri::command]
pub fn set_open_mode(store: State<'_, ShelfStore>, mode: OpenMode) -> Result<(), String> {
    store.set_open_mode(mode)?;
    with_rail(|rail| {
        let previous = rail.state();
        rail.open_mode = mode;
        match rail.machine.phase {
            Phase::PullTabVisible if mode == OpenMode::InstantHover => {
                rail.machine.phase = Phase::Collapsed;
                rail.machine.outside_since = None;
                rail.machine.wait_for_edge_exit = false;
            }
            Phase::HoverArming(_) => {
                rail.machine.phase = Phase::Collapsed;
                rail.machine.outside_since = None;
                rail.machine.wait_for_edge_exit = false;
            }
            _ => {}
        }
        rail.reconcile(previous);
    })
    .ok_or_else(|| "The panel is still starting".into())
}

#[tauri::command]
pub fn expand_panel() {
    with_rail(Rail::open);
}

#[tauri::command]
pub fn set_interaction_lock(locked: bool, editing_text: bool) {
    with_rail(|rail| rail.set_ui_lock(locked, editing_text));
}

#[tauri::command]
pub fn finish_panel_close(id: u32) {
    with_rail(|rail| rail.finish_close(id));
}

#[tauri::command]
pub fn collapse() {
    with_rail(|rail| rail.close(false));
}

#[tauri::command]
pub fn quit<R: Runtime>(app: AppHandle<R>) {
    app.exit(0);
}

#[cfg(test)]
mod tests {
    use super::*;

    const DELAY: Duration = Duration::from_millis(DEFAULT_HOVER_DELAY_MS);

    fn pointer(x: f64, y: f64) -> ScreenSample {
        ScreenSample {
            // An offset display also checks that the thresholds use its actual bounds.
            id: 2,
            right: 2460.0,
            bottom: -250.0,
            height: 780.0,
            display_right: 2460.0,
            active_width: OPEN_WIDTH,
            pointer_x: x,
            pointer_y: y,
            ..ScreenSample::default()
        }
    }

    fn at(ms: u64, start: Instant) -> Instant {
        start + Duration::from_millis(ms)
    }

    #[test]
    fn timeline_hover_uses_screen_bounds_and_expanded_hysteresis() {
        let left = 2460.0 - OPEN_WIDTH;
        assert!(!pointer(left - 1.0, 100.0).timeline_hover(None));
        assert!(pointer(left, 100.0).timeline_hover(None));
        assert!(pointer(left + 28.0, 100.0).timeline_hover(None));
        assert!(!pointer(left + 29.0, 100.0).timeline_hover(None));
        assert!(pointer(left + 76.0, 100.0).timeline_hover(Some(2)));
        assert!(!pointer(left + 77.0, 100.0).timeline_hover(Some(2)));
        assert!(!pointer(left + 29.0, 100.0).timeline_hover(Some(1)));
        assert!(!pointer(left + 12.0, 530.0).timeline_hover(Some(2)));
    }

    #[test]
    fn exact_right_edge_opens_on_all_ten_approaches_despite_jitter() {
        let clock = Instant::now();
        let mut rail = PanelMachine::default();
        for cycle in 0..10 {
            let start = at(cycle * 1000, clock);
            rail.sample(pointer(2447.0, 100.0), start, DELAY, OpenMode::InstantHover, false);
            rail.sample(pointer(2460.0, 100.0), start, DELAY, OpenMode::InstantHover, false);
            assert_eq!(rail.phase, Phase::HoverArming(start));
            rail.sample(
                pointer(2448.0, 100.0),
                at(119, start),
                DELAY,
                OpenMode::InstantHover,
                false,
            );
            assert!(!rail.expanded());
            rail.sample(
                pointer(2451.0, 100.0),
                at(120, start),
                DELAY,
                OpenMode::InstantHover,
                false,
            );
            assert_eq!(rail.phase, Phase::Expanded);
            rail.close(false);
        }
    }

    #[test]
    fn arming_respects_visible_bounds_and_restarts_after_leaving_tolerance() {
        let clock = Instant::now();
        let mut rail = PanelMachine::default();
        rail.sample(pointer(2460.0, 530.0), clock, DELAY, OpenMode::InstantHover, false);
        assert_eq!(rail.phase, Phase::Collapsed);
        rail.sample(pointer(2457.0, 529.0), clock, DELAY, OpenMode::InstantHover, false);
        assert_eq!(rail.phase, Phase::HoverArming(clock));
        rail.sample(
            pointer(2447.0, 100.0),
            at(80, clock),
            DELAY,
            OpenMode::InstantHover,
            false,
        );
        rail.sample(
            pointer(2460.0, 100.0),
            at(130, clock),
            DELAY,
            OpenMode::InstantHover,
            false,
        );
        assert_eq!(rail.phase, Phase::HoverArming(at(130, clock)));
        rail.sample(
            pointer(2461.0, 100.0),
            at(280, clock),
            DELAY,
            OpenMode::InstantHover,
            false,
        );
        assert_eq!(rail.phase, Phase::Collapsed);
    }

    #[test]
    fn closing_has_a_buffer_and_cancelable_grace_period() {
        let clock = Instant::now();
        let mut rail = PanelMachine::default();
        rail.open();
        rail.sample(pointer(2104.0, 100.0), clock, DELAY, OpenMode::InstantHover, false);
        rail.sample(
            pointer(2104.0, 100.0),
            at(200, clock),
            DELAY,
            OpenMode::InstantHover,
            false,
        );
        assert!(rail.expanded());
        rail.sample(
            pointer(2103.0, 100.0),
            at(210, clock),
            DELAY,
            OpenMode::InstantHover,
            false,
        );
        rail.sample(
            pointer(2127.0, 100.0),
            at(389, clock),
            DELAY,
            OpenMode::InstantHover,
            false,
        );
        rail.sample(
            pointer(2103.0, 100.0),
            at(390, clock),
            DELAY,
            OpenMode::InstantHover,
            false,
        );
        rail.sample(
            pointer(2103.0, 100.0),
            at(569, clock),
            DELAY,
            OpenMode::InstantHover,
            false,
        );
        assert!(rail.expanded());
        rail.sample(
            pointer(2103.0, 100.0),
            at(570, clock),
            DELAY,
            OpenMode::InstantHover,
            false,
        );
        assert_eq!(rail.phase, Phase::Collapsed);
    }

    #[test]
    fn wide_layout_hysteresis_uses_the_current_animated_width() {
        let start = Instant::now();
        let mut machine = PanelMachine::default();
        machine.open();
        let motion = WidthMotion {
            start,
            from: Layout::Day.width(),
            to: Layout::Web.width(),
        };
        assert_eq!(motion.at(start), 332.0);
        let middle = motion.at(start + WIDTH_DURATION / 2);
        assert!(middle > 332.0 && middle < 460.0);
        let mut screen = pointer(2460.0 - 460.0 - CLOSE_BUFFER, 100.0);
        screen.active_width = middle;
        assert!(screen.outside(CLOSE_BUFFER));
        screen.active_width = motion.at(start + WIDTH_DURATION);
        assert_eq!(screen.active_width, Layout::Month.width());
        assert!(!screen.outside(CLOSE_BUFFER));
        screen.pointer_x -= 1.0;
        machine.sample(screen, start, DELAY, OpenMode::InstantHover, false);
        machine.sample(
            screen,
            start + CLOSE_GRACE,
            DELAY,
            OpenMode::InstantHover,
            false,
        );
        assert_eq!(machine.phase, Phase::Collapsed);
        assert_eq!(IDLE_WIDTH, 6.0);
    }

    #[test]
    fn unlocking_rechecks_the_exact_frame_and_pin_overrides_automatic_close() {
        let clock = Instant::now();
        let mut rail = PanelMachine::default();
        rail.open();
        rail.set_lock(true, None);
        rail.close(false);
        rail.sample(pointer(2090.0, 100.0), clock, DELAY, OpenMode::InstantHover, false);
        rail.sample(
            pointer(2090.0, 100.0),
            at(500, clock),
            DELAY,
            OpenMode::InstantHover,
            false,
        );
        assert!(rail.expanded());
        rail.set_lock(false, Some(pointer(2127.0, 100.0)));
        assert_eq!(rail.phase, Phase::Collapsed);

        rail.phase = Phase::Pinned;
        rail.set_lock(true, None);
        rail.set_lock(false, Some(pointer(2090.0, 100.0)));
        rail.sample(
            pointer(2090.0, 100.0),
            at(1000, clock),
            DELAY,
            OpenMode::InstantHover,
            false,
        );
        rail.close(false);
        assert_eq!(rail.phase, Phase::Pinned);
        rail.close(true);
        assert_eq!(rail.phase, Phase::Collapsed);
    }

    #[test]
    fn drag_bypasses_dwell_without_rearming_a_just_closed_panel() {
        let clock = Instant::now();
        let edge = pointer(2460.0, 100.0);
        let mut rail = PanelMachine::default();
        rail.sample(edge, clock, DELAY, OpenMode::InstantHover, true);
        assert!(rail.expanded());
        rail.close(false);
        rail.sample(edge, at(1000, clock), DELAY, OpenMode::InstantHover, false);
        assert_eq!(rail.phase, Phase::Collapsed);
        rail.sample(edge, at(1001, clock), DELAY, OpenMode::InstantHover, true);
        assert!(rail.expanded());
    }

    #[test]
    fn pull_tab_mode_arms_then_collapses_after_grace_unless_opened_or_dragged() {
        let clock = Instant::now();
        let mut rail = PanelMachine::default();
        // Verify exact right-4.0 boundary triggers arming while right-5.0 does not.
        rail.sample(pointer(2455.0, 140.0), clock, DELAY, OpenMode::PullTab, false);
        assert_eq!(rail.phase, Phase::Collapsed);
        rail.sample(pointer(2456.0, 140.0), clock, DELAY, OpenMode::PullTab, false);
        assert_eq!(rail.phase, Phase::HoverArming(clock));
        rail.sample(pointer(2447.0, 140.0), clock, DELAY, OpenMode::PullTab, false);
        assert_eq!(rail.phase, Phase::Collapsed);

        rail.sample(pointer(2460.0, 140.0), clock, DELAY, OpenMode::PullTab, false);
        assert_eq!(rail.phase, Phase::HoverArming(clock));
        rail.sample(
            pointer(2458.0, 140.0),
            at(69, clock),
            DELAY,
            OpenMode::PullTab,
            false,
        );
        assert_eq!(rail.phase, Phase::HoverArming(clock));
        rail.sample(
            pointer(2458.0, 140.0),
            at(70, clock),
            DELAY,
            OpenMode::PullTab,
            false,
        );
        assert_eq!(rail.phase, Phase::PullTabVisible);
        assert_eq!(rail.panel_state(), PanelState::PullTab);

        // Moving inside the 44px pull-tab zone keeps the tab visible.
        rail.sample(
            pointer(2416.0, 140.0),
            at(200, clock),
            DELAY,
            OpenMode::PullTab,
            false,
        );
        assert_eq!(rail.phase, Phase::PullTabVisible);

        // Leaving beyond 44px starts the 200ms grace period and cancels if returning.
        rail.sample(
            pointer(2415.0, 140.0),
            at(210, clock),
            DELAY,
            OpenMode::PullTab,
            false,
        );
        rail.sample(
            pointer(2440.0, 140.0),
            at(350, clock),
            DELAY,
            OpenMode::PullTab,
            false,
        );
        assert_eq!(rail.phase, Phase::PullTabVisible);

        rail.sample(
            pointer(2415.0, 140.0),
            at(360, clock),
            DELAY,
            OpenMode::PullTab,
            false,
        );
        rail.sample(
            pointer(2415.0, 140.0),
            at(559, clock),
            DELAY,
            OpenMode::PullTab,
            false,
        );
        assert_eq!(rail.phase, Phase::PullTabVisible);
        rail.sample(
            pointer(2415.0, 140.0),
            at(560, clock),
            DELAY,
            OpenMode::PullTab,
            false,
        );
        assert_eq!(rail.phase, Phase::Collapsed);

        // Dragging to the edge in PullTab mode bypasses PullTabVisible straight to Expanded.
        rail.sample(
            pointer(2460.0, 140.0),
            at(700, clock),
            DELAY,
            OpenMode::PullTab,
            true,
        );
        assert_eq!(rail.phase, Phase::Expanded);

        // Clicking / explicit open from PullTabVisible expands immediately.
        rail.close(false);
        assert_eq!(rail.phase, Phase::Collapsed);
        rail.phase = Phase::PullTabVisible;
        rail.open();
        assert_eq!(rail.phase, Phase::Expanded);
    }

    #[test]
    fn pull_tab_hit_zone_covers_edge_strip_and_centered_tab_while_passing_through_scrollbars() {
        // Screen: right = 2460, bottom = -250, height = 780 => mid_y = 140, tab y in [100, 180)
        // Inside 6px edge strip at any valid y:
        assert!(pointer(2455.0, -100.0).in_pull_tab_hit_zone());
        assert!(pointer(2460.0, 140.0).in_pull_tab_hit_zone());

        // Inside 26x80 centered tab rect [2434..=2460, 100..180):
        assert!(pointer(2434.0, 100.0).in_pull_tab_hit_zone());
        assert!(pointer(2434.0, 179.0).in_pull_tab_hit_zone());
        assert!(!pointer(2433.0, 140.0).in_pull_tab_hit_zone());

        // Typical scrollbar area outside 6px strip (e.g. 12px from right) above/below centered tab:
        assert!(!pointer(2448.0, 99.0).in_pull_tab_hit_zone());
        assert!(!pointer(2448.0, 180.0).in_pull_tab_hit_zone());
    }
}
