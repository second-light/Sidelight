//! Install SideStore: its newest Stable release from its GitHub page, downloaded, installed with its pairing file and
//! followed in App Updates; or, with SideStore already there, just a new pairing file. The finished page's phone steps
//! are here too. A test build shows the box's states made up with SIDELIGHT_PREVIEW_SIDESTORE.
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use iced::widget::{Column, Space, column, container, row};
use iced::{Center, Element, Fill, Padding, padding};
use rust_i18n::t;
use sidelight_utils::SignerApp;
use sidelight_utils::github_releases::{
    GhRelease, Page, ReadError, Releases, offer, page_from_link,
};
use sidelight_utils::self_update::Download;
use sidelight_utils::{Package, PlistInfoTrait};

use super::github_link::{FollowSetup, Origin, mb};
use super::parts::{self, choices, lined, words};
use crate::appearance::{self, INTER_MEDIUM, Look, Symbol};

/// SideStore's GitHub page.
pub const PAGE: &str = "SideStore/SideStore";
/// SideStore's own install guide, for the phone steps.
pub const GUIDE: &str = "https://docs.sidestore.io/docs/installation/install";
/// WireGuard in the App Store, the VPN SideStore's own set-up uses.
pub const WIREGUARD: &str = "https://apps.apple.com/app/wireguard/id1441195209";
const WIDTH: f32 = 400.0;

/// What the device says before anything is installed.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Found {
    /// SideStore already on it: its bundle ID and version.
    pub installed: Option<(String, String)>,
    /// Developer Mode, where the system has it (iOS 16 and later).
    pub developer_mode: Option<bool>,
}

#[derive(Debug, Clone)]
pub enum Message {
    Read(Result<Releases, ReadError>, Found),
    Install,
    SendPairing,
    Done(u64),
    Downloaded(Result<PathBuf, String>),
    Opened(Result<Package, String>),
    Sent(Result<(), String>),
    Cancel,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Stage {
    Reading,
    Ready,
    Downloading { done: u64, total: u64 },
    Sending,
    Sent,
}

#[derive(Debug)]
pub enum Action {
    Nothing,
    Download {
        file: Download,
        going: Arc<AtomicBool>,
    },
    OpenFile(PathBuf),
    /// Install it now, following its page; the phone steps follow a first install.
    Install(Package, FollowSetup, Option<PhoneSteps>),
    /// Send a new pairing file to the copy with this bundle ID.
    SendPairing(String),
    Close,
}

/// How the installed copy stands against the newest Stable release.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Against {
    Missing,
    Older,
    Same,
    Newer,
}

#[derive(Debug, Clone)]
pub struct SideStoreBox {
    pub stage: Stage,
    /// The device as the device menu names it, and whether it's an iPad.
    device: String,
    tablet: bool,
    page: Page,
    release: Option<GhRelease>,
    found: Found,
    refusal: Option<String>,
    going: Arc<AtomicBool>,
}

/// A version's first three numbers ("0.7.0-20260911.328+6032424a" is 0.7.0); SideStore's tags and its own version
/// differ after them.
fn short(version: &str) -> Vec<u64> {
    let mut numbers: Vec<u64> = version
        .split(|c: char| !c.is_ascii_digit())
        .take_while(|run| !run.is_empty())
        .filter_map(|run| run.parse().ok())
        .take(3)
        .collect();
    numbers.resize(3, 0);
    numbers
}

fn shown(version: &str) -> String {
    short(version)
        .iter()
        .map(u64::to_string)
        .collect::<Vec<_>>()
        .join(".")
}

impl SideStoreBox {
    /// The box, reading SideStore's releases and the device: `page()` is what to read.
    pub fn new(device: String, tablet: bool) -> Self {
        Self {
            stage: Stage::Reading,
            device,
            tablet,
            page: page_from_link(PAGE).expect("SideStore's page"),
            release: None,
            found: Found::default(),
            refusal: None,
            going: Arc::new(AtomicBool::new(true)),
        }
    }

    pub fn page(&self) -> Page {
        self.page.clone()
    }

