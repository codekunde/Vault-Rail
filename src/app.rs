//! The egui side: the rail, and what the space beside it says while no vault is on show.
//!
//! A vault on show covers that space completely, so nothing egui draws there can be seen then.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex, TryLockError};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Align2, Color32, CursorIcon, FontData, FontDefinitions, FontFamily, FontId, Key,
    Layout, Margin, Popup, Rect, RectAlign, Response, RichText, Role, Sense, SetOpenCommand,
    Stroke, StrokeKind, TextWrapMode, Ui, ViewportCommand, WidgetInfo, WidgetText, pos2,
    text::CCursorRange, vec2,
};

use crate::config::{self, Config, RailConfig, VaultConfig};
use crate::platform::{Backend, Original, VaultWindow, WindowBackend, WindowId};
use crate::session::Session;
use crate::state::{Rail, Slot, Status};

// Colours from the build spec; the active name's colour is from the mockup.
const RAIL_BACKGROUND: Color32 = Color32::from_rgb(0x15, 0x17, 0x1C);
const RAIL_BORDER: Color32 = Color32::from_rgb(0x26, 0x2A, 0x31);
const TEXT: Color32 = Color32::from_rgb(0xE6, 0xE6, 0xE6);
const ACTIVE_TEXT: Color32 = Color32::from_rgb(0xF2, 0xF0, 0xFF);
const MUTED_TEXT: Color32 = Color32::from_rgb(0x9A, 0xA0, 0xA8);
const DIMMED_NAME: Color32 = Color32::from_rgb(0x8B, 0x91, 0x9A);
const ACTIVE_FILL: Color32 = Color32::from_rgb(0x2A, 0x25, 0x40);
const ACCENT: Color32 = Color32::from_rgb(0xA7, 0x8B, 0xFA);
const RUNNING_DOT: Color32 = Color32::from_rgb(0x4A, 0xDE, 0x80);
// Not in the spec: the border colour again, for the slot under the mouse.
const HOVER_FILL: Color32 = RAIL_BORDER;
const NOT_RUNNING_RING: Color32 = Color32::from_rgb(0x6B, 0x72, 0x80);
// Not in the spec: the background of Obsidian's dark theme, so a switch doesn't flash.
const VAULT_BACKGROUND: Color32 = Color32::from_rgb(0x1E, 0x1E, 0x1E);

// The card on the Open / Cancel page. From the mockup, except the two hover colours.
const CARD_FILL: Color32 = Color32::from_rgb(0x1F, 0x21, 0x27);
const CARD_BORDER: Color32 = Color32::from_rgb(0x34, 0x38, 0x43);
const CARD_TITLE: Color32 = Color32::from_rgb(0xF0, 0xF0, 0xF0);
const CARD_TEXT: Color32 = Color32::from_rgb(0xA9, 0xAE, 0xB6);
const PRIMARY: Color32 = Color32::from_rgb(0x7C, 0x5C, 0xF0);
const PRIMARY_HOVER: Color32 = Color32::from_rgb(0x6A, 0x4A, 0xDC);
const CANCEL_TEXT: Color32 = Color32::from_rgb(0xD4, 0xD7, 0xDC);
const CANCEL_BORDER: Color32 = Color32::from_rgb(0x3A, 0x3F, 0x48);
const CANCEL_HOVER: Color32 = Color32::from_rgb(0x2B, 0x2E, 0x36);
const CARD_WIDTH: f32 = 440.0;
const CARD_PADDING: i8 = 28;

/// How long a vault gets to open.
const OPEN_TIME: Duration = Duration::from_secs(15);

const SLOT_HEIGHT: f32 = 52.0;
const SLOT_RADIUS: f32 = 8.0;
const SLOT_GAP: f32 = 6.0;
const ACTIVE_BAR_WIDTH: f32 = 3.0;
/// The spec's smallest height for anything to click.
const BUTTON_HEIGHT: f32 = 44.0;

/// How wide Windows makes minimise, maximise and close.
const WINDOW_BUTTON_WIDTH: f32 = 46.0;
/// Windows' own colour for close under the mouse.
const CLOSE_HOVER: Color32 = Color32::from_rgb(0xC4, 0x2B, 0x1C);

const SEMIBOLD: &str = "semibold";

/// The attached windows and how they looked before. `Arc` lets the app and the panic hook share one
/// list, and `Mutex` lets only one of them use it at a time.
type Attached = Arc<Mutex<Vec<(WindowId, Original)>>>;

/// A question about one vault, asked in the space beside the rail.
#[derive(Clone, Copy)]
struct Page {
    vault: usize,
    question: Question,
    /// The vault to go back to.
    back: Option<usize>,
    /// When the user picked Open; `None` while the page still asks.
    opened: Option<Instant>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Question {
    /// After a click on a vault that isn't running.
    Open,
    /// After Remove from rail in its menu.
    Remove,
}

#[derive(Clone, Copy)]
enum Answer {
    Yes,
    Cancel,
}

/// What the user did in the rail.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Pick(usize),
    AddVault,
    Rename(usize),
    /// Saves the new name (`true`) or drops it.
    FinishRename(bool),
    /// From one place in the rail to another, next to it.
    Move(usize, usize),
    Remove(usize),
    OpenConfigFolder,
}

/// A vault whose name is being edited in the rail.
struct Renaming {
    vault: usize,
    text: String,
    /// The text box has had its first frame, which selects the text and takes the focus.
    started: bool,
}

pub struct VaultRailApp {
    backend: Backend,
    /// Our own window, which the vaults are attached to.
    host: WindowId,
    attached: Attached,
    session: Session,
    rail: Rail,
    /// Logical pixels.
    rail_width: f32,
    /// Where the vault list is saved.
    config_path: PathBuf,
    notice: Option<String>,
    page: Option<Page>,
    renaming: Option<Renaming>,
    /// Where the menu of the rail itself opened, from top.
    rail_menu_at: f32,
    changes: Receiver<Vec<VaultWindow>>,
    /// egui's scale (screen pixels per logical pixel) in the last frame, to log its changes.
    scale: f32,
}

