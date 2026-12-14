//! The Win32 backend, and the only file allowed to contain `unsafe`.
//!
//! Each Win32 call sits in a small safe function, so the code above them stays ordinary Rust.

use std::cell::OnceCell;
use std::path::Path;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;
use std::time::Duration;

use anyhow::{Context, bail};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Shell::{
    ABE_LEFT, ABM_NEW, ABM_QUERYPOS, ABM_REMOVE, ABM_SETPOS, ABN_POSCHANGED, APPBARDATA,
    DefSubclassProc, SHAppBarMessage, SetWindowSubclass,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EVENT_OBJECT_CREATE, EVENT_OBJECT_HIDE, EVENT_OBJECT_NAMECHANGE, EVENT_SYSTEM_FOREGROUND,
    EVENT_SYSTEM_MINIMIZEEND, EVENT_SYSTEM_MINIMIZESTART, EnumWindows, FLASHW_TIMERNOFG,
    FLASHW_TRAY, FLASHWINFO, FlashWindowEx, GetMessageW, GetWindowRect, GetWindowTextLengthW,
    GetWindowTextW, GetWindowThreadProcessId, HWND_TOP, IsHungAppWindow, IsIconic, IsWindowVisible,
    IsZoomed, MSG, OBJID_WINDOW, PostMessageW, SET_WINDOW_POS_FLAGS, SHOW_WINDOW_CMD, SW_RESTORE,
    SW_SHOWMINNOACTIVE, SWP_NOACTIVATE, SWP_NOZORDER, SetForegroundWindow, SetWindowPos,
    ShowWindow, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_APP, WM_DISPLAYCHANGE,
    WM_DPICHANGED,
};
use windows::core::{BOOL, Owned, PWSTR};

use super::{VaultWindow, WindowBackend, WindowId, title_without_app};

const OBSIDIAN_EXE: &str = "Obsidian.exe";

/// Events come in bursts (create, show, several renames); wait this long, then look once.
const SETTLE_TIME: Duration = Duration::from_millis(50);

