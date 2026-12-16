//! `app_updates.json`: the apps that update from GitHub, one entry per app per device.

use serde::{Deserialize, Serialize};

/// An app's version as its Info.plist gives it: `CFBundleShortVersionString` and `CFBundleVersion`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppVersion {
    pub short: String,
    pub build: String,
}
