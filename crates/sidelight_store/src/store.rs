//! `accounts.json` as a whole. Every change is written straight back to the file it came from. The async calls are
//! for code on a tokio runtime, the `_sync` ones for everywhere else.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use sidelight_core::{Error, results};

use crate::{GsaAccount, RefreshDevice, RemoteLink};

/// The whole file. Its fields are written in this order, so a file read and saved unchanged comes back the same;
/// an older file, or one brought over from Impactor, may lack the later fields.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountStore {
    /// The account in use, by email.
    selected_account: Option<String>,
    /// Every signed-in account, by email.
    accounts: HashMap<String, GsaAccount>,
    /// The phones (and this Mac) with apps to refresh, by UDID.
    #[serde(default)]
    refreshes: HashMap<String, RefreshDevice>,
    /// The language chosen in Settings; none follows the computer's.
    #[serde(default)]
    locale: Option<String>,
    /// Settings' "Refresh from anywhere".
    #[serde(default)]
    remote_refresh: bool,
    /// Settings' "Install from your phone": the page served on the tailnet while refresh from anywhere is on too
    /// (written only when on).
    #[serde(default, skip_serializing_if = "is_off")]
    phone_install: bool,
    /// The reminder on the phone (Mac only): on unless switched off.
    #[serde(default = "switched_on")]
    remind_on_phone: bool,
    /// Settings' "Give apps the newer pairing file".
    #[serde(default)]
    newer_pairing_files: bool,
    /// Settings' "Check for Updates": on unless switched off (written only then).
    #[serde(default = "switched_on", skip_serializing_if = "is_on")]
    check_updates: bool,
    /// Settings' "Show in Menu Bar" ("Show in System Tray" on Windows and Linux): on unless switched off (written
    /// only then).
    #[serde(default = "switched_on", skip_serializing_if = "is_on")]
    show_icon: bool,
    /// Apple IDs whose apps Auto Refresh leaves alone: Apple stopped them signing apps (written only when there are some).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    signing_blocked: BTreeSet<String>,
    /// Apple IDs whose saved sign-in Apple has ended: nothing is signed with them until they sign in again (written
    /// only when there are some).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    sign_in_ended: BTreeSet<String>,
    /// What each device signs with, by UDID ("no-device" for a file saved with none): "apple-id" or
    /// "certificate:<fingerprint>" (written only when there are some).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    sign_with: BTreeMap<String, String>,
    /// Where the main window was left (Windows, Linux).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    window: Option<WindowPlace>,
    /// Where it was read from and is saved to; none for one that is never saved.
    #[serde(skip)]
    path: Option<PathBuf>,
}

/// The main window's place: its edges when not maximised, and whether it was. On Linux in points, inside the frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowPlace {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    #[serde(default, skip_serializing_if = "is_off")]
    pub maximised: bool,
    /// X11 only: the same edges in exact pixels (Wayland's desktop picks the place).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pixels: Option<[i32; 4]>,
}

/// Puts a new file in place of the old, so a save cut short leaves the old one; a link stays a link. Mac and Linux keep
/// its permissions; Windows gives it its folder's, in the user's own AppData. A file Windows won't replace is written over.
fn write_whole(file: &Path, text: &str) -> std::io::Result<()> {
    put_whole(file, text, |new, file| std::fs::rename(new, file))
}

fn put_whole(
    file: &Path,
    text: &str,
    rename: impl Fn(&Path, &Path) -> std::io::Result<()>,
) -> std::io::Result<()> {
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    let _held = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let file = std::fs::canonicalize(file).unwrap_or_else(|_| file.into());
    let new = file.with_extension(format!("{}.new", std::process::id()));
    let copied = match file.exists() {
        true => std::fs::copy(&file, &new).map(|_| ()),
        false => Ok(()),
    };
    let written = copied.and_then(|()| std::fs::write(&new, text));
    let placed = written.and_then(|()| match rename(&new, &file) {
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => std::fs::write(&file, text),
        placed => placed,
    });
    let _ = std::fs::remove_file(&new);
    placed
}

fn switched_on() -> bool {
    true
}

fn is_on(on: &bool) -> bool {
    *on
}

fn is_off(on: &bool) -> bool {
    !*on
}