    fn against(&self) -> Against {
        let (Some((_, on)), Some(release)) = (&self.found.installed, &self.release) else {
            return Against::Missing;
        };
        match short(on).cmp(&short(&release.tag)) {
            std::cmp::Ordering::Less => Against::Older,
            std::cmp::Ordering::Equal => Against::Same,
            std::cmp::Ordering::Greater => Against::Newer,
        }
    }

    fn setup(&self) -> Option<FollowSetup> {
        let release = self.release.as_ref()?;
        let file = release.apps.first()?;
        Some(FollowSetup {
            from: Origin::Page(self.page.clone()),
            tag: release.tag.clone(),
            date: release.published.clone(),
            file_name: file.name.clone(),
            sha256: file.file.key(),
            checksummed: true,
            use_tests: false,
            os_version: String::new(),
        })
    }

    pub fn update(&mut self, message: Message, free_space: impl Fn() -> Option<u64>) -> Action {
        match message {
            Message::Read(Ok(read), found) => {
                self.page = read.moved_to.unwrap_or(self.page.clone());
                self.found = found;
                self.stage = Stage::Ready;
                // Stable only (its Nightly can't read a pairing file put in from a computer yet).
                self.release = offer(&read.list, false)
                    .filter(|o| !o.tests_only)
                    .map(|o| o.release.clone())
                    .filter(|r| r.apps.len() == 1);
                if self.release.is_none() {
                    self.refusal = Some(t!("github_refused_no_app").into());
                }
            }
            Message::Read(Err(why), found) => {
                self.found = found;
                self.stage = Stage::Ready;
                self.refusal = Some(super::github_link::refusal(&why));
            }
            Message::Install if self.stage == Stage::Ready => {
                let Some(file) = self.release.as_ref().and_then(|r| r.apps.first()) else {
                    return Action::Nothing;
                };
                self.refusal = super::github_link::no_room(file.file.size, free_space);
                if self.refusal.is_some() {
                    return Action::Nothing;
                }
                self.stage = Stage::Downloading {
                    done: 0,
                    total: file.file.size,
                };
                self.going = Arc::new(AtomicBool::new(true));
                return Action::Download {
                    file: file.file.clone(),
                    going: self.going.clone(),
                };
            }
            Message::SendPairing if self.stage == Stage::Ready => {
                if let Some((bundle_id, _)) = &self.found.installed {
                    self.refusal = None;
                    self.stage = Stage::Sending;
                    return Action::SendPairing(bundle_id.clone());
                }
            }
            Message::Install | Message::SendPairing => {}
            Message::Done(now) => {
                if let Stage::Downloading { done, .. } = &mut self.stage {
                    *done = now;
                }
            }
            Message::Downloaded(got) => match got {
                Ok(file) => return Action::OpenFile(file),
                Err(why) => (self.stage, self.refusal) = (Stage::Ready, Some(why)),
            },
            Message::Opened(Ok(app)) => {
                if SignerApp::from_bundle_identifier(app.get_bundle_identifier())
                    != SignerApp::SideStore
                {
                    self.stage = Stage::Ready;
                    self.refusal = Some(t!("github_refused_not_an_app").into());
                    return Action::Nothing;
                }
                let steps = (self.against() == Against::Missing).then(|| PhoneSteps {
                    tablet: self.tablet,
                    developer_mode: self.found.developer_mode,
                });
                return match self.setup() {
                    Some(setup) => Action::Install(app, setup, steps),
                    None => Action::Close,
                };
            }
            Message::Opened(Err(why)) => {
                log::warn!("SideStore's download didn't open as an app: {why}");
                self.stage = Stage::Ready;
                self.refusal = Some(t!("github_refused_not_an_app").into());
            }
            Message::Sent(Ok(())) => self.stage = Stage::Sent,
            Message::Sent(Err(why)) => {
                log::warn!("SideStore's pairing file wasn't sent: {why}");
                self.stage = Stage::Ready;
                self.refusal = Some(t!("sidestore_pairing_failed").into());
            }
            Message::Cancel => {
                self.going.store(false, Ordering::Relaxed);
                return Action::Close;
            }
        }
        Action::Nothing
    }

