//! The install page's work: the app signed (with the Apple ID's certificate, ad hoc, or not at all), then installed
//! on the device or saved as a file, and kept for Auto Refresh when that was asked for. Also the Apple ID's teams and
//! its certificate as a .p12, for Settings.
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;

use rust_i18n::t;
use sidelight_core::developer::DeveloperSession;
use sidelight_core::developer::qh::teams::Team;
use sidelight_core::{AnisetteConfiguration, CertificateIdentity};
use sidelight_store::{AccountStore, GsaAccount, RefreshApp, RefreshDevice};
use sidelight_utils::{
    Bundle, Device, Package, PlistInfoTrait, Signer, SignerInstallMode, SignerMode, SignerOptions,
};

use crate::defaults::get_data_path;

/// Signed in to Apple's developer services as `account`.
async fn signed_in(account: &GsaAccount) -> Result<DeveloperSession, String> {
    let anisette = AnisetteConfiguration::default().set_configuration_path(get_data_path());
    let adsid = account.adsid().clone();
    DeveloperSession::new(adsid, account.xcode_gs_token().clone(), anisette)
        .await
        .map_err(|e| e.to_string())
}

/// The team to sign with: the one chosen in Settings, else Apple's first.
fn team_to_use<'a>(teams: &'a [Team], chosen: &'a String) -> Result<&'a String, String> {
    if teams.is_empty() {
        Err(t!("error_no_teams").to_string())
    } else if chosen.is_empty() {
        Ok(&teams[0].team_id)
    } else if teams.iter().any(|t| &t.team_id == chosen) {
        Ok(chosen)
    } else {
        Err(t!("error_team_gone", team = chosen).to_string())
    }
}

/// Signs, installs or saves the app, sending each step to `steps` as its words and how far it has got.
pub(crate) async fn run_installation(
    package: &Package,
    device: Option<&Device>,
    options: &SignerOptions,
    account: Option<&GsaAccount>,
    store: Option<&mut AccountStore>,
    steps: &Sender<(String, i32)>,
) -> Result<(), String> {
    let step = |key: &str, done: i32| {
        let _ = steps.send((t!(key).to_string(), done));
    };
    step("progress_preparing", 10);

    // An Apple TV is reached now, so its tunnel is opened in this install's own runtime, where it lasts.
    let reached = match device {
        Some(device) if options.install_mode == SignerInstallMode::Install => {
            Some(reach_apple_tv(device).await?)
        }
        _ => device.cloned(),
    };
    let device = reached.as_ref();
    // A phone on Wi-Fi is kept awake to the end: locked there, it dozes, closing every connection.
    let _awake = match device {
        Some(device) => Some(device.kept_awake().await.map_err(|e| e.to_string())?),
        None => None,
    };

    let (app, options) = match options.mode {
        SignerMode::Pem => {
            let account = account.ok_or_else(|| t!("error_sign_in_first").to_string())?;
            sign_with_apple_id(package, device, options, account, steps).await?
        }
        SignerMode::Adhoc => {
            step("progress_extracting", 50);
            let mut signer = Signer::new(None, options.clone());
            let app = package.get_package_bundle().map_err(|e| e.to_string())?;
            step("progress_signing", 70);
            signer
                .modify_bundle(&app, &None)
                .await
                .map_err(|e| e.to_string())?;
            signer.sign_bundle(&app).await.map_err(|e| e.to_string())?;
            (app, signer.options)
        }
        _ => {
            step("progress_extracting", 50);
            let app = package.get_package_bundle().map_err(|e| e.to_string())?;
            (app, options.clone())
        }
    };

    match options.install_mode {
        SignerInstallMode::Install => {
            let device = device.ok_or_else(|| t!("error_no_device").to_string())?;
            install(&app, device, &options, steps).await?;
        }
        SignerInstallMode::Export => {
            step("progress_exporting", 90);
            let file = package
                .get_archive_based_on_path(&app.bundle_dir())
                .map_err(|e| e.to_string())?;
            save_as(&file, t!("dialog_save_package"), "package.ipa").await?;
        }
    }

    if options.refresh && options.mode == SignerMode::Pem {
        step("progress_saving", 75);
        keep_for_auto_refresh(&app, device, account, store).await?;
    }

    step("progress_finished", 100);
    Ok(())
}

/// `device` ready to install to: an Apple TV is reached over the network first (`apple_tv.rs`).
pub(crate) async fn reach_apple_tv(device: &Device) -> Result<Device, String> {
    sidelight_utils::apple_tv::ready(&get_data_path(), device)
        .await
        .map_err(|e| {
            log::warn!("{} not reached: {e}", device.name);
            t!("error_apple_tv_away", tv = device.name).to_string()
        })
}

