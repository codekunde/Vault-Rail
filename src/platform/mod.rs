//! The seam between the app and the operating system.
//!
//! The rest of the app only sees the `WindowBackend` trait and the plain types below. Each OS
//! has its own module, and only the one for the OS being built is compiled.

use std::path::{Path, PathBuf};

use raw_window_handle::HasWindowHandle;
use serde::{Deserialize, Serialize};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

#[cfg(target_os = "windows")]
pub use windows::WindowsBackend as Backend;

/// What the app needs from an operating system. Each milestone adds the calls it uses.
///
/// `host` is always our own window. Everything that takes it must run on the thread that made it.
pub trait WindowBackend {
    /// All Obsidian vault windows currently open, front to back, hidden attached ones included.
    fn list_vault_windows(&self) -> Vec<VaultWindow>;

    /// Calls `on_change` with the full list once at the start, and again each time it changes.
    ///
    /// Returns at once; `on_change` runs on a background thread.
    fn subscribe(&self, on_change: impl Fn(Vec<VaultWindow>) + Send + 'static);

    /// Asks Obsidian to open a vault, by the name of its folder, and starts Obsidian if needed.
    /// Returns at once; the window turns up later through `subscribe`, if it does.
    fn launch_vault(&self, folder: &str) -> anyhow::Result<()>;

    /// Asks the user for a folder, starting in `start` if it exists. Waits until they pick one
    /// (`Some`) or cancel (`None`); our window can't be used meanwhile.
    fn pick_folder(&self, host: WindowId, start: Option<&Path>) -> anyhow::Result<Option<PathBuf>>;

    /// Opens a folder in the system's file manager.
    fn open_folder(&self, folder: &Path) -> anyhow::Result<()>;

    /// Asks a copy of this same program file that is already running to close, and waits until it
    /// has. True if none is left. For the installer, which has to replace that file.
    fn quit_running_copy(&self) -> bool;

    /// The id of one of our own windows.
    fn window_id(&self, window: &impl HasWindowHandle) -> anyhow::Result<WindowId>;

    /// Call once, before the first `show_only`: from then on the vault on show follows `host`.
    /// `rail_width` is in logical pixels.
    fn prepare_host(&self, host: WindowId, rail_width: f32) -> anyhow::Result<()>;

    /// How a window looks now. Save it before `attach`, to be able to undo that.
    fn original(&self, vault: WindowId) -> anyhow::Result<Original>;

    /// Makes a vault window part of ours: no frame, no taskbar button. It stays hidden until
    /// `show_only`. After an error the window can be half attached, so call `detach`.
    fn attach(&self, host: WindowId, vault: WindowId) -> anyhow::Result<()>;

    /// Gives a window its frame, place and taskbar button back, and shows it.
    fn detach(&self, vault: WindowId, original: &Original);

    /// `detach` for a window that a crashed run left behind. Does nothing if the window is gone or
    /// needs no help.
    fn rescue(&self, vault: WindowId, original: &Original);

    /// Shows one attached vault in the space beside the rail and keeps it there; hides the others.
    fn show_only(&self, host: WindowId, vault: Option<WindowId>) -> anyhow::Result<()>;

    /// Puts the typing focus in the vault on show, if the user is in our window now.
    fn focus_vault(&self, host: WindowId);

    /// True if the window is not hidden.
    fn is_visible(&self, window: WindowId) -> bool;

    /// True if this is the window the user is working in.
    fn is_foreground(&self, window: WindowId) -> bool;

    /// Hides our window and asks the attached vaults to close, as their own close button would.
    /// Waits a few seconds; a vault that is still open then is shown again, with its frame.
    fn close_all(&self, host: WindowId, vaults: &[(WindowId, Original)]);
}

/// The OS's own number for a window (an `HWND` on Windows).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowId(pub isize);

/// One open Obsidian window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultWindow {
    pub id: WindowId,
    /// The title without Obsidian's own ending: `<note> - <vault>`, or `<vault>` with no note open.
    /// Both names can contain ` - `, so only the vault list can tell where the vault name starts.
    /// Empty for an attached window whose title has no vault name, as while it reloads.
    pub title: String,
    /// True for a note popped out of Obsidian. Only known before the window is attached.
    pub pop_out: bool,
    pub visible: bool,
}

/// What a vault window looked like before it was attached.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Original {
    /// The OS's own number for the kind of frame (`GWL_STYLE` on Windows).
    pub style: u32,
    pub maximised: bool,
    /// Left, top, right and bottom when not maximised.
    pub place: [i32; 4],
    /// How Windows 11 draws the window: what is behind it, and how round its corners are. `None`
    /// where Windows has no such setting.
    #[serde(default)]
    pub backdrop: Option<u32>,
    #[serde(default)]
    pub corners: Option<u32>,
}

/// Cuts ` - Obsidian 1.15.1` off a window title, or gives `None` if the title doesn't end that way.
pub fn title_without_app(title: &str) -> Option<&str> {
    let (rest, app) = title.rsplit_once(" - ")?;
    let rest = rest.trim();
    if rest.is_empty() || !is_obsidian_segment(app) {
        return None;
    }
    Some(rest)
}

/// The link that makes Obsidian open a vault.
fn vault_link(folder: &str) -> String {
    let mut link = "obsidian://open?vault=".to_owned();
    for byte in folder.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            link.push(byte.into());
        } else {
            link.push_str(&format!("%{byte:02X}"));
        }
    }
    link
}

/// True for `Obsidian`, `Obsidian 1.15.1` and `Obsidian v1.5.3`.
fn is_obsidian_segment(segment: &str) -> bool {
    let Some(after_name) = segment.trim().strip_prefix("Obsidian") else {
        return false;
    };
    if after_name.is_empty() {
        return true;
    }
    let Some(version) = after_name.strip_prefix(' ') else {
        return false;
    };
    let version = version.strip_prefix('v').unwrap_or(version);
    version.starts_with(|c: char| c.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::{title_without_app, vault_link};

    #[test]
    fn a_link_holds_any_folder_name() {
        for (folder, expected) in [
            ("Second_Brain", "Second_Brain"),
            ("R&D 50% + more", "R%26D%2050%25%20%2B%20more"),
            ("Küche", "K%C3%BCche"),
        ] {
            let link = format!("obsidian://open?vault={expected}");
            assert_eq!(vault_link(folder), link);
        }
    }

    #[test]
    fn cuts_off_the_obsidian_ending() {
        for (title, expected) in [
            // The format seen in Obsidian 1.15.1.
            ("Marketing - Claude - Obsidian 1.15.1", "Marketing - Claude"),
            ("Note - Creative - Obsidian v1.5.3", "Note - Creative"),
            ("Note - Creative - Obsidian", "Note - Creative"),
            ("Second Brain - Obsidian 1.15.1", "Second Brain"),
            ("Note - Obsidian - Obsidian 1.15.1", "Note - Obsidian"),
            ("Größe - Küche - Obsidian 1.15.1", "Größe - Küche"),
        ] {
            assert_eq!(title_without_app(title), Some(expected));
        }
    }

    #[test]
    fn other_titles_give_none() {
        for title in [
            "",
            "Obsidian",
            "Obsidian 1.15.1",
            " - Obsidian 1.15.1",
            "Note - Claude",
            "Note - Claude - Obsidianite",
            "Note - Claude - Obsidian notes",
        ] {
            assert_eq!(title_without_app(title), None, "title: {title:?}");
        }
    }
}
