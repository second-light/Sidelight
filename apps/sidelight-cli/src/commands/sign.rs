//! `sidelight-cli sign`: signs an app (a .app folder in place, or an .ipa) ad hoc, with PEM files or through the saved
//! Apple ID, and can install it on a device or this Mac.

use std::io::IsTerminal;
use std::path::PathBuf;
use std::time::SystemTime;

use anyhow::{Result, anyhow};
use clap::Args;
use dialoguer::Select;
use sidelight_core::developer::qh::certs::Cert;
use sidelight_core::{AtTheLimit, CertificateIdentity, MobileProvision};
use sidelight_utils::{Bundle, Device, Package, Signer, SignerMode, SignerOptions};

use super::device::{ThisMac, pick_device};
use super::{data_folder, pick_team, signed_in};

#[derive(Args)]
#[command(arg_required_else_help = true)]
pub struct SignArgs {
    /// Path to the app bundle or package to sign (.app or .ipa)
    #[arg(long, short, value_name = "PACKAGE")]
    package: PathBuf,
    /// PEM files for certificate and private key
    #[arg(long = "pem", value_name = "PEM", num_args = 1..)]
    pem_files: Option<Vec<PathBuf>>,
    /// Use Apple ID credentials for signing
    #[arg(long = "apple-id")]
    pub(crate) apple_id: bool,
    /// Provisioning profile files to embed
    #[arg(long = "provision", value_name = "PROVISION")]
    provisioning_files: Option<PathBuf>,
    /// Custom bundle identifier to set
    #[arg(long = "custom-identifier", value_name = "BUNDLE_ID")]
    bundle_identifier: Option<String>,
    /// Custom bundle name to set
    #[arg(long = "custom-name", value_name = "NAME")]
    name: Option<String>,
    /// Custom bundle version to set
    #[arg(long = "custom-version", value_name = "VERSION")]
    version: Option<String>,
    /// Perform ad-hoc signing (no certificate required)
    #[arg(long, short, num_args = 1..)]
    tweaks: Option<Vec<PathBuf>>,
    /// Register device and install after signing
    #[arg(long)]
    register_and_install: bool,
    /// Send only what changed since the last install to this device
    #[arg(long, requires = "register_and_install")]
    update: bool,
    /// Device UDID to register and install to (will prompt if not provided)
    #[arg(long, value_name = "UDID")]
    udid: Option<String>,
    /// At Apple's limit on certificates, with every one made by another tool, revoke this one (its serial number)
    #[arg(long, value_name = "SERIAL", requires = "apple_id")]
    revoke_certificate: Option<String>,
    /// Output path for signed .ipa (only for .ipa input)
    #[arg(long, short, value_name = "OUTPUT")]
    output: Option<PathBuf>,
    #[command(flatten)]
    mac: ThisMac,
}

