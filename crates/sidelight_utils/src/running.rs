//! Whether an app is in use on an iPhone or iPad: App Updates never installs over one (installing closes it).
//!
//! iOS 27 no longer lists running programs (`os_trace_relay`'s PidList closes the connection), so the device's log is
//! read for a few seconds instead: an app in use writes to it all the time, a closed or paused one doesn't.

use std::path::Path;
use std::time::Duration;

use plist::Dictionary;

use crate::device::INSTALLATION_LABEL;
use crate::{Device, Error};

/// How long the log is read. An app in use usually shows in under a second.
const LISTEN: Duration = Duration::from_secs(8);

/// The end of the app's own program path, `/<Name>.app/<program>`: its extensions (`.appex`, widgets) don't count.
fn program_end(info: &Dictionary) -> Option<String> {
    let folder = Path::new(info.get("Path")?.as_string()?).file_name()?;
    let program = info.get("CFBundleExecutable")?.as_string()?;
    Some(format!("/{}/{program}", folder.to_string_lossy()))
}

impl Device {
    /// Whether `bundle_id`'s app wrote to the device's log within a few seconds; `None` for an Apple TV or this Mac,
    /// or when it isn't installed. An error if the log can't be read.
    pub async fn app_in_use(&self, bundle_id: &str) -> Result<Option<bool>, Error> {
        if self.is_mac || self.apple_tv {
            return Ok(None);
        }
        let Some(info) = self.installed_info(bundle_id).await? else {
            return Ok(None);
        };
        let end =
            program_end(&info).ok_or_else(|| Error::Other("the app has no program".into()))?;
        let relay = self.link(INSTALLATION_LABEL)?.os_trace().await?;
        let mut log = relay.start_trace(None).await?;
        let until = tokio::time::Instant::now() + LISTEN;
        loop {
            let Ok(line) = tokio::time::timeout_at(until, log.next()).await else {
                return Ok(Some(false));
            };
            if line?.filename.ends_with(&end) {
                return Ok(Some(true));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use plist::Value;

    #[test]
    fn only_the_app_s_own_program_counts() {
        let info = Dictionary::from_iter([
            (
                "Path".to_string(),
                Value::from("/private/var/containers/Bundle/Application/AB12/Tiny.app"),
            ),
            ("CFBundleExecutable".to_string(), Value::from("Tiny")),
        ]);
        let end = program_end(&info).unwrap();
        assert!("/var/containers/Bundle/Application/AB12/Tiny.app/Tiny".ends_with(&end));
        let widget = "/var/containers/Bundle/Application/AB12/Tiny.app/PlugIns/W.appex/Tiny";
        assert!(!widget.ends_with(&end));
        assert!(!"/usr/libexec/Tiny".ends_with(&end));
        assert_eq!(program_end(&Dictionary::new()), None);
    }

    /// Run by hand: `SIDELIGHT_PROBE=<device name> ... --ignored --nocapture`. Prints the user apps that wrote to
    /// the device's log in 8 seconds, and whether `SIDELIGHT_PROBE_APP` (a bundle ID) counts as in use.
    #[tokio::test]
    #[ignore]
    async fn apps_in_use_on_a_real_device() {
        let only = std::env::var("SIDELIGHT_PROBE").unwrap();
        let devices = crate::device::usbmuxd()
            .connect(0)
            .await
            .unwrap()
            .get_devices()
            .await
            .unwrap();
        for found in devices.into_iter().filter(|d| !crate::left_out(d)) {
            let device = Device::new(found).await;
            if device.name != only {
                continue;
            }
            let relay = device
                .link(INSTALLATION_LABEL)
                .unwrap()
                .os_trace()
                .await
                .unwrap();
            let mut log = relay.start_trace(None).await.unwrap();
            let mut apps = std::collections::BTreeMap::<String, u32>::new();
            let until = tokio::time::Instant::now() + LISTEN;
            while let Ok(Ok(line)) = tokio::time::timeout_at(until, log.next()).await {
                if line.filename.contains("/Bundle/Application/") {
                    let name = line.filename.rsplit('/').next().unwrap_or_default();
                    if !apps.contains_key(name) {
                        println!("  {}", line.filename);
                    }
                    *apps.entry(name.to_string()).or_default() += 1;
                }
            }
            println!("Writing to the log: {apps:?}");
            drop(log);
            if let Ok(id) = std::env::var("SIDELIGHT_PROBE_APP") {
                let info = device.installed_info(&id).await.unwrap().unwrap();
                println!("  end {:?} path {:?}", program_end(&info), info.get("Path"));
                let started = std::time::Instant::now();
                let used = device.app_in_use(&id).await;
                println!("{id}: {used:?} in {:?}", started.elapsed());
            }
        }
    }
}
