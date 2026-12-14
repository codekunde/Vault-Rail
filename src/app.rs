//! The egui side: the rail, and what the space beside it says while no vault is on show.
//!
//! A vault on show covers that space completely, so nothing egui draws there can be seen then.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex, TryLockError};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Align2, Color32, CursorIcon, FontData, FontDefinitions, FontFamily, FontId, Key,
    Layout, Margin, Rect, Response, RichText, Role, Sense, Stroke, StrokeKind, TextWrapMode, Ui,
    WidgetInfo, WidgetText, pos2, vec2,
};

use crate::config::Config;
use crate::platform::{Backend, Original, VaultWindow, WindowBackend, WindowId};
use crate::session::Session;
use crate::state::{Rail, Status};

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

const SEMIBOLD: &str = "semibold";

/// The attached windows and how they looked before. `Arc` lets the app and the panic hook share one
/// list, and `Mutex` lets only one of them use it at a time.
type Attached = Arc<Mutex<Vec<(WindowId, Original)>>>;

/// What the space beside the rail shows after a click on a vault that isn't running.
#[derive(Clone, Copy)]
struct Page {
    vault: usize,
    /// The vault to go back to.
    back: Option<usize>,
    /// When the user picked Open; `None` while the page still asks.
    opened: Option<Instant>,
}

#[derive(Clone, Copy)]
enum Answer {
    Open,
    Cancel,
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
    notice: Option<String>,
    page: Option<Page>,
    changes: Receiver<Vec<VaultWindow>>,
}