/// Puts `email` in `set` or takes it out; `true` when that changed it.
fn mark(set: &mut BTreeSet<String>, email: &str, on: bool) -> bool {
    match on {
        true => set.insert(email.to_string()),
        false => set.remove(email),
    }
}

impl Default for AccountStore {
    fn default() -> Self {
        Self {
            selected_account: None,
            accounts: HashMap::new(),
            refreshes: HashMap::new(),
            locale: None,
            remote_refresh: false,
            phone_install: false,
            remind_on_phone: switched_on(),
            newer_pairing_files: false,
            check_updates: switched_on(),
            show_icon: switched_on(),
            signing_blocked: BTreeSet::new(),
            sign_in_ended: BTreeSet::new(),
            sign_with: BTreeMap::new(),
            window: None,
            path: None,
        }
    }
}

impl AccountStore {
    /// Reads the file at `path`. One not written yet gives an empty store that saves there; no path at all, an
    /// empty store that never saves.
    pub async fn load(path: &Option<PathBuf>) -> Result<Self, Error> {
        let text = match path {
            Some(file) if file.exists() => Some(tokio::fs::read_to_string(file).await?),
            _ => None,
        };
        Self::read(path, text)
    }

    /// `load` for code off the tokio runtime.
    pub fn load_sync(path: &Option<PathBuf>) -> Result<Self, Error> {
        let text = match path {
            Some(file) if file.exists() => Some(std::fs::read_to_string(file)?),
            _ => None,
        };
        Self::read(path, text)
    }

    fn read(path: &Option<PathBuf>, text: Option<String>) -> Result<Self, Error> {
        let mut store = match text {
            Some(text) => serde_json::from_str(&text)?,
            None => Self::default(),
        };
        store.path = path.clone();
        Ok(store)
    }

    /// Writes the file (pretty JSON, no line break at the end), making its folder first if need be.
    async fn save(&self) -> Result<(), Error> {
        self.save_sync()
    }

    /// `save` for code off the tokio runtime.
    pub fn save_sync(&self) -> Result<(), Error> {
        if let Some(file) = &self.path {
            if let Some(folder) = file.parent() {
                std::fs::create_dir_all(folder)?;
            }
            write_whole(file, &serde_json::to_string_pretty(self)?)?;
        }
        Ok(())
    }

    pub fn path(&self) -> Option<PathBuf> {
        self.path.clone()
    }

    // The accounts

    pub fn accounts(&self) -> &HashMap<String, GsaAccount> {
        &self.accounts
    }

    pub fn get_account(&self, email: &str) -> Option<&GsaAccount> {
        self.accounts.get(email)
    }

    pub fn selected_account(&self) -> Option<&GsaAccount> {
        self.selected_account
            .as_ref()
            .and_then(|email| self.accounts.get(email))
    }

    /// Saves an account (replacing one with its email) and puts it in use.
    pub fn accounts_add_sync(&mut self, account: GsaAccount) -> Result<(), Error> {
        self.put_in_use(account);
        self.save_sync()
    }

    /// Saves a new sign-in's account in the file at `path` and puts it in use, the outcome added to the result log.
    pub fn save_sign_in(path: &Path, account: GsaAccount) -> Result<(), Error> {
        let store = Self::load_sync(&Some(path.into()));
        let saved = store.and_then(|mut store| store.accounts_add_sync(account));
        let outcome = saved
            .as_ref()
            .map_or_else(results::outcome, |_| "ok".into());
        let dir = path.parent().unwrap_or(Path::new(""));
        results::record(dir, "save account", None, &outcome);
        saved
    }

    /// A new Apple ID becomes the one in use; one signed in again leaves the choice as it was.
    fn put_in_use(&mut self, account: GsaAccount) {
        self.sign_in_ended.remove(&account.email);
        if !self.accounts.contains_key(&account.email) || self.selected_account.is_none() {
            self.selected_account = Some(account.email.clone());
        }
        self.accounts.insert(account.email.clone(), account);
    }

    /// Forgets an account; if it was in use, none is.
    pub async fn accounts_remove(&mut self, email: &str) -> Result<(), Error> {
        self.forget(email);
        self.save().await
    }

    /// `accounts_remove` for code off the tokio runtime.
    pub fn accounts_remove_sync(&mut self, email: &str) -> Result<(), Error> {
        self.forget(email);
        self.save_sync()
    }

