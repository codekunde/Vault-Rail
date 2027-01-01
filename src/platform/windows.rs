//! The Win32 backend, and the only file allowed to contain `unsafe`.
//!
//! Each Win32 call sits in a small safe function, so the code above them stays ordinary Rust.
//!
//! A vault is "attached", not embedded: its window loses its frame and gets our window as its
//! owner. Windows then keeps it above ours, minimises it with ours and gives it no taskbar button.
//! Keeping it in the right place is our job, see `follow`.

use std::cell::{Cell, OnceCell};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::Win32::Foundation::{
    ERROR_CANCELLED, HANDLE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::Dwm::{
    DWMSBT_AUTO, DWMSBT_NONE, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_DEFAULT, DWMWCP_DONOTROUND, DWMWINDOWATTRIBUTE, DwmGetWindowAttribute,
    DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, CreateRectRgn, DeleteObject, GDI_REGION_TYPE, GetWindowRgnBox, RGN_ERROR,
    SetWindowRgn,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance,
    CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    QueryFullProcessImageNameW, WaitForSingleObject,
};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows::Win32::UI::Shell::{
    DefSubclassProc, FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, FileOpenDialog,
    IFileOpenDialog, IShellItem, SHCreateItemFromParsingName, SIGDN_FILESYSPATH, SetWindowSubclass,
    ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EVENT_OBJECT_CREATE, EVENT_OBJECT_HIDE, EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_NAMECHANGE,
    EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_MOVESIZEEND, EVENT_SYSTEM_MOVESIZESTART, EnumWindows,
    GA_ROOTOWNER, GW_OWNER, GWL_STYLE, GWLP_HWNDPARENT, GetAncestor, GetClientRect,
    GetForegroundWindow, GetMessageW, GetWindow, GetWindowLongPtrW, GetWindowPlacement,
    GetWindowRect, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, HTCLIENT, HTTOP,
    ICON_BIG, ICON_SMALL, IMAGE_ICON, IsHungAppWindow, IsIconic, IsWindow, IsWindowVisible,
    IsZoomed, LR_DEFAULTCOLOR, LoadImageW, MINMAXINFO, MSG, OBJID_WINDOW, PM_NOREMOVE,
    PeekMessageW, PostMessageW, SC_MAXIMIZE, SC_MINIMIZE, SC_MOVE, SC_RESTORE, SC_SIZE,
    SHOW_WINDOW_CMD, SM_CXICON, SM_CXPADDEDBORDER, SM_CXSMICON, SM_CYCAPTION, SM_CYSIZEFRAME,
    SMTO_ABORTIFHUNG, SW_HIDE, SW_SHOWMAXIMIZED, SW_SHOWNA, SW_SHOWNOACTIVATE, SW_SHOWNORMAL,
    SWP_ASYNCWINDOWPOS, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER,
    SWP_NOSIZE, SWP_NOZORDER, SendMessageTimeoutW, SendMessageW, SetForegroundWindow,
    SetWindowLongPtrW, SetWindowPlacement, SetWindowPos, ShowWindow, ShowWindowAsync, WA_ACTIVE,
    WINDOWPLACEMENT, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_ACTIVATE, WM_APP, WM_CLOSE,
    WM_DPICHANGED, WM_GETMINMAXINFO, WM_NCACTIVATE, WM_NCCALCSIZE, WM_NCHITTEST, WM_SETICON,
    WM_SYSCOMMAND, WM_WINDOWPOSCHANGED, WPF_RESTORETOMAXIMIZED, WS_CAPTION, WS_MAXIMIZE,
    WS_MINIMIZE, WS_POPUP, WS_SYSMENU, WS_THICKFRAME, WS_VISIBLE,
};
use windows::core::{BOOL, HRESULT, HSTRING, Owned, PCWSTR, PWSTR, w};

use super::{Original, VaultWindow, WindowBackend, WindowId, title_without_app, vault_link};
use crate::APP_NAME;

const OBSIDIAN_EXE: &str = "Obsidian.exe";

/// Events come in bursts (create, show, several renames); wait this long, then look once.
const SETTLE_TIME: Duration = Duration::from_millis(50);

/// How long closing the app waits for the vaults to save and close.
const CLOSE_TIME: Duration = Duration::from_secs(5);

/// The events that can change the list of vault windows, as (first, last) ranges.
const WATCHED_EVENTS: [(u32, u32); 2] = [
    (EVENT_OBJECT_CREATE, EVENT_OBJECT_HIDE), // create, destroy, show, hide
    (EVENT_OBJECT_NAMECHANGE, EVENT_OBJECT_NAMECHANGE),
];

/// The parts of a window's style that draw its title bar and borders, and `WS_MAXIMIZE`, because a
/// maximised window would refuse the place we give it.
///
/// The minimise and maximise boxes stay. Nothing shows them without a title bar, but Obsidian's
/// own buttons only work with them.
const FRAME: u32 = WS_CAPTION.0 | WS_THICKFRAME.0 | WS_SYSMENU.0 | WS_MAXIMIZE.0;

/// What our window sends itself to put the typing focus in the vault.
const WM_FOCUS_VAULT: u32 = WM_APP + 0x61;

/// What is on show. Null handles mean "nothing yet".
#[derive(Clone, Copy, Default)]
struct Shown {
    host: HWND,
    vault: HWND,
    rail_width: f32,
    /// Reports when a window of this process (the vault's) moves.
    hooks: Option<(u32, [HWINEVENTHOOK; 2])>,
    /// The user is dragging the vault or one of its edges.
    dragged: bool,
}

thread_local! {
    /// Windows passes its callbacks no data of ours, so what they need is kept here. All of them
    /// run on the thread that made our window, and every thread has its own copy of this, so no
    /// lock is needed.
    static SHOWN: Cell<Shown> = Cell::default();
}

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
            let attached = is_attached(hwnd);
            if !(attached || is_visible(hwnd)) || !is_obsidian(hwnd) {
                continue;
            }
            let title = window_title(hwnd);
            let without_app = title_without_app(&title);
            if without_app.is_none() && !attached {
                tracing::debug!("an Obsidian window has a title without a vault name");
                continue;
            }
            vault_windows.push(VaultWindow {
                id: WindowId(hwnd.0 as isize),
                title: without_app.unwrap_or_default().to_owned(),
                pop_out: !attached && is_pop_out(hwnd),
                visible: is_visible(hwnd),
            });
        }
        vault_windows
    }

    fn subscribe(&self, on_change: impl Fn(Vec<VaultWindow>) + Send + 'static) {
        let (events, incoming) = channel();
        thread::spawn(move || forward_window_events(events));
        thread::spawn(move || watch_vault_windows(incoming, on_change));
    }

    fn launch_vault(&self, folder: &str) -> anyhow::Result<()> {
        shell_open(&HSTRING::from(vault_link(folder)))
            .context("Windows can't open obsidian:// links")
    }

    fn pick_folder(&self, host: WindowId, start: Option<&Path>) -> anyhow::Result<Option<PathBuf>> {
        let _com = Com::enter();
        // SAFETY: asks Windows for its own folder picker; the result is checked.
        let dialog: IFileOpenDialog =
            unsafe { CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER) }
                .context("Windows has no folder picker")?;
        // SAFETY: the dialog is valid until it is dropped, and every string outlives its call.
        unsafe {
            let options = dialog.GetOptions()?;
            dialog
                .SetOptions(options | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST)?;
            dialog.SetTitle(w!("Add a vault: pick its folder"))?;
            dialog.SetOkButtonLabel(w!("Add vault"))?;
            if let Some(start) = start.filter(|folder| folder.is_dir()) {
                let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(start), None)?;
                dialog.SetFolder(&item)?;
            }
        }
        // Runs its own message loop until the user is done; our window is disabled meanwhile.
        // SAFETY: `host` is our own window.
        match unsafe { dialog.Show(Some(hwnd_of(host))) } {
            Ok(()) => {}
            Err(error) if error.code() == HRESULT::from_win32(ERROR_CANCELLED.0) => {
                return Ok(None);
            }
            Err(error) => return Err(error).context("the folder picker failed"),
        }
        // SAFETY: after `Show` succeeded there is a result. Windows allocates the text, so it is
        // copied and then freed with the call that goes with it.
        let path = unsafe {
            let item = dialog.GetResult()?;
            let text = item.GetDisplayName(SIGDN_FILESYSPATH)?;
            let path = text.to_string();
            CoTaskMemFree(Some(text.0.cast()));
            path?
        };
        Ok(Some(PathBuf::from(path)))
    }

    fn open_folder(&self, folder: &Path) -> anyhow::Result<()> {
        shell_open(&HSTRING::from(folder))
            .with_context(|| format!("cannot open {}", folder.display()))
    }

    fn quit_running_copy(&self) -> bool {
        let (Ok(ours), Ok(windows)) = (program_path(std::process::id()), top_level_windows())
        else {
            return false;
        };
        let mut all_closed = true;
        for hwnd in windows {
            let id = process_id(hwnd);
            let is_copy = id != std::process::id()
                && window_title(hwnd) == APP_NAME
                && program_path(id).is_ok_and(|path| path.eq_ignore_ascii_case(&ours));
            if is_copy {
                // Opened before the message goes out, so that the number can't be reused meanwhile.
                // SAFETY: asks for a new handle that only we own; `Owned` closes it.
                let process =
                    unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, id).map(|h| Owned::new(h)) };
                post(hwnd, WM_CLOSE);
                // The window goes at once, but the vaults get `CLOSE_TIME` after that.
                let limit = (CLOSE_TIME * 2).as_millis() as u32;
                // SAFETY: the handle is ours and open.
                all_closed &= process
                    .is_ok_and(|process| unsafe { WaitForSingleObject(*process, limit) }.0 == 0);
            }
        }
        all_closed
    }

    fn window_id(&self, window: &impl HasWindowHandle) -> anyhow::Result<WindowId> {
        match window.window_handle()?.as_raw() {
            RawWindowHandle::Win32(handle) => Ok(WindowId(handle.hwnd.get())),
            other => bail!("not a Windows window: {other:?}"),
        }
    }

    fn prepare_host(&self, host: WindowId, rail_width: f32) -> anyhow::Result<()> {
        let host = hwnd_of(host);
        // SAFETY: `host_proc` has the signature Windows expects, and `host` is our own window on
        // this thread.
        if !unsafe { SetWindowSubclass(host, Some(host_proc), 1, 0) }.as_bool() {
            bail!("Windows won't report when our window moves");
        }
        SHOWN.set(Shown {
            host,
            rail_width,
            ..Shown::default()
        });
        set_window_icons(host);
        remove_title_bar(host);
        // Square, because the vault's square corners would stick out of round ones.
        set_look(host, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND.0);
        // Our window's edge must fade when the user goes from the vault to another program. Windows
        // tells the vault about that, not us.
        let event = (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND);
        hook_events(event, 0, on_foreground_change);
        Ok(())
    }

    fn original(&self, vault: WindowId) -> anyhow::Result<Original> {
        let hwnd = hwnd_of(vault);
        let (place, maximised) = normal_place(hwnd).context("cannot read the window's place")?;
        Ok(Original {
            style: style(hwnd),
            maximised,
            place: [place.left, place.top, place.right, place.bottom],
            backdrop: look(hwnd, DWMWA_SYSTEMBACKDROP_TYPE),
            corners: look(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE),
        })
    }

    fn attach(&self, host: WindowId, vault: WindowId) -> anyhow::Result<()> {
        let (host, vault) = (hwnd_of(host), hwnd_of(vault));
        // The calls below wait for Obsidian, so a frozen one would freeze us too.
        if is_hung(vault) {
            bail!("the window is not responding");
        }
        // First the owner: when a window with an owner is hidden, the owner gets the focus, and
        // with it the right to pass the focus on. Without one, some other program gets it.
        set_owner(vault, host);
        if owner(vault) != host {
            bail!("Windows refused to attach the window");
        }
        if is_minimised(vault) {
            show(vault, SW_SHOWNOACTIVATE);
        }
        // The taskbar button goes when a window that has an owner is hidden and shown again.
        show(vault, SW_HIDE);
        strip_frame(vault);
        if has_frame(vault) {
            bail!("Windows refused to remove the window's frame");
        }
        Ok(())
    }

    fn detach(&self, vault: WindowId, original: &Original) {
        let vault = hwnd_of(vault);
        if is_hung(vault) {
            tracing::warn!("a window that is not responding keeps its place in the app");
            return;
        }
        give_back(vault, original);
        let command = if original.maximised {
            SW_SHOWMAXIMIZED
        } else {
            SW_SHOWNOACTIVATE
        };
        show(vault, command);
    }

    fn rescue(&self, vault: WindowId, original: &Original) {
        let hwnd = hwnd_of(vault);
        // Windows reuses the numbers of closed windows, so check that this is still a vault.
        let is_vault = is_obsidian(hwnd) && title_without_app(&window_title(hwnd)).is_some();
        if is_vault && (!is_visible(hwnd) || !has_frame(hwnd)) {
            self.detach(vault, original);
        }
    }

    fn show_only(&self, host: WindowId, vault: Option<WindowId>) -> anyhow::Result<()> {
        let host = hwnd_of(host);
        let vault = vault.map(hwnd_of).unwrap_or_default();
        let mut shown = SHOWN.get();

        if !vault.is_invalid() {
            if is_hung(vault) {
                bail!("the window is not responding");
            }
            if has_frame(vault) {
                strip_frame(vault);
            }
            // No space means our window is minimised. `follow` shows the vault when it comes back.
            if let Some(space) = vault_space(host, shown.rail_width) {
                let insets = border_insets(vault);
                let rect = grow(space, insets);
                place(vault, rect, false)?;
                clip_border(vault, rect, insets);
                flatten(vault);
                show(vault, SW_SHOWNA);
            }
            shown.hooks = watch_moves(vault, shown.hooks);
        }
        shown.vault = vault;
        shown.dragged = false;
        SHOWN.set(shown);

        for other in top_level_windows()? {
            let hide = other != vault && owner(other) == host && is_visible(other);
            if hide && is_obsidian(other) && !is_hung(other) {
                show(other, SW_HIDE);
            }
        }
        Ok(())
    }

    fn focus_vault(&self, host: WindowId) {
        // Done directly, egui would take the focus back while it finishes with the click.
        post(hwnd_of(host), WM_FOCUS_VAULT);
    }

    fn is_visible(&self, window: WindowId) -> bool {
        is_visible(hwnd_of(window))
    }

    fn is_foreground(&self, window: WindowId) -> bool {
        foreground() == hwnd_of(window)
    }

    fn close_all(&self, host: WindowId, vaults: &[(WindowId, Original)]) {
        SHOWN.set(Shown::default()); // nothing follows our window any more
        show(hwnd_of(host), SW_HIDE);

        for (vault, original) in vaults {
            let vault = hwnd_of(*vault);
            if !is_hung(vault) {
                show(vault, SW_HIDE);
                // Obsidian remembers its window's place as it closes, so give that back first.
                give_back(vault, original);
            }
            post(vault, WM_CLOSE);
        }

        let start = Instant::now();
        while start.elapsed() < CLOSE_TIME && vaults.iter().any(|(id, _)| exists(hwnd_of(*id))) {
            let mut message = MSG::default();
            // Closing windows can send us messages and wait for the answer. Looking in the queue
            // lets Windows deliver them.
            // SAFETY: `message` is valid to write to for the length of the call.
            let _ = unsafe { PeekMessageW(&raw mut message, None, 0, 0, PM_NOREMOVE) };
            thread::sleep(Duration::from_millis(10));
        }
        for (vault, original) in vaults {
            if exists(hwnd_of(*vault)) {
                tracing::warn!("a vault did not close; showing it as a window of its own");
                self.detach(*vault, original);
            }
        }
    }
}