impl VaultRailApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        config: Config,
        config_path: PathBuf,
        notice: Option<String>,
        mut session: Session,
    ) -> anyhow::Result<Self> {
        let backend = Backend;
        install_fonts(&cc.egui_ctx);
        cc.egui_ctx.set_theme(egui::Theme::Dark);
        // Ctrl + and Ctrl - would scale the rail but not the space the vault gets.
        cc.egui_ctx
            .options_mut(|options| options.zoom_with_keyboard = false);

        let host = backend.window_id(cc)?;
        backend.prepare_host(host, config.rail.width)?;
        let attached = Attached::default();
        detach_on_panic(backend, attached.clone());

        // After a crash the vaults are hidden or have no frame. Once they have it back, they are
        // found and attached like any other.
        for (window, original) in std::mem::take(&mut session.left_behind) {
            tracing::info!("the previous run did not close properly; giving a window back");
            backend.rescue(window, &original);
        }

        let (sender, changes) = channel();
        let ctx = cc.egui_ctx.clone();
        backend.subscribe(move |windows| {
            // This fails only while the app is closing.
            let _ = sender.send(windows);
            // egui sleeps until something happens, so wake it.
            ctx.request_repaint();
        });

        Ok(Self {
            backend,
            host,
            attached,
            session,
            rail: Rail::new(config.vaults),
            rail_width: config.rail.width,
            config_path,
            notice,
            page: None,
            renaming: None,
            rail_menu_at: 0.0,
            changes,
            scale: 0.0,
        })
    }

    /// Takes in a new list of open windows: attaches the vaults that just opened, and shows one if
    /// the space is empty or the user is already working in it.
    fn take_in(&mut self, windows: &[VaultWindow]) {
        let had_active = self.rail.active.is_some();
        let opened = self.rail.update(windows);
        if had_active && self.rail.active.is_none() {
            self.show(None);
        }
        self.forget_closed();

        for index in opened {
            let Some(window) = self.rail.slots[index].window else {
                continue;
            };
            let user_is_there = self.backend.is_foreground(window);
            let attached = self.attach(index, window);
            let (wanted, free) = match self.page {
                Some(page) => (
                    page.vault == index && page.question == Question::Open,
                    false,
                ),
                None => (false, self.rail.active.is_none()),
            };
            if attached && (wanted || free || user_is_there) {
                self.show(Some(index));
            } else if wanted {
                self.leave_page(); // `attach` has said why in the rail
            }
        }

        // Obsidian can bring a hidden vault to the front, for example for an `obsidian://` link.
        // Ask now: the list was made a moment ago, perhaps in the middle of a switch.
        let came_up = self
            .rail
            .slots
            .iter()
            .enumerate()
            .position(|(index, slot)| {
                self.rail.active != Some(index)
                    && slot
                        .window
                        .is_some_and(|id| self.is_attached(id) && self.backend.is_visible(id))
            });
        if came_up.is_some() {
            self.show(came_up);
        }
    }

    fn act(&mut self, action: Action) {
        if !matches!(action, Action::FinishRename(_)) {
            self.notice = None;
        }
        match action {
            Action::Pick(index) => self.pick(index),
            Action::AddVault => self.add_vault(),
            Action::Rename(index) => {
                self.renaming = Some(Renaming {
                    vault: index,
                    text: self.rail.slots[index].name.clone(),
                    started: false,
                });
            }
            Action::FinishRename(keep) => self.finish_rename(keep),
            Action::Move(from, to) => self.move_vault(from, to),
            Action::Remove(index) => self.ask(index, Question::Remove),
            Action::OpenConfigFolder => {
                let folder = self.config_path.parent().unwrap_or(&self.config_path);
                if let Err(error) = self.backend.open_folder(folder) {
                    tracing::error!("{error:#}");
                    self.notice = Some("Can't open the config folder.".to_owned());
                }
            }
        }
    }

    /// A click on a vault: shows it beside the rail, ready to type in, or asks to open it.
    fn pick(&mut self, index: usize) {
        let Some(window) = self.rail.slots[index].window else {
            self.ask(index, Question::Open);
            return;
        };
        // Attaching can have failed when the vault opened, so try again.
        if self.is_attached(window) || self.attach(index, window) {
            self.show(Some(index));
        }
    }

    /// Puts a question where the vault was. A page, because the vault would cover anything drawn
    /// over it.
    fn ask(&mut self, index: usize, question: Question) {
        let asked = |page: Page| page.vault == index && page.question == question;
        if self.page.is_some_and(asked) {
            return;
        }
        let back = match self.page {
            Some(page) => page.back,
            None => self.rail.active,
        };
        self.show(None);
        self.page = Some(Page {
            vault: index,
            question,
            back,
            opened: None,
        });
    }

    fn answer(&mut self, answer: Answer) {
        let Some(page) = self.page else {
            return;
        };
        match (answer, page.question) {
            (Answer::Cancel, _) => self.leave_page(),
            (Answer::Yes, Question::Remove) => self.remove_vault(page.vault),
            (Answer::Yes, Question::Open) => self.open_vault(),
        }
    }

    /// Asks Obsidian to open the vault on the page.
    fn open_vault(&mut self) {
        let Some(page) = &mut self.page else {
            return;
        };
        let slot = &self.rail.slots[page.vault];
        match self.backend.launch_vault(&slot.folder) {
            Ok(()) => {
                tracing::info!("{}: opening", slot.name);
                page.opened = Some(Instant::now());
            }
            Err(error) => {
                tracing::error!("cannot open {}: {error:#}", slot.name);
                self.notice = Some(format!("Can't open {}. Is Obsidian installed?", slot.name));
                self.leave_page();
            }
        }
    }

    /// Goes back to the vault that was on show before the page, if it is still open.
    fn leave_page(&mut self) {
        let back = self.page.take().and_then(|page| page.back);
        self.show(back.filter(|index| self.rail.slots[*index].window.is_some()));
    }

    /// Asks for a folder and adds it to the rail. If the vault is open, it is attached at once.
    fn add_vault(&mut self) {
        // Vaults are often side by side, so start where the last one is.
        let start = self.rail.slots.last().and_then(|slot| slot.path.parent());
        let path = match self.backend.pick_folder(self.host, start) {
            Ok(Some(path)) => path,
            Ok(None) => return,
            Err(error) => {
                tracing::error!("{error:#}");
                self.notice = Some("Can't show the folder picker.".to_owned());
                return;
            }
        };
        if let Some(refusal) = self.rail.refuse_folder(&path) {
            self.notice = Some(refusal);
            return;
        }
        let name = match path.file_name() {
            Some(folder) => folder.to_string_lossy().into_owned(),
            None => return, // `refuse_folder` refuses drives
        };
        if let Some(refusal) = self.rail.refuse_name(&name, None) {
            self.notice = Some(format!("{refusal} Rename it, then add this folder again."));
            return;
        }
        let vault = VaultConfig { name, path };
        let mut vaults = self.rail.vaults();
        vaults.push(vault.clone());
        if !self.save(vaults) {
            return;
        }
        tracing::info!("{}: added", vault.name);
        self.rail.slots.push(Slot::new(vault));
        let windows = self.backend.list_vault_windows();
        self.take_in(&windows);
    }

    fn finish_rename(&mut self, keep: bool) {
        let Some(renaming) = self.renaming.take() else {
            return;
        };
        let index = renaming.vault;
        let name = renaming.text.trim();
        if keep && name != self.rail.slots[index].name {
            if let Some(refusal) = self.rail.refuse_name(name, Some(index)) {
                self.notice = Some(refusal);
            } else {
                let mut vaults = self.rail.vaults();
                vaults[index].name = name.to_owned();
                if self.save(vaults) {
                    let slot = &mut self.rail.slots[index];
                    tracing::info!("{}: renamed to {name}", slot.name);
                    slot.name = name.to_owned();
                }
            }
        }
        self.backend.focus_vault(self.host);
    }

    /// Swaps two vaults that are next to each other.
    fn move_vault(&mut self, from: usize, to: usize) {
        let mut vaults = self.rail.vaults();
        vaults.swap(from, to);
        if self.save(vaults) {
            self.rail.slots.swap(from, to);
            self.renumber(|index| {
                Some(match index {
                    _ if index == from => to,
                    _ if index == to => from,
                    _ => index,
                })
            });
        }
        self.backend.focus_vault(self.host);
    }

    /// Takes a vault out of the rail. Its files are never touched, and if it is open it stays
    /// open, as a window of its own.
    fn remove_vault(&mut self, removed: usize) {
        let mut vaults = self.rail.vaults();
        vaults.remove(removed);
        if !self.save(vaults) {
            self.leave_page();
            return;
        }
        let back = self.page.take().and_then(|page| page.back);
        let slot = self.rail.slots.remove(removed);
        tracing::info!("{}: removed", slot.name);
        if let Some(window) = slot.window {
            self.let_go(window);
        }
        let new_index = move |index: usize| match index.cmp(&removed) {
            std::cmp::Ordering::Less => Some(index),
            std::cmp::Ordering::Equal => None,
            std::cmp::Ordering::Greater => Some(index - 1),
        };
        self.renumber(new_index);
        let back = back.and_then(new_index);
        self.show(back.filter(|index| self.rail.slots[*index].window.is_some()));
    }

    /// Follows the vaults to their new places in the list. `None` means gone.
    fn renumber(&mut self, new_index: impl Fn(usize) -> Option<usize>) {
        self.rail.active = self.rail.active.and_then(&new_index);
        self.page = self.page.and_then(|page| {
            Some(Page {
                vault: new_index(page.vault)?,
                back: page.back.and_then(&new_index),
                ..page
            })
        });
        self.renaming = None;
    }

    /// Writes the vault list to `config.toml`. If that fails, nothing in the rail may change.
    fn save(&mut self, vaults: Vec<VaultConfig>) -> bool {
        let config = Config {
            rail: RailConfig {
                width: self.rail_width,
            },
            vaults,
        };
        match config::save(&self.config_path, &config) {
            Ok(()) => true,
            Err(error) => {
                tracing::error!("{error:#}");
                self.notice = Some("Can't save the vault list, so nothing changed.".to_owned());
                false
            }
        }
    }

    /// Gives up on a vault that doesn't open. If it still does later, it is attached as usual.
    fn check_opening(&mut self, ctx: &egui::Context) {
        let Some(page) = self.page else {
            return;
        };
        let Some(opened) = page.opened else {
            return;
        };
        let waited = opened.elapsed();
        if waited < OPEN_TIME {
            ctx.request_repaint_after(OPEN_TIME - waited);
            return;
        }
        let name = &self.rail.slots[page.vault].name;
        tracing::warn!("{name}: did not open");
        self.notice = Some(format!(
            "{name} didn't open. Check that Obsidian still lists this vault."
        ));
        self.leave_page();
    }

    /// Shows a vault and puts the focus in it; `None` empties the space beside the rail.
    fn show(&mut self, index: Option<usize>) {
        let window = index.and_then(|index| self.rail.slots[index].window);
        if let Err(error) = self.backend.show_only(self.host, window) {
            tracing::error!("cannot switch: {error:#}");
            if let Some(index) = index {
                let name = &self.rail.slots[index].name;
                self.notice = Some(format!("Can't show {name}. Obsidian is not responding."));
            }
            return;
        }
        self.rail.active = index;
        if index.is_some() {
            self.page = None;
        }
        self.backend.focus_vault(self.host);
    }

    /// Makes a vault's window part of ours. Says so in the rail if that fails.
    fn attach(&mut self, index: usize, window: WindowId) -> bool {
        if let Err(error) = self.try_attach(window) {
            let name = &self.rail.slots[index].name;
            tracing::error!("cannot attach {name}: {error:#}");
            self.notice = Some(format!(
                "Can't attach {name}. Is Obsidian frozen, or running as administrator?"
            ));
            return false;
        }
        true
    }

    fn try_attach(&mut self, window: WindowId) -> anyhow::Result<()> {
        let original = self.backend.original(window)?;
        // Write it down first: a crash halfway must not lose it.
        self.change_attached(|attached| attached.push((window, original)));
        let result = self.backend.attach(self.host, window);
        if result.is_err() {
            self.backend.detach(window, &original);
            self.change_attached(|attached| attached.retain(|(id, _)| *id != window));
        }
        result
    }

    fn is_attached(&self, window: WindowId) -> bool {
        let attached = self.attached.lock().unwrap();
        attached.iter().any(|(id, _)| *id == window)
    }

    /// Drops the windows that no slot has any more.
    fn forget_closed(&mut self) {
        let open: Vec<_> = self
            .rail
            .slots
            .iter()
            .filter_map(|slot| slot.window)
            .collect();
        self.change_attached(|attached| attached.retain(|(id, _)| open.contains(id)));
    }

    /// Undoes `attach`: the window gets its frame, place and taskbar button back.
    fn let_go(&mut self, window: WindowId) {
        let original = {
            let attached = self.attached.lock().unwrap();
            attached
                .iter()
                .find(|(id, _)| *id == window)
                .map(|(_, original)| *original)
        };
        if let Some(original) = original {
            self.backend.detach(window, &original);
            self.change_attached(|attached| attached.retain(|(id, _)| *id != window));
        }
    }

    /// Changes the list of attached windows, and saves it for the next start if it is different.
    fn change_attached(&mut self, change: impl FnOnce(&mut Vec<(WindowId, Original)>)) {
        let mut attached = self.attached.lock().unwrap();
        let before = attached.len();
        change(&mut attached);
        if attached.len() != before
            && let Err(error) = self.session.record(&attached)
        {
            tracing::warn!("a crash would leave the vaults without a frame: {error:#}");
        }
    }
}