    pub fn view(&self, look: Look) -> Element<'_, Message> {
        let title = parts::box_title(Symbol::Grid, look.accent, t!("sidestore_install").into());
        let said = |words: String| {
            container(parts::box_words(look, words)).padding(parts::indent(8.0, 0.0))
        };
        let top = column![title].push(said(
            t!("sidestore_box_text", device = self.device.as_str()).into(),
        ));
        let refused = self
            .refusal
            .clone()
            .map(|r| lined(parts::help(r, look.red)));
        let mut body = Column::new().spacing(10);
        let against = self.against();
        let next = match &self.stage {
            Stage::Reading => (t!("github_box_reading").to_string(), None),
            Stage::Ready => {
                body = body.push(self.release_card(look, against));
                let pairing = matches!(against, Against::Older | Against::Same | Against::Newer);
                if pairing {
                    body = body.push(
                        column![
                            parts::small(
                                look,
                                t!("sidestore_send_pairing").into(),
                                None,
                                Some(Message::SendPairing)
                            ),
                            lined(words(
                                t!("sidestore_send_pairing_help"),
                                appearance::TEXT_HELP,
                                look.dim
                            )),
                        ]
                        .spacing(6),
                    );
                }
                let label = match against {
                    Against::Missing => t!("install"),
                    Against::Older => t!("sidestore_update"),
                    Against::Same => t!("sidestore_again"),
                    Against::Newer => t!(
                        "sidestore_install_version",
                        version = self
                            .release
                            .as_ref()
                            .map(|r| shown(&r.tag))
                            .unwrap_or_default()
                    ),
                };
                (
                    label.to_string(),
                    self.release.is_some().then_some(Message::Install),
                )
            }
            Stage::Downloading { done, total } => {
                let part = match total {
                    0 => 0.0,
                    total => *done as f32 / *total as f32,
                };
                body = body.push(
                    column![
                        row![
                            lined(words("SideStore.ipa", appearance::TEXT, look.text))
                                .font(INTER_MEDIUM),
                            words(
                                t!("github_box_of", done = mb(*done), total = mb(*total)),
                                appearance::TEXT_HELP,
                                look.dim
                            ),
                        ]
                        .align_y(Center),
                        parts::progress(look, part, Fill, 6.0),
                    ]
                    .spacing(8),
                );
                (t!("github_box_downloading").to_string(), None)
            }
            Stage::Sending => {
                body = body.push(self.release_card(look, against));
                (t!("sidestore_sending").to_string(), None)
            }
            Stage::Sent => {
                let sent = row![
                    appearance::symbol(Symbol::Check, 14.0, look.green),
                    lined(words(
                        t!("sidestore_sent", device = self.device.as_str()),
                        appearance::TEXT,
                        look.text
                    )),
                ]
                .spacing(8)
                .align_y(Center);
                body = body.push(sent);
                (t!("phone_page_done").to_string(), Some(Message::Cancel))
            }
        };
        body = body.push(refused);
        let buttons: Element<'_, Message> = match self.stage {
            Stage::Sent => parts::main_button(look, Symbol::Check, next.0, true, next.1)
                .width(Fill)
                .into(),
            _ => choices(
                look,
                (t!("cancel").to_string(), Some(Message::Cancel)),
                next,
            ),
        };
        let dialog = container(
            column![top]
                .push(container(body).padding(padding::top(14)))
                .push(Space::new().height(18))
                .push(buttons)
                .width(Fill),
        )
        .width(WIDTH)
        .padding(Padding::new(18.0).bottom(16.0))
        .style(move |_| appearance::style::menu_box(look, 14.0));
        iced::widget::opaque(
            container(dialog)
                .center(Fill)
                .style(move |_| appearance::style::scrim(look)),
        )
    }

    /// The release offered (name, Stable, day and size) and, under it, what's on the device now.
    fn release_card(&self, look: Look, against: Against) -> Element<'_, Message> {
        let Some(release) = &self.release else {
            return Space::new().into();
        };
        let size = release.apps.first().map_or(0, |a| a.file.size);
        let mut card = column![
            words(
                t!("sidestore_release", version = shown(&release.tag)),
                appearance::TEXT,
                look.text
            )
            .font(INTER_MEDIUM),
            lined(words(
                t!(
                    "sidestore_stable",
                    date = super::github_link::day(&release.published),
                    size = mb(size)
                ),
                appearance::TEXT_HELP,
                look.dim
            )),
        ]
        .spacing(3);
        if let Some((_, on)) = &self.found.installed {
            let key = match against {
                Against::Same => "sidestore_on_device_newest",
                _ => "sidestore_on_device",
            };
            let line = t!(key, device = self.device.as_str(), version = shown(on));
            card = card.push(
                container(lined(words(line, appearance::TEXT_HELP, look.text)))
                    .padding(padding::top(6)),
            );
        }
        container(card)
            .width(Fill)
            .padding([11, 13])
            .style(move |_| appearance::style::group(look))
            .into()
    }

    /// The box in one of its states, made up, for test builds' pictures: `reading`, `ready`, `update`, `same`,
    /// `downloading`, `sent`, `failed`.
    pub fn preview(device: String, tablet: bool) -> Option<Self> {
        option_env!("SIDELIGHT_TEST_SWITCHES")?;
        let state = std::env::var("SIDELIGHT_PREVIEW_SIDESTORE").ok()?;
        let mut b = Self::new(device, tablet);
        let release = GhRelease {
            tag: "0.7.0-alpha".into(),
            published: "2026-09-15".into(),
            test: false,
            apps: vec![sidelight_utils::github_releases::Asset {
                name: "SideStore.ipa".into(),
                file: Download {
                    url: format!("{}0.7.0-alpha/SideStore.ipa", b.page.downloads()),
                    size: 27_770_821,
                    sha256: Some([0; 32]),
                    version: String::new(),
                },
            }],
            unchecked: Vec::new(),
        };
        let on = |version: &str| Some(("com.SideStore.SideStore".to_string(), version.to_string()));
        b.release = Some(release);
        b.stage = Stage::Ready;
        match state.as_str() {
            "reading" => (b.release, b.stage) = (None, Stage::Reading),
            "ready" => {}
            "update" => b.found.installed = on("0.6.3"),
            "same" => b.found.installed = on("0.7.0-20260911.328+6032424a"),
            "downloading" => {
                b.stage = Stage::Downloading {
                    done: 11_400_000,
                    total: 27_770_821,
                }
            }
            "sent" => {
                b.found.installed = on("0.7.0");
                b.stage = Stage::Sent;
            }
            "failed" => {
                b.found.installed = on("0.7.0");
                b.refusal = Some(t!("sidestore_pairing_failed").into());
            }
            _ => return None,
        }
        Some(b)
    }
}

