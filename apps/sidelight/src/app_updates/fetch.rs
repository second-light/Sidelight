//! A new file downloaded and checked: the followed app's, made for its kind of device, and newer than the copy there.

use std::path::{Path, PathBuf};

use sidelight_store::{AppVersion, FollowedApp, Waiting};
use sidelight_utils::github_releases::{Asset, GhRelease, Verdict, judge};
use sidelight_utils::{Package, PlistInfoTrait};

use super::check::Refused;

/// Downloads `asset` into the downloads folder (unless kept already) and checks it against `app`.
pub(crate) async fn fetch(
    app: &FollowedApp,
    release: &GhRelease,
    asset: &Asset,
) -> Result<Option<Waiting>, Refused> {
    let into = super::downloads_folder();
    fetch_into(app, release, asset, &into, &super::list_path(), super::room).await
}

/// `fetch`, with its folders and the room reader given.
pub(crate) async fn fetch_into(
    app: &FollowedApp,
    release: &GhRelease,
    asset: &Asset,
    into: &Path,
    list: &Path,
    room: impl Fn() -> Option<u64>,
) -> Result<Option<Waiting>, Refused> {
    let ending = asset
        .name
        .rsplit('.')
        .next()
        .unwrap_or("ipa")
        .to_lowercase();
    let kept = super::kept_as(into, &asset.file, &ending);
    let needed = asset.file.size.saturating_mul(2);
    if !kept.exists() && room().is_some_and(|free| free < needed) {
        return Err(Refused::Room);
    }
    let file = super::fetch(&asset.file, &ending, into, |_| true)
        .await
        .map_err(Refused::Download)?;
    let checked = check(&file, app);
    match &checked {
        Ok(Some(version)) => log::info!("{} {} downloaded and checked", app.name, version.short),
        Ok(None) => log::info!(
            "{}'s {} is no newer than the copy there: left",
            app.name,
            release.tag
        ),
        Err(why) => log::warn!("{}'s {} refused: {why:?}", app.name, release.tag),
    }
    let Ok(Some(version)) = checked else {
        super::let_go_in(list, &file);
        return checked.map(|_| None);
    };
    Ok(Some(Waiting {
        file,
        sha256: super::hex(&asset.file.sha256),
        tag: release.tag.clone(),
        date: release.published.clone(),
        version,
    }))
}

/// Opens `file` as an app: the followed one, for its kind of device; its version if it's to be installed.
fn check(file: &PathBuf, app: &FollowedApp) -> Result<Option<AppVersion>, Refused> {
    let package = Package::new(file.clone()).map_err(|e| Refused::Download(e.to_string()))?;
    if package.get_bundle_identifier().as_deref() != Some(app.original_id.as_str()) {
        return Err(Refused::OtherApp);
    }
    if package.for_apple_tv() != app.apple_tv {
        return Err(Refused::OtherDevice);
    }
    let version = AppVersion {
        short: package.get_version().unwrap_or_default(),
        build: package.info_string("CFBundleVersion").unwrap_or_default(),
    };
    Ok(match judge(&app.installed, &version, app.use_tests) {
        Verdict::Install => Some(version),
        Verdict::Leave => None,
    })
}

