use crate::panel::ScreenSample;
use std::ffi::c_void;
use windows_core::BOOL;
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::Gdi::{
        EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO, MONITOR_DEFAULTTONEAREST,
        MonitorFromPoint,
    },
    UI::{
        HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
        Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON},
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::{
            GetCursorPos, GetForegroundWindow, GetWindowLongPtrW, KillTimer, SetForegroundWindow,
            SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, SystemParametersInfoW,
            GWL_EXSTYLE, HTTRANSPARENT, HWND_TOPMOST, MA_NOACTIVATE, PBT_APMSUSPEND,
            PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMESUSPEND, SPI_GETCLIENTAREAANIMATION,
            SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE,
            SWP_NOZORDER, SW_HIDE, SW_SHOWNOACTIVATE, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
            WM_ACTIVATE, WM_MOUSEACTIVATE, WM_NCDESTROY, WM_NCHITTEST, WM_POWERBROADCAST,
            WM_TIMER, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
        },
    },
};

const SUBCLASS_ID: usize = 0x4A4E_5553;
const TIMER_TICK: usize = 1;
const TIMER_WIDTH: usize = 2;

const EVENT_TICK: u32 = 0;
const EVENT_OUTSIDE: u32 = 1;
const EVENT_KEY_CHANGED: u32 = 4;
const EVENT_EDGE_CLICK: u32 = 5;

#[derive(Clone, Copy)]
struct MonitorInfoData {
    id: u32,
    scale: f64,
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
    work_top: i32,
    work_right: i32,
    work_bottom: i32,
    is_primary: bool,
}

impl MonitorInfoData {
    fn contains_physical(&self, pt: POINT) -> bool {
        pt.x >= self.left && pt.x < self.right && pt.y >= self.top && pt.y < self.bottom
    }

    fn on_right_edge_physical(&self, pt: POINT) -> bool {
        pt.x == self.right && pt.y >= self.top && pt.y < self.bottom
    }

    fn to_sample(&self, pt: POINT, left_down: bool, reduce_motion: bool) -> ScreenSample {
        let scale = self.scale.max(1.0);
        ScreenSample {
            id: self.id,
            right: f64::from(self.work_right) / scale,
            bottom: f64::from(self.work_top) / scale,
            height: f64::from(self.work_bottom - self.work_top) / scale,
            display_right: f64::from(self.right) / scale,
            pointer_x: f64::from(pt.x) / scale,
            pointer_y: f64::from(pt.y) / scale,
            left_down,
            reduce_motion,
            active_width: 0.0,
        }
    }
}

fn monitor_id(hmonitor: HMONITOR) -> u32 {
    let raw = (hmonitor.0 as usize & 0xffff_ffff) as u32;
    if raw == 0 {
        1
    } else {
        raw
    }
}

fn enumerate_monitors() -> Vec<MonitorInfoData> {
    unsafe extern "system" fn callback(
        hmonitor: HMONITOR,
        _hdc: HDC,
        _rect: *mut RECT,
        lparam: LPARAM,
    ) -> BOOL {
        let list = unsafe { &mut *(lparam.0 as *mut Vec<MonitorInfoData>) };
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if unsafe { GetMonitorInfoW(hmonitor, &mut info) }.as_bool() {
            let mut dpi_x: u32 = 96;
            let mut dpi_y: u32 = 96;
            let _ = unsafe { GetDpiForMonitor(hmonitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) };
            let scale = f64::from(dpi_x.max(96)) / 96.0;
            let is_primary = (info.dwFlags & 1) != 0;
            list.push(MonitorInfoData {
                id: monitor_id(hmonitor),
                scale,
                left: info.rcMonitor.left,
                top: info.rcMonitor.top,
                right: info.rcMonitor.right,
                bottom: info.rcMonitor.bottom,
                work_top: info.rcWork.top,
                work_right: info.rcWork.right,
                work_bottom: info.rcWork.bottom,
                is_primary,
            });
        }
        BOOL(1)
    }

    let mut list = Vec::<MonitorInfoData>::new();
    let ptr = (&mut list as *mut Vec<MonitorInfoData>) as isize;
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(callback), LPARAM(ptr));
    }
    list
}

fn is_left_button_down() -> bool {
    (unsafe { GetAsyncKeyState(i32::from(VK_LBUTTON.0)) } as u16 & 0x8000) != 0
}

fn is_reduce_motion() -> bool {
    let mut anim: i32 = 1;
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&mut anim as *mut i32).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    ok.is_ok() && anim == 0
}

fn point_in_rect(px: f64, py: f64, rect: [f64; 4]) -> bool {
    px >= rect[0] && px <= rect[0] + rect[2] && py >= rect[1] && py < rect[1] + rect[3]
}

