//! The seam between the app and the operating system.
//!
//! The rest of the app only sees the `WindowBackend` trait and the plain types below. Each OS
//! has its own module, and only the one for the OS being built is compiled.

use raw_window_handle::HasWindowHandle;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

#[cfg(target_os = "windows")]
pub use windows::WindowsBackend as Backend;

/// What the app needs from an operating system. Each milestone adds the calls it uses.
pub trait WindowBackend {
    /// All Obsidian vault windows currently open, front to back.
    fn list_vault_windows(&self) -> Vec<VaultWindow>;

    /// Calls `on_change` with the full list once at the start, and again each time it changes.
    ///
    /// Returns at once; `on_change` runs on a background thread.
    fn subscribe(&self, on_change: impl Fn(Vec<VaultWindow>) + Send + 'static);

    /// The id of one of our own windows.
    fn window_id(&self, window: &impl HasWindowHandle) -> anyhow::Result<WindowId>;

    /// Reserves a strip at the left edge of the primary monitor and puts the rail in it, so
    /// maximised windows stay beside the rail. `width` is in logical pixels.
    fn reserve_rail_strip(&self, rail: WindowId, width: f32) -> anyhow::Result<()>;

    /// Gives the strip back. Harmless when there is none.
    fn release_rail_strip(&self, rail: WindowId);

    /// Fills the space beside the rail with a window, restoring it first if needed.
    fn snap(&self, window: WindowId) -> anyhow::Result<()>;

    /// Brings a window to the front, or flashes its taskbar button if the OS refuses.
    fn focus(&self, window: WindowId);

    /// Minimises a window or brings it back to its earlier size.
    fn set_minimised(&self, window: WindowId, minimised: bool);
}

/// The OS's own number for a window (an `HWND` on Windows).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowId(pub isize);

/// One open Obsidian window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultWindow {
    pub id: WindowId,
    /// The title without Obsidian's own ending: `<note> - <vault>`, or `<vault>` with no note open.
    /// Both names can contain ` - `, so only the vault list can tell where the vault name starts.
    pub title: String,
    pub minimised: bool,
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
    use super::title_without_app;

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