    fn forget(&mut self, email: &str) {
        self.accounts.remove(email);
        self.signing_blocked.remove(email);
        self.sign_in_ended.remove(email);
        if self.selected_account.as_deref() == Some(email) {
            self.selected_account = None;
        }
    }

    /// Puts a saved account in use; one not saved is refused (`Error::Parse`) and nothing is written.
    pub async fn account_select(&mut self, email: &str) -> Result<(), Error> {
        self.choose(email)?;
        self.save().await
    }

    /// `account_select` for code off the tokio runtime.
    pub fn account_select_sync(&mut self, email: &str) -> Result<(), Error> {
        self.choose(email)?;
        self.save_sync()
    }

    fn choose(&mut self, email: &str) -> Result<(), Error> {
        if !self.accounts.contains_key(email) {
            return Err(Error::Parse);
        }
        self.selected_account = Some(email.to_string());
        Ok(())
    }

    /// Changes the team a saved account signs for; one not saved is refused (`Error::Parse`).
    pub fn update_account_team_sync(&mut self, email: &str, team_id: String) -> Result<(), Error> {
        let account = self.accounts.get_mut(email).ok_or(Error::Parse)?;
        account.team_id = team_id;
        self.save_sync()
    }

    // Auto Refresh's list

    pub fn refreshes(&self) -> &HashMap<String, RefreshDevice> {
        &self.refreshes
    }

    pub fn get_refresh_device(&self, udid: &str) -> Option<&RefreshDevice> {
        self.refreshes.get(udid)
    }

    /// Adds a phone to the list, or replaces its entry.
    pub fn add_or_update_refresh_device_sync(
        &mut self,
        device: RefreshDevice,
    ) -> Result<(), Error> {
        self.refreshes.insert(device.udid.clone(), device);
        self.save_sync()
    }

    pub fn remove_refresh_device_sync(&mut self, udid: &str) -> Result<(), Error> {
        self.refreshes.remove(udid);
        self.save_sync()
    }

    /// After a new certificate: every app of the account must be signed and installed again.
    pub fn mark_resign_owed_sync(&mut self, account: &str) -> Result<(), Error> {
        for device in self.refreshes.values_mut().filter(|d| d.account == account) {
            for app in &mut device.apps {
                app.resign_owed = true;
            }
        }
        self.save_sync()
    }

    /// Apple has stopped this Apple ID signing apps that devices accept: Auto Refresh leaves its apps alone.
    pub fn signing_blocked(&self, email: &str) -> bool {
        self.signing_blocked.contains(email)
    }

    /// Notes whether the Apple ID's signing is blocked; `true` when that changed (only then is the file written).
    pub fn set_signing_blocked_sync(&mut self, email: &str, blocked: bool) -> Result<bool, Error> {
        let changed = mark(&mut self.signing_blocked, email, blocked);
        if changed {
            self.save_sync()?;
        }
        Ok(changed)
    }

    /// Apple has ended this Apple ID's saved sign-in: it signs nothing until signed in again.
    pub fn sign_in_ended(&self, email: &str) -> bool {
        self.sign_in_ended.contains(email)
    }

    /// The Apple IDs whose sign-in Apple has ended, A to Z.
    pub fn signed_out(&self) -> impl Iterator<Item = &String> {
        self.sign_in_ended.iter()
    }

    /// Notes whether Apple has ended the Apple ID's sign-in (only for an account still saved); `true` when that
    /// changed (only then is the file written). A new sign-in clears it.
    pub fn set_sign_in_ended_sync(&mut self, email: &str, ended: bool) -> Result<bool, Error> {
        let changed =
            self.accounts.contains_key(email) && mark(&mut self.sign_in_ended, email, ended);
        if changed {
            self.save_sync()?;
        }
        Ok(changed)
    }

    /// Nothing happens (and nothing is written) for a phone not in the list.
    pub fn set_remote_link_sync(&mut self, udid: &str, link: RemoteLink) -> Result<(), Error> {
        match self.refreshes.get_mut(udid) {
            Some(device) => {
                device.remote = link;
                self.save_sync()
            }
            None => Ok(()),
        }
    }

    // Settings

    pub fn locale(&self) -> Option<&str> {
        self.locale.as_deref()
    }

    pub fn set_locale_sync(&mut self, locale: Option<String>) -> Result<(), Error> {
        self.locale = locale;
        self.save_sync()
    }

