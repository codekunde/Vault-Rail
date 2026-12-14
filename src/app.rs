//! The egui side: the rail now, the Open / Cancel prompt and the slot menus later.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};

use eframe::egui::{
    self, Align2, Color32, CursorIcon, FontData, FontDefinitions, FontFamily, FontId, Margin, Rect,
    Response, RichText, Role, Sense, Stroke, StrokeKind, TextWrapMode, Ui, WidgetInfo, WidgetText,
    pos2, vec2,
};

use crate::config::Config;
use crate::platform::{Backend, VaultWindow, WindowBackend, WindowId};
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

const SLOT_HEIGHT: f32 = 52.0;
const SLOT_RADIUS: f32 = 8.0;
const SLOT_GAP: f32 = 6.0;
const ACTIVE_BAR_WIDTH: f32 = 3.0;
const FOOTER_HEIGHT: f32 = 20.0;

const SEMIBOLD: &str = "semibold";

pub struct VaultRailApp {
    backend: Backend,
    /// The rail's own window, if the strip could be reserved for it.
    docked: Option<WindowId>,
    session: Session,
    /// The previous run crashed, so it may have left vault windows minimised.
    restore_first: bool,
    rail: Rail,
    notice: Option<String>,
    changes: Receiver<Vec<VaultWindow>>,
}

impl VaultRailApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        config: Config,
        mut notice: Option<String>,
        mut session: Session,
    ) -> Self {
        let backend = Backend;
        install_fonts(&cc.egui_ctx);
        cc.egui_ctx.set_theme(egui::Theme::Dark);
        // Ctrl + and Ctrl - would scale the content but not the strip.
        cc.egui_ctx
            .options_mut(|options| options.zoom_with_keyboard = false);

        let docked = match dock_rail(backend, cc, &mut session, config.rail.width) {
            Ok(id) => Some(id),
            Err(error) => {
                tracing::error!("cannot pin the rail: {error:#}");
                notice.get_or_insert("Can't pin the rail to the screen edge.".to_owned());
                None
            }
        };

        let (sender, changes) = channel();
        let ctx = cc.egui_ctx.clone();
        backend.subscribe(move |windows| {
            // This fails only while the app is closing.
            let _ = sender.send(windows);
            // egui sleeps until something happens, so wake it.
            ctx.request_repaint();
        });

        Self {
            backend,
            docked,
            restore_first: session.after_crash,
            session,
            rail: Rail::new(config.vaults),
            notice,
            changes,
        }
    }

    /// Snaps a vault beside the rail, brings it to the front and minimises the other ones.
    fn switch_to(&mut self, index: usize) {
        // Look again first: a window may have closed a moment ago.
        self.rail.update(&self.backend.list_vault_windows());
        let Some(switch) = self.rail.switch_to(index) else {
            return;
        };
        for window in switch.restore {
            self.backend.set_minimised(window, false);
        }
        if let Err(error) = self.backend.snap(switch.snap) {
            let name = &self.rail.slots[index].name;
            tracing::error!("cannot snap {name}: {error:#}");
            self.notice = Some(format!(
                "Can't move {name}. Is Obsidian frozen, or running as administrator?"
            ));
            return;
        }
        self.backend.focus(switch.snap);
        for window in switch.minimise {
            self.backend.set_minimised(window, true);
        }
        self.notice = None;
    }

    /// Brings every minimised vault window back, with the active vault still in front.
    fn restore_windows(&mut self) {
        self.rail.update(&self.backend.list_vault_windows());
        let minimised = self.rail.minimised_windows();
        if minimised.is_empty() {
            return;
        }
        let active = self.rail.active_window();
        for window in minimised {
            self.backend.set_minimised(window, false);
        }
        if let Some(window) = active {
            self.backend.focus(window);
        }
    }
}