/// What's left on the phone after SideStore's first install, shown on the finished page.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PhoneSteps {
    pub tablet: bool,
    /// None: the system has no Developer Mode, or didn't say; the step shows unless it's known to be on.
    pub developer_mode: Option<bool>,
}

impl PhoneSteps {
    /// The steps' words in order; the WireGuard step is the one with the QR code.
    pub fn steps(&self) -> Vec<(String, bool)> {
        let device = if self.tablet { "iPad" } else { "iPhone" };
        let mut steps = vec![(t!("sidestore_step_trust").to_string(), false)];
        if self.developer_mode != Some(true) {
            steps.push((
                t!("sidestore_step_developer", device = device).to_string(),
                false,
            ));
        }
        steps.push((
            t!("sidestore_step_wireguard", device = device).to_string(),
            true,
        ));
        steps.push((t!("sidestore_step_vpn").to_string(), false));
        steps.push((t!("sidestore_step_sign_in").to_string(), false));
        steps
    }

    pub fn title(&self) -> String {
        let device = if self.tablet { "iPad" } else { "iPhone" };
        t!("sidestore_finish", device = device).into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sidelight_utils::github_releases::Asset;

    fn release(tag: &str, test: bool) -> GhRelease {
        GhRelease {
            tag: tag.into(),
            published: "2026-09-15".into(),
            test,
            apps: vec![Asset {
                name: "SideStore.ipa".into(),
                file: Download {
                    url: format!(
                        "https://github.com/SideStore/SideStore/releases/download/{tag}/SideStore.ipa"
                    ),
                    size: 27_000_000,
                    sha256: Some([1; 32]),
                    version: String::new(),
                },
            }],
            unchecked: Vec::new(),
        }
    }

    fn read(b: &mut SideStoreBox, list: Vec<GhRelease>, installed: Option<&str>) {
        let found = Found {
            installed: installed.map(|v| ("com.SideStore.SideStore.ABCDE12345".into(), v.into())),
            developer_mode: Some(false),
        };
        let read = Releases {
            list,
            moved_to: None,
        };
        b.update(Message::Read(Ok(read), found), || None);
    }

    #[test]
    fn stable_is_offered_never_nightly() {
        let mut b = SideStoreBox::new("iPad".into(), true);
        read(
            &mut b,
            vec![release("nightly", true), release("0.7.0-alpha", false)],
            None,
        );
        assert_eq!(
            b.release.as_ref().map(|r| r.tag.as_str()),
            Some("0.7.0-alpha")
        );
        assert_eq!(b.setup().map(|s| s.use_tests), Some(false));
    }

    #[test]
    fn a_page_with_only_test_versions_offers_nothing() {
        let mut b = SideStoreBox::new("iPad".into(), true);
        read(&mut b, vec![release("nightly", true)], None);
        assert!(b.release.is_none());
        assert!(b.refusal.is_some());
        assert!(matches!(
            b.update(Message::Install, || None),
            Action::Nothing
        ));
    }

    #[test]
    fn the_installed_copy_is_judged_by_its_first_three_numbers() {
        assert_eq!(shown("0.7.0-20260911.328+6032424a"), "0.7.0");
        assert_eq!(shown("0.7.0-alpha"), "0.7.0");
        assert_eq!(shown("0.6"), "0.6.0");
        for (on, against) in [
            (None, Against::Missing),
            (Some("0.6.3"), Against::Older),
            (Some("0.7.0-20260911.328+6032424a"), Against::Same),
            (Some("0.7.1"), Against::Newer),
        ] {
            let mut b = SideStoreBox::new("iPhone".into(), false);
            read(&mut b, vec![release("0.7.0-alpha", false)], on);
            assert_eq!(b.against(), against, "{on:?}");
        }
    }

    #[test]
    fn the_pairing_file_goes_only_to_a_copy_on_the_device() {
        let mut b = SideStoreBox::new("iPhone".into(), false);
        read(&mut b, vec![release("0.7.0-alpha", false)], None);
        assert!(matches!(
            b.update(Message::SendPairing, || None),
            Action::Nothing
        ));
        let mut b = SideStoreBox::new("iPhone".into(), false);
        read(&mut b, vec![release("0.7.0-alpha", false)], Some("0.6.3"));
        match b.update(Message::SendPairing, || None) {
            Action::SendPairing(id) => assert_eq!(id, "com.SideStore.SideStore.ABCDE12345"),
            other => panic!("{other:?}"),
        }
        b.update(Message::Sent(Ok(())), || None);
        assert_eq!(b.stage, Stage::Sent);
    }

    #[test]
    fn install_needs_room_for_twice_the_file() {
        let mut b = SideStoreBox::new("iPhone".into(), false);
        read(&mut b, vec![release("0.7.0-alpha", false)], None);
        assert!(matches!(
            b.update(Message::Install, || Some(50_000_000)),
            Action::Nothing
        ));
        assert!(b.refusal.is_some());
        assert!(matches!(
            b.update(Message::Install, || Some(60_000_000)),
            Action::Download { .. }
        ));
    }

    #[test]
    fn developer_mode_is_left_out_only_when_known_on() {
        let steps = |developer_mode| {
            PhoneSteps {
                tablet: true,
                developer_mode,
            }
            .steps()
            .len()
        };
        assert_eq!(steps(Some(true)), 4);
        assert_eq!(steps(Some(false)), 5);
        assert_eq!(steps(None), 5);
        let qr: Vec<bool> = PhoneSteps {
            tablet: false,
            developer_mode: Some(true),
        }
        .steps()
        .into_iter()
        .map(|(_, qr)| qr)
        .collect();
        assert_eq!(qr, [false, true, false, false]);
    }
}