/// Opens a link, file or folder as a double-click in Explorer would.
fn shell_open(target: &HSTRING) -> anyhow::Result<()> {
    // SAFETY: both strings end with a zero and outlive the call.
    let result = unsafe { ShellExecuteW(None, w!("open"), target, None, None, SW_SHOWNORMAL) };
    // An old call: it returns a number, and everything up to 32 is an error.
    let code = result.0 as isize;
    if code <= 32 {
        bail!("ShellExecute error {code}");
    }
    Ok(())
}

/// COM, which the folder picker needs, set up for this thread for as long as this lives.
struct Com {
    started: bool,
}

impl Com {
    fn enter() -> Self {
        // eframe has usually set it up already, which also counts as a success and must be undone
        // like one. A thread set up the other way gives an error; the picker then fails, and says so.
        // SAFETY: no conditions; `drop` undoes it.
        let result =
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
        Self {
            started: result.is_ok(),
        }
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.started {
            // SAFETY: matches the successful `CoInitializeEx` on this thread.
            unsafe { CoUninitialize() };
        }
    }
}

/// Windows calls this for every message to our window, before eframe sees it.
extern "system" fn host_proc(
    host: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    // SAFETY: passes the message on, as every subclass callback must.
    let pass_on = |wparam| unsafe { DefSubclassProc(host, message, wparam, lparam) };
    match message {
        // "Draw the frame as inactive." Not while the focus is in a vault that is part of us.
        WM_NCACTIVATE if is_part_of(foreground(), host) => pass_on(WPARAM(1)),
        // "How much of the window is frame?" Windows' own answer, but without the title bar.
        WM_NCCALCSIZE if !is_minimised(host) => {
            let rect = lparam.0 as *mut RECT;
            // SAFETY: with this message `lparam` points to the window's place, alone or as the first
            // field of a larger struct. Windows replaces it with the place of what is inside.
            let window = unsafe { *rect };
            let result = pass_on(wparam);
            // SAFETY: as above; the message is still being handled.
            let inside = unsafe { &mut *rect };
            // A maximised window reaches past the screen by the width of its edges, also at the top.
            let hidden = if is_maximised(host) {
                inside.left - window.left
            } else {
                0
            };
            inside.top = window.top + hidden;
            result
        }
        // "What is the mouse on?" The top edge went with the title bar, so name it here. Over the
        // vault, Obsidian's own top edge does this.
        WM_NCHITTEST => {
            let hit = pass_on(wparam);
            let y = i32::from((lparam.0 >> 16) as i16);
            let edge = window_rect(host).top + border_insets(host).left;
            if hit.0 == HTCLIENT as isize && y < edge && !is_maximised(host) {
                return LRESULT(HTTOP as isize);
            }
            hit
        }
        // Another scale, for example on another screen. winit sizes the window as if it had a title
        // bar, so it would get taller each time.
        WM_DPICHANGED => {
            let before = window_rect(host);
            let result = pass_on(wparam);
            if window_rect(host) != before {
                take_title_height(host);
            }
            result
        }
        // The user came back with Alt-Tab or the taskbar, not with a click on something here.
        WM_ACTIVATE if (wparam.0 & 0xFFFF) as u32 == WA_ACTIVE => {
            post(host, WM_FOCUS_VAULT);
            pass_on(wparam)
        }
        WM_SYSCOMMAND => {
            let result = pass_on(wparam);
            // The user has finished with the title bar or a window edge. The low four bits are
            // for Windows itself.
            if [SC_MOVE, SC_SIZE, SC_MAXIMIZE, SC_RESTORE].contains(&(wparam.0 as u32 & 0xFFF0)) {
                post(host, WM_FOCUS_VAULT);
            }
            result
        }
        WM_WINDOWPOSCHANGED => {
            let result = pass_on(wparam);
            follow();
            result
        }
        WM_FOCUS_VAULT => {
            let vault = SHOWN.get().vault;
            // Never take the focus from another program.
            if foreground() == host && is_visible(vault) {
                // SAFETY: takes any handle; a closed window gives false.
                let focused = unsafe { SetForegroundWindow(vault) };
                if !focused.as_bool() {
                    tracing::info!("Windows refused to put the focus in the vault");
                }
            }
            LRESULT(0)
        }
        _ => pass_on(wparam),
    }
}