/// Pins the rail, and makes sure a crash of the app gives the strip back.
fn dock_rail(
    backend: Backend,
    cc: &eframe::CreationContext<'_>,
    session: &mut Session,
    width: f32,
) -> anyhow::Result<WindowId> {
    let id = backend.window_id(cc)?;
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        tracing::error!("{panic}");
        // A panic on another thread doesn't end the app, so the rail stays pinned.
        if std::thread::current().name() == Some("main") {
            backend.release_rail_strip(id);
        }
        default_hook(panic);
    }));
    // Until the crashed rail's strip is gone, Windows counts two and pushes the vaults aside.
    if let Some(crashed) = session.crashed_rail {
        backend.release_rail_strip(crashed);
    }
    session.record_rail(id)?;
    backend.reserve_rail_strip(id, width)?;
    Ok(id)
}

impl eframe::App for VaultRailApp {
    fn logic(&mut self, _ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Only the newest list matters.
        if let Some(windows) = self.changes.try_iter().last() {
            self.rail.update(&windows);
        }
        if std::mem::take(&mut self.restore_first) {
            tracing::info!("the previous run did not close properly; restoring vault windows");
            self.restore_windows();
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if let Some(rail) = self.docked {
            self.backend.release_rail_strip(rail);
        }
        self.restore_windows();
        self.session.end();
        tracing::info!("closed");
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.draw(ui);
    }
}

impl VaultRailApp {
    fn draw(&mut self, ui: &mut Ui) {
        let frame = egui::Frame::new()
            .fill(RAIL_BACKGROUND)
            .inner_margin(Margin::symmetric(12, 16));
        egui::CentralPanel::default().frame(frame).show(ui, |ui| {
            let window = ui.ctx().content_rect();
            ui.painter().vline(
                window.right() - 0.5,
                window.y_range(),
                Stroke::new(1.0, RAIL_BORDER),
            );

            ui.spacing_mut().item_spacing.y = SLOT_GAP;
            header(ui);
            if let Some(notice) = &self.notice {
                ui.label(RichText::new(notice).size(13.0).color(TEXT));
            }
            if self.rail.slots.is_empty() {
                let text = "No vaults yet. Add them to config.toml.";
                ui.label(RichText::new(text).size(13.0).color(MUTED_TEXT));
            }
            let mut picked = None;
            egui::ScrollArea::vertical()
                .max_height(ui.available_height() - FOOTER_HEIGHT - SLOT_GAP)
                .show(ui, |ui| {
                    for (index, slot) in self.rail.slots.iter().enumerate() {
                        if slot_row(ui, slot).clicked() {
                            picked = Some(index);
                        }
                    }
                });
            if self.docked.is_some() {
                footer(ui);
            }
            if let Some(index) = picked {
                self.switch_to(index);
            }
        });
    }
}

/// "Pinned · Main monitor", at the bottom of the rail.
fn footer(ui: &mut Ui) {
    let area = ui.max_rect();
    let rect = area.with_min_y(area.bottom() - FOOTER_HEIGHT);
    let text = RichText::new("Pinned · Main monitor")
        .size(11.0)
        .color(MUTED_TEXT);
    ui.put(rect, egui::Label::new(text));
}

/// The two-panel icon and "Vaults". Its right-click menu closes the app.
fn header(ui: &mut Ui) {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::click());
    response.context_menu(|ui| {
        if ui.button("Quit").clicked() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
    });
    let response = response.on_hover_text("Right-click to quit");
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
fn slot_row(ui: &mut Ui, slot: &Slot) -> Response {
    let size = vec2(ui.available_width(), SLOT_HEIGHT);
    let running = slot.status != Status::NotRunning;
    let (sense, role) = if running {
        (Sense::click(), Role::Button)
    } else {
        (Sense::hover(), Role::Label)
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    let status = slot.status.label();
    // The slot is painted by hand, so tell screen readers what it says.
    response.widget_info(|| WidgetInfo::labeled(role, true, format!("{}, {status}", slot.name)));

    if slot.status == Status::Active {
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
    let name_color = match slot.status {
        Status::Active => ACTIVE_TEXT,
        Status::Running => TEXT,
        Status::NotRunning => DIMMED_NAME,
    };
    if slot.status == Status::NotRunning {
        // 9 px across, with the 2 px line inside.
        let ring = Stroke::new(2.0, NOT_RUNNING_RING);
        ui.painter().circle_stroke(dot, 3.5, ring);
    } else {
        ui.painter().circle_filled(dot, 4.5, RUNNING_DOT);
    }

    let text_left = rect.left() + 29.0;
    let text_width = rect.right() - 10.0 - text_left;
    let name = WidgetText::from(slot.name.as_str()).into_galley(
        ui,
        Some(TextWrapMode::Truncate),
        text_width,
        semibold(14.0),
    );
    let status = WidgetText::from(status).into_galley(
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
    use crate::platform::WindowId;
    use eframe::egui::{Event, FullOutput, Modifiers, PointerButton, Pos2, RawInput, Shape};

    /// The whole rail, drawn without a window. Time passes between frames, as with a real mouse.
    struct Screen {
        ctx: egui::Context,
        app: VaultRailApp,
        time: f64,
        folder: PathBuf,
    }

    impl Screen {
        fn new(name: &str) -> Self {
            let folder =
                std::env::temp_dir().join(format!("vault-rail-test-{}-{name}", std::process::id()));
            std::fs::create_dir_all(&folder).unwrap();
            let vault = |name: &str| crate::config::VaultConfig {
                name: name.to_owned(),
                path: name.into(),
            };
            let ctx = egui::Context::default();
            install_fonts(&ctx);
            let app = VaultRailApp {
                backend: Backend,
                docked: Some(WindowId(0)),
                session: crate::session::start(&folder).unwrap().unwrap(),
                restore_first: false,
                rail: Rail::new(vec![vault("Claude"), vault("Books")]),
                notice: None,
                changes: channel().1,
            };
            let mut screen = Self {
                ctx,
                app,
                time: 0.0,
                folder,
            };
            screen.frame(vec![]);
            screen
        }

        fn frame(&mut self, events: Vec<Event>) -> FullOutput {
            self.time += 0.1;
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(208.0, 1400.0))),
                time: Some(self.time),
                events,
                ..Default::default()
            };
            let mut output = self.ctx.run_ui(input, |ui| self.app.draw(ui));
            output.textures_delta.clear(); // egui panics if nobody handles these
            output
        }

        /// Moves the mouse to a place, rests there, and clicks.
        fn click(&mut self, pos: Pos2, rest_frames: usize, button: PointerButton) -> FullOutput {
            let event = |pressed| Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers: Modifiers::NONE,
            };
            self.frame(vec![Event::PointerMoved(pos)]);
            for _ in 0..rest_frames {
                self.frame(vec![]);
            }
            self.frame(vec![event(true)]);
            self.frame(vec![event(false)])
        }
    }