/// Makes a crash of the app give the vaults their frames back.
fn detach_on_panic(backend: Backend, attached: Attached) {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        tracing::error!("{panic}");
        // A panic on another thread doesn't end the app, so the vaults stay attached.
        if std::thread::current().name() == Some("main") {
            // `try_lock`, because waiting for a list that this thread was using would never end.
            let attached = match attached.try_lock() {
                Ok(attached) => Some(attached),
                Err(TryLockError::Poisoned(attached)) => Some(attached.into_inner()),
                Err(TryLockError::WouldBlock) => None, // the next start gives them back
            };
            for (window, original) in attached.iter().flat_map(|list| list.iter()) {
                backend.detach(*window, original);
            }
        }
        default_hook(panic);
    }));
}

impl eframe::App for VaultRailApp {
    /// Also called while the window is minimised, unlike `ui`.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Only the newest list matters.
        if let Some(windows) = self.changes.try_iter().last() {
            self.take_in(&windows);
        }
        self.check_opening(ctx);
        // Display scaling: egui should follow Windows' scale; the log shows whether it did.
        let scale = ctx.pixels_per_point();
        if scale != self.scale {
            tracing::info!("scale {scale:.2}");
            self.scale = scale;
        }
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.draw(ui);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        let attached = self.attached.lock().unwrap().clone();
        self.backend.close_all(self.host, &attached);
        self.session.end();
        tracing::info!("closed");
    }

    /// Only the window's size and place are worth saving.
    fn persist_egui_memory(&self) -> bool {
        false
    }
}

impl VaultRailApp {
    fn draw(&mut self, ui: &mut Ui) {
        let frame = egui::Frame::new()
            .fill(RAIL_BACKGROUND)
            .inner_margin(Margin::symmetric(12, 16));
        let actions = egui::Panel::left("rail")
            .exact_size(self.rail_width)
            .resizable(false)
            .show_separator_line(false)
            .frame(frame)
            .show(ui, |ui| self.draw_rail(ui))
            .inner;
        let answer = egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(VAULT_BACKGROUND))
            .show(ui, |ui| self.draw_space(ui))
            .inner;