/// Takes Windows' title bar off our window; `host_proc` keeps it off. The window keeps the style of
/// one with a title bar, so edges, snapping, animations and the taskbar work as before.
fn remove_title_bar(host: HWND) {
    set_style(host, style(host)); // makes Windows ask again how much of the window is frame
    take_title_height(host);
}

/// Makes our window as much shorter as its title bar would be. winit adds that height whenever it
/// sizes the window, and eframe saves the size of what is inside, so without this the window would
/// be taller at every start.
fn take_title_height(host: HWND) {
    // SAFETY: takes any handle; the others are plain queries.
    let title = unsafe {
        let dpi = GetDpiForWindow(host);
        [SM_CYCAPTION, SM_CYSIZEFRAME, SM_CXPADDEDBORDER]
            .map(|part| GetSystemMetricsForDpi(part, dpi))
            .iter()
            .sum::<i32>()
    };
    if is_maximised(host) {
        // It fills the screen now; what is too tall is the size it goes back to.
        if let Err(error) = shorten_normal_place(host, title) {
            tracing::warn!("the restored window keeps the height of a title bar: {error}");
        }
        return;
    }
    let mut rect = window_rect(host);
    rect.bottom -= title;
    if let Err(error) = place(host, rect, false) {
        tracing::warn!("the window keeps the height of a title bar: {error:#}");
    }
}

