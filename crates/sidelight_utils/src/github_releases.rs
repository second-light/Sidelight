//! An app's releases on GitHub, for apps that update from GitHub: the page a link names, its release list, the
//! file to take and whether its version is newer. Downloads use `self_update`'s client, download and checksum.

use std::cmp::Ordering;

use crate::self_update::Download;
pub use sidelight_store::AppVersion;

/// A believable size for an app file.
const SIZES: std::ops::RangeInclusive<u64> = 1_000..=20_000_000_000;

/// A GitHub page, `owner/name`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub owner: String,
    pub name: String,
}

impl Page {
    pub fn path(&self) -> String {
        format!("{}/{}", self.owner, self.name)
    }

    /// Every app file of this page's releases is under this address.
    pub fn downloads(&self) -> String {
        format!("https://github.com/{}/releases/download/", self.path())
    }
}

/// The page a typed link names: `github.com/<owner>/<name>` with anything after it, with or without `https://` and
/// `www.`, or `<owner>/<name>` alone.
pub fn page_from_link(typed: &str) -> Option<Page> {
    let typed = typed.trim();
    let bare = ["https://", "http://"]
        .iter()
        .find_map(|scheme| typed.strip_prefix(scheme))
        .unwrap_or(typed);
    let bare = bare.strip_prefix("www.").unwrap_or(bare);
    let (owner, name) = match bare.strip_prefix("github.com/") {
        Some(path) => {
            let (owner, rest) = path.split_once('/')?;
            // Anything after the name (`/releases`, a tag) is ignored.
            (owner, rest.split_once('/').map_or(rest, |(name, _)| name))
        }
        None => bare.split_once('/')?,
    };
    let name = name.strip_suffix(".git").unwrap_or(name);
    let owner_ok = (1..=39).contains(&owner.len())
        && owner.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    let name_ok = (1..=100).contains(&name.len())
        && name != "."
        && name != ".."
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c));
    (owner_ok && name_ok).then(|| Page {
        owner: owner.into(),
        name: name.into(),
    })
}

/// An app file of a release.
#[derive(Debug, Clone, PartialEq)]
pub struct Asset {
    pub name: String,
    pub file: Download,
}

/// One release, as GitHub lists it (newest first).
#[derive(Debug, Clone, PartialEq)]
pub struct GhRelease {
    pub tag: String,
    /// The day it was put out, as GitHub gives it (year-month-day).
    pub published: String,
    /// A test release (GitHub's `prerelease`).
    pub test: bool,
    /// Its app files with a checksum, in GitHub's order.
    pub apps: Vec<Asset>,
    /// Its app files without a checksum (uploaded before mid-2025): never downloaded.
    pub unchecked: Vec<String>,
}

/// Why a page couldn't be read; the window has its own words for each.
#[derive(Debug, thiserror::Error)]
pub enum ReadError {
    #[error("not a GitHub page")]
    NotGitHub,
    #[error("the page doesn't exist or is private")]
    NotFound,
    #[error("GitHub's limit was reached")]
    Limit { until: std::time::SystemTime },
    #[error("GitHub couldn't be reached: {0}")]
    Unreachable(String),
    #[error("GitHub's answer couldn't be read: {0}")]
    Unreadable(String),
    #[error("no .ipa or .tipa in its releases")]
    NoApp,
    #[error("its newest app file has no checksum")]
    NoChecksum,
}

fn is_app_file(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".ipa") || lower.ends_with(".tipa")
}

