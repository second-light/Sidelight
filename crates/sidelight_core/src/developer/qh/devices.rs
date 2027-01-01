//! The team's registered devices.

use plist::Date;
use serde::Deserialize;

use super::{Platform, QHResponseMeta};
use crate::developer::DeveloperSession;
use crate::{Error, udid as device_udid};

impl DeveloperSession {
    pub async fn qh_list_devices(&self, team_id: &str) -> Result<DevicesResponse, Error> {
        self.qh("ios/listDevices", &[("teamId", team_id.into())])
            .await
    }

    pub async fn qh_add_device(
        &self,
        team_id: &str,
        name: &str,
        udid: &str,
        platform: Platform,
    ) -> Result<DeviceResponse, Error> {
        let mut fields = vec![
            ("teamId", team_id.into()),
            ("name", name.into()),
            ("deviceNumber", device_udid::canonical(udid).as_ref().into()),
        ];
        fields.extend(platform.fields());
        self.qh("ios/addDevice", &fields).await
    }

    pub async fn qh_get_device(&self, team_id: &str, udid: &str) -> Result<Option<Device>, Error> {
        Ok(self
            .qh_list_devices(team_id)
            .await?
            .devices
            .into_iter()
            .find(|device| device_udid::same(&device.device_number, udid)))
    }

    /// The device as registered, registering it first if it isn't.
    pub async fn qh_ensure_device(
        &self,
        team_id: &str,
        name: &str,
        udid: &str,
        platform: Platform,
    ) -> Result<Device, Error> {
        match self.qh_get_device(team_id, udid).await? {
            Some(device) => Ok(device),
            None => Ok(self
                .qh_add_device(team_id, name, udid, platform)
                .await?
                .device),
        }
    }
}

#[derive(Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct DevicesResponse {
    pub devices: Vec<Device>,
    #[serde(flatten)]
    pub meta: QHResponseMeta,
}

#[derive(Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct DeviceResponse {
    pub device: Device,
    #[serde(flatten)]
    pub meta: QHResponseMeta,
}

#[derive(Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Device {
    pub device_id: String,
    pub name: String,
    pub device_number: String,
    pub device_platform: String,
    pub status: String,
    pub device_class: String,
    pub expiration_date: Option<Date>,
}
