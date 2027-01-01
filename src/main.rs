//! Vault Rail: one window with a rail of Obsidian vaults on the left and the chosen vault beside it.
//!
//! This file starts the log, the config and the window; the UI is in `app.rs`.
//!
//! `--config <file>` uses another config file, for tests. The log and the window's place are
//! written beside the config. `--quit` closes a running copy of the same exe, for the installer.

// Release builds have no console window; debug builds keep it so messages are visible.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod config;
mod platform;
mod session;
mod state;

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{Context, anyhow};
use eframe::egui;
use platform::WindowBackend;
use tracing::Level;
use tracing_subscriber::fmt::writer::MakeWriterExt;

/// The window's title. `--quit` finds a running copy by it.
pub const APP_NAME: &str = "Vault Rail";

fn main() -> anyhow::Result<()> {
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--quit")
    {
        let closed = platform::Backend.quit_running_copy();
        std::process::exit(if closed { 0 } else { 1 });
    }
    let config_path = config_path()?;
    let folder = config_path
        .parent()
        .context("the config path has no folder")?;
    fs::create_dir_all(folder)?;
    let Some(session) = session::start(folder)? else {
        return Ok(()); // already running
    };
    start_logging(folder);
    let (config, notice) = config::load(&config_path);
    tracing::info!("started with {} vault(s)", config.vaults.len());

    let viewport = egui::ViewportBuilder::default()
        .with_title(APP_NAME)
        .with_inner_size([1280.0, 800.0])
        .with_min_inner_size([config.rail.width + 480.0, 400.0])
        // An empty icon tells eframe to set none (it would use egui's logo). The window gets the
        // exe's own icon instead, with its hand-drawn small sizes (`platform::windows`).
        .with_icon(egui::IconData::default());
    let options = eframe::NativeOptions {
        viewport,
        renderer: eframe::Renderer::Glow,
        // Don't wait for the screen refresh after drawing. eframe draws inside every resize step, so
        // with the wait a dragged edge, and the vault with it, runs 2 to 3 frames behind the mouse.
        glow_options: eframe::egui_glow::GlowConfiguration {
            vsync: false,
            ..Default::default()
        },
        // eframe saves the window's size and place here, and puts them back at the next start.
        persistence_path: Some(folder.join("window.ron")),
        ..Default::default()
    };

    eframe::run_native(
        APP_NAME,
        options,
        Box::new(|cc| {
            let app = app::VaultRailApp::new(cc, config, config_path, notice, session)?;
            Ok(Box::new(app))
        }),
    )
    .map_err(|error| {
        tracing::error!("could not open the window: {error}");
        anyhow!("could not open the window: {error}")
    })
}

fn config_path() -> anyhow::Result<PathBuf> {
    let mut args = std::env::args_os().skip(1);
    match args.next() {
        None => config::default_path(),
        Some(arg) if arg == "--config" => {
            let path = args.next().context("--config needs a file")?;
            Ok(std::path::absolute(path)?)
        }
        Some(arg) => Err(anyhow!("unknown argument {arg:?}")),
    }
}

/// Logs to the console and to `vault-rail.log`. The previous run's log is kept as
/// `vault-rail.old.log`, so there is something to read after a crash.
fn start_logging(folder: &Path) {
    let level = if cfg!(debug_assertions) {
        Level::DEBUG
    } else {
        Level::INFO
    };
    let log = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_max_level(level);

    match open_log(folder) {
        Ok(file) => log
            .with_writer(std::io::stderr.and(Mutex::new(file)))
            .init(),
        Err(error) => {
            log.with_writer(std::io::stderr).init();
            tracing::warn!("no log file: {error}");
        }
    }
}

fn open_log(folder: &Path) -> std::io::Result<File> {
    let path = folder.join("vault-rail.log");
    if path.exists() {
        fs::rename(&path, folder.join("vault-rail.old.log"))?;
    }
    File::create(path)
}