/// The events to listen for, as (first, last) ranges.
const WATCHED_EVENTS: [(u32, u32); 4] = [
    (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
    (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND),
    (EVENT_OBJECT_CREATE, EVENT_OBJECT_HIDE), // create, destroy, show, hide
    (EVENT_OBJECT_NAMECHANGE, EVENT_OBJECT_NAMECHANGE),
];

/// What Windows sends to the rail when something about the reserved strip changes.
const WM_STRIP_EVENT: u32 = WM_APP + 0x51;
/// What the rail sends itself to take its place in the strip again.
const WM_DOCK: u32 = WM_APP + 0x52;

#[derive(Clone, Copy)]
pub struct WindowsBackend;

impl WindowBackend for WindowsBackend {
    fn list_vault_windows(&self) -> Vec<VaultWindow> {
        let windows = match top_level_windows() {
            Ok(windows) => windows,
            Err(error) => {
                tracing::error!(%error, "could not list the open windows");
                return Vec::new();
            }
        };

        let mut vault_windows = Vec::new();
        for hwnd in windows {
            if !is_visible(hwnd) || !is_obsidian(hwnd) {
                continue;
            }
            let title = window_title(hwnd);
            match title_without_app(&title) {
                Some(title) => vault_windows.push(VaultWindow {
                    id: WindowId(hwnd.0 as isize),
                    title: title.to_owned(),
                    minimised: is_minimised(hwnd),
                }),
                None => {
                    tracing::warn!("an Obsidian window has a title without a vault name");
                    // The title can name a note in an unlisted vault: debug builds only.
                    tracing::debug!(title);
                }
            }
        }
        vault_windows
    }

    fn subscribe(&self, on_change: impl Fn(Vec<VaultWindow>) + Send + 'static) {
        let (events, incoming) = channel();
        thread::spawn(move || forward_window_events(events));
        thread::spawn(move || watch_vault_windows(incoming, on_change));
    }

    fn window_id(&self, window: &impl HasWindowHandle) -> anyhow::Result<WindowId> {
        match window.window_handle()?.as_raw() {
            RawWindowHandle::Win32(handle) => Ok(WindowId(handle.hwnd.get())),
            other => bail!("not a Windows window: {other:?}"),
        }
    }

    fn reserve_rail_strip(&self, rail: WindowId, width: f32) -> anyhow::Result<()> {
        let hwnd = hwnd_of(rail);
        if app_bar_message(ABM_NEW, &mut app_bar_data(hwnd)) == 0 {
            bail!("Windows refused to reserve the strip");
        }
        // The callback gets the width as a plain number, so pass the bits of the f32.
        // SAFETY: `rail_proc` has the signature Windows expects, and `hwnd` is our own window on
        // this thread.
        let watching =
            unsafe { SetWindowSubclass(hwnd, Some(rail_proc), 1, width.to_bits() as usize) };
        if !watching.as_bool() {
            tracing::warn!("the rail won't follow screen changes");
        }
        dock(hwnd, width)
    }

    fn release_rail_strip(&self, rail: WindowId) {
        app_bar_message(ABM_REMOVE, &mut app_bar_data(hwnd_of(rail)));
    }

    fn snap(&self, window: WindowId) -> anyhow::Result<()> {
        let hwnd = hwnd_of(window);
        // Moving a window waits for its program, so a frozen one would freeze the rail too.
        if is_hung(hwnd) {
            bail!("the window is not responding");
        }
        // A maximised window ignores a new position. One that was minimised while maximised comes
        // back maximised, and then needs a second restore.
        if is_minimised(hwnd) {
            show(hwnd, SW_RESTORE);
        }
        if is_maximised(hwnd) {
            show(hwnd, SW_RESTORE);
        }

        let target = primary_monitor()?.work;
        place(hwnd, target, SWP_NOACTIVATE)?;
        let with_border = add_invisible_border(hwnd, target)?;
        if with_border != target {
            place(hwnd, with_border, SWP_NOACTIVATE)?;
        }
        Ok(())
    }

    fn focus(&self, window: WindowId) {
        let hwnd = hwnd_of(window);
        // SAFETY: takes any handle; a closed window gives false.
        if unsafe { SetForegroundWindow(hwnd) }.as_bool() {
            return;
        }
        tracing::info!("Windows kept the focus where it was; flashing the taskbar button");
        let flash = FLASHWINFO {
            cbSize: size_of::<FLASHWINFO>() as u32,
            hwnd,
            dwFlags: FLASHW_TRAY | FLASHW_TIMERNOFG,
            uCount: 3,
            dwTimeout: 0,
        };
        // SAFETY: `flash` is complete and only read during the call.
        let _ = unsafe { FlashWindowEx(&raw const flash) };
    }

    fn set_minimised(&self, window: WindowId, minimised: bool) {
        let hwnd = hwnd_of(window);
        if is_hung(hwnd) {
            tracing::warn!("skipped a window that is not responding");
            return;
        }
        // Minimising "without activating" leaves the focus on the vault just chosen.
        show(
            hwnd,
            if minimised {
                SW_SHOWMINNOACTIVE
            } else {
                SW_RESTORE
            },
        );
    }
}

/// Windows calls this for every message to the rail's window, before eframe sees it.
extern "system" fn rail_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    width_bits: usize,
) -> LRESULT {
    let strip_moved = message == WM_STRIP_EVENT && wparam.0 == ABN_POSCHANGED as usize;
    if strip_moved || message == WM_DISPLAYCHANGE || message == WM_DPICHANGED {
        // Dock after Windows has finished this change, not in the middle of it.
        // SAFETY: posts a plain message without pointers to our own window.
        if let Err(error) = unsafe { PostMessageW(Some(hwnd), WM_DOCK, WPARAM(0), LPARAM(0)) } {
            tracing::warn!("cannot ask the rail to dock again: {error}");
        }
    }
    if message == WM_DOCK {
        if let Err(error) = dock(hwnd, f32::from_bits(width_bits as u32)) {
            tracing::warn!("cannot dock the rail again: {error:#}");
        }
        return LRESULT(0);
    }
    // SAFETY: passes the message on unchanged, as every subclass callback must.
    unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
}

/// Claims the strip at the left edge of the primary monitor and moves the rail into it.
fn dock(hwnd: HWND, width: f32) -> anyhow::Result<()> {
    let monitor = primary_monitor()?;
    let width = (width * monitor.scale).round() as i32;

    let mut data = app_bar_data(hwnd);
    data.rc = monitor.full;
    data.rc.right = data.rc.left + width;
    // Windows moves the rectangle clear of the taskbar and other bars, so set the width again.
    app_bar_message(ABM_QUERYPOS, &mut data);
    data.rc.right = data.rc.left + width;
    app_bar_message(ABM_SETPOS, &mut data);
    place(hwnd, data.rc, SWP_NOZORDER | SWP_NOACTIVATE)
}

fn app_bar_data(hwnd: HWND) -> APPBARDATA {
    APPBARDATA {
        cbSize: size_of::<APPBARDATA>() as u32,
        hWnd: hwnd,
        uCallbackMessage: WM_STRIP_EVENT,
        uEdge: ABE_LEFT,
        ..Default::default()
    }
}