struct PanelState {
    hwnd: HWND,
    on_event: extern "C" fn(u32),
    text_editing: bool,
    browser_focused: bool,
    browser_active: bool,
    ignores_mouse: bool,
    pull_tab_hit_mode: bool,
    pull_tab_strip_rect: [f64; 4],
    pull_tab_hit_rect: [f64; 4],
    visible: bool,
    last_frame: Option<[f64; 4]>,
    last_scale: f64,
    prev_left_down: bool,
    width_timer_active: bool,
}

impl PanelState {
    fn sync_noactivate_style(&self) {
        let allow_activate = self.text_editing || self.browser_focused;
        let current = unsafe { GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE) };
        let flag = WS_EX_NOACTIVATE.0 as isize;
        let next = if allow_activate {
            current & !flag
        } else {
            current | flag
        };
        if next != current {
            unsafe {
                SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, next);
                let _ = SetWindowPos(
                    self.hwnd,
                    None,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                );
            }
        }
    }

    fn apply_mouse_ignore(&mut self, ignore: bool) {
        if self.ignores_mouse == ignore {
            return;
        }
        self.ignores_mouse = ignore;
        let current = unsafe { GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE) };
        let flag = WS_EX_TRANSPARENT.0 as isize;
        let next = if ignore {
            current | flag
        } else {
            current & !flag
        };
        if next != current {
            unsafe {
                SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, next);
                let _ = SetWindowPos(
                    self.hwnd,
                    None,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                );
            }
        }
    }

    fn update_pull_tab_passthrough(&mut self, px: f64, py: f64) {
        if !self.pull_tab_hit_mode {
            return;
        }
        let in_zone = point_in_rect(px, py, self.pull_tab_strip_rect)
            || point_in_rect(px, py, self.pull_tab_hit_rect);
        self.apply_mouse_ignore(!in_zone);
    }

    fn handle_tick_timer(&mut self) {
        let mut pt = POINT::default();
        let _ = unsafe { GetCursorPos(&mut pt) };
        let scale = self.last_scale.max(1.0);
        let px = f64::from(pt.x) / scale;
        let py = f64::from(pt.y) / scale;

        if self.pull_tab_hit_mode {
            self.update_pull_tab_passthrough(px, py);
        }

        let left_down = is_left_button_down();
        let just_pressed = left_down && !self.prev_left_down;
        self.prev_left_down = left_down;

        if just_pressed && self.visible {
            if self.pull_tab_hit_mode {
                if self.ignores_mouse && point_in_rect(px, py, self.pull_tab_hit_rect) {
                    (self.on_event)(EVENT_EDGE_CLICK);
                } else if !point_in_rect(px, py, self.pull_tab_strip_rect)
                    && !point_in_rect(px, py, self.pull_tab_hit_rect)
                {
                    (self.on_event)(EVENT_OUTSIDE);
                }
            } else if let Some(frame) = self.last_frame {
                let inside = point_in_rect(px, py, frame);
                if inside {
                    if frame[2] <= 6.5 {
                        (self.on_event)(EVENT_EDGE_CLICK);
                    } else if self.browser_active && !self.browser_focused {
                        self.browser_focused = true;
                        self.sync_noactivate_style();
                        unsafe {
                            let _ = SetForegroundWindow(self.hwnd);
                        }
                    }
                } else {
                    if self.browser_focused {
                        self.browser_focused = false;
                        self.sync_noactivate_style();
                    }
                    (self.on_event)(EVENT_OUTSIDE);
                }
            }
        }

        (self.on_event)(EVENT_TICK);
    }
}

unsafe extern "system" fn panel_subclass_proc(
    hwnd: HWND,
    umsg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    uidsubclass: usize,
    dwrefdata: usize,
) -> LRESULT {
    let state_ptr = dwrefdata as *mut PanelState;
    if state_ptr.is_null() {
        return unsafe { DefSubclassProc(hwnd, umsg, wparam, lparam) };
    }

    match umsg {
        WM_TIMER => {
            let state = unsafe { &mut *state_ptr };
            match wparam.0 {
                TIMER_TICK => state.handle_tick_timer(),
                TIMER_WIDTH => (state.on_event)(EVENT_TICK),
                _ => {}
            }
            LRESULT(0)
        }
        WM_MOUSEACTIVATE => {
            let state = unsafe { &*state_ptr };
            if !state.text_editing && !state.browser_focused {
                return LRESULT(MA_NOACTIVATE as isize);
            }
            unsafe { DefSubclassProc(hwnd, umsg, wparam, lparam) }
        }
        WM_NCHITTEST => {
            let state = unsafe { &*state_ptr };
            if state.ignores_mouse {
                return LRESULT(HTTRANSPARENT as isize);
            }
            unsafe { DefSubclassProc(hwnd, umsg, wparam, lparam) }
        }
        WM_ACTIVATE => {
            let state = unsafe { &*state_ptr };
            (state.on_event)(EVENT_KEY_CHANGED);
            unsafe { DefSubclassProc(hwnd, umsg, wparam, lparam) }
        }
        WM_POWERBROADCAST => {
            match wparam.0 as u32 {
                PBT_APMSUSPEND => crate::windows_platform::dispatch_power_event(1),
                PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND => {
                    crate::windows_platform::dispatch_power_event(2);
                }
                _ => {}
            }
            unsafe { DefSubclassProc(hwnd, umsg, wparam, lparam) }
        }
        WM_NCDESTROY => {
            let _ = unsafe { RemoveWindowSubclass(hwnd, Some(panel_subclass_proc), uidsubclass) };
            unsafe { DefSubclassProc(hwnd, umsg, wparam, lparam) }
        }
        _ => unsafe { DefSubclassProc(hwnd, umsg, wparam, lparam) },
    }
}