/// Downloads cut off when Sidelight last stopped.
pub(crate) fn clear_parts(into: &Path) {
    let Ok(entries) = std::fs::read_dir(into) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.path().extension().is_some_and(|e| e == "part") {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_updates::check::tests::{followed, scratch};
    use sidelight_store::AppUpdates;
    use sidelight_utils::self_update::Download;

    /// A made-up app file: its bundle ID, versions, and what it's made for.
    fn app_file(id: &str, short: &str, build: &str, tv: bool) -> Vec<u8> {
        let platform = if tv { "appletvos" } else { "iphoneos" };
        let family = if tv { 3 } else { 1 };
        let plist = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict>
            <key>CFBundleIdentifier</key><string>{id}</string>
            <key>CFBundleShortVersionString</key><string>{short}</string>
            <key>CFBundleVersion</key><string>{build}</string>
            <key>DTPlatformName</key><string>{platform}</string>
            <key>UIDeviceFamily</key><array><integer>{family}</integer></array></dict></plist>"#
        );
        crate::phone_install::files::tests::zip_of(&[(
            "Payload/Tiny.app/Info.plist",
            plist.as_bytes(),
        )])
    }

    struct Case {
        dir: PathBuf,
        list: PathBuf,
        into: PathBuf,
        release: GhRelease,
        asset: Asset,
    }

    /// `bytes` as release 1.1's file, already downloaded (named by its checksum), with `apps` followed.
    fn case(name: &str, bytes: Vec<u8>, apps: Vec<FollowedApp>) -> Case {
        let dir = scratch(name);
        let (list, into) = (dir.join("app_updates.json"), dir.join("downloads"));
        std::fs::create_dir_all(&into).unwrap();
        AppUpdates::change(&list, |l| l.apps = apps).unwrap();
        let sha = sidelight_utils::self_update::checksum(&mut bytes.as_slice()).unwrap();
        let asset = Asset {
            name: "Tiny.ipa".into(),
            file: Download {
                url: "https://github.com/o/n/releases/download/1.1/Tiny.ipa".into(),
                size: bytes.len() as u64,
                sha256: sha,
            },
        };
        std::fs::write(
            crate::app_updates::kept_as(&into, &asset.file, "ipa"),
            bytes,
        )
        .unwrap();
        let release = GhRelease {
            tag: "1.1".into(),
            published: "2026-12-16".into(),
            test: false,
            apps: vec![asset.clone()],
            unchecked: Vec::new(),
        };
        Case {
            dir,
            list,
            into,
            release,
            asset,
        }
    }

    fn tiny(installed: &str) -> FollowedApp {
        let mut app = followed("a", "U1");
        app.installed = AppVersion {
            short: installed.into(),
            build: "1".into(),
        };
        app
    }

    fn run<F: std::future::Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(f)
    }

    fn fetched(c: &Case, app: &FollowedApp, room: Option<u64>) -> Result<Option<Waiting>, Refused> {
        run(fetch_into(
            app,
            &c.release,
            &c.asset,
            &c.into,
            &c.list,
            || room,
        ))
    }

    #[test]
    fn other_bundle_id_refused() {
        let app = tiny("1.0");
        let c = case(
            "other-id",
            app_file("com.example.other", "1.1", "1", false),
            vec![app.clone()],
        );
        assert_eq!(fetched(&c, &app, None), Err(Refused::OtherApp));
        assert_eq!(
            std::fs::read_dir(&c.into).unwrap().count(),
            0,
            "the refused file goes"
        );
        let _ = std::fs::remove_dir_all(&c.dir);
    }

    #[test]
    fn iphone_file_for_apple_tv_refused() {
        let mut app = tiny("1.0");
        app.apple_tv = true;
        let c = case(
            "tv",
            app_file("com.example.tiny", "1.1", "1", false),
            vec![app.clone()],
        );
        assert_eq!(fetched(&c, &app, None), Err(Refused::OtherDevice));
        let app = tiny("1.0");
        let c = case(
            "phone",
            app_file("com.example.tiny", "1.1", "1", true),
            vec![app.clone()],
        );
        assert_eq!(fetched(&c, &app, None), Err(Refused::OtherDevice));
        let _ = std::fs::remove_dir_all(&c.dir);
    }

    #[test]
    fn older_left_quietly() {
        let app = tiny("1.2");
        let c = case(
            "older",
            app_file("com.example.tiny", "1.1", "1", false),
            vec![app.clone()],
        );
        assert_eq!(fetched(&c, &app, None), Ok(None));
        assert_eq!(std::fs::read_dir(&c.into).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&c.dir);
    }

    #[test]
    fn same_version_with_tests_waits_to_install() {
        let mut app = tiny("1.1");
        let c = case(
            "same",
            app_file("com.example.tiny", "1.1", "1", false),
            vec![app.clone()],
        );
        app.use_tests = true;
        let waiting = fetched(&c, &app, None).unwrap().unwrap();
        assert_eq!(
            (waiting.tag.as_str(), waiting.version.short.as_str()),
            ("1.1", "1.1")
        );
        assert!(waiting.file.exists());
        let _ = std::fs::remove_dir_all(&c.dir);
    }

    #[test]
    fn shared_download_for_two_devices() {
        let (a, mut b) = (tiny("1.0"), tiny("1.0"));
        (b.id, b.udid) = ("b".into(), "U2".into());
        let c = case(
            "shared",
            app_file("com.example.tiny", "1.1", "1", false),
            vec![a.clone(), b.clone()],
        );
        let first = fetched(&c, &a, None).unwrap().unwrap();
        let second = fetched(&c, &b, None).unwrap().unwrap();
        assert_eq!(first.file, second.file);
        AppUpdates::change(&c.list, |l| {
            l.apps[0].waiting = Some(first.clone());
            l.apps[1].waiting = Some(second.clone());
        })
        .unwrap();
        AppUpdates::change(&c.list, |l| l.apps[0].waiting = None).unwrap();
        crate::app_updates::let_go_in(&c.list, &first.file);
        assert!(first.file.exists(), "the iPad still waits on it");
        AppUpdates::change(&c.list, |l| l.apps[1].waiting = None).unwrap();
        crate::app_updates::let_go_in(&c.list, &first.file);
        assert!(!first.file.exists());
        let _ = std::fs::remove_dir_all(&c.dir);
    }

    #[test]
    fn part_files_removed_at_start() {
        let dir = scratch("parts");
        std::fs::write(dir.join("ab.part"), b"half").unwrap();
        std::fs::write(dir.join("cd.ipa"), b"whole").unwrap();
        clear_parts(&dir);
        assert!(!dir.join("ab.part").exists() && dir.join("cd.ipa").exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn no_room_waits() {
        let app = tiny("1.0");
        let c = case(
            "room",
            app_file("com.example.tiny", "1.1", "1", false),
            vec![app.clone()],
        );
        std::fs::remove_dir_all(&c.into).unwrap(); // not downloaded yet
        assert_eq!(fetched(&c, &app, Some(10)), Err(Refused::Room));
        let _ = std::fs::remove_dir_all(&c.dir);
    }
}
