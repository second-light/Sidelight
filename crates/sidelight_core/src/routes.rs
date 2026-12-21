//! The anisette servers and Mac identities a sign-in can go through (docs/apple-changes.md).
//! `sign-in-routes.json` beside the data keeps the active route and the order of the rest: a sign-in whose first step
//! Apple refuses moves on and keeps the route that got through, and a maintainer can reorder the rest once proved.

use std::{fs, io, path::Path};

use omnisette::{CURRENT_MAC_CLIENT_INFO, CURRENT_MAC_USER_AGENT};
use serde::{Deserialize, Serialize};

use crate::{AnisetteConfiguration, results};

const FILE: &str = "sign-in-routes.json";
/// Tried in this order; the first is the original route.
const SERVERS: &[&str] = &[
    "https://mac-ani.jkcoxson.com",
    "https://ani.sidestore.zip",
    "https://ani.stikstore.app",
    "https://ani.npeg.us",
    "https://ani.iloader.app",
];
/// The most routes one sign-in tries, so an outage at Apple isn't met with a burst of attempts.
const MOST: usize = 6;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Identity {
    pub client_info: String,
    pub user_agent: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Route {
    pub server: String,
    pub identity: Identity,
}

impl Route {
    /// The Mac in a few words, as `MacBookPro17,1 Mac OS X;27.2.1;26B131`.
    pub fn mac(&self) -> String {
        let parts = self.identity.client_info.split('>').take(2);
        parts
            .map(|p| p.trim().trim_start_matches('<'))
            .collect::<Vec<_>>()
            .join(" ")
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Routes {
    pub active: Option<Route>,
    pub servers: Vec<String>,
    pub identities: Vec<Identity>,
}

impl Default for Routes {
    fn default() -> Self {
        Routes {
            active: None,
            servers: SERVERS.iter().map(|s| s.to_string()).collect(),
            identities: vec![Identity {
                client_info: CURRENT_MAC_CLIENT_INFO.into(),
                user_agent: CURRENT_MAC_USER_AGENT.into(),
            }],
        }
    }
}

impl Routes {
    /// The file beside the data, or the built-in lists if it's missing or unreadable.
    pub fn load(dir: &Path) -> Routes {
        let routes = fs::read(dir.join(FILE)).ok();
        let routes = routes.and_then(|bytes| serde_json::from_slice::<Routes>(&bytes).ok());
        routes
            .filter(|r| !r.servers.is_empty() && !r.identities.is_empty())
            .unwrap_or_default()
    }

    pub fn active(&self) -> Route {
        self.active.clone().unwrap_or_else(|| Route {
            server: self.servers[0].clone(),
            identity: self.identities[0].clone(),
        })
    }

    /// The active route, then every server with every identity, in order: at most `MOST`.
    pub fn candidates(&self) -> Vec<Route> {
        let mut all = vec![self.active()];
        for server in &self.servers {
            for identity in &self.identities {
                let route = Route {
                    server: server.clone(),
                    identity: identity.clone(),
                };
                if !all.contains(&route) {
                    all.push(route);
                }
            }
        }
        all.truncate(MOST);
        all
    }

    /// Makes `route` the one later sign-ins and the developer service start with.
    pub fn remember(dir: &Path, route: &Route) -> io::Result<()> {
        if dir.as_os_str().is_empty() {
            return Ok(());
        }
        let mut routes = Routes::load(dir);
        routes.active = Some(route.clone());
        let new = dir.join(format!("{FILE}.new"));
        fs::write(&new, serde_json::to_vec_pretty(&routes)?)?;
        fs::rename(new, dir.join(FILE))
    }
}

/// Settings' Reset Anisette Data: every route's machine identity goes, and sign-ins start again from the original route
/// (written in as the active one, as a maintainer may have moved its server down the list).
pub fn reset(dir: &Path) -> io::Result<()> {
    let gone = |removed: io::Result<()>| match removed {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        removed => removed,
    };
    let steps = [
        gone(fs::remove_file(dir.join("state.plist"))),
        gone(fs::remove_dir_all(dir.join("anisette"))),
        match dir.join(FILE).exists() {
            true => Routes::remember(dir, &Routes::default().active()),
            false => Ok(()),
        },
    ];
    // Each is tried, whatever came of the others
    let done: io::Result<()> = steps.into_iter().collect();
    let outcome = match &done {
        Ok(()) => "in Settings".into(),
        Err(e) => format!("in Settings, file error, {}", e.kind()),
    };
    results::record(dir, "anisette reset", None, &outcome);
    done
}

/// One route's machine identity goes, so the next sign-in through it makes a new one: done by the sign-in itself when
/// Apple's answers show the old one has gone bad (`login.rs`, `STALE_ANISETTE`).
pub fn forget(config: &AnisetteConfiguration, route: &Route) {
    let state = apply(config, route).configuration_path().clone();
    if !state.as_os_str().is_empty() {
        let _ = fs::remove_file(state.join("state.plist"));
    }
}

/// `config` set up for `route`. Only the original route (the first server, the built-in Mac) keeps its
/// anisette state in the data folder; any other keeps its own in `anisette/<host>/<Mac>/`, so trying one never replaces
/// the machine identity the saved sign-in belongs to.
pub fn apply(config: &AnisetteConfiguration, route: &Route) -> AnisetteConfiguration {
    let dir = config.configuration_path();
    let id = &route.identity;
    let original = route.server == SERVERS[0]
        && id.client_info == CURRENT_MAC_CLIENT_INFO
        && id.user_agent == CURRENT_MAC_USER_AGENT;
    let state = match original || dir.as_os_str().is_empty() {
        true => dir.clone(),
        false => {
            let mac = route
                .mac()
                .replace(|c: char| !c.is_ascii_alphanumeric(), "-");
            dir.join("anisette").join(host(&route.server)).join(mac)
        }
    };
    config
        .clone()
        .set_anisette_url_v3(route.server.clone())
        .set_configuration_path(state)
        .set_client_identity(Some((id.client_info.clone(), id.user_agent.clone())))
}

pub fn host(server: &str) -> &str {
    server.trim_start_matches("https://").trim_end_matches('/')
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn folder(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("sidelight-routes-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn only_the_original_route_uses_the_data_folder() {
        let dir = folder("apply");
        let config = AnisetteConfiguration::default().set_configuration_path(dir.clone());
        let original = Routes::default().active();
        assert_eq!(apply(&config, &original).configuration_path(), &dir);
        let server = Route {
            server: SERVERS[1].into(),
            ..original.clone()
        };
        let state = dir.join("anisette/ani.sidestore.zip/MacBookPro17-1-Mac-OS-X-27-2-1-26B131");
        assert_eq!(apply(&config, &server).configuration_path(), &state);
        let client_info =
            "<Mac17,5> <Mac OS X;27.2.1;26B131> <com.apple.AuthKit/1 (com.apple.akd/1.0)>".into();
        let mac = Route {
            identity: Identity {
                client_info,
                ..original.identity.clone()
            },
            ..original.clone()
        };
        assert_ne!(apply(&config, &mac).configuration_path(), &dir);
        let empty = AnisetteConfiguration::default();
        assert!(
            apply(&empty, &server)
                .configuration_path()
                .as_os_str()
                .is_empty()
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn reset_starts_again_from_the_original_route() {
        let dir = folder("reset");
        let other = Route {
            server: SERVERS[2].into(),
            ..Routes::default().active()
        };
        Routes::remember(&dir, &other).unwrap();
        // A maintainer moved the original server down the list
        let mut routes = Routes::load(&dir);
        routes.servers.rotate_left(1);
        fs::write(dir.join(FILE), serde_json::to_vec(&routes).unwrap()).unwrap();
        fs::write(dir.join("state.plist"), "x").unwrap();
        fs::create_dir_all(dir.join("anisette/ani.stikstore.app")).unwrap();
        reset(&dir).unwrap();
        // Nothing left to reset is no failure; what can't be removed is
        reset(&dir).unwrap();
        fs::create_dir_all(dir.join("state.plist")).unwrap();
        fs::create_dir_all(dir.join("anisette/host")).unwrap();
        assert!(reset(&dir).is_err());
        assert!(
            !dir.join("anisette").exists(),
            "one failure stopped the rest"
        );
        fs::remove_dir(dir.join("state.plist")).unwrap();
        let log = fs::read_to_string(dir.join("results.log")).unwrap();
        assert_eq!(log.matches(r#""in Settings""#).count(), 2);
        assert_eq!(log.matches(r#""in Settings, file error, "#).count(), 1);
        assert!(!dir.join("state.plist").exists() && !dir.join("anisette").exists());
        assert_eq!(Routes::load(&dir).active(), Routes::default().active());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn forget_takes_only_that_routes_identity() {
        let dir = folder("forget");
        let config = AnisetteConfiguration::default().set_configuration_path(dir.clone());
        let original = Routes::default().active();
        let other = Route {
            server: SERVERS[1].into(),
            ..original.clone()
        };
        let other_state = apply(&config, &other)
            .configuration_path()
            .join("state.plist");
        fs::create_dir_all(other_state.parent().unwrap()).unwrap();
        fs::write(&other_state, "x").unwrap();
        fs::write(dir.join("state.plist"), "x").unwrap();
        forget(&config, &other);
        assert!(!other_state.exists() && dir.join("state.plist").exists());
        forget(&config, &original);
        assert!(!dir.join("state.plist").exists());
        // No data folder: nothing is touched (never `state.plist` in the working folder).
        forget(&AnisetteConfiguration::default(), &original);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn candidates_start_with_the_active_route() {
        let mut routes = Routes::default();
        routes.active = Some(Route {
            server: SERVERS[3].into(),
            ..routes.active()
        });
        let all = routes.candidates();
        assert_eq!(all[0].server, SERVERS[3]);
        assert_eq!(all.len(), SERVERS.len().min(MOST));
        assert_eq!(all.iter().filter(|r| r.server == SERVERS[3]).count(), 1);
    }
}