    impl Drop for Screen {
        fn drop(&mut self) {
            self.app.session.end();
            let _ = std::fs::remove_dir_all(&self.folder);
        }
    }

    fn position_of(text: &str, output: &FullOutput) -> Option<Pos2> {
        output
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                Shape::Text(shape) if shape.galley.text() == text => {
                    Some(shape.visual_bounding_rect().center())
                }
                _ => None,
            })
    }

    fn closes_the_window(output: &FullOutput) -> bool {
        let mut commands = output.viewport_output.values().flat_map(|v| &v.commands);
        commands.any(|command| *command == egui::ViewportCommand::Close)
    }

    #[test]
    fn right_click_on_the_header_offers_quit() {
        // Once straight away, and once after resting long enough for the hover text to show.
        for rest_frames in [0, 20] {
            let mut screen = Screen::new(&format!("menu-{rest_frames}"));
            let header = position_of("Vaults", &screen.frame(vec![])).unwrap();

            screen.click(header, rest_frames, PointerButton::Secondary);
            let menu = screen.frame(vec![]);
            let quit = position_of("Quit", &menu);
            let quit = quit.unwrap_or_else(|| panic!("no menu after {rest_frames} frames"));
            assert!(!closes_the_window(&menu));

            let output = screen.click(quit, 5, PointerButton::Primary);
            assert!(closes_the_window(&output));
        }
    }
}
