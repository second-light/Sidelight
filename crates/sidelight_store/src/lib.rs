//! Sidelight's saved data, `accounts.json`: the signed-in Apple accounts, Auto Refresh's list of phones and their
//! apps, and a few settings.

mod account;
mod app_updates;
mod refresh;
mod store;

pub use account::{GsaAccount, account_from_session};
pub use app_updates::AppVersion;
pub use refresh::{RefreshApp, RefreshDevice, RemoteLink};
pub use store::AccountStore;
