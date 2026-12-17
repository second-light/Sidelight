//! Apps that update from GitHub: their folders and downloads.

pub(crate) mod check;
pub(crate) mod fetch;
pub(crate) mod follow;

use std::path::{Path, PathBuf};

/// A followed app's line in the menu.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Line {
    UpToDate,
    /// A newer version waits to be installed, and why.
    Waiting {
        version: String,
        why: Why,
    },
    CouldntCheck,
    NoApp,
}

/// Why a newer version waits.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Why {
    Reach,
    Charging,
    Room,
    OtherTeam,
    ChargeUnknown,
}

use sidelight_utils::github_releases::Reader;
use sidelight_utils::self_update::{Download, Source, download, web_client};

/// `<data>/app_updates/`.
pub(crate) fn folder() -> PathBuf {
    crate::defaults::get_data_path().join("app_updates")
}

/// Downloads, named by checksum.
pub(crate) fn downloads_folder() -> PathBuf {
    folder().join("downloads")
}

/// GitHub, or in a test build a made-up one (SIDELIGHT_TEST_GITHUB).
pub(crate) fn reader() -> Reader {
    let made_up =
        option_env!("SIDELIGHT_TEST_SWITCHES").and(std::env::var("SIDELIGHT_TEST_GITHUB").ok());
    match made_up {
        Some(base) => Reader::local(&base),
        None => Reader::github(),
    }
}

/// A checksum in hex.
pub(crate) fn hex(sha256: &[u8; 32]) -> String {
    hex_of(sha256)
}

/// Bytes in hex.
pub(crate) fn hex_of(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// `<checksum>.<ending>` in `into`.
pub(crate) fn kept_as(into: &Path, file: &Download, ending: &str) -> PathBuf {
    into.join(format!("{}.{ending}", hex(&file.sha256)))
}

/// Downloads `file` into `into` as `<checksum>.part` (`going` hears the bytes; false stops it), renamed once checked.
pub(crate) async fn fetch(
    file: &Download,
    ending: &str,
    into: &Path,
    going: impl FnMut(u64) -> bool,
) -> Result<PathBuf, String> {
    let kept = kept_as(into, file, ending);
    if kept.exists() {
        return Ok(kept);
    }
    std::fs::create_dir_all(into).map_err(|e| e.to_string())?;
    let part = into.join(format!("{}.part", hex(&file.sha256)));
    let _ = std::fs::remove_file(&part);
    let source = Source {
        latest: file.url.clone(),
        downloads: file.url.clone(),
    };
    let client = web_client(&source).map_err(|e| e.to_string())?;
    let got = download(&client, file, &part, going).await;
    if let Err(e) = got {
        let _ = std::fs::remove_file(&part);
        return Err(e.to_string());
    }
    std::fs::rename(&part, &kept).map_err(|e| e.to_string())?;
    Ok(kept)
}

/// The room on the downloads' disk.
pub(crate) fn room() -> Option<u64> {
    let into = downloads_folder();
    let _ = std::fs::create_dir_all(&into);
    sidelight_utils::free_space_at(&into)
}

/// The followed apps.
pub(crate) fn list_path() -> PathBuf {
    crate::defaults::get_data_path().join("app_updates.json")
}

/// Removes an opened download no followed app waits for.
pub(crate) fn let_go(file: &Path) {
    let_go_in(&list_path(), file);
}

/// `let_go`, with the followed list at `list`.
pub(crate) fn let_go_in(list: &Path, file: &Path) {
    let list = sidelight_store::AppUpdates::load(list);
    let mut waited = list.apps.iter().filter_map(|a| a.waiting.as_ref());
    if !waited.any(|w| w.file == file) {
        let _ = std::fs::remove_file(file);
    }
}