        let acted = !actions.is_empty();
        for action in actions {
            self.act(action);
        }
        if let Some(answer) = answer.filter(|_| !acted) {
            self.answer(answer);
        }
        if acted || answer.is_some() {
            ui.ctx().request_repaint(); // what was drawn above is out of date
        }
        // A click beside the slots leaves the user typing where they were. Not while a name is
        // being typed here, or a menu is open.
        let typing_here = self.renaming.is_some() || Popup::is_any_open(ui.ctx());
        if !typing_here && ui.input(|input| input.pointer.primary_released()) {
            self.backend.focus_vault(self.host);
        }
    }

    /// Draws the rail and returns what the user did there, in order. Usually that is one thing,
    /// but a click on a vault while another is renamed also ends the renaming.
    fn draw_rail(&mut self, ui: &mut Ui) -> Vec<Action> {
        let height = ui.ctx().content_rect().y_range();
        ui.painter()
            .vline(self.rail_width - 0.5, height, Stroke::new(1.0, RAIL_BORDER));
        ui.spacing_mut().item_spacing.y = SLOT_GAP;

        // First, so that everything drawn later is on top of it and gets its own clicks. Tab skips
        // it: its menu is only for the mouse, and the vaults' menus have the same items.
        let id = ui.scope_id().with("rail");
        let background = ui.interact(ui.max_rect(), id, Sense::CLICK);
        let name = header(ui);
        let title = title_area(ui, name);
        let mut actions: Vec<Action> = self.rail_menu(&(background | title)).into_iter().collect();

        if let Some(notice) = &self.notice {
            ui.label(RichText::new(notice).size(13.0).color(TEXT));
        }
        // The Add vault button comes after the vaults, also for Tab, but is kept at the bottom.
        let below_vaults = BUTTON_HEIGHT + 2.0 * SLOT_GAP;
        let count = self.rail.slots.len();
        egui::ScrollArea::vertical()
            .max_height((ui.available_height() - below_vaults).max(0.0))
            .show(ui, |ui| {
                for (index, slot) in self.rail.slots.iter().enumerate() {
                    if let Some(renaming) = self.renaming.as_mut().filter(|r| r.vault == index) {
                        if let Some(keep) = rename_row(ui, renaming) {
                            // First, before what ended it: renaming goes by place in the list.
                            actions.insert(0, Action::FinishRename(keep));
                        }
                        continue;
                    }
                    let response = slot_row(ui, &slot.name, self.rail.status(index));
                    if response.clicked() {
                        actions.push(Action::Pick(index));
                    }
                    actions.extend(slot_menu(&response, index, count));
                }
            });
        ui.add_space((ui.available_height() - BUTTON_HEIGHT - SLOT_GAP).max(0.0));
        if add_button(ui).clicked() {
            actions.push(Action::AddVault);
        }
        actions
    }

    /// The menu of the rail itself, from a right-click on its name or beside the vaults.
    fn rail_menu(&mut self, background: &Response) -> Option<Action> {
        if background.secondary_clicked()
            && let Some(at) = background.interact_pointer_pos()
        {
            self.rail_menu_at = at.y;
        }
        // Placed at the rail's left edge, so that it never reaches the vault beside the rail.
        let left = background.rect.left();
        let popup = Popup::menu(background)
            .open_memory(menu_command(background))
            .at_position(pos2(left, self.rail_menu_at))
            .width(background.rect.width());
        menu_items(popup, |ui| {
            if menu_item(ui, "Add vault…", true) {
                return Some(Action::AddVault);
            }
            if menu_item(ui, "Open config folder", true) {
                return Some(Action::OpenConfigFolder);
            }
            ui.separator();
            if menu_item(ui, "Exit", true) {
                ui.ctx().send_viewport_cmd(ViewportCommand::Close);
            }
            None
        })
    }

    /// The space beside the rail, drawn only while no vault covers it.
    fn draw_space(&self, ui: &mut Ui) -> Option<Answer> {
        if self.rail.active.is_some() {
            return None;
        }
        window_buttons(ui);
        if let Some(page) = self.page {
            let slot = &self.rail.slots[page.vault];
            return question_page(ui, page, &slot.name, slot.window.is_some());
        }
        self.draw_empty_space(ui);
        None
    }

    /// Says what to do next.
    fn draw_empty_space(&self, ui: &mut Ui) {
        let (title, next) = if self.rail.slots.is_empty() {
            ("No vaults yet", "Add one with Add vault on the left.")
        } else if self.rail.slots.iter().all(|slot| slot.window.is_none()) {
            (
                "None of your vaults is open",
                "Pick one on the left to open it.",
            )
        } else {
            ("No vault on show", "Pick one on the left.")
        };
        ui.vertical_centered(|ui| {
            ui.add_space((ui.available_height() / 2.0 - 30.0).max(0.0));
            ui.label(RichText::new(title).font(semibold(18.0)).color(TEXT));
            ui.label(RichText::new(next).size(14.0).color(MUTED_TEXT));
        });
    }
}

/// The card that asks about a vault. After Open it says that the vault is on its way.
fn question_page(ui: &mut Ui, page: Page, name: &str, running: bool) -> Option<Answer> {
    let opening = page.opened.is_some();
    let (title, text, yes) = match page.question {
        Question::Open if opening => (
            format!("Opening {name}…"),
            "Obsidian can take a few seconds.",
            None,
        ),
        Question::Open => (
            format!("{name} isn't running. Open it now?"),
            "Opens the vault in Obsidian, here beside the rail.",
            Some("Open"),
        ),
        Question::Remove => (
            format!("Remove {name} from the rail?"),
            if running {
                "Its files stay as they are, and it stays open in a window of its own."
            } else {
                "Its files stay as they are. Add vault brings it back."
            },
            Some("Remove"),
        ),
    };
    let card = egui::Frame::new()
        .fill(CARD_FILL)
        .stroke(Stroke::new(1.0, CARD_BORDER))
        .corner_radius(12)
        .inner_margin(CARD_PADDING);
    // An `Area` is placed by its centre, so the card stays in the middle with any length of name.
    egui::Area::new(egui::Id::unique(("page", name, page.question, opening)))
        .pivot(Align2::CENTER_CENTER)
        .fixed_pos(ui.max_rect().center())
        .fade_in(false)
        .show(ui.ctx(), |ui| {
            card.show(ui, |ui| {
                ui.set_width(CARD_WIDTH - 2.0 * f32::from(CARD_PADDING) - 2.0);
                ui.spacing_mut().item_spacing = vec2(10.0, 10.0);
                ui.label(RichText::new(title).font(semibold(18.0)).color(CARD_TITLE));
                ui.label(RichText::new(text).size(13.0).color(CARD_TEXT));
                let yes = yes?;
                ui.add_space(14.0);
                let row = vec2(ui.available_width(), BUTTON_HEIGHT);
                let layout = Layout::right_to_left(Align::Center);
                ui.allocate_ui_with_layout(row, layout, |ui| yes_and_cancel(ui, yes))
                    .inner
            })
            .inner
        })
        .inner
}

fn yes_and_cancel(ui: &mut Ui, yes: &str) -> Option<Answer> {
    let text = RichText::new(yes)
        .font(semibold(14.0))
        .color(Color32::WHITE);
    let yes = card_button(ui, text, [PRIMARY, PRIMARY_HOVER], Stroke::NONE);
    let text = RichText::new("Cancel").size(14.0).color(CANCEL_TEXT);
    let border = Stroke::new(1.0, CANCEL_BORDER);
    let cancel = card_button(ui, text, [CARD_FILL, CANCEL_HOVER], border);

    // Enter presses the button with the focus, so this makes Yes the one it presses.
    if ui.memory(|memory| memory.focused().is_none()) {
        yes.request_focus();
    }
    if cancel.clicked() || ui.input(|input| input.key_pressed(Key::Escape)) {
        Some(Answer::Cancel)
    } else if yes.clicked() {
        Some(Answer::Yes)
    } else {
        None
    }
}

/// What a right-click, the Menu key or Shift+F10 on `response` does to its menu. A left click
/// closes it.
fn menu_command(response: &Response) -> Option<SetOpenCommand> {
    let key = response.has_focus()
        && response.ctx.input(|input| {
            input.key_pressed(Key::Menu) || input.modifiers.shift && input.key_pressed(Key::F10)
        });
    if response.secondary_clicked() || key {
        Some(SetOpenCommand::Bool(true))
    } else if response.clicked() {
        Some(SetOpenCommand::Bool(false))
    } else {
        None
    }
}

/// Shows a menu below its anchor, or above it near the bottom; never to the side, where the vault
/// would cover it.
fn menu_items(popup: Popup, items: impl FnOnce(&mut Ui) -> Option<Action>) -> Option<Action> {
    let frame = egui::Frame::new()
        .fill(CARD_FILL)
        .stroke(Stroke::new(1.0, CARD_BORDER))
        .corner_radius(SLOT_RADIUS)
        .inner_margin(4);
    popup
        .align(RectAlign::BOTTOM_START)
        .align_alternatives(&[RectAlign::TOP_START])
        .frame(frame)
        .show(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            items(ui)
        })
        .and_then(|shown| shown.inner)
}

