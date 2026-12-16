//! An app's releases on GitHub, for apps that update from GitHub: the page a link names, its release list, the
//! file to take and whether its version is newer. Downloads use `self_update`'s client, download and checksum.

use crate::self_update::Download;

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
}