fn app_bar_message(message: u32, data: &mut APPBARDATA) -> usize {
    // SAFETY: `data` is complete, and Windows only changes its rectangle during the call.
    unsafe { SHAppBarMessage(message, data) }
}

struct Monitor {
    full: RECT,
    /// Without the taskbar and the rail's strip.
    work: RECT,
    /// 1.0 at 100%, 1.5 at 150%.
    scale: f32,
}

fn primary_monitor() -> anyhow::Result<Monitor> {
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let (mut dpi, mut dpi_y) = (0, 0);
    // SAFETY: the primary monitor always contains the point 0,0, and the three variables are valid
    // to write to for the length of the calls.
    unsafe {
        let monitor = MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY);
        GetMonitorInfoW(monitor, &raw mut info)
            .ok()
            .context("cannot read the primary monitor's size")?;
        GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &raw mut dpi, &raw mut dpi_y)
            .context("cannot read the primary monitor's scaling")?;
    }
    Ok(Monitor {
        full: info.rcMonitor,
        work: info.rcWork,
        scale: dpi as f32 / 96.0,
    })
}

/// Windows 10 and 11 count a few invisible pixels around a window as part of it. This grows
/// `target` by that border, so the part the user sees fills it exactly.
fn add_invisible_border(hwnd: HWND, target: RECT) -> anyhow::Result<RECT> {
    let (mut whole, mut visible) = (RECT::default(), RECT::default());
    // SAFETY: both rectangles are valid to write to, and the size passed is the size of a `RECT`.
    unsafe {
        GetWindowRect(hwnd, &raw mut whole)?;
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&raw mut visible).cast(),
            size_of::<RECT>() as u32,
        )?;
    }
    // Anything bigger is not a border but a window caught in the middle of an animation.
    let border = |pixels: i32| {
        if (0..=40).contains(&pixels) {
            pixels
        } else {
            0
        }
    };
    Ok(RECT {
        left: target.left - border(visible.left - whole.left),
        top: target.top - border(visible.top - whole.top),
        right: target.right + border(whole.right - visible.right),
        bottom: target.bottom + border(whole.bottom - visible.bottom),
    })
}

/// Moves a window to the top of the stack and to `rect`, in real screen pixels.
fn place(hwnd: HWND, rect: RECT, flags: SET_WINDOW_POS_FLAGS) -> anyhow::Result<()> {
    // SAFETY: takes any handle; a closed window gives an error.
    unsafe {
        SetWindowPos(
            hwnd,
            Some(HWND_TOP),
            rect.left,
            rect.top,
            rect.right - rect.left,
            rect.bottom - rect.top,
            flags,
        )
    }
    .context("Windows refused to move the window")
}

fn show(hwnd: HWND, command: SHOW_WINDOW_CMD) {
    // SAFETY: takes any handle. The result only says whether the window was visible before.
    let _ = unsafe { ShowWindow(hwnd, command) };
}

fn hwnd_of(id: WindowId) -> HWND {
    HWND(id.0 as *mut std::ffi::c_void)
}

thread_local! {
    /// Where `on_window_event` sends its windows. Windows passes the callback no data of ours,
    /// but always calls it on the thread that set the hook, so that thread keeps the sender here.
    static EVENTS: OnceCell<Sender<WindowId>> = const { OnceCell::new() };
}

/// Runs for as long as the app: asks Windows for events and passes each window on.
fn forward_window_events(events: Sender<WindowId>) {
    EVENTS.with(|cell| cell.set(events).expect("a new thread has no sender yet"));

    for (first, last) in WATCHED_EVENTS {
        // SAFETY: `on_window_event` has the signature Windows expects. The hooks end with this
        // thread, which lives until the app exits.
        let hook = unsafe {
            SetWinEventHook(
                first,
                last,
                None,
                Some(on_window_event),
                0, // every process: Obsidian can start later
                0,
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
            )
        };
        if hook.is_invalid() {
            tracing::error!("Windows refused the event hook for {first:#x}; the rail may lag");
        }
    }

    // Windows delivers the events while this thread waits for messages. None are ever sent to it,
    // so the loop only ends if the call fails.
    let mut message = MSG::default();
    // SAFETY: `message` is valid to write to for the length of each call.
    while unsafe { GetMessageW(&raw mut message, None, 0, 0) }.0 > 0 {}
    tracing::error!("stopped receiving window events");
}