/// Changes the height a maximised window goes back to when it is restored.
fn shorten_normal_place(host: HWND, height: i32) -> windows::core::Result<()> {
    let mut placement = WINDOWPLACEMENT {
        length: size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    // SAFETY: `placement` is valid to write to and carries its own size, as Windows asks.
    unsafe { GetWindowPlacement(host, &raw mut placement)? };
    placement.rcNormalPosition.bottom -= height;
    if !is_visible(host) {
        placement.showCmd = SW_HIDE.0 as u32; // eframe shows it once the first frame is drawn
    }
    // SAFETY: `placement` is complete and only read during the call.
    unsafe { SetWindowPlacement(host, &raw const placement) }
}

/// Puts the vault on show back in its space, without waiting for Obsidian.
///
/// Runs after every move of our window, and when the vault itself moved or got its frame back.
fn follow() {
    let shown = SHOWN.get();
    let vault = shown.vault;
    // While the user drags the vault, our window follows it, and not the other way round.
    if vault.is_invalid() || shown.dragged || is_hung(vault) {
        return;
    }
    let Some(space) = vault_space(shown.host, shown.rail_width) else {
        return; // minimised: Windows hides the vault, and shows it again later
    };
    if has_frame(vault) {
        strip_frame(vault);
    }
    if !is_visible(vault) {
        show_later(vault, SW_SHOWNA);
    }
    let insets = border_insets(vault);
    let rect = grow(space, insets);
    if window_rect(vault) != rect
        && let Err(error) = place(vault, rect, true)
        && exists(vault)
    {
        tracing::warn!("the vault didn't follow the window: {error:#}");
    }
    clip_border(vault, rect, insets);
}

/// How far the vault's content sits inside its window on each side, as a `RECT` of four widths.
///
/// With Obsidian's own frame style (its default), its window keeps a 7 px border on the left, right
/// and bottom at 100 % (Electron keeps it for resizing), and that stays after `strip_frame`. Windows
/// draws it black. With the native frame style there is none. Read anew each time, as it changes
/// with the screen's scale.
fn border_insets(vault: HWND) -> RECT {
    let window = window_rect(vault);
    let mut client = RECT::default();
    // SAFETY: `client` is valid to write to; a bad handle gives an error.
    if unsafe { GetClientRect(vault, &raw mut client) }.is_err() || client.right <= 0 {
        return RECT::default(); // minimised or gone
    }
    let mut corner = POINT::default();
    // SAFETY: `corner` is valid to write to for the length of the call.
    if !unsafe { ClientToScreen(vault, &raw mut corner) }.as_bool() {
        return RECT::default();
    }
    let insets = RECT {
        left: corner.x - window.left,
        top: corner.y - window.top,
        right: window.right - (corner.x + client.right),
        bottom: window.bottom - (corner.y + client.bottom),
    };
    // Anything else is a window caught halfway through a change: no border then.
    let sane = |width: i32| (0..=64).contains(&width);
    if [insets.left, insets.top, insets.right, insets.bottom]
        .into_iter()
        .all(sane)
    {
        insets
    } else {
        RECT::default()
    }
}

/// `space` made larger by `insets` on each side: where the vault's window goes so that its content
/// fills the space.
fn grow(space: RECT, insets: RECT) -> RECT {
    RECT {
        left: space.left - insets.left,
        top: space.top - insets.top,
        right: space.right + insets.right,
        bottom: space.bottom + insets.bottom,
    }
}

/// The opposite of `grow`.
fn shrink(rect: RECT, insets: RECT) -> RECT {
    RECT {
        left: rect.left + insets.left,
        top: rect.top + insets.top,
        right: rect.right - insets.right,
        bottom: rect.bottom - insets.bottom,
    }
}

/// Cuts the vault's border off with a window region, so that only its content shows and takes the
/// mouse: the border would lie over the rail and past our window's edges. `rect` is the window's
/// place (it may not be there yet, `follow` moves it later). Changed only when the size changed,
/// because the call waits for Obsidian.
fn clip_border(vault: HWND, rect: RECT, insets: RECT) {
    let none = insets == RECT::default();
    let wanted = RECT {
        left: insets.left,
        top: insets.top,
        right: rect.right - rect.left - insets.right,
        bottom: rect.bottom - rect.top - insets.bottom,
    };
    let mut current = RECT::default();
    // SAFETY: `current` is valid to write to. Reads Windows' copy of the region; nothing is sent.
    let kind = unsafe { GetWindowRgnBox(vault, &raw mut current) };
    let has_region = kind != RGN_ERROR && kind != GDI_REGION_TYPE(0);
    if none && !has_region || !none && has_region && current == wanted {
        return;
    }
    if none {
        unclip(vault);
        return;
    }
    // SAFETY: a new region in window coordinates. On success Windows owns it; on failure it is ours
    // to delete.
    unsafe {
        let region = CreateRectRgn(wanted.left, wanted.top, wanted.right, wanted.bottom);
        if SetWindowRgn(vault, Some(region), true) == 0 {
            let _ = DeleteObject(region.into());
            tracing::warn!("cannot hide the vault's border");
        }
    }
}

/// Takes `clip_border`'s region away again.
fn unclip(vault: HWND) {
    // SAFETY: no region means the whole window; Windows deletes the old one.
    unsafe { SetWindowRgn(vault, None, true) };
}

/// Takes away what Windows 11 draws around a vault even where `clip_border` cut it off: Obsidian's
/// backdrop fills the border, and round corners bring an outline and a shadow.
fn flatten(vault: HWND) {
    set_look(vault, DWMWA_SYSTEMBACKDROP_TYPE, DWMSBT_NONE.0);
    set_look(vault, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND.0);
}

/// One of Windows 11's settings for how a window is drawn, or `None` on Windows 10.
fn look(hwnd: HWND, setting: DWMWINDOWATTRIBUTE) -> Option<u32> {
    let mut value = 0u32;
    // SAFETY: both settings used here are four bytes, and `value` is valid to write to.
    unsafe { DwmGetWindowAttribute(hwnd, setting, (&raw mut value).cast(), 4) }.ok()?;
    Some(value)
}

fn set_look(hwnd: HWND, setting: DWMWINDOWATTRIBUTE, value: i32) {
    // Windows 10 doesn't know these settings and refuses them; it doesn't draw these things either.
    // SAFETY: both settings used here are four bytes, only read during the call.
    let _ = unsafe { DwmSetWindowAttribute(hwnd, setting, (&raw const value).cast(), 4) };
}

/// The part of our window beside the rail, in real screen pixels. `None` while minimised.
fn vault_space(host: HWND, rail_width: f32) -> Option<RECT> {
    if is_minimised(host) {
        return None;
    }
    let mut client = RECT::default();
    // SAFETY: `client` is valid to write to; a bad handle gives an error.
    unsafe { GetClientRect(host, &raw mut client) }.ok()?;
    // SAFETY: takes any handle; a closed window gives 0.
    let scale = unsafe { GetDpiForWindow(host) } as f32 / 96.0;
    let rail = (rail_width * scale).round() as i32;

    let mut corner = POINT { x: rail, y: 0 };
    // SAFETY: `corner` is valid to write to for the length of the call.
    if !unsafe { ClientToScreen(host, &raw mut corner) }.as_bool() {
        return None;
    }
    Some(RECT {
        left: corner.x,
        top: corner.y,
        right: corner.x + (client.right - rail).max(1),
        bottom: corner.y + client.bottom.max(1),
    })
}

/// Reports moves of the vault's process to `on_vault_move`. Vaults normally share one process, so
/// the hooks stay as they are most of the time.
fn watch_moves(
    vault: HWND,
    old: Option<(u32, [HWINEVENTHOOK; 2])>,
) -> Option<(u32, [HWINEVENTHOOK; 2])> {
    let process = process_id(vault);
    if let Some((watched, hooks)) = old {
        if watched == process {
            return old;
        }
        for hook in hooks {
            // SAFETY: the hook was set on this thread and is not used after this.
            let _ = unsafe { UnhookWinEvent(hook) };
        }
    }
    let events = [
        (EVENT_SYSTEM_MOVESIZESTART, EVENT_SYSTEM_MOVESIZEEND),
        (EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE),
    ];
    let hooks = events.map(|events| hook_events(events, process, on_vault_move));
    Some((process, hooks))
}

/// The vault moved, or the user starts or stops dragging it.
///
/// With Obsidian's own frame style, its outer pixels still act as window edges, and it has its own
/// minimise and maximise buttons. The user means the whole app with those, so pass them on.
extern "system" fn on_vault_move(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    object: i32,
    _child: i32,
    _thread: u32,
    _time: u32,
) {
    let mut shown = SHOWN.get();
    let (host, vault) = (shown.host, shown.vault);
    if object != OBJID_WINDOW.0 || hwnd != vault || is_hung(vault) {
        return;
    }
    if event == EVENT_SYSTEM_MOVESIZESTART {
        shown.dragged = true;
        SHOWN.set(shown);
        return;
    }
    if shown.dragged {
        follow_vault();
        if event == EVENT_SYSTEM_MOVESIZEEND {
            shown.dragged = false;
            SHOWN.set(shown);
            follow(); // for what our window could not do, such as getting smaller than its minimum
        }
        return;
    }
    if is_minimised(vault) && !is_minimised(host) {
        // Windows hides the vault with our window, but only if it is not minimised itself.
        show(vault, SW_SHOWNOACTIVATE);
        command(host, SC_MINIMIZE);
    } else if style(vault) & WS_MAXIMIZE.0 != 0 {
        strip_frame(vault);
        command(
            host,
            if is_maximised(host) {
                SC_RESTORE
            } else {
                SC_MAXIMIZE
            },
        );
    }
    follow();
}

/// The opposite of `follow`: moves our window so that its vault space is where the vault is now.
fn follow_vault() {
    let shown = SHOWN.get();
    let host = shown.host;
    if is_maximised(host) {
        return; // it fills the screen, so the vault goes back when the user lets go
    }
    let Some(space) = vault_space(host, shown.rail_width) else {
        return;
    };
    // Where the vault's content is, without the border `clip_border` cuts off.
    let vault = shrink(window_rect(shown.vault), border_insets(shown.vault));
    let mut rect = window_rect(host);
    if vault == space {
        return;
    }
    rect.left += vault.left - space.left;
    rect.top += vault.top - space.top;
    rect.right += vault.right - space.right;
    rect.bottom += vault.bottom - space.bottom;
    if let Err(error) = place(host, rect, false) {
        tracing::warn!("the window didn't follow the vault: {error:#}");
    }
}

extern "system" fn on_foreground_change(
    _hook: HWINEVENTHOOK,
    _event: u32,
    _hwnd: HWND,
    _object: i32,
    _child: i32,
    _thread: u32,
    _time: u32,
) {
    let host = SHOWN.get().host;
    if host.is_invalid() {
        return;
    }
    let active = WPARAM(is_part_of(foreground(), host).into());
    // SAFETY: a plain message without pointers, to our own window on this thread.
    unsafe { SendMessageW(host, WM_NCACTIVATE, Some(active), None) };
}

type EventCallback = extern "system" fn(HWINEVENTHOOK, u32, HWND, i32, i32, u32, u32);

/// Asks Windows to call `callback` on this thread for a (first, last) range of events. Process 0
/// means all of them: Obsidian can start later.
fn hook_events((first, last): (u32, u32), process: u32, callback: EventCallback) -> HWINEVENTHOOK {
    // SAFETY: the callback has the signature Windows expects. Hooks end with their thread.
    let hook = unsafe {
        SetWinEventHook(
            first,
            last,
            None,
            Some(callback),
            process,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        )
    };
    if hook.is_invalid() {
        tracing::error!("Windows refused the event hook for {first:#x}; the rail may lag");
    }
    hook
}

/// Takes the title bar and borders off. `WS_POPUP` is the style for a window without them.
fn strip_frame(hwnd: HWND) {
    set_style(hwnd, style(hwnd) & !FRAME | WS_POPUP.0);
}

fn has_frame(hwnd: HWND) -> bool {
    style(hwnd) & (WS_THICKFRAME.0 | WS_CAPTION.0 | WS_MAXIMIZE.0) != 0
}

/// Undoes `attach`, but leaves the window hidden.
fn give_back(hwnd: HWND, original: &Original) {
    show(hwnd, SW_HIDE);
    unclip(hwnd);
    let backdrop = original.backdrop.unwrap_or(DWMSBT_AUTO.0 as u32);
    set_look(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, backdrop as i32);
    let corners = original.corners.unwrap_or(DWMWCP_DEFAULT.0 as u32);
    set_look(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, corners as i32);
    set_owner(hwnd, HWND::default());
    let state = WS_VISIBLE.0 | WS_MAXIMIZE.0 | WS_MINIMIZE.0;
    set_style(hwnd, original.style & !state);

    let [left, top, right, bottom] = original.place;
    let placement = WINDOWPLACEMENT {
        length: size_of::<WINDOWPLACEMENT>() as u32,
        showCmd: SW_HIDE.0 as u32,
        rcNormalPosition: RECT {
            left,
            top,
            right,
            bottom,
        },
        ..Default::default()
    };
    // SAFETY: `placement` is complete and only read during the call.
    if let Err(error) = unsafe { SetWindowPlacement(hwnd, &raw const placement) } {
        tracing::warn!("cannot put a window back in its place: {error}");
    }
}

fn style(hwnd: HWND) -> u32 {
    // SAFETY: takes any handle; a closed window gives 0. A style has 32 bits.
    unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) as u32 }
}