pub async fn execute(args: SignArgs) -> Result<()> {
    let in_place = args.package.is_dir();
    if !in_place && !args.apple_id && args.output.is_none() {
        return Err(anyhow!(
            "-o/--output is required when signing an .ipa without --apple-id (ad-hoc mode)."
        ));
    }

    // An .ipa is unpacked into a work folder that lasts as long as `package`.
    let (bundle, package) = if in_place {
        log::warn!("⚠️  Signing bundle in place: {}", args.package.display());
        if args.output.is_some() {
            log::warn!(
                "Note: -o/--output flag is ignored for .app bundles (in-place signing only)"
            );
        }
        (Bundle::new(&args.package)?, None)
    } else {
        let package = Package::new(args.package.clone())?;
        (package.get_package_bundle()?, Some(package))
    };

    // PEM files come first; the Apple ID gives a team, its development certificate and its registrations.
    let apple = match (&args.pem_files, args.apple_id) {
        (None, true) => {
            let session = signed_in().await?;
            let team = pick_team(&session).await?;
            Some((session, team))
        }
        _ => None,
    };
    let identity = match (&args.pem_files, &apple) {
        (Some(files), _) => Some(CertificateIdentity::new_with_paths(Some(files.clone())).await?),
        (None, Some((session, team))) => {
            let mut at_limit = AtLimit {
                named: args.revoke_certificate.clone(),
                terminal: std::io::stdin().is_terminal() && std::io::stderr().is_terminal(),
                revoked_named: false,
            };
            let data = data_folder();
            let identity = CertificateIdentity::new_with_session(
                session,
                data,
                None,
                team,
                false,
                &mut at_limit,
            );
            Some(identity.await?)
        }
        (None, None) => None,
    };
    let options = SignerOptions {
        custom_identifier: args.bundle_identifier,
        custom_name: args.name,
        custom_version: args.version,
        tweaks: args.tweaks,
        mode: if identity.is_some() {
            SignerMode::Pem
        } else {
            SignerMode::Adhoc
        },
        ..Default::default()
    };
    let mut signer = Signer::new(identity, options);
    if let Some(path) = &args.provisioning_files {
        signer
            .provisioning_files
            .push(MobileProvision::load_with_path(path)?);
    }

    let on_mac = args.mac.chosen();
    let device = match (args.register_and_install, on_mac) {
        (false, _) => None,
        (true, true) => Some(this_mac()?),
        (true, false) => Some(pick_device(args.udid).await?),
    };
    // A phone on Wi-Fi is kept awake to the end: locked there, it dozes, closing every connection.
    let _awake = match &device {
        Some(device) => Some(device.kept_awake().await?),
        None => None,
    };

    match &apple {
        Some((session, team)) => {
            signer.modify_bundle(&bundle, &Some(team.clone())).await?;
            if let Some(device) = &device {
                log::info!("Registering device: {} ({})", device.name, device.udid);
                session
                    .qh_ensure_device(team, &device.name, &device.udid, device.platform())
                    .await?;
                if let Some(other) = signer.keep_installed_keychain(&bundle, device, team).await {
                    log::warn!(
                        "This app is on the device from another Apple ID (team {other}): it won't read what it kept in the keychain (some games then start a new game)"
                    );
                }
            }
            signer
                .register_bundle(&bundle, session, team, false)
                .await?;
        }
        None => signer.modify_bundle(&bundle, &None).await?,
    }
    signer.sign_bundle(&bundle).await?;

    if let Some(device) = &device {
        log::info!("Installing to device: {}", device.name);
        install(device, bundle.bundle_dir(), on_mac, args.update).await?;
        log::info!("Installation complete!");
    }

    if let Some(package) = package {
        match &args.output {
            Some(output) => {
                let signed = package.get_archive_based_on_path(bundle.bundle_dir())?;
                tokio::fs::copy(&signed, output).await?;
                log::info!("Saved signed package to: {}", output.display());
            }
            None => log::info!("Signed .ipa successfully (not archived, use -o to save)"),
        }
    }
    Ok(())
}

/// At Apple's limit on certificates, Sidelight's own go as ever; of other tools', the one `--revoke-certificate` names,
/// else one picked from a list in a terminal. With neither, none goes, and the log says how to choose one.
struct AtLimit {
    named: Option<String>,
    terminal: bool,
    /// The named one went already, and Apple is still at its limit.
    revoked_named: bool,
}

impl AtTheLimit for AtLimit {
    fn revoke_other(&mut self, certs: &[Cert]) -> Option<usize> {
        let rows: Vec<String> = certs.iter().map(row).collect();
        if let Some(serial) = &self.named {
            if self.revoked_named {
                log::error!("Revoked {serial}, and Apple's limit on certificates is still reached");
                return None;
            }
            let found = certs
                .iter()
                .position(|c| c.serial_number.eq_ignore_ascii_case(serial));
            self.revoked_named = found.is_some();
            if found.is_none() {
                log::error!(
                    "No certificate has serial number {serial}. They are:\n  {}",
                    rows.join("\n  ")
                );
            }
            return found;
        }
        if !self.terminal {
            log::error!(
                "Apple's limit on certificates is reached, and every one was made by another tool. To revoke one, run \
                 again with --revoke-certificate <serial number>; apps installed with it stop opening until they're \
                 installed again:\n  {}",
                rows.join("\n  ")
            );
            return None;
        }
        let cancel = certs.len();
        Select::new()
            .with_prompt(
                "Too many certificates. Choose one to revoke (apps installed with it stop opening until they're \
                 installed again)",
            )
            .items(rows.iter().map(String::as_str).chain(["Cancel"]))
            .default(cancel)
            .interact_opt()
            .ok()
            .flatten()
            .filter(|&i| i < cancel)
    }
}