    pub fn remote_refresh(&self) -> bool {
        self.remote_refresh
    }

    pub fn set_remote_refresh_sync(&mut self, on: bool) -> Result<(), Error> {
        self.remote_refresh = on;
        self.save_sync()
    }

    pub fn phone_install(&self) -> bool {
        self.phone_install
    }

    pub fn set_phone_install_sync(&mut self, on: bool) -> Result<(), Error> {
        self.phone_install = on;
        self.save_sync()
    }

    pub fn remind_on_phone(&self) -> bool {
        self.remind_on_phone
    }

    pub fn set_remind_on_phone_sync(&mut self, on: bool) -> Result<(), Error> {
        self.remind_on_phone = on;
        self.save_sync()
    }

    pub fn check_updates(&self) -> bool {
        self.check_updates
    }

    pub fn set_check_updates_sync(&mut self, on: bool) -> Result<(), Error> {
        self.check_updates = on;
        self.save_sync()
    }

    pub fn show_icon(&self) -> bool {
        self.show_icon
    }

    pub fn set_show_icon_sync(&mut self, on: bool) -> Result<(), Error> {
        self.show_icon = on;
        self.save_sync()
    }

    pub fn window_place(&self) -> Option<WindowPlace> {
        self.window
    }

    pub fn set_window_place_sync(&mut self, place: WindowPlace) -> Result<(), Error> {
        self.window = Some(place);
        self.save_sync()
    }

    pub fn sign_with(&self, key: &str) -> Option<&str> {
        self.sign_with.get(key).map(String::as_str)
    }

    /// Remembers what `key` (a UDID, or "no-device") signs with; none forgets it.
    pub fn set_sign_with_sync(&mut self, key: &str, choice: Option<&str>) -> Result<(), Error> {
        match choice {
            Some(choice) => self.sign_with.insert(key.to_string(), choice.to_string()),
            None => self.sign_with.remove(key),
        };
        self.save_sync()
    }

    pub fn newer_pairing_files(&self) -> bool {
        self.newer_pairing_files
    }

    pub fn set_newer_pairing_files_sync(&mut self, on: bool) -> Result<(), Error> {
        self.newer_pairing_files = on;
        self.save_sync()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RemoteLink;
    use chrono::{TimeZone, Utc};

    // A device and its app as Impactor 2.7.3 wrote them: no `remote`, no `remote_refresh`.
    const OLD_FILE: &str = r#"{
      "selected_account": null,
      "accounts": {},
      "refreshes": {
        "U1": {
          "udid": "U1", "name": "My iPad", "account": "name@example.com", "is_mac": false,
          "apps": [{ "path": "/tmp/App.app", "name": "App", "bundle_id": "com.x",
                     "scheduled_refresh": "2026-12-09T09:00:00Z" }]
        }
      },
      "locale": null
    }"#;