/// Signs with the Apple ID's certificate: the device registered with the team, the app's IDs and profiles made.
async fn sign_with_apple_id(
    package: &Package,
    device: Option<&Device>,
    options: &SignerOptions,
    account: &GsaAccount,
    steps: &Sender<(String, i32)>,
) -> Result<(Bundle, SignerOptions), String> {
    let step = |words: String, done: i32| {
        let _ = steps.send((words, done));
    };
    step(t!("progress_account").to_string(), 20);
    let session = signed_in(account).await?;
    let teams = session.qh_list_teams().await.map_err(|e| e.to_string())?;
    let team = team_to_use(&teams.teams, account.team_id())?;

    // A question shows over the window, and its words on the progress page meanwhile.
    let show = |words: String| step(words, 20);
    let mut asked = crate::certificate_reset::Asked::showing(&show);
    let data = get_data_path();
    let identity =
        CertificateIdentity::new_with_session(&session, data, None, team, false, &mut asked).await;
    let identity = identity.map_err(|e| match asked.cancelled {
        true => t!("error_install_cancelled").to_string(),
        false => e.to_string(),
    })?;

    step(t!("progress_device").to_string(), 30);
    if let Some(device) = device {
        session
            .qh_ensure_device(team, &device.name, &device.udid, device.platform())
            .await
            .map_err(|e| e.to_string())?;
    }

    step(t!("progress_extracting").to_string(), 50);
    let mut signer = Signer::new(Some(identity), options.clone());
    let app = package.get_package_bundle().map_err(|e| e.to_string())?;

    step(t!("progress_signing").to_string(), 70);
    signer
        .modify_bundle(&app, &Some(team.clone()))
        .await
        .map_err(|e| e.to_string())?;
    // Installed before from another Apple ID: its keychain group is kept, if the person agrees.
    if let Some(device) = device
        && let Some(other) = signer.keep_installed_keychain(&app, device, team).await
    {
        let question = t!("other_id_message", device = device.name, team = other);
        if !crate::certificate_reset::ask(&t!("other_id_title"), &question) {
            return Err(t!("error_install_cancelled").to_string());
        }
    }
    signer
        .register_bundle(&app, &session, team, false)
        .await
        .map_err(|e| e.to_string())?;
    signer.sign_bundle(&app).await.map_err(|e| e.to_string())?;
    Ok((app, signer.options))
}

/// Puts the signed app on the device: a phone or tablet gets only what changed since this computer last sent it
/// (all of it the first time), and a pairing file when the app takes one; the Mac installs it as its own app.
async fn install(
    app: &Bundle,
    device: &Device,
    options: &SignerOptions,
    steps: &Sender<(String, i32)>,
) -> Result<(), String> {
    let installing = t!("progress_installing_step").to_string();
    if device.is_mac {
        let _ = steps.send((installing, 90));
        return sidelight_utils::install_app_mac(&app.bundle_dir())
            .await
            .map_err(|e| e.to_string());
    }

    let _ = steps.send((t!("progress_sending").to_string(), 70));
    let sent = steps.clone();
    // How much the device has taken, out of 100: the bar's last fifth.
    let taken = move |percent: i32| {
        let _ = sent.send((installing.clone(), 70 + percent / 5));
        Box::pin(async {})
    };
    let records = crate::defaults::get_update_records_path();
    device
        .install_app_update(&app.bundle_dir(), &records, true, None, taken)
        .await
        .map_err(|e| format!("Install error: {e}"))?;

    if options.app.supports_pairing_file()
        && let (Some(bundle_id), Some(place)) =
            (&options.custom_identifier, options.app.pairing_file_path())
    {
        crate::remote::setup::send_pairing_file(device, bundle_id.clone(), place.to_string()).await;
    }
    Ok(())
}