fn set_style(hwnd: HWND, style: u32) {
    // SAFETY: only changes a number of the window; a window we may not change stays as it is. The
    // second call makes Windows draw the new frame, and moves nothing.
    let result = unsafe {
        SetWindowLongPtrW(hwnd, GWL_STYLE, style as isize);
        SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        )
    };
    if let Err(error) = result {
        tracing::warn!("cannot change a window's frame: {error}");
    }
}

fn owner(hwnd: HWND) -> HWND {
    // SAFETY: takes any handle. No owner and a closed window both give an error, here a null one.
    unsafe { GetWindow(hwnd, GW_OWNER) }.unwrap_or_default()
}

/// Despite its name, `GWLP_HWNDPARENT` sets the owner of a top-level window, not its parent.
fn set_owner(hwnd: HWND, owner: HWND) {
    // SAFETY: only changes the owner; a window we may not change stays as it is.
    unsafe { SetWindowLongPtrW(hwnd, GWLP_HWNDPARENT, owner.0 as isize) };
}

/// True if the window's owner is one of our own windows.
fn is_attached(hwnd: HWND) -> bool {
    let owner = owner(hwnd);
    !owner.is_invalid() && process_id(owner) == std::process::id()
}

/// True for our window, the vaults attached to it, and their dialogs.
fn is_part_of(hwnd: HWND, host: HWND) -> bool {
    // SAFETY: takes any handle; a closed window gives a null one, which is never the host.
    let root = unsafe { GetAncestor(hwnd, GA_ROOTOWNER) };
    root == host
}

