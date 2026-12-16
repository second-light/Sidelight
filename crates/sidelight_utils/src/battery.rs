//! Whether an iPhone or iPad is charging, read through lockdown as its Wi-Fi setting is (`wifi.rs`): apps that
//! update from GitHub install only while it's on charge.

use idevice::IdeviceService;
use idevice::lockdown::LockdownClient;
use plist::Value;

use crate::device::{INSTALLATION_LABEL, NOT_CONNECTED};
use crate::{Device, Error};

const DOMAIN: &str = "com.apple.mobile.battery";
const KEY: &str = "BatteryIsCharging";

/// The device's answer: true or false, anything else unknown.
fn charging_value(answer: Option<Value>) -> Option<bool> {
    answer?.as_boolean()
}

impl Device {
    /// Whether it's charging: `None` for an Apple TV or this Mac (no battery, nothing asked), an error if it can't be
    /// read.
    pub async fn charging(&self) -> Result<Option<bool>, Error> {
        if self.is_mac || self.apple_tv {
            return Ok(None);
        }
        let provider = self.lockdown(INSTALLATION_LABEL, NOT_CONNECTED)?;
        let record = self.pair_record().await?;
        let mut lockdown = LockdownClient::connect(&*provider).await?;
        lockdown.start_session(&record).await?;
        let answer = lockdown.get_value(Some(KEY), Some(DOMAIN)).await.ok();
        charging_value(answer)
            .map(Some)
            .ok_or_else(|| Error::Other("the device didn't say whether it's charging".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn charging_value_read() {
        assert_eq!(charging_value(Some(Value::Boolean(true))), Some(true));
        assert_eq!(charging_value(Some(Value::Boolean(false))), Some(false));
        assert_eq!(charging_value(None), None);
        assert_eq!(charging_value(Some(Value::String("yes".into()))), None);
    }

    /// Asks every device this computer reaches whether it's charging: run by hand with `--ignored --nocapture`.
    #[tokio::test]
    #[ignore]
    async fn charging_on_real_devices() {
        let devices = crate::device::usbmuxd()
            .connect(0)
            .await
            .unwrap()
            .get_devices()
            .await
            .unwrap();
        for found in devices.into_iter().filter(|d| !crate::left_out(d)) {
            let way = format!("{:?}", found.connection_type);
            let device = Device::new(found).await;
            let read =
                tokio::time::timeout(std::time::Duration::from_secs(20), device.charging()).await;
            println!("{} ({way}): {read:?}", device.name);
        }
    }
}
