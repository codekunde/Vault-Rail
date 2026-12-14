//! The vault list and the live status of each vault.

use crate::config::VaultConfig;
use crate::platform::{VaultWindow, WindowId};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// Running, and on show beside the rail.
    Active,
    Running,
    NotRunning,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Status::Active => "Active",
            Status::Running => "Running",
            Status::NotRunning => "Not running",
        }
    }
}

/// One vault in the rail.
#[derive(Debug)]
pub struct Slot {
    pub name: String,
    /// The vault's folder name, which is what Obsidian itself puts in its window titles.
    pub folder: String,
    /// The vault's main window. A note popped out of Obsidian is a window of its own.
    pub window: Option<WindowId>,
}

#[derive(Debug)]
pub struct Rail {
    pub slots: Vec<Slot>,
    /// The vault on show beside the rail.
    pub active: Option<usize>,
}

impl Rail {
    pub fn new(vaults: Vec<VaultConfig>) -> Self {
        let slots = vaults
            .into_iter()
            .map(|vault| Slot {
                name: vault.name.trim().to_owned(),
                folder: match vault.path.file_name() {
                    Some(folder) => folder.to_string_lossy().into_owned(),
                    None => String::new(),
                },
                window: None,
            })
            .collect();
        Self {
            slots,
            active: None,
        }
    }

    pub fn status(&self, index: usize) -> Status {
        if self.slots[index].window.is_none() {
            Status::NotRunning
        } else if self.active == Some(index) {
            Status::Active
        } else {
            Status::Running
        }
    }

    /// Takes in the open windows, given front to back. Returns the slots that got a window just
    /// now, in the same order.
    ///
    /// A slot keeps its window whatever the title says: while Obsidian reloads, it has no vault
    /// name. Windows of vaults that are not in the rail are skipped here and never logged.
    pub fn update(&mut self, windows: &[VaultWindow]) -> Vec<usize> {
        for (index, slot) in self.slots.iter_mut().enumerate() {
            let open = |id| windows.iter().any(|window| window.id == id);
            if slot.window.is_some_and(|id| !open(id)) {
                tracing::info!("{}: closed", slot.name);
                slot.window = None;
                if self.active == Some(index) {
                    self.active = None;
                }
            }
        }

        // Each new slot with its best window so far.
        let mut opened: Vec<(usize, &VaultWindow)> = Vec::new();
        for window in windows {
            if self.slots.iter().any(|slot| slot.window == Some(window.id)) {
                continue;
            }
            let Some(index) = self.slot_for_title(&window.title) else {
                continue;
            };
            match opened.iter_mut().find(|(slot, _)| *slot == index) {
                Some((_, best)) if best.pop_out && !window.pop_out => *best = window,
                None if self.slots[index].window.is_none() => opened.push((index, window)),
                _ => {} // the slot has its window
            }
        }
        for (index, window) in &opened {
            let slot = &mut self.slots[*index];
            tracing::info!("{}: running", slot.name);
            slot.window = Some(window.id);
        }
        opened.into_iter().map(|(index, _)| index).collect()
    }

    /// The slot a window belongs to: by display name first, then by folder name.
    fn slot_for_title(&self, title: &str) -> Option<usize> {
        self.longest_match(title, |slot| &slot.name)
            .or_else(|| self.longest_match(title, |slot| &slot.folder))
    }

    /// With vaults `Brain` and `Second - Brain`, a title can end in both; the longer one is right.
    fn longest_match(&self, title: &str, name_of: fn(&Slot) -> &str) -> Option<usize> {
        self.slots
            .iter()
            .enumerate()
            .filter(|(_, slot)| title_names_vault(title, name_of(slot)))
            .max_by_key(|(_, slot)| name_of(slot).len())
            .map(|(index, _)| index)
    }
}