fn foreground() -> HWND {
    // SAFETY: no conditions. Null while the focus is changing hands.
    unsafe { GetForegroundWindow() }
}

fn exists(hwnd: HWND) -> bool {
    // SAFETY: takes any handle.
    unsafe { IsWindow(Some(hwnd)) }.as_bool()
}

/// Where a window is when it is not maximised or minimised, and whether it is maximised now, or
/// would be after restoring it.
fn normal_place(hwnd: HWND) -> windows::core::Result<(RECT, bool)> {
    let mut placement = WINDOWPLACEMENT {
        length: size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    // SAFETY: `placement` is valid to write to and carries its own size, as Windows asks.
    unsafe { GetWindowPlacement(hwnd, &raw mut placement)? };
    let minimised = is_minimised(hwnd);
    let maximised = placement.showCmd == SW_SHOWMAXIMIZED.0 as u32
        || minimised && placement.flags.contains(WPF_RESTORETOMAXIMIZED);
    Ok((placement.rcNormalPosition, maximised))
}

/// Tells a note popped out of Obsidian from a vault's main window. They look the same, but Obsidian
/// gives only the main window a minimum size (about 230 pixels; a pop-out answers 16).
fn is_pop_out(hwnd: HWND) -> bool {
    let mut sizes = MINMAXINFO::default();
    // SAFETY: Windows copies `sizes` to the other program and back, and the call returns before
    // `sizes` goes out of scope, at the latest after 200 ms.
    let answer = unsafe {
        SendMessageTimeoutW(
            hwnd,
            WM_GETMINMAXINFO,
            WPARAM(0),
            LPARAM(&raw mut sizes as isize),
            SMTO_ABORTIFHUNG,
            200,
            None,
        )
    };
    answer.0 != 0 && sizes.ptMinTrackSize.x < 100
}

fn window_rect(hwnd: HWND) -> RECT {
    let mut rect = RECT::default();
    // SAFETY: `rect` is valid to write to; a closed window leaves it empty.
    let _ = unsafe { GetWindowRect(hwnd, &raw mut rect) };
    rect
}

/// Moves a window to `rect`, in real screen pixels. `later` doesn't wait for its program.
fn place(hwnd: HWND, rect: RECT, later: bool) -> anyhow::Result<()> {
    let mut flags = SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_NOACTIVATE;
    if later {
        flags |= SWP_ASYNCWINDOWPOS;
    }
    // SAFETY: takes any handle; a closed window gives an error.
    unsafe {
        SetWindowPos(
            hwnd,
            None,
            rect.left,
            rect.top,
            rect.right - rect.left,
            rect.bottom - rect.top,
            flags,
        )
    }
    .context("Windows refused to move the window")
}

/// Shows, hides or restores a window, and waits until its program has done it.
fn show(hwnd: HWND, command: SHOW_WINDOW_CMD) {
    // SAFETY: takes any handle. The result only says whether the window was visible before.
    let _ = unsafe { ShowWindow(hwnd, command) };
}

fn show_later(hwnd: HWND, command: SHOW_WINDOW_CMD) {
    // SAFETY: takes any handle. The result only says whether the request was sent.
    let _ = unsafe { ShowWindowAsync(hwnd, command) };
}

/// Puts a message without data in a window's queue, without waiting for an answer.
fn post(hwnd: HWND, message: u32) {
    post_with(hwnd, message, WPARAM(0));
}

/// Does what the window's own minimise, maximise or restore button does.
fn command(hwnd: HWND, command: u32) {
    post_with(hwnd, WM_SYSCOMMAND, WPARAM(command as usize));
}

fn post_with(hwnd: HWND, message: u32, wparam: WPARAM) {
    // SAFETY: the messages we send carry no pointers; a closed window gives an error.
    if let Err(error) = unsafe { PostMessageW(Some(hwnd), message, wparam, LPARAM(0)) } {
        tracing::debug!("cannot post message {message:#x}: {error}");
    }
}

fn hwnd_of(id: WindowId) -> HWND {
    HWND(id.0 as *mut std::ffi::c_void)
}

/// Gives our window the exe's own icon (resource 1, put there by `build.rs`), at the sizes Windows
/// asks for at the window's scale, so the small icon is the one drawn for small sizes and not a
/// shrunk large one. eframe is told to set no icon of its own (`main.rs`).
fn set_window_icons(host: HWND) {
    // SAFETY: the null module name means our own exe, which stays loaded while we run.
    let Ok(module) = (unsafe { GetModuleHandleW(None) }) else {
        tracing::warn!("no window icon: cannot find our own exe");
        return;
    };
    // SAFETY: `host` is our own window.
    let dpi = unsafe { GetDpiForWindow(host) };
    for (kind, metric) in [(ICON_SMALL, SM_CXSMICON), (ICON_BIG, SM_CXICON)] {
        // SAFETY: plain query.
        let size = unsafe { GetSystemMetricsForDpi(metric, dpi) };
        // SAFETY: resource 1 of our exe, by number (MAKEINTRESOURCE). The icon is never freed: the
        // window uses it until the app ends, and there are only two.
        match unsafe {
            LoadImageW(
                Some(module.into()),
                // A number, not an address: Windows reads values below 65536 as a resource id.
                PCWSTR(std::ptr::without_provenance(1)),
                IMAGE_ICON,
                size,
                size,
                LR_DEFAULTCOLOR,
            )
        } {
            // SAFETY: `host` is our own window; WM_SETICON takes the icon handle as its lparam.
            Ok(icon) => unsafe {
                SendMessageW(
                    host,
                    WM_SETICON,
                    Some(WPARAM(kind as usize)),
                    Some(LPARAM(icon.0 as isize)),
                );
            },
            Err(error) => tracing::warn!(%error, size, "no window icon"),
        }
    }
}

thread_local! {
    /// Where `on_window_event` sends its windows. Windows passes the callback no data of ours,
    /// but always calls it on the thread that set the hook, so that thread keeps the sender here.
    static EVENTS: OnceCell<Sender<WindowId>> = const { OnceCell::new() };
}

/// Runs for as long as the app: asks Windows for events and passes each window on.
fn forward_window_events(events: Sender<WindowId>) {
    EVENTS.with(|cell| cell.set(events).expect("a new thread has no sender yet"));

    for events in WATCHED_EVENTS {
        hook_events(events, 0, on_window_event);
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
    program_path(process_id(hwnd)).is_ok_and(|path| {
        Path::new(&path)
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case(OBSIDIAN_EXE))
    })
}

/// Full path of the program with this process number.
fn program_path(process: u32) -> windows::core::Result<String> {
    // SAFETY: asks for a new handle that only we own; `Owned` closes it when it goes out of scope.
    let process: Owned<HANDLE> = unsafe {
        Owned::new(OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION,
            false,
            process,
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

/// The number of the process that owns the window, or 0 if the window is gone.
fn process_id(hwnd: HWND) -> u32 {
    let mut id = 0u32;
    // SAFETY: `id` is valid to write to for the length of the call.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&raw mut id)) };
    id
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, HTBOTTOM, HTLEFT, HTRIGHT, WINDOW_EX_STYLE,
        WS_OVERLAPPEDWINDOW,
    };

    /// A real window with a title bar, never shown.
    fn hidden_window() -> HWND {
        let class = w!("#32770"); // Windows' own dialog class: plain default behaviour
        // SAFETY: a class Windows always has; no data is passed.
        unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class,
                w!("Vault Rail test"),
                WS_OVERLAPPEDWINDOW,
                100,
                100,
                900,
                600,
                None,
                None,
                None,
                None,
            )
        }
        .unwrap()
    }

    fn client(hwnd: HWND) -> (i32, i32) {
        let mut rect = RECT::default();
        // SAFETY: `rect` is valid to write to.
        unsafe { GetClientRect(hwnd, &raw mut rect) }.unwrap();
        (rect.right, rect.bottom)
    }

    /// What Windows thinks is at a point, counted from the window's corner.
    fn hit(hwnd: HWND, x: i32, y: i32) -> u32 {
        let window = window_rect(hwnd);
        let (x, y) = (window.left + x, window.top + y);
        let point = LPARAM(((y << 16) | (x & 0xFFFF)) as isize);
        // SAFETY: a message without pointers.
        unsafe { SendMessageW(hwnd, WM_NCHITTEST, None, Some(point)) }.0 as u32
    }

    #[test]
    fn the_title_bar_goes_and_the_edges_stay() {
        let host = hidden_window();
        let inside = client(host);
        let frame = border_insets(host);
        assert!(frame.top > frame.left, "it starts with a title bar");

        WindowsBackend
            .prepare_host(WindowId(host.0 as isize), 208.0)
            .unwrap();

        let now = border_insets(host);
        assert_eq!(now, RECT { top: 0, ..frame }, "only the title bar went");
        assert_eq!(client(host), inside, "the same room inside");

        let window = window_rect(host);
        let (right, bottom) = (window.right - window.left, window.bottom - window.top);
        assert_eq!(hit(host, 100, 1), HTTOP);
        assert_eq!(hit(host, 100, now.left), HTCLIENT);
        assert_eq!(hit(host, 1, 200), HTLEFT);
        assert_eq!(hit(host, right - 2, 200), HTRIGHT);
        assert_eq!(hit(host, 100, bottom - 2), HTBOTTOM);

        // The vault gets everything beside the rail, up to the top.
        let space = vault_space(host, 208.0).unwrap();
        assert_eq!(space.top, window.top);
        assert_eq!(space.bottom, window.bottom - now.bottom);

        // Maximised, the window reaches past the screen by its edges, and nothing may be lost.
        set_style(host, style(host) | WS_MAXIMIZE.0);
        assert_eq!(border_insets(host).top, now.left);
        assert_eq!(hit(host, 100, now.left + 1), HTCLIENT, "no top edge");

        SHOWN.set(Shown::default());
        // SAFETY: our own window, not used after this.
        unsafe { DestroyWindow(host) }.unwrap();
    }
}