    fn scratch(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "sidelight_store_test_{}_{name}.json",
            std::process::id()
        ))
    }

    #[test]
    fn sign_with_saved_and_read() {
        let file = scratch("sign_with");
        let mut store = AccountStore::load_sync(&Some(file.clone())).unwrap();
        store
            .set_sign_with_sync("UDID1", Some("certificate:ab"))
            .unwrap();
        let read = AccountStore::load_sync(&Some(file.clone())).unwrap();
        assert_eq!(read.sign_with("UDID1"), Some("certificate:ab"));
        let mut read = read;
        read.set_sign_with_sync("UDID1", None).unwrap();
        assert_eq!(
            AccountStore::load_sync(&Some(file.clone()))
                .unwrap()
                .sign_with("UDID1"),
            None
        );
        let _ = std::fs::remove_file(file);
    }

    #[test]
    fn sign_with_absent_not_written() {
        let text = serde_json::to_string(&AccountStore::default()).unwrap();
        assert!(!text.contains("sign_with"));
    }

    #[test]
    fn old_file_has_no_sign_with() {
        let store: AccountStore = serde_json::from_str(OLD_FILE).unwrap();
        assert_eq!(store.sign_with("U1"), None);
    }

    #[test]
    fn old_file_loads() {
        let store: AccountStore = serde_json::from_str(OLD_FILE).unwrap();
        assert!(!store.remote_refresh());
        assert!(!store.phone_install());
        assert!(store.remind_on_phone());
        assert!(!store.newer_pairing_files());
        assert!(store.show_icon());
        assert_eq!(store.window_place(), None);
        let device = store.get_refresh_device("U1").unwrap();
        assert_eq!(device.remote, RemoteLink::default());
        assert_eq!(device.apps.len(), 1);
    }

    #[test]
    fn window_place_saved_and_read() {
        let file = scratch("window_place");
        let mut store = AccountStore::load_sync(&Some(file.clone())).unwrap();
        let place = WindowPlace {
            left: -1600,
            top: 40,
            right: -900,
            bottom: 640,
            maximised: true,
            pixels: Some([-3200, 80, -1800, 1280]),
        };
        store.set_window_place_sync(place).unwrap();
        let read = AccountStore::load_sync(&Some(file.clone())).unwrap();
        assert_eq!(read.window_place(), Some(place));
        let _ = std::fs::remove_file(file);
    }

    #[test]
    fn icon_switched_off_saved_and_read() {
        let file = scratch("show_icon");
        let mut store = AccountStore::load_sync(&Some(file.clone())).unwrap();
        store.set_show_icon_sync(false).unwrap();
        assert!(
            !AccountStore::load_sync(&Some(file.clone()))
                .unwrap()
                .show_icon()
        );
        store.set_show_icon_sync(true).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(!text.contains("show_icon"));
        let _ = std::fs::remove_file(file);
    }

    #[test]
    fn fresh_store_reminds_on_phone() {
        let store = AccountStore::load_sync(&Some(scratch("never_written"))).unwrap();
        assert!(store.remind_on_phone());
        assert!(!store.remote_refresh());
    }

    #[test]
    fn new_file_round_trips() {
        let path = scratch("round_trip");
        let mut store: AccountStore = serde_json::from_str(OLD_FILE).unwrap();
        store.path = Some(path.clone());
        let link = RemoteLink {
            address: Some("100.64.0.9".parse().unwrap()),
            name: Some("ipad148-1".into()),
            port: Some(49170),
            last_reached: Some(Utc.with_ymd_and_hms(2026, 12, 5, 6, 0, 0).unwrap()),
            typed_name: Some("Home-iPad".into()),
        };
        store.set_remote_refresh_sync(true).unwrap();
        store.set_phone_install_sync(true).unwrap();
        store.set_remind_on_phone_sync(false).unwrap();
        store.set_newer_pairing_files_sync(true).unwrap();
        store.set_remote_link_sync("U1", link.clone()).unwrap();
        store.set_remote_link_sync("unknown", link.clone()).unwrap();

        let loaded = AccountStore::load_sync(&Some(path.clone())).unwrap();
        std::fs::remove_file(&path).ok();
        assert!(loaded.remote_refresh());
        assert!(loaded.phone_install());
        assert!(!loaded.remind_on_phone());
        assert!(loaded.newer_pairing_files());
        assert_eq!(loaded.get_refresh_device("U1").unwrap().remote, link);
        assert!(loaded.get_refresh_device("unknown").is_none());
    }

    #[test]
    fn a_blocked_apple_id_is_kept_until_cleared_and_forgotten_with_its_account() {
        let path = scratch("signing_blocked");
        let mut store: AccountStore = serde_json::from_str(OLD_FILE).unwrap();
        store.path = Some(path.clone());
        store.save_sync().unwrap();
        let untouched = std::fs::read_to_string(&path).unwrap();
        assert!(
            !untouched.contains("signing_blocked"),
            "written only when there are some"
        );
        assert!(
            !store
                .set_signing_blocked_sync("name@example.com", false)
                .unwrap()
        );

        assert!(
            store
                .set_signing_blocked_sync("name@example.com", true)
                .unwrap()
        );
        assert!(
            !store
                .set_signing_blocked_sync("name@example.com", true)
                .unwrap()
        );
        let loaded = AccountStore::load_sync(&Some(path.clone())).unwrap();
        assert!(loaded.signing_blocked("name@example.com"));
        assert!(!loaded.signing_blocked("someone else"));

        let mut cleared = loaded.clone();
        assert!(
            cleared
                .set_signing_blocked_sync("name@example.com", false)
                .unwrap()
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), untouched);

        let mut removed = loaded;
        removed.accounts_remove_sync("name@example.com").unwrap();
        std::fs::remove_file(&path).ok();
        assert!(!removed.signing_blocked("name@example.com"));
    }

    #[test]
    fn an_ended_sign_in_is_kept_until_the_apple_id_signs_in_again() {
        let path = scratch("sign_in_ended");
        let mut store: AccountStore = serde_json::from_str(OLD_FILE).unwrap();
        store.path = Some(path.clone());
        let email = "name@example.com".to_string();
        let account = GsaAccount::new(email.clone(), "N".into(), "1".into(), "t".into(), "".into());
        store.accounts_add_sync(account.clone()).unwrap();
        let untouched = std::fs::read_to_string(&path).unwrap();
        let ended =
            |store: &mut AccountStore, on| store.set_sign_in_ended_sync(&email, on).unwrap();

        assert!(!store.set_sign_in_ended_sync("not saved", true).unwrap());
        assert!(ended(&mut store, true) && !ended(&mut store, true));
        let loaded = AccountStore::load_sync(&Some(path.clone())).unwrap();
        assert!(loaded.sign_in_ended(&email));
        assert_eq!(loaded.signed_out().collect::<Vec<_>>(), [&email]);

        let mut again = loaded.clone();
        let other = GsaAccount::new(
            "b@example.com".into(),
            "B".into(),
            "2".into(),
            "t".into(),
            "".into(),
        );
        again.accounts_add_sync(other).unwrap();
        again.accounts_add_sync(account).unwrap();
        assert!(!again.sign_in_ended(&email), "a new sign-in clears it");
        let chosen = again.selected_account().map(|a| a.email().as_str());
        assert_eq!(
            chosen,
            Some("b@example.com"),
            "signing in again keeps the one in use"
        );
        let mut removed = loaded;
        removed.accounts_remove_sync(&email).unwrap();
        assert!(!removed.sign_in_ended(&email));
        assert!(
            !untouched.contains("sign_in_ended"),
            "written only when some"
        );
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn a_new_certificate_marks_every_app_of_its_account() {
        let path = scratch("resign_owed");
        let mut store: AccountStore = serde_json::from_str(OLD_FILE).unwrap();
        store.path = Some(path.clone());
        assert!(!store.get_refresh_device("U1").unwrap().apps[0].resign_owed);
        let mut other = store.get_refresh_device("U1").unwrap().clone();
        other.udid = "U2".into();
        other.account = "someone else".into();
        store.refreshes.insert("U2".into(), other);

        store.mark_resign_owed_sync("name@example.com").unwrap();

        let loaded = AccountStore::load_sync(&Some(path.clone())).unwrap();
        std::fs::remove_file(&path).ok();
        assert!(loaded.get_refresh_device("U1").unwrap().apps[0].resign_owed);
        assert!(!loaded.get_refresh_device("U2").unwrap().apps[0].resign_owed);
    }

    /// A save cut short mustn't cost the accounts: a whole new file takes the old one's place, as private as it was.
    #[cfg(unix)]
    #[test]
    fn a_save_replaces_the_file_whole() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
        let dir = std::env::temp_dir().join(format!("sidelight-whole-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (real, link) = (dir.join("real.json"), dir.join("accounts.json"));
        std::fs::write(&real, "{\"selected_account\":null,\"accounts\":{}}").unwrap();
        let mode =
            |mode| std::fs::set_permissions(&real, std::fs::Permissions::from_mode(mode)).unwrap();
        mode(0o600);
        symlink(&real, &link).unwrap();
        // Held open, so the new file can't be given the same number
        let held = std::fs::File::open(&real).unwrap();
        let store = AccountStore::load_sync(&Some(link.clone())).unwrap();
        store.save_sync().unwrap();
        let after = std::fs::metadata(&real).unwrap();
        assert_ne!(after.ino(), held.metadata().unwrap().ino());
        assert_eq!(after.permissions().mode() & 0o777, 0o600);
        assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
        // One that mustn't be written stays as it is, and nothing is left behind
        mode(0o400);
        assert!(store.save_sync().is_err());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Issue 87: an account that can't be saved says so, and either way the result log has a line, codes only.
    #[test]
    fn saving_a_sign_in_is_logged_and_its_failure_told() {
        let dir = std::env::temp_dir().join(format!("sidelight-save-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("accounts.json");
        let account = || {
            let text = |s: &str| s.to_string();
            GsaAccount::new(
                text("name@example.com"),
                text("Test"),
                text("made-up-id"),
                text("made-up-token"),
                String::new(),
            )
        };
        // A file that doesn't read is left as it is
        std::fs::write(&file, r#"{"selected_account":null,"accounts":[]}"#).unwrap();
        assert!(AccountStore::save_sign_in(&file, account()).is_err());
        assert!(
            std::fs::read_to_string(&file)
                .unwrap()
                .contains(r#""accounts":[]"#)
        );
        std::fs::remove_file(&file).unwrap();
        AccountStore::save_sign_in(&file, account()).unwrap();
        let saved = AccountStore::load_sync(&Some(file)).unwrap();
        assert_eq!(
            saved.selected_account().unwrap().email(),
            "name@example.com"
        );
        let log = std::fs::read_to_string(dir.join("results.log")).unwrap();
        std::fs::remove_dir_all(&dir).ok();
        let lines: Vec<&str> = log.lines().collect();
        assert!(lines.len() == 2 && lines.iter().all(|l| l.contains(r#""step":"save account""#)));
        assert!(lines[0].contains("not readable") && lines[1].contains(r#""outcome":"ok""#));
        assert!(!log.contains("example.com") && !log.contains("made-up"));
    }

    /// As on Windows while another program has the file open, sharing reading and writing but not its removal.
    #[test]
    fn a_file_that_cannot_be_replaced_is_written_in_place() {
        let file = scratch("held_open");
        std::fs::write(&file, "old").unwrap();
        let refused = |_: &Path, _: &Path| Err(std::io::ErrorKind::PermissionDenied.into());
        let put = put_whole(&file, "new", refused);
        let text = std::fs::read_to_string(&file);
        let left = std::fs::read_dir(std::env::temp_dir()).unwrap().flatten();
        let left = left.filter(|entry| entry.path().with_extension("") == file.with_extension(""));
        let left: Vec<_> = left.map(|entry| entry.path()).collect();
        std::fs::remove_file(&file).ok();
        assert!(put.is_ok(), "{put:?}");
        assert_eq!(text.unwrap(), "new");
        assert_eq!(left, [file], "a copy was left");
    }

    #[test]
    fn short_arrays_read_as_before() {
        let empty: RemoteLink = serde_json::from_str("[]").unwrap();
        assert_eq!(empty, RemoteLink::default());
        let one: RemoteLink = serde_json::from_str(r#"["100.64.0.9"]"#).unwrap();
        assert_eq!(one.address, Some("100.64.0.9".parse().unwrap()));
        let store: AccountStore = serde_json::from_str("[null, {}, {}]").unwrap();
        assert!(store.locale().is_none() && store.remind_on_phone());
    }

    #[test]
    fn older_reader_reads_new_file() {
        // RefreshDevice and AccountStore's refresh list as 2.7.3 declares them.
        #[derive(Deserialize)]
        struct OldApp {
            #[allow(dead_code)]
            path: PathBuf,
            #[serde(default)]
            bundle_id: Option<String>,
            #[allow(dead_code)]
            scheduled_refresh: chrono::DateTime<Utc>,
        }
        #[derive(Deserialize)]
        struct OldDevice {
            udid: String,
            apps: Vec<OldApp>,
            #[allow(dead_code)]
            is_mac: bool,
        }
        #[derive(Deserialize)]
        struct OldStore {
            #[serde(default)]
            refreshes: HashMap<String, OldDevice>,
        }
        let mut store: AccountStore = serde_json::from_str(OLD_FILE).unwrap();
        store.remote_refresh = true;
        let mut device = store.get_refresh_device("U1").unwrap().clone();
        device.remote.address = Some("100.64.0.9".parse().unwrap());
        device.apps[0].resign_owed = true;
        store.refreshes.insert("U1".into(), device);
        let json = serde_json::to_string_pretty(&store).unwrap();

        let old: OldStore = serde_json::from_str(&json).unwrap();
        let old_device = &old.refreshes["U1"];
        assert_eq!(old_device.udid, "U1");
        assert_eq!(old_device.apps.len(), 1);
        assert_eq!(old_device.apps[0].bundle_id.as_deref(), Some("com.x"));
    }
}
