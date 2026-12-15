//! Loading and saving `config.toml`.

use std::collections::HashSet;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};

/// What every saved file starts with. Saving writes the file anew, so comments don't survive.
const HEADER: &str = "# Vault Rail's settings. Vault Rail rewrites this file when you add, rename, move\n\
                      # or remove a vault, so edit it only while Vault Rail is closed.\n\n";

/// Unknown keys are refused, so a typo such as `[[vaults]]` is reported, not silently ignored.
#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub rail: RailConfig,
    /// The `[[vault]]` entries; their order is the order in the rail.
    #[serde(rename = "vault")]
    pub vaults: Vec<VaultConfig>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct RailConfig {
    /// Logical pixels.
    pub width: f32,
}

impl Default for RailConfig {
    fn default() -> Self {
        Self { width: 208.0 }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct VaultConfig {
    pub name: String,
    pub path: PathBuf,
}

/// Display names are compared like this: window matching relies on them, and it ignores case.
pub fn same_name(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

/// `%APPDATA%\VaultRail\config.toml` on Windows.
pub fn default_path() -> anyhow::Result<PathBuf> {
    let dirs = directories::BaseDirs::new().context("no home folder found for this user")?;
    Ok(dirs.config_dir().join("VaultRail").join("config.toml"))
}

/// Loads the config. The second value is a one-line notice for the rail when something was wrong.
///
/// No file means an empty rail. A file that can't be used is renamed to `config.toml.bad`, so
/// nothing the user wrote is lost.
pub fn load(path: &Path) -> (Config, Option<String>) {
    let error = match std::fs::read_to_string(path) {
        Ok(text) => match parse(&text) {
            Ok(config) => return (config, None),
            Err(error) => error,
        },
        Err(error) if error.kind() == ErrorKind::NotFound => return (Config::default(), None),
        Err(error) => error.into(),
    };
    tracing::error!("cannot use {}: {error:#}", path.display());

    let bad = path.with_extension("toml.bad");
    let notice = match std::fs::rename(path, &bad) {
        Ok(()) => "The config file has an error. It is kept as config.toml.bad.",
        Err(error) => {
            tracing::error!("cannot rename it to {}: {error}", bad.display());
            "The config file can't be read."
        }
    };
    (Config::default(), Some(notice.to_owned()))
}

/// Writes the config so that a crash or a full disk never leaves half a file: first to
/// `config.toml.tmp`, then that takes the old file's place in one step.
pub fn save(path: &Path, config: &Config) -> anyhow::Result<()> {
    let text = format!("{HEADER}{}", toml::to_string(config)?);
    let temp = path.with_extension("toml.tmp");
    let write = || -> std::io::Result<()> {
        let mut file = std::fs::File::create(&temp)?;
        file.write_all(text.as_bytes())?;
        file.sync_all() // on the disk, not only in Windows' cache, before the swap
    };
    if let Err(error) = write() {
        let _ = std::fs::remove_file(&temp);
        return Err(error).with_context(|| format!("cannot write {}", temp.display()));
    }
    // On Windows this replaces the old file in one step.
    std::fs::rename(&temp, path).with_context(|| format!("cannot replace {}", path.display()))
}

fn parse(text: &str) -> anyhow::Result<Config> {
    // Some Windows editors put an invisible byte order mark at the start of the file.
    let config: Config = toml::from_str(text.trim_start_matches('\u{feff}'))?;

    if !(160.0..=400.0).contains(&config.rail.width) {
        bail!("rail width must be between 160 and 400");
    }
    let mut seen = HashSet::new();
    for vault in &config.vaults {
        if vault.name.trim().is_empty() {
            bail!("a vault has an empty name");
        }
        if !seen.insert(vault.name.trim().to_lowercase()) {
            bail!("two vaults are called {:?}", vault.name);
        }
    }
    Ok(config)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = r#"
        [rail]
        width = 220

        [[vault]]
        name = "Second Brain"
        path = 'D:\Obsidian\Second_Brain'

        [[vault]]
        name = "Creative"
        path = 'D:\Obsidian\Creative'
    "#;

    /// A new, empty folder for one test.
    fn test_folder(name: &str) -> PathBuf {
        let folder =
            std::env::temp_dir().join(format!("vault-rail-test-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    #[test]
    fn reads_vaults_in_file_order() {
        let config = parse(GOOD).unwrap();
        assert_eq!(config.rail.width, 220.0);
        let names: Vec<_> = config.vaults.iter().map(|v| v.name.as_str()).collect();
        assert_eq!(names, ["Second Brain", "Creative"]);
        assert_eq!(config.vaults[1].path, Path::new(r"D:\Obsidian\Creative"));
    }

    #[test]
    fn accepts_a_byte_order_mark_and_an_empty_file() {
        assert_eq!(parse(&format!("\u{feff}{GOOD}")).unwrap().vaults.len(), 2);
        let empty = parse("").unwrap();
        assert!(empty.vaults.is_empty());
        assert_eq!(empty.rail.width, 208.0);
    }

    #[test]
    fn refuses_what_it_cannot_trust() {
        let twice =
            "[[vault]]\nname = 'Claude'\npath = 'a'\n[[vault]]\nname = 'claude'\npath = 'b'";
        for text in [
            twice,
            "[[vaults]]\nname = 'A'\npath = 'a'",
            "[[vault]]\nname = ' '\npath = 'a'",
            "[rail]\nwidth = 5",
            "not toml",
        ] {
            assert!(parse(text).is_err(), "accepted: {text}");
        }
    }

    #[test]
    fn a_missing_file_gives_an_empty_rail_without_a_notice() {
        let folder = test_folder("missing");
        let (config, notice) = load(&folder.join("config.toml"));
        assert!(config.vaults.is_empty());
        assert_eq!(notice, None);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_saved_file_loads_the_same_and_replaces_the_old_one() {
        let folder = test_folder("save");
        let path = folder.join("config.toml");
        std::fs::write(&path, GOOD).unwrap();
        let (mut config, _) = load(&path);
        config.vaults.swap(0, 1);
        config.vaults[0].name = "Art & \"ideas\"".to_owned();
        save(&path, &config).unwrap();

        let (again, notice) = load(&path);
        assert_eq!(notice, None);
        assert_eq!(again.rail.width, 220.0);
        let vaults: Vec<_> = again.vaults.iter().map(|v| (&*v.name, &v.path)).collect();
        assert_eq!(
            vaults,
            [
                ("Art & \"ideas\"", &PathBuf::from(r"D:\Obsidian\Creative")),
                ("Second Brain", &PathBuf::from(r"D:\Obsidian\Second_Brain")),
            ]
        );
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("# Vault Rail's settings."), "{text}");
        assert!(!folder.join("config.toml.tmp").exists());
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_failed_save_leaves_the_old_file() {
        let folder = test_folder("save-fails");
        let path = folder.join("config.toml");
        std::fs::write(&path, GOOD).unwrap();
        // A folder where the temporary file should go makes the first step fail.
        std::fs::create_dir(folder.join("config.toml.tmp")).unwrap();
        assert!(save(&path, &Config::default()).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), GOOD);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_broken_file_is_kept_as_bad() {
        let folder = test_folder("broken");
        let path = folder.join("config.toml");
        std::fs::write(&path, "not toml").unwrap();

        let (config, notice) = load(&path);
        assert!(config.vaults.is_empty());
        assert!(notice.is_some());
        assert!(!path.exists());
        let kept = std::fs::read_to_string(folder.join("config.toml.bad")).unwrap();
        assert_eq!(kept, "not toml");
        std::fs::remove_dir_all(folder).unwrap();
    }
}