/// One line of a menu; true when it was chosen.
fn menu_item(ui: &mut Ui, text: &str, enabled: bool) -> bool {
    let text = RichText::new(text).size(14.0).color(TEXT);
    let button = egui::Button::new(text).min_size(vec2(ui.available_width(), BUTTON_HEIGHT));
    let response = ui.add_enabled(enabled, button);
    response.on_hover_cursor(CursorIcon::PointingHand).clicked()
}

/// A vault's right-click menu.
fn slot_menu(slot: &Response, index: usize, count: usize) -> Option<Action> {
    let popup = Popup::menu(slot)
        .open_memory(menu_command(slot))
        .width(slot.rect.width())
        .gap(4.0);
    menu_items(popup, |ui| {
        let mut chosen = None;
        if menu_item(ui, "Rename", true) {
            chosen = Some(Action::Rename(index));
        }
        if menu_item(ui, "Move up", index > 0) {
            chosen = Some(Action::Move(index, index - 1));
        }
        if menu_item(ui, "Move down", index + 1 < count) {
            chosen = Some(Action::Move(index, index + 1));
        }
        if menu_item(ui, "Remove from rail", true) {
            chosen = Some(Action::Remove(index));
        }
        ui.separator();
        if menu_item(ui, "Open config folder", true) {
            chosen = Some(Action::OpenConfigFolder);
        }
        chosen
    })
}

/// A vault's name as a text box. Returns `Some(true)` for Enter or a click elsewhere, which keep
/// the new name, and `Some(false)` for Escape.
fn rename_row(ui: &mut Ui, renaming: &mut Renaming) -> Option<bool> {
    let edit = egui::TextEdit::singleline(&mut renaming.text)
        .font(semibold(14.0))
        .text_color(TEXT)
        .hint_text("Vault name")
        .char_limit(100)
        .min_size(vec2(ui.available_width(), SLOT_HEIGHT))
        .align(Align2::LEFT_CENTER)
        .margin(Margin::symmetric(10, 0));
    let mut output = edit.show(ui);
    if !renaming.started {
        // Selected, so that typing replaces the old name.
        renaming.started = true;
        output.response.request_focus();
        let all = CCursorRange::select_all_str(&renaming.text);
        output.state.cursor.set_char_range(Some(all));
        output.state.store(ui.ctx(), output.response.id);
        return None;
    }
    if output.response.lost_focus() {
        return Some(!ui.input(|input| input.key_pressed(Key::Escape)));
    }
    None
}

/// The Add vault button at the bottom of the rail: dashed border, plus sign, 44 px tall.
fn add_button(ui: &mut Ui) -> Response {
    let size = vec2(ui.available_width(), BUTTON_HEIGHT);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, "Add vault"));

    let painter = ui.painter();
    let color = if response.hovered() { TEXT } else { MUTED_TEXT };
    if response.hovered() {
        painter.rect_filled(rect, SLOT_RADIUS, HOVER_FILL);
    }
    let edge = rect.shrink(0.5);
    let corners = [
        edge.left_top(),
        edge.right_top(),
        edge.right_bottom(),
        edge.left_bottom(),
        edge.left_top(),
    ];
    let border = Stroke::new(1.0, NOT_RUNNING_RING);
    painter.extend(egui::Shape::dashed_line(&corners, border, 4.0, 3.0));
    if response.has_focus() {
        let ring = Stroke::new(2.0, ACCENT);
        painter.rect_stroke(rect, SLOT_RADIUS, ring, StrokeKind::Outside);
    }

    let text = painter.layout_no_wrap("Add vault".to_owned(), semibold(14.0), color);
    // The plus sign is 10 px wide with 8 px before the text; both are centred together.
    let left = rect.center().x - (10.0 + 8.0 + text.size().x) / 2.0;
    let plus = pos2(left + 5.0, rect.center().y);
    let line = Stroke::new(1.5, color);
    painter.line_segment([plus - vec2(5.0, 0.0), plus + vec2(5.0, 0.0)], line);
    painter.line_segment([plus - vec2(0.0, 5.0), plus + vec2(0.0, 5.0)], line);
    let text_top = rect.center().y - text.size().y / 2.0;
    painter.galley(pos2(left + 18.0, text_top), text, color);

    response.on_hover_cursor(CursorIcon::PointingHand)
}

/// `fills` are the colours at rest and under the mouse.
fn card_button(ui: &mut Ui, text: RichText, fills: [Color32; 2], border: Stroke) -> Response {
    let response = ui
        .scope(|ui| {
            let widgets = &mut ui.visuals_mut().widgets;
            // egui also uses `active` for the button with the focus.
            for (look, fill) in [
                (&mut widgets.inactive, fills[0]),
                (&mut widgets.hovered, fills[1]),
                (&mut widgets.active, fills[0]),
            ] {
                look.weak_bg_fill = fill;
                look.bg_stroke = border;
                look.corner_radius = 8.into();
                look.expansion = 0.0;
            }
            ui.add(egui::Button::new(text).min_size(vec2(96.0, 44.0)))
        })
        .inner;
    if response.has_focus() {
        let ring = Stroke::new(2.0, ACCENT);
        ui.painter()
            .rect_stroke(response.rect.expand(2.0), 10.0, ring, StrokeKind::Outside);
    }
    response.on_hover_cursor(CursorIcon::PointingHand)
}

/// The two-panel icon and the app's name. Returns the top of the rail down to below the name, which
/// moves the window.
fn header(ui: &mut Ui) -> Rect {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, "Vault Rail"));

    // The mockup's icon: two outlines in a 24 x 24 grid, drawn 22 px wide.
    let icon = rect.left_top() + vec2(8.0, 4.0);
    let scale = 22.0 / 24.0;
    for (x, width) in [(3.0, 6.0), (12.0, 9.0)] {
        let panel = Rect::from_min_size(icon + vec2(x, 3.0) * scale, vec2(width, 18.0) * scale);
        let stroke = Stroke::new(2.0 * scale, ACCENT);
        ui.painter()
            .rect_stroke(panel, 1.5 * scale, stroke, StrokeKind::Middle);
    }
    ui.painter().text(
        icon + vec2(32.0, 11.0),
        Align2::LEFT_CENTER,
        "Vault Rail",
        semibold(15.0),
        TEXT,
    );
    let rail = ui.max_rect().x_range().expand(12.0);
    Rect::from_x_y_ranges(rail, 0.0..=rect.bottom())
}

/// Makes `rect` work like Windows' title bar: drag to move the window, double-click to maximise.
/// Once a drag starts, Windows does the moving, so snapping to the screen's edges works too.
fn title_area(ui: &Ui, rect: Rect) -> Response {
    let id = ui.scope_id().with("title");
    let response = ui.interact(rect, id, Sense::CLICK | Sense::DRAG);
    if response.drag_started_by(egui::PointerButton::Primary) {
        ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
    }
    if response.double_clicked() {
        toggle_maximised(ui);
    }
    response
}

fn toggle_maximised(ui: &Ui) {
    let maximised = ui.input(|input| input.viewport().maximized.unwrap_or(false));
    ui.ctx()
        .send_viewport_cmd(ViewportCommand::Maximized(!maximised));
}

