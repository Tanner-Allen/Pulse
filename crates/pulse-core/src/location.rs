//! Where the library lives — one answer, for every binary that asks.
//!
//! There used to be two. The app resolved its own path from Tauri's app-data
//! directory; the CLI defaulted to `data/pulse.db` relative to whatever
//! directory it happened to be started in. Both comments claimed the two
//! shared a library. They did not: launching the app without `PULSE_DB` set
//! opened a 212 KB empty schema in `%APPDATA%` while 157 MB of stations sat
//! in the repo, and the interface honestly reported "The library is empty"
//! about a database nobody meant to open.
//!
//! The fix is not a better default — it is having only one. Every caller now
//! asks this module, and the order is explicit rather than clever: nothing
//! here inspects the working directory, because guessing from the working
//! directory is what made two binaries disagree in the first place.

use std::path::{Path, PathBuf};

use crate::{Error, Result};

/// Overrides the resolved path for one run. Useful for a scratch library.
const ENV_VAR: &str = "PULSE_DB";

/// The application's own directory under the platform's roaming data root.
/// Matches the Tauri identifier so a shipped install and this crate agree.
const APP_DIR: &str = "dev.tanner.pulse";

/// Where the pointer lives when the library is not in the default place.
const CONFIG_FILE: &str = "library.json";

#[derive(serde::Serialize, serde::Deserialize)]
struct LibraryConfig {
    /// Absolute path to the database file.
    db: String,
}

/// The platform's per-user data directory for this application.
///
/// Computed from the environment rather than pulled from a crate: it is four
/// lines and one dependency avoided, and `dirs` would still not know the
/// Tauri identifier that has to match.
fn app_dir() -> Result<PathBuf> {
    let base = if cfg!(windows) {
        std::env::var_os("APPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share"))
            })
    };
    base.map(|b| b.join(APP_DIR))
        .ok_or_else(|| Error::Data("no home directory to resolve the library against".into()))
}

/// The file that records a library kept somewhere other than the default.
pub fn config_path() -> Result<PathBuf> {
    Ok(app_dir()?.join(CONFIG_FILE))
}

/// Where the library would live with no configuration at all.
pub fn default_db_path() -> Result<PathBuf> {
    Ok(app_dir()?.join("pulse.db"))
}

/// The library this run should open.
///
/// In order, and deliberately without a working-directory rule:
/// 1. `explicit` — a `--db` flag, which is per-invocation and wins outright.
/// 2. `PULSE_DB` — the same override for a whole shell session.
/// 3. The configured path, if one has been set with [`set_db_path`].
/// 4. The per-user default beside the application's own data.
pub fn resolve_db_path(explicit: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(path) = explicit {
        return Ok(path);
    }
    if let Some(env) = std::env::var_os(ENV_VAR) {
        let path = PathBuf::from(env);
        if !path.as_os_str().is_empty() {
            return Ok(path);
        }
    }
    if let Some(configured) = configured_db_path()? {
        return Ok(configured);
    }
    default_db_path()
}

/// The configured path, or `None` when no pointer has been written.
///
/// A malformed or unreadable pointer is `None` rather than an error: the
/// application must still start, and starting on the default is a better
/// failure than refusing to run because a config file got corrupted.
pub fn configured_db_path() -> Result<Option<PathBuf>> {
    let path = config_path()?;
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Ok(None);
    };
    let Ok(config) = serde_json::from_str::<LibraryConfig>(&text) else {
        return Ok(None);
    };
    let db = PathBuf::from(config.db);
    Ok((!db.as_os_str().is_empty()).then_some(db))
}

/// Anchor a path, so the answer cannot move with whoever asks.
///
/// Split out of [`set_db_path`] so it can be tested without writing: the
/// first version of that test called the writer and overwrote the live
/// pointer file with its own fixture path.
fn absolutise(db: &Path) -> Result<PathBuf> {
    Ok(if db.is_absolute() {
        db.to_path_buf()
    } else {
        std::env::current_dir()?.join(db)
    })
}

/// Point every binary at this library from now on.
///
/// Stores an absolute path: a relative one would reintroduce the
/// working-directory dependence this module exists to remove.
pub fn set_db_path(db: &Path) -> Result<PathBuf> {
    let absolute = absolutise(db)?;
    let path = config_path()?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let config = LibraryConfig {
        db: absolute.display().to_string(),
    };
    std::fs::write(&path, serde_json::to_string_pretty(&config)?)?;
    Ok(absolute)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The precedence, stated as a test because getting it wrong is silent:
    /// the wrong database opens and reports itself empty rather than failing.
    #[test]
    fn an_explicit_path_beats_everything_else() {
        let explicit = PathBuf::from("/tmp/explicit.db");
        assert_eq!(
            resolve_db_path(Some(explicit.clone())).unwrap(),
            explicit,
            "--db must win even when a pointer and an env var exist"
        );
    }

    /// A relative path is anchored on the way in — the whole point being that
    /// the answer cannot depend on where a binary was started.
    ///
    /// Tests `absolutise` rather than `set_db_path`: the first version called
    /// the writer and overwrote the real pointer file with its own fixture
    /// path. A unit test that reaches into the user's configuration is not a
    /// passing test.
    #[test]
    fn a_relative_path_is_anchored() {
        let stored = absolutise(Path::new("some/relative.db")).unwrap();
        assert!(stored.is_absolute(), "stored {stored:?} is not absolute");
        assert!(
            stored.ends_with("some/relative.db") || stored.ends_with("some\\relative.db"),
            "{stored:?} lost the path it was given"
        );
        let already = PathBuf::from(if cfg!(windows) { "C:\\lib\\p.db" } else { "/lib/p.db" });
        assert_eq!(absolutise(&already).unwrap(), already, "absolute paths are left alone");
    }
}