/// A certificate as one line: who made it, when, and its serial number.
fn row(cert: &Cert) -> String {
    let day = |at: SystemTime| plist::Date::from(at).to_xml_format()[..10].to_string();
    let name = cert.machine_name.as_deref().unwrap_or("no name");
    let when = match cert.made_on() {
        Some(made) => format!("made {}", day(made)),
        None => format!("runs out {}", day(cert.expiration_date.into())),
    };
    format!("{name}, {when}, serial number {}", cert.serial_number)
}

/// This Mac, as Apple's device list knows it (by its UDID).
fn this_mac() -> Result<Device> {
    #[cfg(target_os = "macos")]
    let udid = sidelight_gestalt::get_udid();
    #[cfg(not(target_os = "macos"))]
    let udid = None::<String>;
    let udid = udid.filter(|udid| !udid.trim().is_empty());
    let udid = udid.ok_or_else(|| anyhow!("Could not determine this Mac's UDID"))?;
    Ok(Device::this_mac("My Mac".into(), udid))
}

/// Installs the signed app: on this Mac, or on the device whole or (`update`) only what changed since the last time.
async fn install(device: &Device, app: &PathBuf, on_mac: bool, update: bool) -> Result<()> {
    let progress = |percent| async move { log::info!("Installation progress: {percent}%") };
    if on_mac {
        sidelight_utils::install_app_mac(app).await?;
    } else if update {
        device
            .install_app_update(app, &data_folder().join("updates"), true, None, progress)
            .await?;
    } else {
        device.install_app(app, progress).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use sidelight_core::developer::qh::certs::CertsResponse;

    use super::*;

    /// The recorded list's two certificates, made by "iloader" and by a tool Apple keeps no name for.
    fn certificates() -> Vec<Cert> {
        let file = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../crates/sidelight_core/tests/fixtures/apple/qh-listAllDevelopmentCerts.plist"
        );
        let mut certs = plist::from_file::<_, CertsResponse>(file)
            .unwrap()
            .certificates;
        certs[0].machine_name = Some("iloader".into());
        certs[1].machine_name = None;
        certs[1].cert_content = None;
        certs[0].serial_number = "AB12".into();
        certs[1].serial_number = "CD34".into();
        certs
    }

    #[test]
    fn another_tools_certificate_goes_only_when_named_or_picked() {
        let certs = certificates();
        let named = |serial: &str, terminal| AtLimit {
            named: Some(serial.into()),
            terminal,
            revoked_named: false,
        };
        // Found ignoring case, and offered only once: still at the limit after it, none more goes
        let mut cd34 = named("cd34", false);
        assert_eq!(cd34.revoke_other(&certs), Some(1));
        assert_eq!(cd34.revoke_other(&certs[..1]), None);
        assert_eq!(named("EF56", true).revoke_other(&certs), None);
        // No option and no terminal to ask in: none, and no prompt waiting for ever
        let mut unasked = AtLimit {
            named: None,
            terminal: false,
            revoked_named: false,
        };
        assert_eq!(unasked.revoke_other(&certs), None);
        assert!(unasked.revoke_own(&certs[0]));
    }

    #[test]
    fn each_line_says_who_made_it_when_and_its_serial_number() {
        let certs = certificates();
        let made = certs[0].made_on().unwrap();
        let day = plist::Date::from(made).to_xml_format()[..10].to_string();
        assert_eq!(
            row(&certs[0]),
            format!("iloader, made {day}, serial number AB12")
        );
        let ends = plist::Date::from(SystemTime::from(certs[1].expiration_date)).to_xml_format();
        assert_eq!(
            row(&certs[1]),
            format!("no name, runs out {}, serial number CD34", &ends[..10])
        );
    }
}