pub fn create(hwnd_ptr: *mut c_void, on_event: extern "C" fn(u32)) -> *mut c_void {
    if hwnd_ptr.is_null() {
        return std::ptr::null_mut();
    }
    let hwnd = HWND(hwnd_ptr);
    let current_ex = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) };
    let desired_ex = current_ex
        | (WS_EX_TOOLWINDOW.0 as isize)
        | (WS_EX_TOPMOST.0 as isize)
        | (WS_EX_NOACTIVATE.0 as isize);
    unsafe {
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, desired_ex);
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
    }

    let state = Box::new(PanelState {
        hwnd,
        on_event,
        text_editing: false,
        browser_focused: false,
        browser_active: false,
        ignores_mouse: false,
        pull_tab_hit_mode: false,
        pull_tab_strip_rect: [0.0; 4],
        pull_tab_hit_rect: [0.0; 4],
        visible: false,
        last_frame: None,
        last_scale: 1.0,
        prev_left_down: false,
        width_timer_active: false,
    });
    let raw = Box::into_raw(state);
    let subclass_ok =
        unsafe { SetWindowSubclass(hwnd, Some(panel_subclass_proc), SUBCLASS_ID, raw as usize) };
    if !subclass_ok.as_bool() {
        unsafe { drop(Box::from_raw(raw)) };
        return std::ptr::null_mut();
    }
    unsafe {
        let _ = SetTimer(Some(hwnd), TIMER_TICK, 35, None);
    }
    raw.cast()
}

pub fn destroy(handle: *mut c_void) {
    if handle.is_null() {
        return;
    }
    let state = unsafe { Box::from_raw(handle.cast::<PanelState>()) };
    unsafe {
        let _ = KillTimer(Some(state.hwnd), TIMER_TICK);
        if state.width_timer_active {
            let _ = KillTimer(Some(state.hwnd), TIMER_WIDTH);
        }
        let _ = RemoveWindowSubclass(state.hwnd, Some(panel_subclass_proc), SUBCLASS_ID);
    }
}

pub fn sample(anchor: u32, preferred: u32, out: &mut ScreenSample) -> bool {
    let mut pt = POINT::default();
    let _ = unsafe { GetCursorPos(&mut pt) };
    let monitors = enumerate_monitors();
    if monitors.is_empty() {
        let hmon = unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) };
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !unsafe { GetMonitorInfoW(hmon, &mut info) }.as_bool() {
            return false;
        }
        let mut dpi_x: u32 = 96;
        let mut dpi_y: u32 = 96;
        let _ = unsafe { GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) };
        let m = MonitorInfoData {
            id: monitor_id(hmon),
            scale: f64::from(dpi_x.max(96)) / 96.0,
            left: info.rcMonitor.left,
            top: info.rcMonitor.top,
            right: info.rcMonitor.right,
            bottom: info.rcMonitor.bottom,
            work_top: info.rcWork.top,
            work_right: info.rcWork.right,
            work_bottom: info.rcWork.bottom,
            is_primary: true,
        };
        *out = m.to_sample(pt, is_left_button_down(), is_reduce_motion());
        return true;
    }

    let mut selected = if anchor != 0 {
        monitors.iter().find(|m| m.id == anchor).copied()
    } else {
        None
    };

    if selected.is_none() && preferred != 0 {
        if let Some(prev) = monitors.iter().find(|m| m.id == preferred) {
            if prev.on_right_edge_physical(pt) {
                selected = Some(*prev);
            }
        }
    }

    if selected.is_none() {
        selected = monitors
            .iter()
            .find(|m| m.contains_physical(pt) || m.on_right_edge_physical(pt))
            .copied();
    }

    let chosen = selected
        .or_else(|| monitors.iter().find(|m| m.is_primary).copied())
        .unwrap_or(monitors[0]);

    *out = chosen.to_sample(pt, is_left_button_down(), is_reduce_motion());
    true
}