/// Windows calls this for every event. It must be quick, so it only passes the window on.
extern "system" fn on_window_event(
    _hook: HWINEVENTHOOK,
    _event: u32,
    hwnd: HWND,
    object: i32,
    child: i32,
    _thread: u32,
    _time: u32,
) {
    // Skip events about buttons, carets and other things inside a window.
    if object != OBJID_WINDOW.0 || child != 0 || hwnd.is_invalid() {
        return;
    }
    EVENTS.with(|cell| {
        if let Some(events) = cell.get() {
            // This fails only when the receiver is gone, and then nobody needs the event.
            let _ = events.send(WindowId(hwnd.0 as isize));
        }
    });
}

/// Lists the vault windows again after every event that concerns one, and reports real changes.
fn watch_vault_windows(events: Receiver<WindowId>, on_change: impl Fn(Vec<VaultWindow>)) {
    let mut known = WindowsBackend.list_vault_windows();
    on_change(known.clone());

    while let Ok(id) = events.recv() {
        // A window that has just closed can't be asked whose it was, so check the known ones first.
        let concerns_us = known.iter().any(|window| window.id == id) || is_obsidian(hwnd_of(id));
        if !concerns_us {
            continue;
        }

        thread::sleep(SETTLE_TIME);
        while events.try_recv().is_ok() {} // all of these happened before the look below

        let current = WindowsBackend.list_vault_windows();
        if current != known {
            known = current;
            on_change(known.clone());
        }
    }
}

/// Every top-level window on the desktop, front to back, hidden ones included.
fn top_level_windows() -> windows::core::Result<Vec<HWND>> {
    /// Windows calls this once per window; `lparam` carries the address of our list.
    unsafe extern "system" fn collect(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: `lparam` is the `&mut Vec<HWND>` passed to `EnumWindows` below, which is alive
        // and used by nobody else until `EnumWindows` returns.
        let found = unsafe { &mut *(lparam.0 as *mut Vec<HWND>) };
        found.push(hwnd);
        true.into() // keep going
    }

    let mut found: Vec<HWND> = Vec::new();
    // SAFETY: `collect` has the signature Windows expects, and `found` outlives the call.
    unsafe { EnumWindows(Some(collect), LPARAM(&raw mut found as isize))? };
    Ok(found)
}

fn is_visible(hwnd: HWND) -> bool {
    // SAFETY: takes any handle; a closed window gives false.
    unsafe { IsWindowVisible(hwnd) }.as_bool()
}

fn is_minimised(hwnd: HWND) -> bool {
    // SAFETY: takes any handle; a closed window gives false.
    unsafe { IsIconic(hwnd) }.as_bool()
}

fn is_maximised(hwnd: HWND) -> bool {
    // SAFETY: takes any handle; a closed window gives false.
    unsafe { IsZoomed(hwnd) }.as_bool()
}

fn is_hung(hwnd: HWND) -> bool {
    // SAFETY: takes any handle; a closed window gives false.
    unsafe { IsHungAppWindow(hwnd) }.as_bool()
}

fn window_title(hwnd: HWND) -> String {
    // SAFETY: takes any handle; a closed window gives 0.
    let length = unsafe { GetWindowTextLengthW(hwnd) };
    // One extra place for the zero that ends a Windows string.
    let mut buffer = vec![0u16; length.max(0) as usize + 1];
    // SAFETY: the call gets the buffer's real length and writes no further.
    let copied = unsafe { GetWindowTextW(hwnd, &mut buffer) };
    String::from_utf16_lossy(&buffer[..copied.max(0) as usize])
}

/// True if the window belongs to a process whose program file is `Obsidian.exe`.
fn is_obsidian(hwnd: HWND) -> bool {
    // A process that has just ended, or that we may not query, is not a window we can manage.
    process_path(hwnd).is_ok_and(|path| {
        Path::new(&path)
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case(OBSIDIAN_EXE))
    })
}

/// Full path of the program that owns the window.
fn process_path(hwnd: HWND) -> windows::core::Result<String> {
    let mut process_id = 0u32;
    // SAFETY: `process_id` is valid to write to for the length of the call.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&raw mut process_id)) };

    // SAFETY: asks for a new handle that only we own; `Owned` closes it when it goes out of scope.
    let process: Owned<HANDLE> = unsafe {
        Owned::new(OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION,
            false,
            process_id,
        )?)
    };

    let mut buffer = [0u16; 1024];
    let mut length = buffer.len() as u32;
    // SAFETY: `length` holds the buffer's size, and Windows replaces it with the length written.
    unsafe {
        QueryFullProcessImageNameW(
            *process,
            PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &raw mut length,
        )?;
    }
    Ok(String::from_utf16_lossy(&buffer[..length as usize]))
}