/// GitHub's release list (`/repos/<owner>/<name>/releases`), keeping only app files under `downloads`.
pub fn read_releases(answer: &[u8], downloads: &str) -> Result<Vec<GhRelease>, ReadError> {
    let unreadable = |why: &str| ReadError::Unreadable(why.into());
    let list: serde_json::Value =
        serde_json::from_slice(answer).map_err(|_| unreadable("not JSON"))?;
    let list = list
        .as_array()
        .ok_or(unreadable("not a list of releases"))?;
    let mut releases = Vec::new();
    for release in list.iter().filter(|r| r["draft"].as_bool() != Some(true)) {
        let tag = release["tag_name"]
            .as_str()
            .ok_or(unreadable("a release without a tag"))?;
        let published = release["published_at"].as_str().unwrap_or_default();
        let mut found = GhRelease {
            tag: tag.into(),
            published: published.get(..10).unwrap_or_default().into(),
            test: release["prerelease"].as_bool() == Some(true),
            apps: Vec::new(),
            unchecked: Vec::new(),
        };
        for asset in release["assets"].as_array().into_iter().flatten() {
            let name = asset["name"].as_str().unwrap_or_default();
            let url = asset["browser_download_url"].as_str().unwrap_or_default();
            let size = asset["size"].as_u64().unwrap_or_default();
            let on_page = url
                .get(..downloads.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(downloads))
                && !url.contains("..");
            if !is_app_file(name) || !on_page || !SIZES.contains(&size) {
                continue;
            }
            let sha256 = asset["digest"]
                .as_str()
                .and_then(|d| d.strip_prefix("sha256:"))
                .and_then(|hex| <[u8; 32]>::try_from(hex::decode(hex).ok()?).ok());
            match sha256 {
                Some(sha256) => found.apps.push(Asset {
                    name: name.into(),
                    file: Download {
                        url: url.into(),
                        size,
                        sha256,
                    },
                }),
                None => found.unchecked.push(name.into()),
            }
        }
        releases.push(found);
    }
    Ok(releases)
}

/// A file name's shape, the same across versions: its letters only, case ignored, then its ending
/// (`Delta_1_6.ipa` and `Delta_1_7.ipa` match, `LiveContainer+SideStore.ipa` and `LiveContainer.ipa` don't).
pub fn shape(file_name: &str) -> String {
    let (stem, ending) = file_name.rsplit_once('.').unwrap_or((file_name, ""));
    let letters: String = stem.chars().filter(|c| c.is_alphabetic()).collect();
    format!("{}.{}", letters.to_lowercase(), ending.to_lowercase())
}

/// A release as the window shows it: its tag, with the page's name in front when the tag lacks it.
pub fn release_title(page_name: &str, tag: &str) -> String {
    match tag.to_lowercase().contains(&page_name.to_lowercase()) {
        true => tag.into(),
        false => format!("{page_name} {tag}"),
    }
}

/// A file meant for an Apple TV, going by its name (the download is checked inside after).
pub fn fits_apple_tv(file_name: &str) -> bool {
    let lower = file_name.to_lowercase();
    lower.ends_with(".tipa") || lower.contains("tv")
}

/// The file chosen first in the box: the first that fits the device, else the first.
pub fn first_choice(apps: &[Asset], apple_tv: bool) -> usize {
    apps.iter()
        .position(|a| fits_apple_tv(&a.name) == apple_tv)
        .unwrap_or(0)
}

fn has_app(release: &GhRelease) -> bool {
    !release.apps.is_empty() || !release.unchecked.is_empty()
}

/// The release the Install from GitHub box offers.
#[derive(Debug)]
pub struct Offer<'a> {
    pub release: &'a GhRelease,
    /// The page puts its app out only as test versions.
    pub tests_only: bool,
    /// A test release newer than the full one offered, with an app.
    pub newer_test: Option<&'a GhRelease>,
}

/// The newest release with an app (test ones only with `use_tests`, or when there's nothing else).
pub fn offer(releases: &[GhRelease], use_tests: bool) -> Option<Offer<'_>> {
    let with_app = |tests: bool| {
        releases
            .iter()
            .position(|r| has_app(r) && (tests || !r.test))
    };
    match with_app(use_tests) {
        Some(at) => Some(Offer {
            release: &releases[at],
            tests_only: false,
            newer_test: releases[..at].iter().find(|r| r.test && has_app(r)),
        }),
        None => with_app(true).map(|at| Offer {
            release: &releases[at],
            tests_only: true,
            newer_test: None,
        }),
    }
}

/// Where a followed app's file is in a page's releases.
#[derive(Debug)]
pub enum Followed<'a> {
    File(&'a GhRelease, &'a Asset),
    /// Its file there has no checksum: never downloaded.
    Unchecked(&'a GhRelease),
    /// The newest release with an app has no file of its shape.
    NoShape(&'a GhRelease),
    /// None of the releases read has an app.
    NoApp,
}

/// The followed app's file: in the newest release with an app (test ones only with `use_tests`), the first file of
/// its shape.
pub fn followed_file<'a>(
    releases: &'a [GhRelease],
    use_tests: bool,
    shape_of: &str,
) -> Followed<'a> {
    let Some(release) = releases
        .iter()
        .find(|r| has_app(r) && (use_tests || !r.test))
    else {
        return Followed::NoApp;
    };
    if let Some(asset) = release.apps.iter().find(|a| shape(&a.name) == shape_of) {
        return Followed::File(release, asset);
    }
    match release.unchecked.iter().any(|name| shape(name) == shape_of) {
        true => Followed::Unchecked(release),
        false => Followed::NoShape(release),
    }
}

