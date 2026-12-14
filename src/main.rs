//! Vault Rail: a slim rail that switches between Obsidian vault windows.
//!
//! This file starts the log, the config and the window; the UI is in `app.rs`.
//!
//! `--config <file>` uses another config file, for tests. The log is written beside the config.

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
use tracing::Level;
use tracing_subscriber::fmt::writer::MakeWriterExt;

fn main() -> anyhow::Result<()> {
    let config_path = config_path()?;
    let folder = config_path
        .parent()
        .context("the config path has no folder")?;
    fs::create_dir_all(folder)?;
    let Some(session) = session::start(folder)? else {
        return Ok(()); // the rail is already on the screen
    };
    start_logging(folder);
    let (config, notice) = config::load(&config_path);
    tracing::info!("started with {} vault(s)", config.vaults.len());

    let viewport = egui::ViewportBuilder::default()
        .with_title("Vault Rail")
        .with_inner_size([config.rail.width, 640.0])
        .with_position([0.0, 0.0])
        .with_decorations(false)
        .with_minimize_button(false) // a click on its taskbar button must not hide the rail
        .with_resizable(false);
    let options = eframe::NativeOptions {
        viewport,
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };

    eframe::run_native(
        "Vault Rail",
        options,
        Box::new(|cc| {
            Ok(Box::new(app::VaultRailApp::new(
                cc, config, notice, session,
            )))
        }),
    )
    .map_err(|error| anyhow!("could not open the window: {error}"))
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