impl VaultRailApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        config: Config,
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
            notice,
            page: None,
            changes,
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
                Some(page) => (page.vault == index, false),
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

    /// A click on a vault: shows it beside the rail, ready to type in, or asks to open it.
    fn pick(&mut self, index: usize) {
        self.notice = None;
        let Some(window) = self.rail.slots[index].window else {
            self.ask(index);
            return;
        };
        // Attaching can have failed when the vault opened, so try again.
        if self.is_attached(window) || self.attach(index, window) {
            self.show(Some(index));
        }
    }

    /// Puts the Open / Cancel page where the vault was. A page, because the vault would cover
    /// anything drawn over it.
    fn ask(&mut self, index: usize) {
        if self.page.is_some_and(|page| page.vault == index) {
            return;
        }
        let back = match self.page {
            Some(page) => page.back,
            None => self.rail.active,
        };
        self.show(None);
        self.page = Some(Page {
            vault: index,
            back,
            opened: None,
        });
    }

    fn answer(&mut self, answer: Answer) {
        let Some(page) = &mut self.page else {
            return;
        };
        if let Answer::Cancel = answer {
            self.leave_page();
            return;
        }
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
        let picked = egui::Panel::left("rail")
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

        if let Some(index) = picked {
            self.pick(index);
        } else if let Some(answer) = answer {
            self.answer(answer);
        }
        if picked.is_some() || answer.is_some() {
            ui.ctx().request_repaint(); // what was drawn above is out of date
        }
        // A click beside the slots leaves the user typing where they were.
        if ui.input(|input| input.pointer.primary_released()) {
            self.backend.focus_vault(self.host);
        }
    }

    /// Draws the rail and returns the vault that was clicked.
    fn draw_rail(&self, ui: &mut Ui) -> Option<usize> {
        let height = ui.ctx().content_rect().y_range();
        ui.painter()
            .vline(self.rail_width - 0.5, height, Stroke::new(1.0, RAIL_BORDER));

        ui.spacing_mut().item_spacing.y = SLOT_GAP;
        header(ui);
        if let Some(notice) = &self.notice {
            ui.label(RichText::new(notice).size(13.0).color(TEXT));
        }
        let mut picked = None;
        egui::ScrollArea::vertical().show(ui, |ui| {
            for (index, slot) in self.rail.slots.iter().enumerate() {
                if slot_row(ui, &slot.name, self.rail.status(index)).clicked() {
                    picked = Some(index);
                }
            }
        });
        picked
    }

    /// The space beside the rail, drawn only while no vault covers it.
    fn draw_space(&self, ui: &mut Ui) -> Option<Answer> {
        if self.rail.active.is_some() {
            return None;
        }
        if let Some(page) = self.page {
            let name = &self.rail.slots[page.vault].name;
            return open_page(ui, name, page.opened.is_some());
        }
        self.draw_empty_space(ui);
        None
    }

    /// Says what to do next.
    fn draw_empty_space(&self, ui: &mut Ui) {
        let (title, next) = if self.rail.slots.is_empty() {
            (
                "No vaults yet",
                "Add them to config.toml, then start Vault Rail again.",
            )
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

/// The card that asks to open a vault, and then says that it is on its way.
fn open_page(ui: &mut Ui, name: &str, opening: bool) -> Option<Answer> {
    let (title, text) = if opening {
        (
            format!("Opening {name}…"),
            "Obsidian can take a few seconds.",
        )
    } else {
        (
            format!("{name} isn't running. Open it now?"),
            "Opens the vault in Obsidian, here beside the rail.",
        )
    };
    let card = egui::Frame::new()
        .fill(CARD_FILL)
        .stroke(Stroke::new(1.0, CARD_BORDER))
        .corner_radius(12)
        .inner_margin(CARD_PADDING);
    // An `Area` is placed by its centre, so the card stays in the middle with any length of name.
    egui::Area::new(egui::Id::unique(("open page", name, opening)))
        .pivot(Align2::CENTER_CENTER)
        .fixed_pos(ui.max_rect().center())
        .fade_in(false)
        .show(ui.ctx(), |ui| {
            card.show(ui, |ui| {
                ui.set_width(CARD_WIDTH - 2.0 * f32::from(CARD_PADDING) - 2.0);
                ui.spacing_mut().item_spacing = vec2(10.0, 10.0);
                ui.label(RichText::new(title).font(semibold(18.0)).color(CARD_TITLE));
                ui.label(RichText::new(text).size(13.0).color(CARD_TEXT));
                if opening {
                    return None;
                }
                ui.add_space(14.0);
                let row = vec2(ui.available_width(), 44.0);
                let layout = Layout::right_to_left(Align::Center);
                ui.allocate_ui_with_layout(row, layout, open_and_cancel)
                    .inner
            })
            .inner
        })
        .inner
}

fn open_and_cancel(ui: &mut Ui) -> Option<Answer> {
    let text = RichText::new("Open")
        .font(semibold(14.0))
        .color(Color32::WHITE);
    let open = card_button(ui, text, [PRIMARY, PRIMARY_HOVER], Stroke::NONE);
    let text = RichText::new("Cancel").size(14.0).color(CANCEL_TEXT);
    let border = Stroke::new(1.0, CANCEL_BORDER);
    let cancel = card_button(ui, text, [CARD_FILL, CANCEL_HOVER], border);

    // Enter presses the button with the focus, so this makes Open the one it presses.
    if ui.memory(|memory| memory.focused().is_none()) {
        open.request_focus();
    }
    if cancel.clicked() || ui.input(|input| input.key_pressed(Key::Escape)) {
        Some(Answer::Cancel)
    } else if open.clicked() {
        Some(Answer::Open)
    } else {
        None
    }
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

/// The two-panel icon and "Vaults".
fn header(ui: &mut Ui) {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, "Vaults"));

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
        "Vaults",
        semibold(15.0),
        TEXT,
    );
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
            let app = VaultRailApp {
                backend: Backend,
                host: WindowId(0),
                attached: Attached::default(),
                session: crate::session::start(&folder).unwrap().unwrap(),
                rail: Rail::new(vaults.collect()),
                rail_width: 208.0,
                notice: None,
                page: None,
                changes: channel().1,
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
            let pos = self.find(text).expect(text);
            let button = |pressed| Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            self.frame(vec![Event::PointerMoved(pos)]);
            self.frame(vec![button(true)]);
            self.frame(vec![button(false)]);
        }

        /// Where a text is on the screen, if it is there.
        fn find(&mut self, text: &str) -> Option<Pos2> {
            self.frame(vec![]); // egui measures a new card first, and shows it in the next frame
            let output = self.frame(vec![]);
            let mut shapes = output.shapes.iter();
            shapes.find_map(|clipped| match &clipped.shape {
                Shape::Text(shape) if shape.galley.text() == text => {
                    Some(shape.visual_bounding_rect().center())
                }
                _ => None,
            })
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