/// Keeps a copy of the signed app in the data folder's `refresh_store`, and the app on the device's list for Auto
/// Refresh. A copy kept for an earlier install of the same app goes.
async fn keep_for_auto_refresh(
    app: &Bundle,
    device: Option<&Device>,
    account: Option<&GsaAccount>,
    store: Option<&mut AccountStore>,
) -> Result<(), String> {
    let kept_apps = get_data_path().join("refresh_store");
    tokio::fs::create_dir_all(&kept_apps)
        .await
        .map_err(|e| e.to_string())?;
    let copy = kept_apps.join(unique_name(&app.bundle_dir()));
    sidelight_utils::copy_dir_recursively(&app.bundle_dir(), &copy)
        .await
        .map_err(|e| e.to_string())?;

    let (Some(device), Some(account), Some(store)) = (device, account, store) else {
        return Ok(());
    };
    // As saved now, so a switch turned in Settings during the install stays as it was set.
    if let Ok(saved) = AccountStore::load_sync(&store.path()) {
        *store = saved;
    }
    let Ok(scheduled_refresh) = crate::refresh::refresh_time(&copy) else {
        return Ok(());
    };
    let kept = RefreshApp {
        name: app.get_name(),
        bundle_id: app.get_bundle_identifier(),
        path: copy.clone(),
        scheduled_refresh,
        resign_owed: false,
    };
    let mut phone = store
        .get_refresh_device(&device.udid)
        .cloned()
        .unwrap_or_else(|| RefreshDevice {
            udid: device.udid.clone(),
            name: device.name.clone(),
            account: account.email().clone(),
            apps: Vec::new(),
            is_mac: device.is_mac,
            remote: Default::default(),
            apple_tv: device.apple_tv,
        });
    // Apple's block on the phone's Apple ID: its apps can only be renewed with the one that just installed here.
    if phone.account != *account.email() && store.signing_blocked(&phone.account) {
        phone.account = account.email().clone();
    }
    let earlier = match phone
        .apps
        .iter_mut()
        .find(|a| a.bundle_id == kept.bundle_id)
    {
        Some(same) => Some(std::mem::replace(same, kept).path),
        None => {
            phone.apps.push(kept);
            None
        }
    };
    store
        .add_or_update_refresh_device_sync(phone)
        .map_err(|e| e.to_string())?;
    crate::remote::setup::pair_in_background(device.clone());
    crate::startup::switch_on_for_auto_refresh(&get_data_path());

    if let Some(earlier) = earlier.filter(|old| *old != copy && old.starts_with(&kept_apps)) {
        tokio::fs::remove_dir_all(earlier).await.ok();
    }
    Ok(())
}

/// The app folder's name with a new UUID before its extension: `Game-<uuid>.app`.
fn unique_name(app: &Path) -> String {
    let name = app.file_name().unwrap().to_string_lossy();
    let uuid = uuid::Uuid::new_v4();
    match name.rsplit_once('.') {
        Some((stem, extension)) => format!("{stem}-{uuid}.{extension}"),
        None => format!("{name}-{uuid}"),
    }
}

/// Asks where to save `file` (offering its own name, else `fallback`) and copies it there; nothing if cancelled.
async fn save_as(file: &Path, title: impl Into<String>, fallback: &str) -> Result<(), String> {
    let name = file
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(fallback);
    let chosen = rfd::AsyncFileDialog::new()
        .set_title(title)
        .set_file_name(name)
        .save_file()
        .await;
    if let Some(chosen) = chosen {
        tokio::fs::copy(file, chosen.path())
            .await
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Settings' Export P12: the Apple ID's certificate and key as `<team>_certificate.p12` in the data folder, then
/// saved where the person chooses.
pub(crate) async fn export_certificate(account: GsaAccount) -> Result<(), String> {
    let session = signed_in(&account).await?;
    let teams = session.qh_list_teams().await.map_err(|e| e.to_string())?;
    let team = team_to_use(&teams.teams, account.team_id())?;
    let mut asked = crate::certificate_reset::Asked::default();
    let identity = CertificateIdentity::new_with_session(
        &session,
        get_data_path(),
        None,
        team,
        true,
        &mut asked,
    )
    .await
    .map_err(|e| e.to_string())?;
    let p12 = identity.p12_data.ok_or("Missing p12 data")?;
    let file: PathBuf = get_data_path().join(format!("{team}_certificate.p12"));
    tokio::fs::write(&file, p12)
        .await
        .map_err(|e| e.to_string())?;
    save_as(&file, t!("dialog_save_certificate"), "certificate.p12").await
}

/// The Apple ID's teams, for Settings' team menu.
pub(crate) async fn fetch_teams(
    account: &GsaAccount,
) -> Result<Vec<crate::screen::settings::Team>, String> {
    let session = signed_in(account).await?;
    let teams = session.qh_list_teams().await.map_err(|e| e.to_string())?;
    let teams = teams
        .teams
        .into_iter()
        .map(|team| crate::screen::settings::Team {
            name: team.name,
            id: team.team_id,
        });
    Ok(teams.collect())
}