/// Whether a downloaded version goes on the device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Install,
    Leave,
}

/// The runs of digits in a version, letters ignored ("3.8.0-beta2" is 3, 8, 0, 2).
fn numbers(version: &str) -> Vec<u64> {
    version
        .split(|c: char| !c.is_ascii_digit())
        .filter_map(|run| run.parse().ok())
        .collect()
}

/// Compares two lists of numbers one by one, a missing one counting 0.
fn compare(a: &[u64], b: &[u64]) -> Ordering {
    (0..a.len().max(b.len()))
        .map(|i| a.get(i).unwrap_or(&0).cmp(b.get(i).unwrap_or(&0)))
        .find(|o| o.is_ne())
        .unwrap_or(Ordering::Equal)
}

/// Newer installs; the same installs only with test versions on (a test build keeps its number); older never.
pub fn judge(installed: &AppVersion, offered: &AppVersion, use_tests: bool) -> Verdict {
    let order = compare(&numbers(&offered.short), &numbers(&installed.short))
        .then_with(|| compare(&numbers(&offered.build), &numbers(&installed.build)));
    match order {
        Ordering::Greater => Verdict::Install,
        Ordering::Equal if use_tests => Verdict::Install,
        _ => Verdict::Leave,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    const DOWNLOADS: &str = "https://github.com/o/n/releases/download/";

    fn asset(name: &str, size: u64, digest: bool) -> Value {
        let mut a = json!({
            "name": name,
            "size": size,
            "browser_download_url": format!("{DOWNLOADS}v/{name}"),
        });
        if digest {
            a["digest"] = json!(format!("sha256:{}", "ab".repeat(32)));
        }
        a
    }

    fn release(tag: &str, test: bool, assets: Vec<Value>) -> Value {
        json!({ "tag_name": tag, "prerelease": test, "draft": false,
                "published_at": "2026-12-14T03:00:00Z", "assets": assets })
    }

    fn read(list: Vec<Value>) -> Vec<GhRelease> {
        read_releases(&serde_json::to_vec(&list).unwrap(), DOWNLOADS).unwrap()
    }

    #[test]
    fn links_taken() {
        for typed in [
            "https://github.com/LiveContainer/LiveContainer",
            "github.com/o/n/releases/tag/v1",
            "www.github.com/o/n.git",
            "o/n",
            "https://github.com/o/n/releases/latest",
            "  https://github.com/o/n/ ",
            "http://www.github.com/o/n",
        ] {
            assert!(page_from_link(typed).is_some(), "{typed}");
        }
        let page = page_from_link("github.com/LiveContainer/LiveContainer.git").unwrap();
        assert_eq!(page.path(), "LiveContainer/LiveContainer");
        assert_eq!(
            page.downloads(),
            "https://github.com/LiveContainer/LiveContainer/releases/download/"
        );
    }

    #[test]
    fn links_refused() {
        for typed in [
            "https://example.com/my-app",
            "https://github.com/o",
            "https://gitlab.com/o/n",
            "o n/x",
            "o/n/x",
            "https://github.com/o/n%2F..",
            "https://github.com/../n",
            "",
            "github.com/o/n?x",
        ] {
            assert!(page_from_link(typed).is_none(), "{typed}");
        }
    }

    #[test]
    fn app_files_read() {
        let list = read(vec![
            release(
                "3.8.0",
                false,
                vec![
                    asset("LiveContainer.ipa", 30_000_000, true),
                    asset("LiveContainer+SideStore.ipa", 35_000_000, true),
                    asset("Source.zip", 1_000_000, true),
                    asset("Mac.dmg", 1_000_000, true),
                ],
            ),
            release("nightly", true, vec![asset("LC.IPA", 30_000_000, true)]),
            release("old", false, vec![asset("Old.ipa", 30_000_000, false)]),
        ]);
        let names: Vec<_> = list[0].apps.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["LiveContainer.ipa", "LiveContainer+SideStore.ipa"]);
        assert_eq!(list[0].published, "2026-12-14");
        assert_eq!(list[0].apps[0].file.sha256, [0xab; 32]);
        assert!(!list[0].test && list[1].test);
        assert_eq!(list[1].apps[0].name, "LC.IPA");
        assert!(list[2].apps.is_empty());
        assert_eq!(list[2].unchecked, ["Old.ipa"]);
    }

    #[test]
    fn drafts_skipped() {
        let mut draft = release("next", false, vec![asset("A.ipa", 30_000_000, true)]);
        draft["draft"] = json!(true);
        assert!(read(vec![draft]).is_empty());
    }

    #[test]
    fn files_outside_the_page_or_unbelievable_are_ignored() {
        let mut elsewhere = asset("A.ipa", 30_000_000, true);
        elsewhere["browser_download_url"] = json!("https://example.com/A.ipa");
        let mut climbing = asset("B.ipa", 30_000_000, true);
        climbing["browser_download_url"] = json!(format!("{DOWNLOADS}../x/B.ipa"));
        let list = read(vec![release(
            "1",
            false,
            vec![
                elsewhere,
                climbing,
                asset("Empty.ipa", 0, true),
                asset("Huge.ipa", 30_000_000_000, true),
            ],
        )]);
        assert!(list[0].apps.is_empty() && list[0].unchecked.is_empty());
    }

    #[test]
    fn an_answer_that_isnt_a_list_is_unreadable() {
        assert!(matches!(
            read_releases(b"{\"message\":\"x\"}", DOWNLOADS),
            Err(ReadError::Unreadable(_))
        ));
    }

    /// Provenance's real list, shortened: test builds first, its last full release last.
    fn provenance() -> Vec<GhRelease> {
        read(vec![
            release(
                "alpha",
                true,
                vec![
                    asset("Provenance-iOS-NoExtensions.ipa", 1_000_000_000, true),
                    asset("Provenance-iOS.ipa", 1_076_407_494, true),
                    asset("Provenance-tvOS.ipa", 781_548_550, true),
                ],
            ),
            release("ppsspp-engine-1", false, vec![]),
            release("ppsspp-engine-2", false, vec![]),
            release(
                "3.3.1",
                true,
                vec![asset("Provenance.ipa", 1_000_000_000, true)],
            ),
            release(
                "3.3.0",
                false,
                vec![
                    asset("Provenance-3.3.0-iOS.ipa", 1_076_407_494, true),
                    asset("Provenance-3.3.0-tvOS.ipa", 781_548_550, true),
                ],
            ),
        ])
    }

    #[test]
    fn shapes_match_across_versions() {
        assert_eq!(shape("Delta_1_6.ipa"), shape("Delta_1_7.ipa"));
        assert_eq!(
            shape("Provenance-3.3.0-iOS.ipa"),
            shape("Provenance-iOS.ipa")
        );
        assert_ne!(
            shape("LiveContainer.ipa"),
            shape("LiveContainer+SideStore.ipa")
        );
        assert_eq!(shape("App.IPA"), shape("app.ipa"));
        assert_ne!(shape("x.tipa"), shape("x.ipa"));
    }

    #[test]
    fn titles() {
        assert_eq!(release_title("Provenance", "alpha"), "Provenance alpha");
        assert_eq!(
            release_title("LiveContainer", "3.8.0"),
            "LiveContainer 3.8.0"
        );
        assert_eq!(
            release_title("SideStore", "SideStore-0.7.0"),
            "SideStore-0.7.0"
        );
    }

    #[test]
    fn provenance_offers_its_last_full_release() {
        let list = provenance();
        let o = offer(&list, false).unwrap();
        assert_eq!((o.release.tag.as_str(), o.tests_only), ("3.3.0", false));
        assert_eq!(o.newer_test.unwrap().tag, "alpha");
        let o = offer(&list, true).unwrap();
        assert_eq!(o.release.tag, "alpha");
        assert!(o.newer_test.is_none());
    }

    #[test]
    fn a_test_only_page_offers_its_tests() {
        let list = read(vec![release(
            "nightly",
            true,
            vec![
                asset("PixelArcade-iOS.ipa", 48_200_000, true),
                asset("PixelArcade-tvOS.ipa", 41_700_000, true),
            ],
        )]);
        let o = offer(&list, false).unwrap();
        assert_eq!((o.release.tag.as_str(), o.tests_only), ("nightly", true));
        assert!(o.newer_test.is_none());
    }

    #[test]
    fn no_app_anywhere() {
        let list = read(vec![
            release("v1", false, vec![]),
            release("v0", false, vec![]),
        ]);
        assert!(offer(&list, true).is_none());
        assert!(matches!(
            followed_file(&list, true, &shape("A.ipa")),
            Followed::NoApp
        ));
    }

    #[test]
    fn the_followed_file_is_found_by_shape() {
        let list = provenance();
        let ios = shape("Provenance-iOS.ipa");
        let Followed::File(r, a) = followed_file(&list, false, &ios) else {
            panic!()
        };
        assert_eq!(
            (r.tag.as_str(), a.name.as_str()),
            ("3.3.0", "Provenance-3.3.0-iOS.ipa")
        );
        let Followed::File(r, a) = followed_file(&list, true, &ios) else {
            panic!()
        };
        assert_eq!(
            (r.tag.as_str(), a.name.as_str()),
            ("alpha", "Provenance-iOS.ipa")
        );
        let twice = read(vec![release(
            "2",
            false,
            vec![
                asset("App-1.ipa", 2_000, true),
                asset("App-2.ipa", 3_000, true),
            ],
        )]);
        let Followed::File(_, a) = followed_file(&twice, false, &shape("App.ipa")) else {
            panic!()
        };
        assert_eq!(a.name, "App-1.ipa");
    }

    #[test]
    fn a_newer_release_without_the_shape_is_noted() {
        let list = read(vec![
            release("2.0", false, vec![asset("Other.ipa", 2_000, true)]),
            release("1.0", false, vec![asset("App.ipa", 2_000, true)]),
        ]);
        let Followed::NoShape(r) = followed_file(&list, false, &shape("App.ipa")) else {
            panic!()
        };
        assert_eq!(r.tag, "2.0");
    }

    #[test]
    fn a_followed_file_without_a_checksum_is_unchecked() {
        let list = read(vec![release(
            "2.0",
            false,
            vec![asset("App.ipa", 2_000, false)],
        )]);
        let Followed::Unchecked(r) = followed_file(&list, false, &shape("App.ipa")) else {
            panic!()
        };
        assert_eq!(r.tag, "2.0");
    }

    #[test]
    fn apple_tv_file_chosen_first() {
        assert!(fits_apple_tv("Provenance-tvOS.ipa") && fits_apple_tv("x.tipa"));
        assert!(!fits_apple_tv("LiveContainer.ipa"));
        let list = provenance();
        assert_eq!(first_choice(&list[0].apps, true), 2);
        assert_eq!(first_choice(&list[0].apps, false), 0);
    }

    fn v(short: &str, build: &str) -> AppVersion {
        AppVersion {
            short: short.into(),
            build: build.into(),
        }
    }

    #[test]
    fn newer_installs_same_only_for_tests_older_never() {
        assert_eq!(
            judge(&v("3.8.0", "1"), &v("3.9.0", "1"), false),
            Verdict::Install
        );
        assert_eq!(
            judge(&v("3.8.0", "5"), &v("3.8.0", "6"), false),
            Verdict::Install
        );
        assert_eq!(
            judge(&v("3.8.0", "6"), &v("3.8.0", "6"), false),
            Verdict::Leave
        );
        assert_eq!(
            judge(&v("3.8.0", "6"), &v("3.8.0", "6"), true),
            Verdict::Install
        );
        assert_eq!(
            judge(&v("3.9.0", "1"), &v("3.8.0", "9"), true),
            Verdict::Leave
        );
        assert_eq!(
            judge(&v("1.9", "1"), &v("1.10", "1"), false),
            Verdict::Install
        );
        assert_eq!(
            judge(&v("0.7.0", "1"), &v("0.7.0-alpha", "1"), false),
            Verdict::Leave
        );
        assert_eq!(judge(&v("1.0", ""), &v("1.0.0", ""), false), Verdict::Leave);
    }
}
