//! The egui side: the rail, and what the space beside it says while no vault is on show.
//!
//! A vault on show covers that space completely, so nothing egui draws there can be seen then.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex, TryLockError};

use eframe::egui::{
    self, Align2, Color32, CursorIcon, FontData, FontDefinitions, FontFamily, FontId, Margin, Rect,
    Response, RichText, Role, Sense, Stroke, StrokeKind, TextWrapMode, Ui, WidgetInfo, WidgetText,
    pos2, vec2,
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

const SLOT_HEIGHT: f32 = 52.0;
const SLOT_RADIUS: f32 = 8.0;
const SLOT_GAP: f32 = 6.0;
const ACTIVE_BAR_WIDTH: f32 = 3.0;

const SEMIBOLD: &str = "semibold";

/// The attached windows and how they looked before. `Arc` lets the app and the panic hook share one
/// list, and `Mutex` lets only one of them use it at a time.
type Attached = Arc<Mutex<Vec<(WindowId, Original)>>>;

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
            if self.attach(index, window) && (self.rail.active.is_none() || user_is_there) {
                self.show(Some(index));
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

    /// A click on a vault: shows it beside the rail, ready to type in.
    fn pick(&mut self, index: usize) {
        let Some(window) = self.rail.slots[index].window else {
            return;
        };
        self.notice = None;
        // Attaching can have failed when the vault opened, so try again.
        if self.is_attached(window) || self.attach(index, window) {
            self.show(Some(index));
        }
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
    fn logic(&mut self, _ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Only the newest list matters.
        if let Some(windows) = self.changes.try_iter().last() {
            self.take_in(&windows);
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
        let picked = egui::Panel::left("rail")
            .exact_size(self.rail_width)
            .resizable(false)
            .show_separator_line(false)
            .frame(frame)
            .show(ui, |ui| self.draw_rail(ui))
            .inner;
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(VAULT_BACKGROUND))
            .show(ui, |ui| self.draw_empty_space(ui));

        if let Some(index) = picked {
            self.pick(index);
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

    /// Says what to do next. Drawn only while no vault covers the space.
    fn draw_empty_space(&self, ui: &mut Ui) {
        if self.rail.active.is_some() {
            return;
        }
        let (title, next) = if self.rail.slots.is_empty() {
            (
                "No vaults yet",
                "Add them to config.toml, then start Vault Rail again.",
            )
        } else if self.rail.slots.iter().all(|slot| slot.window.is_none()) {
            (
                "None of your vaults is open",
                "Open one in Obsidian and it appears here.",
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

/// One vault: status dot, name and status line. A vault that isn't running can't be clicked yet.
fn slot_row(ui: &mut Ui, name: &str, status: Status) -> Response {
    let size = vec2(ui.available_width(), SLOT_HEIGHT);
    let running = status != Status::NotRunning;
    let (sense, role) = if running {
        (Sense::click(), Role::Button)
    } else {
        (Sense::hover(), Role::Label)
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    let status_text = status.label();
    // The slot is painted by hand, so tell screen readers what it says.
    response.widget_info(|| WidgetInfo::labeled(role, true, format!("{name}, {status_text}")));

    if status == Status::Active {
        // The bar follows the rounded corners: an accent shape with the fill moved over it.
        let left_end = rect.with_max_x(rect.left() + SLOT_RADIUS + ACTIVE_BAR_WIDTH);
        let moved = rect.with_min_x(rect.left() + ACTIVE_BAR_WIDTH);
        ui.painter().rect_filled(rect, SLOT_RADIUS, ACTIVE_FILL);
        let clipped = ui.painter().with_clip_rect(left_end);
        clipped.rect_filled(rect, SLOT_RADIUS, ACCENT);
        clipped.rect_filled(moved, SLOT_RADIUS, ACTIVE_FILL);
    } else if running && response.hovered() {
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

    if running {
        response.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        response
    }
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

        /// Where a text is on the screen, if it is there.
        fn find(&mut self, text: &str) -> Option<Pos2> {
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
        let pos = screen.find("Claude").unwrap();
        let button = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        screen.frame(vec![Event::PointerMoved(pos)]);
        screen.frame(vec![button(true)]);
        screen.frame(vec![button(false)]);

        assert!(screen.app.notice.is_some());
        assert_eq!(screen.app.rail.status(0), Status::Running);
        assert!(screen.app.attached.lock().unwrap().is_empty());
    }
}