fn current_scale_for_logical_point(x: f64, y: f64, fallback: f64) -> f64 {
    let monitors = enumerate_monitors();
    for m in &monitors {
        let s = m.scale.max(1.0);
        let lx = f64::from(m.left) / s;
        let rx = f64::from(m.right) / s;
        let ty = f64::from(m.top) / s;
        let by = f64::from(m.bottom) / s;
        if x >= lx && x <= rx && y >= ty && y <= by {
            return s;
        }
    }
    fallback
}

pub fn set_frame(
    handle: *mut c_void,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    _shell_width: f64,
) {
    if handle.is_null() {
        return;
    }
    let state = unsafe { &mut *handle.cast::<PanelState>() };
    let scale = current_scale_for_logical_point(x + width * 0.5, y + height * 0.5, state.last_scale);
    state.last_scale = scale;
    state.last_frame = Some([x, y, width, height]);

    let px = (x * scale).round() as i32;
    let py = (y * scale).round() as i32;
    let pw = (width * scale).round().max(1.0) as i32;
    let ph = (height * scale).round().max(1.0) as i32;

    unsafe {
        let _ = SetWindowPos(
            state.hwnd,
            Some(HWND_TOPMOST),
            px,
            py,
            pw,
            ph,
            SWP_NOACTIVATE | SWP_NOOWNERZORDER,
        );
        if !state.visible {
            let _ = ShowWindow(state.hwnd, SW_SHOWNOACTIVATE);
            state.visible = true;
        }
    }
}

pub fn animate_width(handle: *mut c_void, active: bool) {
    if handle.is_null() {
        return;
    }
    let state = unsafe { &mut *handle.cast::<PanelState>() };
    if state.width_timer_active == active {
        return;
    }
    state.width_timer_active = active;
    unsafe {
        if active {
            let _ = SetTimer(Some(state.hwnd), TIMER_WIDTH, 16, None);
        } else {
            let _ = KillTimer(Some(state.hwnd), TIMER_WIDTH);
        }
    }
}

pub fn set_text_editing(handle: *mut c_void, editing: bool) {
    if handle.is_null() {
        return;
    }
    let state = unsafe { &mut *handle.cast::<PanelState>() };
    state.text_editing = editing;
    if editing {
        state.browser_focused = false;
    }
    state.sync_noactivate_style();
    if editing && unsafe { GetForegroundWindow() != state.hwnd } {
        unsafe {
            let _ = SetForegroundWindow(state.hwnd);
        }
    }
}

pub fn is_key(handle: *mut c_void) -> bool {
    if handle.is_null() {
        return false;
    }
    let state = unsafe { &*handle.cast::<PanelState>() };
    unsafe { GetForegroundWindow() == state.hwnd }
}

pub fn ignore_mouse(handle: *mut c_void, ignore: bool) {
    if handle.is_null() {
        return;
    }
    let state = unsafe { &mut *handle.cast::<PanelState>() };
    if state.pull_tab_hit_mode {
        return;
    }
    state.apply_mouse_ignore(ignore);
}

#[allow(clippy::too_many_arguments)]
pub fn set_pull_tab_hit_zone(
    handle: *mut c_void,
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
    if handle.is_null() {
        return;
    }
    let state = unsafe { &mut *handle.cast::<PanelState>() };
    state.pull_tab_hit_mode = active;
    state.pull_tab_strip_rect = [strip_x, strip_y, strip_w, strip_h];
    state.pull_tab_hit_rect = [tab_x, tab_y, tab_w, tab_h];
    if active {
        let mut pt = POINT::default();
        let _ = unsafe { GetCursorPos(&mut pt) };
        let scale = state.last_scale.max(1.0);
        state.update_pull_tab_passthrough(f64::from(pt.x) / scale, f64::from(pt.y) / scale);
    }
}

pub fn set_drop_target(_handle: *mut c_void, _active: bool) {}

pub fn set_visible(handle: *mut c_void, visible: bool) {
    if handle.is_null() {
        return;
    }
    let state = unsafe { &mut *handle.cast::<PanelState>() };
    state.visible = visible;
    unsafe {
        if visible {
            let _ = ShowWindow(state.hwnd, SW_SHOWNOACTIVATE);
        } else {
            let _ = ShowWindow(state.hwnd, SW_HIDE);
        }
    }
}

pub fn set_browser_active(handle: *mut c_void, active: bool) {
    if handle.is_null() {
        return;
    }
    let state = unsafe { &mut *handle.cast::<PanelState>() };
    state.browser_active = active;
    if !active && state.browser_focused {
        state.browser_focused = false;
        state.sync_noactivate_style();
    }
}