/// Minimise, maximise and close, where Obsidian has its own. Drawn only while no vault is on show:
/// a vault brings its own buttons, and covers these. Tab skips them, as it does in Windows.
fn window_buttons(ui: &Ui) {
    let space = ui.max_rect();
    let bar = space.with_max_y(space.top() + BUTTON_HEIGHT);
    title_area(ui, bar);
    let maximised = ui.input(|input| input.viewport().maximized.unwrap_or(false));
    let middle = if maximised { "Restore" } else { "Maximise" };
    for (place, name) in ["Close", middle, "Minimise"].into_iter().enumerate() {
        let right = bar.right() - place as f32 * WINDOW_BUTTON_WIDTH;
        let rect = Rect::from_min_max(
            pos2(right - WINDOW_BUTTON_WIDTH, bar.top()),
            pos2(right, bar.bottom()),
        );
        let response = ui.interact(rect, ui.scope_id().with(("button", place)), Sense::CLICK);
        response.widget_info(|| WidgetInfo::labeled(Role::Button, true, name));

        let mut color = MUTED_TEXT;
        if response.hovered() {
            let fill = if place == 0 {
                CLOSE_HOVER
            } else {
                CANCEL_HOVER
            };
            ui.painter().rect_filled(rect, 0.0, fill);
            color = Color32::WHITE;
        }
        let line = Stroke::new(1.0, color);
        let icon = Rect::from_center_size(rect.center(), vec2(10.0, 10.0));
        let painter = ui.painter();
        match place {
            0 => {
                painter.line_segment([icon.left_top(), icon.right_bottom()], line);
                painter.line_segment([icon.right_top(), icon.left_bottom()], line);
            }
            1 if maximised => {
                // Two windows, the back one half hidden.
                let front = icon
                    .with_min_y(icon.top() + 2.0)
                    .with_max_x(icon.right() - 2.0);
                painter.rect_stroke(front, 0.0, line, StrokeKind::Inside);
                painter.line(
                    vec![
                        pos2(icon.left() + 2.5, icon.top() + 2.0),
                        pos2(icon.left() + 2.5, icon.top() + 0.5),
                        pos2(icon.right() - 0.5, icon.top() + 0.5),
                        pos2(icon.right() - 0.5, icon.bottom() - 2.5),
                        pos2(icon.right() - 2.0, icon.bottom() - 2.5),
                    ],
                    line,
                );
            }
            1 => {
                painter.rect_stroke(icon, 0.0, line, StrokeKind::Inside);
            }
            _ => {
                painter.line_segment([icon.left_center(), icon.right_center()], line);
            }
        }
        if response.clicked() {
            match place {
                0 => ui.ctx().send_viewport_cmd(ViewportCommand::Close),
                1 => toggle_maximised(ui),
                _ => ui.ctx().send_viewport_cmd(ViewportCommand::Minimized(true)),
            }
        }
    }
}

/// One vault: status dot, name and status line.
fn slot_row(ui: &mut Ui, name: &str, status: Status) -> Response {
    let size = vec2(ui.available_width(), SLOT_HEIGHT);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let status_text = status.label();
    // The slot is painted by hand, so tell screen readers what it says.
    response
        .widget_info(|| WidgetInfo::labeled(Role::Button, true, format!("{name}, {status_text}")));

    if status == Status::Active {
        // The bar follows the rounded corners: an accent shape with the fill moved over it.
        let left_end = rect.with_max_x(rect.left() + SLOT_RADIUS + ACTIVE_BAR_WIDTH);
        let moved = rect.with_min_x(rect.left() + ACTIVE_BAR_WIDTH);
        ui.painter().rect_filled(rect, SLOT_RADIUS, ACTIVE_FILL);
        let clipped = ui.painter().with_clip_rect(left_end);
        clipped.rect_filled(rect, SLOT_RADIUS, ACCENT);
        clipped.rect_filled(moved, SLOT_RADIUS, ACTIVE_FILL);
    } else if response.hovered() {
        ui.painter().rect_filled(rect, SLOT_RADIUS, HOVER_FILL);
    }
    if response.has_focus() {
        let ring = Stroke::new(2.0, ACCENT);
        ui.painter()
            .rect_stroke(rect, SLOT_RADIUS, ring, StrokeKind::Inside);
    }

    let dot = pos2(rect.left() + 14.5, rect.center().y);
    let name_color = match status {
        Status::Active => ACTIVE_TEXT,
        Status::Running => TEXT,
        Status::NotRunning => DIMMED_NAME,
    };
    if status == Status::NotRunning {
        // 9 px across, with the 2 px line inside.
        let ring = Stroke::new(2.0, NOT_RUNNING_RING);
        ui.painter().circle_stroke(dot, 3.5, ring);
    } else {
        ui.painter().circle_filled(dot, 4.5, RUNNING_DOT);
    }

    let text_left = rect.left() + 29.0;
    let text_width = rect.right() - 10.0 - text_left;
    let name = WidgetText::from(name).into_galley(
        ui,
        Some(TextWrapMode::Truncate),
        text_width,
        semibold(14.0),
    );
    let status = WidgetText::from(status_text).into_galley(
        ui,
        Some(TextWrapMode::Extend),
        text_width,
        FontId::proportional(11.0),
    );
    let name_height = name.size().y;
    let top = rect.center().y - (name_height + status.size().y) / 2.0;
    ui.painter().galley(pos2(text_left, top), name, name_color);
    ui.painter()
        .galley(pos2(text_left, top + name_height), status, MUTED_TEXT);

    response.on_hover_cursor(CursorIcon::PointingHand)
}

fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(SEMIBOLD.into()))
}