/// True for the titles `<vault>` and `<note> - <vault>`, ignoring upper and lower case.
fn title_names_vault(title: &str, vault: &str) -> bool {
    if vault.is_empty() {
        return false;
    }
    let title = title.to_lowercase();
    match title.strip_suffix(&vault.to_lowercase()) {
        Some(before) => before.is_empty() || before.ends_with(" - "),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::Status::{Active, NotRunning, Running};
    use super::*;

    /// Each vault is (display name, folder).
    fn rail(vaults: &[(&str, &str)]) -> Rail {
        Rail::new(
            vaults
                .iter()
                .map(|(name, folder)| VaultConfig {
                    name: name.to_string(),
                    path: std::path::Path::new("vaults").join(folder),
                })
                .collect(),
        )
    }

    /// Updates a rail with (id, title) windows, front to back, and returns the new slots.
    fn update(rail: &mut Rail, windows: &[(isize, &str)]) -> Vec<usize> {
        let windows: Vec<_> = windows
            .iter()
            .map(|(id, title)| VaultWindow {
                id: WindowId(*id),
                title: title.to_string(),
                pop_out: false,
                visible: true,
            })
            .collect();
        rail.update(&windows)
    }

    fn statuses(rail: &Rail) -> Vec<Status> {
        (0..rail.slots.len())
            .map(|index| rail.status(index))
            .collect()
    }

    /// The window each slot has after one update.
    fn windows_of(vaults: &[(&str, &str)], open: &[(isize, &str)]) -> Vec<Option<isize>> {
        let mut rail = rail(vaults);
        update(&mut rail, open);
        let windows = rail.slots.iter().map(|slot| slot.window);
        windows.map(|window| window.map(|id| id.0)).collect()
    }

    #[test]
    fn statuses_follow_the_windows_and_the_choice() {
        let mut rail = rail(&[("Claude", "Claude"), ("Books", "Books"), ("DTF", "DTF")]);
        let open = [(1, "Reading - Books"), (2, "Marketing - Claude")];
        assert_eq!(update(&mut rail, &open), [1, 0], "front to back");
        assert_eq!(statuses(&rail), [Running, Running, NotRunning]);
        rail.active = Some(1);
        assert_eq!(statuses(&rail), [Running, Active, NotRunning]);

        // Nothing new, and the choice stays when the order changes.
        let turned = [(2, "Marketing - Claude"), (1, "Reading - Books")];
        assert_eq!(update(&mut rail, &turned), []);
        assert_eq!(statuses(&rail), [Running, Active, NotRunning]);

        // The active vault closes, then opens again in a new window.
        assert_eq!(update(&mut rail, &open[1..]), []);
        assert_eq!(statuses(&rail), [Running, NotRunning, NotRunning]);
        assert_eq!(rail.active, None);
        assert_eq!(update(&mut rail, &[(3, "Books"), open[1]]), [1]);
        assert_eq!(statuses(&rail), [Running, Running, NotRunning]);
    }

    #[test]
    fn unlisted_vaults_are_ignored() {
        let vaults = [("Claude", "Claude")];
        let locked = (1, "Diary - Locked");
        assert_eq!(windows_of(&vaults, &[locked, (2, "Claude")]), [Some(2)]);
        assert_eq!(windows_of(&vaults, &[(1, "Claude - Locked")]), [None]);
        assert_eq!(windows_of(&vaults, &[(1, "MyClaude")]), [None]);
        assert_eq!(windows_of(&vaults, &[(1, "")]), [None]);
    }

    #[test]
    fn a_renamed_vault_is_found_by_its_folder() {
        let vaults = [("My books", "Obsidian_Books")];
        let open = [(1, "Reading - obsidian_books")];
        assert_eq!(windows_of(&vaults, &open), [Some(1)]);
    }

    #[test]
    fn vault_names_may_contain_the_separator() {
        let vaults = [("Brain", "Brain"), ("Second - Brain", "Second - Brain")];
        let open = [(1, "Note - Second - Brain")];
        assert_eq!(windows_of(&vaults, &open), [None, Some(1)]);
    }

    #[test]
    fn a_popped_out_note_never_replaces_the_main_window() {
        let mut rail = rail(&[("Claude", "Claude")]);
        update(&mut rail, &[(1, "Main - Claude")]);
        let open = [(7, "Popped out - Claude"), (1, "Main - Claude")];
        assert_eq!(update(&mut rail, &open), []);
        assert_eq!(rail.slots[0].window, Some(WindowId(1)));
    }

    #[test]
    fn a_popped_out_note_in_front_is_not_taken_for_the_main_window() {
        let window = |id, pop_out| VaultWindow {
            id: WindowId(id),
            title: "Note - Claude".to_owned(),
            pop_out,
            visible: true,
        };
        let mut rail = rail(&[("Claude", "Claude")]);
        let open = [window(7, true), window(1, false), window(8, true)];
        assert_eq!(rail.update(&open), [0]);
        assert_eq!(rail.slots[0].window, Some(WindowId(1)));
    }

    #[test]
    fn a_window_without_a_vault_name_keeps_its_slot() {
        let mut rail = rail(&[("Claude", "Claude"), ("Books", "Books")]);
        update(&mut rail, &[(1, "Main - Claude")]);
        rail.active = Some(0);
        assert_eq!(update(&mut rail, &[(1, "")]), []);
        assert_eq!(statuses(&rail), [Active, NotRunning]);
    }
}
