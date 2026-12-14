//! The vault list and the live status of each vault.

use crate::config::VaultConfig;
use crate::platform::{VaultWindow, WindowId};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// Running, and the front-most of the listed vaults.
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
    folder: String,
    pub status: Status,
    /// Its open windows, front to back. A note popped out of Obsidian is a window of its own.
    windows: Vec<VaultWindow>,
    /// The window last snapped beside the rail, so a popped-out note doesn't take its place.
    snapped: Option<WindowId>,
}

/// What to do with the windows when the user picks a vault.
#[derive(Debug, PartialEq, Eq)]
pub struct Switch {
    pub snap: WindowId,
    /// The vault's other windows that are minimised.
    pub restore: Vec<WindowId>,
    /// The windows of the other listed vaults.
    pub minimise: Vec<WindowId>,
}

#[derive(Debug)]
pub struct Rail {
    pub slots: Vec<Slot>,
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
                status: Status::NotRunning,
                windows: Vec::new(),
                snapped: None,
            })
            .collect();
        Self { slots }
    }

    /// Plans the switch to a vault, or gives `None` if the vault isn't running.
    pub fn switch_to(&mut self, index: usize) -> Option<Switch> {
        let slot = &mut self.slots[index];
        let windows = &slot.windows;
        let snap = windows
            .iter()
            .find(|window| Some(window.id) == slot.snapped)
            .or_else(|| windows.iter().find(|window| !window.minimised))
            .or(windows.first())?
            .id;
        slot.snapped = Some(snap);

        let mut restore = Vec::new();
        let mut minimise = Vec::new();
        for (number, slot) in self.slots.iter().enumerate() {
            for window in &slot.windows {
                if number != index && !window.minimised {
                    minimise.push(window.id);
                } else if number == index && window.minimised && window.id != snap {
                    restore.push(window.id);
                }
            }
        }
        Some(Switch {
            snap,
            restore,
            minimise,
        })
    }

    pub fn minimised_windows(&self) -> Vec<WindowId> {
        let windows = self.slots.iter().flat_map(|slot| &slot.windows);
        windows
            .filter(|window| window.minimised)
            .map(|window| window.id)
            .collect()
    }

    /// The front-most window of the active vault.
    pub fn active_window(&self) -> Option<WindowId> {
        let active = self
            .slots
            .iter()
            .find(|slot| slot.status == Status::Active)?;
        let front = active.windows.iter().find(|window| !window.minimised)?;
        Some(front.id)
    }

    /// Works out every status again from the open windows, given front to back.
    ///
    /// Windows of vaults that are not in the rail are skipped here and never logged.
    pub fn update(&mut self, windows: &[VaultWindow]) {
        let mut statuses = vec![Status::NotRunning; self.slots.len()];
        let mut active_found = false;
        for slot in &mut self.slots {
            slot.windows.clear();
        }
        for window in windows {
            let Some(index) = self.slot_for_title(&window.title) else {
                continue;
            };
            self.slots[index].windows.push(window.clone());
            if !active_found && !window.minimised {
                active_found = true;
                statuses[index] = Status::Active;
            } else if statuses[index] == Status::NotRunning {
                statuses[index] = Status::Running;
            }
        }

        for (slot, status) in self.slots.iter_mut().zip(statuses) {
            if slot.status != status {
                tracing::info!("{}: {}", slot.name, status.label());
                slot.status = status;
            }
        }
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
    use crate::platform::WindowId;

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

    /// Updates a rail with (title, minimised) windows, front to back, and returns the statuses.
    fn statuses(rail: &mut Rail, windows: &[(&str, bool)]) -> Vec<Status> {
        let windows: Vec<_> = windows
            .iter()
            .enumerate()
            .map(|(number, (title, minimised))| VaultWindow {
                id: WindowId(number as isize),
                title: title.to_string(),
                minimised: *minimised,
            })
            .collect();
        rail.update(&windows);
        rail.slots.iter().map(|slot| slot.status).collect()
    }

    #[test]
    fn the_front_window_is_active() {
        let mut rail = rail(&[("Claude", "Claude"), ("Books", "Books"), ("DTF", "DTF")]);
        let open = [("Reading - Books", false), ("Marketing - Claude", false)];
        assert_eq!(statuses(&mut rail, &open), [Running, Active, NotRunning]);
        // A closed vault goes back to Not running.
        assert_eq!(
            statuses(&mut rail, &open[1..]),
            [Active, NotRunning, NotRunning]
        );
        assert_eq!(statuses(&mut rail, &[]), [NotRunning; 3]);
    }

    #[test]
    fn a_minimised_window_is_running_but_never_active() {
        let mut rail = rail(&[("Claude", "Claude"), ("Books", "Books")]);
        let open = [("Claude", true), ("Books", false)];
        assert_eq!(statuses(&mut rail, &open), [Running, Active]);
        assert_eq!(
            statuses(&mut rail, &[("Claude", true), ("Books", true)]),
            [Running, Running]
        );
    }

    #[test]
    fn unlisted_vaults_are_ignored_even_in_front() {
        let mut rail = rail(&[("Claude", "Claude")]);
        let open = [("Diary - Locked", false), ("Claude", false)];
        assert_eq!(statuses(&mut rail, &open), [Active]);
        assert_eq!(
            statuses(&mut rail, &[("Claude - Locked", false)]),
            [NotRunning]
        );
        assert_eq!(statuses(&mut rail, &[("MyClaude", false)]), [NotRunning]);
    }

    #[test]
    fn a_renamed_vault_is_found_by_its_folder() {
        let mut rail = rail(&[("My books", "Obsidian_Books")]);
        assert_eq!(
            statuses(&mut rail, &[("Reading - obsidian_books", false)]),
            [Active]
        );
    }

    #[test]
    fn vault_names_may_contain_the_separator() {
        let mut rail = rail(&[("Brain", "Brain"), ("Second - Brain", "Second - Brain")]);
        assert_eq!(
            statuses(&mut rail, &[("Note - Second - Brain", false)]),
            [NotRunning, Active]
        );
    }

    fn ids(numbers: &[isize]) -> Vec<WindowId> {
        numbers.iter().copied().map(WindowId).collect()
    }

    #[test]
    fn switching_snaps_one_vault_and_minimises_the_other_listed_ones() {
        let mut rail = rail(&[("Claude", "Claude"), ("Books", "Books"), ("DTF", "DTF")]);
        let open = [
            ("Claude", false),
            ("Diary - Locked", false),
            ("Books", true),
            ("DTF", false),
        ];
        statuses(&mut rail, &open);
        // Window 1 is the unlisted vault: it must not appear anywhere.
        let expected = Switch {
            snap: WindowId(2),
            restore: vec![],
            minimise: ids(&[0, 3]),
        };
        assert_eq!(rail.switch_to(1), Some(expected));
        assert_eq!(rail.minimised_windows(), ids(&[2]));
        assert_eq!(rail.active_window(), Some(WindowId(0)));
    }

    #[test]
    fn a_vault_that_is_not_running_gives_no_switch() {
        let mut rail = rail(&[("Claude", "Claude"), ("Books", "Books")]);
        statuses(&mut rail, &[("Claude", false)]);
        assert_eq!(rail.switch_to(1), None);
    }

    #[test]
    fn a_popped_out_note_comes_back_but_never_replaces_the_snapped_window() {
        let mut rail = rail(&[("Claude", "Claude")]);
        statuses(&mut rail, &[("Main - Claude", false)]);
        assert_eq!(rail.switch_to(0).unwrap().snap, WindowId(0));

        // The pop-out is now in front, and both were minimised.
        let mut main = VaultWindow {
            id: WindowId(0),
            title: "Main - Claude".to_owned(),
            minimised: true,
        };
        let popped_out = VaultWindow {
            id: WindowId(7),
            ..main.clone()
        };
        main.title = "Other - Claude".to_owned();
        rail.update(&[popped_out, main]);
        let switch = rail.switch_to(0).unwrap();
        assert_eq!(switch.snap, WindowId(0));
        assert_eq!(switch.restore, ids(&[7]));
    }

    #[test]
    fn two_windows_of_one_vault_fill_one_slot() {
        let mut rail = rail(&[("Claude", "Claude")]);
        let open = [("Note A - Claude", false), ("Note B - Claude", false)];
        assert_eq!(statuses(&mut rail, &open), [Active]);
    }
}