/// Uses Windows' own Segoe UI; egui's built-in fonts stay behind it for characters it lacks.
fn install_fonts(ctx: &egui::Context) {
    let folder = PathBuf::from(std::env::var_os("WINDIR").unwrap_or_else(|| r"C:\Windows".into()))
        .join("Fonts");
    let mut fonts = FontDefinitions::default();
    let built_in = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();

    for (family, file) in [
        (FontFamily::Proportional, "segoeui.ttf"),
        (FontFamily::Name(SEMIBOLD.into()), "seguisb.ttf"),
    ] {
        let mut names = built_in.clone();
        if let Ok(bytes) = std::fs::read(folder.join(file)) {
            fonts
                .font_data
                .insert(file.to_owned(), Arc::new(FontData::from_owned(bytes)));
            names.insert(0, file.to_owned());
        }
        fonts.families.insert(family, names);
    }
    ctx.set_fonts(fonts);
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{Event, FullOutput, Modifiers, PointerButton, Pos2, RawInput, Shape};

    /// The whole app, drawn without a window, with vaults that are running but not attached.
    struct Screen {
        ctx: egui::Context,
        app: VaultRailApp,
        folder: PathBuf,
    }

    impl Screen {
        fn new(name: &str, vaults: &[&str]) -> Self {
            let folder =
                std::env::temp_dir().join(format!("vault-rail-test-{}-{name}", std::process::id()));
            std::fs::create_dir_all(&folder).unwrap();
            let vaults = vaults.iter().map(|name| crate::config::VaultConfig {
                name: (*name).to_owned(),
                path: name.into(),
            });
            let ctx = egui::Context::default();
            install_fonts(&ctx);
            // Time stands still in these tests, so a menu would stay faded in forever.
            ctx.all_styles_mut(|style| style.animation_time = 0.0);
            let app = VaultRailApp {
                backend: Backend,
                host: WindowId(0),
                attached: Attached::default(),
                session: crate::session::start(&folder).unwrap().unwrap(),
                rail: Rail::new(vaults.collect()),
                rail_width: 208.0,
                config_path: folder.join("config.toml"),
                notice: None,
                page: None,
                renaming: None,
                rail_menu_at: 0.0,
                changes: channel().1,
                scale: 0.0,
            };
            let mut screen = Self { ctx, app, folder };
            screen.frame(vec![]);
            screen
        }

        fn frame(&mut self, events: Vec<Event>) -> FullOutput {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280.0, 800.0))),
                events,
                ..Default::default()
            };
            let mut output = self.ctx.run_ui(input, |ui| self.app.draw(ui));
            output.textures_delta.clear(); // egui panics if nobody handles these
            output
        }

        fn press(&mut self, key: Key) {
            self.frame(vec![Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }]);
        }

        fn click(&mut self, text: &str) {
            self.click_with(text, PointerButton::Primary);
        }

        fn right_click(&mut self, text: &str) {
            self.click_with(text, PointerButton::Secondary);
        }

        fn click_with(&mut self, text: &str, button: PointerButton) {
            let pos = self.find(text).expect(text);
            self.click_at(pos, button);
        }

        fn click_at(&mut self, pos: Pos2, button: PointerButton) {
            let event = |pressed| Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers: Modifiers::NONE,
            };
            self.frame(vec![Event::PointerMoved(pos)]);
            self.frame(vec![event(true)]);
            self.frame(vec![event(false)]);
        }

        fn type_text(&mut self, text: &str) {
            self.frame(vec![]); // a new text box takes the focus in its first frame
            self.frame(vec![Event::Text(text.to_owned())]);
        }

        /// Where a text is on the screen, if it is there.
        fn find(&mut self, text: &str) -> Option<Pos2> {
            self.find_rect(text).map(|rect| rect.center())
        }

        fn find_rect(&mut self, text: &str) -> Option<Rect> {
            self.frame(vec![]); // egui measures a new card first, and shows it in the next frame
            let output = self.frame(vec![]);
            let mut shapes = output.shapes.iter();
            shapes.find_map(|clipped| match &clipped.shape {
                Shape::Text(shape) if shape.galley.text() == text => {
                    Some(shape.visual_bounding_rect())
                }
                _ => None,
            })
        }

        /// The rectangles filled with a colour, such as a menu's background.
        fn filled(&mut self, color: Color32) -> Vec<Rect> {
            let output = self.frame(vec![]);
            let mut rects = Vec::new();
            for clipped in &output.shapes {
                if let Shape::Rect(shape) = &clipped.shape
                    && shape.fill == color
                {
                    rects.push(shape.rect);
                }
            }
            rects
        }

        fn names(&self) -> Vec<&str> {
            self.app.rail.slots.iter().map(|slot| &*slot.name).collect()
        }

        /// The vault names in the saved config file.
        fn saved(&self) -> Vec<String> {
            let (config, notice) = crate::config::load(&self.app.config_path);
            assert_eq!(notice, None);
            config.vaults.into_iter().map(|vault| vault.name).collect()
        }
    }

    impl Drop for Screen {
        fn drop(&mut self) {
            self.app.session.end();
            let _ = std::fs::remove_dir_all(&self.folder);
        }
    }

    #[test]
    fn the_empty_space_says_what_to_do_next() {
        let mut screen = Screen::new("empty", &[]);
        assert!(screen.find("No vaults yet").is_some());

        let mut screen = Screen::new("pages", &["Claude", "Books"]);
        let page = screen.find("None of your vaults is open").unwrap();
        assert!(page.x > 208.0, "the page belongs beside the rail");
        assert!(screen.find("Claude").unwrap().x < 208.0);

        screen.app.rail.slots[1].window = Some(WindowId(1));
        assert!(screen.find("No vault on show").is_some());
        screen.app.rail.active = Some(1);
        assert!(screen.find("No vault on show").is_none());
        assert!(screen.find("Active").is_some());
    }

    #[test]
    fn a_vault_that_cannot_be_attached_stays_running_with_a_notice() {
        let mut screen = Screen::new("refused", &["Claude"]);
        // No window has this number, so Windows refuses to attach it.
        screen.app.rail.slots[0].window = Some(WindowId(1));
        screen.click("Claude");

        assert!(screen.app.notice.is_some());
        assert_eq!(screen.app.rail.status(0), Status::Running);
        assert!(screen.app.attached.lock().unwrap().is_empty());
    }

    #[test]
    fn a_stopped_vault_asks_first_and_cancel_goes_back() {
        let question = "Books isn't running. Open it now?";
        for cancel in ["click", "escape", "tab and enter"] {
            let mut screen = Screen::new("ask", &["Claude", "Books"]);
            screen.app.rail.slots[0].window = Some(WindowId(1));
            screen.app.rail.active = Some(0);
            screen.click("Books");
            assert!(screen.find(question).is_some());
            assert_eq!(
                screen.app.rail.active, None,
                "the vault would cover the page"
            );
            screen.click("Books");
            assert!(
                screen.find(question).is_some(),
                "a second click changes nothing"
            );

            match cancel {
                "click" => screen.click("Cancel"),
                "escape" => screen.press(Key::Escape),
                _ => {
                    screen.press(Key::Tab);
                    screen.press(Key::Enter);
                }
            }
            assert!(screen.find(question).is_none(), "{cancel}");
            assert!(screen.app.page.is_none(), "{cancel} must not open it");
        }
    }

    /// The rail ends here; anything to the right of it would be under the vault.
    const RAIL_EDGE: f32 = 208.0;

    #[test]
    fn menus_stay_inside_the_rail() {
        let mut screen = Screen::new("menu", &["Claude", "Books"]);
        screen.right_click("Books");
        for item in ["Rename", "Move up", "Move down", "Remove from rail"] {
            assert!(screen.find(item).is_some(), "{item}");
        }
        let menus = screen.filled(CARD_FILL);
        assert_eq!(menus.len(), 1, "one menu");
        let menu = menus[0];
        assert!(menu.left() >= 0.0 && menu.right() <= RAIL_EDGE, "{menu:?}");
        assert!(
            menu.top() > screen.find("Books").unwrap().y,
            "below the vault"
        );

        // A left click closes it; a right-click beside the vaults opens the rail's own menu.
        screen.click("Claude");
        assert!(screen.find("Rename").is_none());
        screen.click_at(pos2(100.0, 600.0), PointerButton::Secondary);
        let item = screen.find("Add vault…").unwrap();
        assert!(screen.find("Rename").is_none());
        let menus = screen.filled(CARD_FILL); // Claude's Open card is there too now
        let menu = menus.iter().find(|menu| menu.contains(item)).unwrap();
        assert!(menu.left() >= 0.0 && menu.right() <= RAIL_EDGE, "{menu:?}");
    }

    /// What the app asked of its window in one frame.
    fn commands(output: &FullOutput) -> Vec<ViewportCommand> {
        let windows = output.viewport_output.values();
        windows.flat_map(|window| window.commands.clone()).collect()
    }

    fn left_button(pos: Pos2, pressed: bool) -> Event {
        Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        }
    }

    #[test]
    fn the_name_works_like_a_title_bar() {
        let mut screen = Screen::new("title", &["Claude"]);
        let name = screen.find("Vault Rail").unwrap();

        // At the very top and beside the text too, not only on it.
        for pos in [name, pos2(2.0, 1.0), pos2(200.0, 20.0)] {
            screen.frame(vec![Event::PointerMoved(pos)]);
            screen.frame(vec![left_button(pos, true)]);
            let to = pos + vec2(30.0, 10.0);
            let output = screen.frame(vec![Event::PointerMoved(to)]);
            assert_eq!(commands(&output), [ViewportCommand::StartDrag], "{pos:?}");
            screen.frame(vec![left_button(to, false)]);
        }

        let mut screen = Screen::new("double click", &["Claude"]);
        screen.frame(vec![Event::PointerMoved(name)]);
        let mut asked = Vec::new();
        for pressed in [true, false, true, false] {
            asked.extend(commands(&screen.frame(vec![left_button(name, pressed)])));
        }
        assert_eq!(asked, [ViewportCommand::Maximized(true)]);
    }

    #[test]
    fn exit_is_in_the_menu_of_the_name_and_stays_inside_the_rail() {
        let mut screen = Screen::new("exit", &["Claude"]);
        screen.right_click("Vault Rail");
        let exit = screen.find("Exit").unwrap();
        assert!(screen.find("Open config folder").is_some());
        let menu = screen.filled(CARD_FILL)[0];
        assert!(menu.left() >= 0.0 && menu.right() <= RAIL_EDGE, "{menu:?}");

        screen.frame(vec![Event::PointerMoved(exit)]);
        let mut asked = commands(&screen.frame(vec![left_button(exit, true)]));
        asked.extend(commands(&screen.frame(vec![left_button(exit, false)])));
        assert_eq!(asked, [ViewportCommand::Close]);
        assert!(screen.find("Exit").is_none(), "the menu closes");
    }

    #[test]
    fn the_window_has_its_own_buttons_only_while_no_vault_is_on_show() {
        for (x, command) in [
            (1257.0, ViewportCommand::Close),
            (1211.0, ViewportCommand::Maximized(true)),
            (1165.0, ViewportCommand::Minimized(true)),
        ] {
            for on_show in [None, Some(0)] {
                let mut screen = Screen::new("buttons", &["Claude"]);
                screen.app.rail.active = on_show;
                let pos = pos2(x, 22.0);
                screen.frame(vec![Event::PointerMoved(pos)]);
                let mut asked = commands(&screen.frame(vec![left_button(pos, true)]));
                asked.extend(commands(&screen.frame(vec![left_button(pos, false)])));
                let wanted: &[_] = match on_show {
                    None => std::slice::from_ref(&command),
                    Some(_) => &[],
                };
                assert_eq!(asked, wanted, "vault on show: {on_show:?}");
            }
        }
    }

    #[test]
    fn the_menu_key_opens_a_vaults_menu() {
        let mut screen = Screen::new("menu key", &["Claude"]);
        screen.press(Key::Tab);
        screen.press(Key::Menu);
        assert!(screen.find("Rename").is_some());
        screen.press(Key::Escape);
        assert!(screen.find("Rename").is_none());
    }

    #[test]
    fn rename_saves_a_new_name_and_refuses_a_taken_one() {
        let mut screen = Screen::new("rename", &["Claude", "Books"]);
        screen.right_click("Books");
        screen.click("Rename");
        screen.type_text("Reading"); // the old name is selected, so this replaces it
        screen.press(Key::Enter);
        assert_eq!(screen.names(), ["Claude", "Reading"]);
        assert_eq!(screen.saved(), ["Claude", "Reading"]);
        assert!(screen.app.renaming.is_none());

        screen.right_click("Reading");
        screen.click("Rename");
        screen.type_text("CLAUDE");
        screen.press(Key::Enter);
        assert_eq!(screen.names(), ["Claude", "Reading"]);
        assert!(
            screen
                .app
                .notice
                .as_ref()
                .unwrap()
                .contains("already called Claude")
        );

        screen.right_click("Reading");
        screen.click("Rename");
        screen.type_text("Other");
        screen.press(Key::Escape);
        assert_eq!(screen.names(), ["Claude", "Reading"]);
        assert_eq!(screen.saved(), ["Claude", "Reading"]);

        // A click on another vault keeps the new name, as in Explorer, and still picks that vault.
        screen.right_click("Reading");
        screen.click("Rename");
        screen.type_text("Books");
        screen.click("Claude");
        assert_eq!(screen.saved(), ["Claude", "Books"]);
        assert!(screen.app.renaming.is_none());
        assert!(screen.find("Claude isn't running. Open it now?").is_some());
    }

    #[test]
    fn moving_a_vault_saves_the_order_and_keeps_the_one_on_show() {
        let mut screen = Screen::new("move", &["Claude", "Books", "Art"]);
        screen.app.rail.slots[1].window = Some(WindowId(1));
        screen.app.rail.active = Some(1);
        screen.right_click("Claude");
        screen.click("Move up"); // the first can't go up
        assert_eq!(screen.names(), ["Claude", "Books", "Art"]);

        screen.right_click("Claude");
        screen.click("Move down");
        assert_eq!(screen.names(), ["Books", "Claude", "Art"]);
        assert_eq!(screen.saved(), ["Books", "Claude", "Art"]);
        assert_eq!(screen.app.rail.active, Some(0), "Books is still on show");

        screen.right_click("Art");
        screen.click("Move up");
        assert_eq!(screen.saved(), ["Books", "Art", "Claude"]);
    }

    #[test]
    fn remove_asks_first_and_never_needs_the_files() {
        let mut screen = Screen::new("remove", &["Claude", "Books", "Art"]);
        let question = "Remove Books from the rail?";
        screen.right_click("Books");
        screen.click("Remove from rail");
        assert!(screen.find(question).is_some());
        screen.click("Cancel");
        assert_eq!(screen.names(), ["Claude", "Books", "Art"]);

        screen.right_click("Books");
        screen.click("Remove from rail");
        screen.click("Remove");
        assert_eq!(screen.names(), ["Claude", "Art"]);
        assert_eq!(screen.saved(), ["Claude", "Art"]);
        assert!(screen.find(question).is_none());
        assert!(screen.app.page.is_none());
    }

    #[test]
    fn pages_and_the_vault_on_show_follow_a_removal() {
        let mut screen = Screen::new("renumber", &["Claude", "Books", "Art"]);
        screen.app.rail.active = Some(2);
        screen.app.page = Some(Page {
            vault: 2,
            question: Question::Open,
            back: Some(1),
            opened: None,
        });
        screen.app.renumber(|index| [Some(0), None, Some(1)][index]);
        assert_eq!(screen.app.rail.active, Some(1));
        let page = screen.app.page.unwrap();
        assert_eq!((page.vault, page.back), (1, None));
        screen.app.renumber(|index| [None, Some(0)][index]);
        assert!(screen.app.page.is_some());
        screen.app.renumber(|_| None);
        assert!(screen.app.page.is_none());
    }

    #[test]
    fn a_change_that_cannot_be_saved_changes_nothing() {
        let mut screen = Screen::new("unsaved", &["Claude", "Books"]);
        screen.app.config_path = screen.folder.join("missing").join("config.toml");
        screen.right_click("Claude");
        screen.click("Move down");
        assert_eq!(screen.names(), ["Claude", "Books"]);
        assert!(screen.app.notice.as_ref().unwrap().contains("Can't save"));

        screen.right_click("Books");
        screen.click("Remove from rail");
        screen.click("Remove");
        assert_eq!(screen.names(), ["Claude", "Books"]);
        assert!(screen.app.page.is_none());
    }

    #[test]
    fn the_empty_rail_points_to_add_vault() {
        let mut screen = Screen::new("no vaults", &[]);
        assert!(screen.find("Add one with Add vault on the left.").is_some());
        let button = screen.find_rect("Add vault").unwrap();
        assert!(button.right() <= RAIL_EDGE);
        assert!(button.bottom() > 700.0, "at the bottom of the rail");
    }

    #[test]
    fn a_vault_that_does_not_open_gives_a_notice() {
        let mut screen = Screen::new("timeout", &["Claude"]);
        screen.click("Claude");
        // What Open does, without starting Obsidian.
        screen.app.page.as_mut().unwrap().opened = Some(Instant::now());
        assert!(screen.find("Opening Claude…").is_some());
        assert!(screen.find("Cancel").is_none());
        let ctx = screen.ctx.clone();
        screen.app.check_opening(&ctx);
        assert!(screen.app.page.is_some());
        screen.app.page.as_mut().unwrap().opened = Instant::now().checked_sub(OPEN_TIME);
        screen.app.check_opening(&ctx);
        assert!(screen.app.page.is_none());
        assert!(screen.app.notice.is_some());
    }
}
