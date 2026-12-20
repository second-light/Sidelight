//! An app folder and the parts inside it that are signed on their own: extensions, frameworks and libraries.

use crate::{Error, PlistInfoTrait};
use goblin::mach::{
    fat::FAT_MAGIC,
    header::{MH_MAGIC, MH_MAGIC_64},
};
use plist::Value;
use std::{
    collections::HashMap,
    fs,
    io::Read,
    path::{Path, PathBuf},
};

/// A folder with an Info.plist, or a loose library (which has none).
#[derive(Debug, Clone)]
pub struct Bundle {
    bundle_dir: PathBuf,
    bundle_type: BundleType,
    info_plist_path: PathBuf,
}

#[derive(Debug, Clone, PartialEq)]
pub enum BundleType {
    App,
    AppExtension,
    Framework,
    Dylib,
    Unknown,
}

impl BundleType {
    /// The kind a folder's extension names; never `None`, anything unknown is `Unknown`.
    pub fn from_extension(extension: &str) -> Option<Self> {
        Some(match extension {
            "app" => Self::App,
            "appex" => Self::AppExtension,
            "framework" => Self::Framework,
            "dylib" => Self::Dylib,
            _ => Self::Unknown,
        })
    }

    /// Apps and their extensions are the parts with a profile and entitlements of their own.
    pub fn should_have_entitlements(&self) -> bool {
        matches!(self, Self::App | Self::AppExtension)
    }
}

impl Bundle {
    pub fn new<P: Into<PathBuf>>(bundle_path: P) -> Result<Self, Error> {
        let bundle_dir = bundle_path.into();
        let info_plist_path = bundle_dir.join("Info.plist");
        if !info_plist_path.exists() {
            return Err(Error::BundleInfoPlistMissing);
        }
        let extension = bundle_dir
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default();
        let bundle_type = BundleType::from_extension(extension).unwrap_or(BundleType::Unknown);
        Ok(Self {
            bundle_dir,
            bundle_type,
            info_plist_path,
        })
    }

    pub fn bundle_dir(&self) -> &PathBuf {
        &self.bundle_dir
    }

    pub fn bundle_type(&self) -> &BundleType {
        &self.bundle_type
    }

    /// This bundle and every part inside it, deepest first, so each part is signed before what holds it.
    /// Parts at the same depth keep the reverse of the order they were found in.
    pub fn collect_bundles_sorted(&self) -> Result<Vec<Bundle>, Error> {
        let mut all = Vec::new();
        parts_inside(&self.bundle_dir, &mut all)?;
        all.push(self.clone());
        all.sort_by_key(|b| b.bundle_dir.components().count());
        all.reverse();
        Ok(all)
    }

    /// Sets one top-level key; the file is always written back as XML.
    pub fn set_info_plist_key<V: Into<Value>>(&self, key: &str, value: V) -> Result<(), Error> {
        let mut info = Value::from_file(&self.info_plist_path)?;
        if let Some(keys) = info.as_dictionary_mut() {
            keys.insert(key.to_owned(), value.into());
        }
        info.to_file_xml(&self.info_plist_path)?;
        Ok(())
    }

    pub fn set_name(&self, new_name: &str) -> Result<(), Error> {
        self.set_info_plist_key("CFBundleDisplayName", new_name)?;
        self.set_info_plist_key("CFBundleName", new_name)
    }

    pub fn set_version(&self, new_version: &str) -> Result<(), Error> {
        self.set_info_plist_key("CFBundleShortVersionString", new_version)?;
        self.set_info_plist_key("CFBundleVersion", new_version)
    }

    /// Work out every ID before changing any plist: a reference can point up, down or across the tree.
    pub fn rewrite_identifiers(&self, new_id: &str) -> Result<(), Error> {
        let parts = self.collect_bundles_sorted()?;
        let changes = identifiers(&parts, Some(new_id)).map_err(Bundle::invalid_id)?;
        if !changes.is_empty() {
            for part in parts
                .iter()
                .filter(|p| p.bundle_type.should_have_entitlements())
            {
                let mut info = Value::from_file(&part.info_plist_path)?;
                if replace_ids(&mut info, &changes) {
                    info.to_file_xml(&part.info_plist_path)?;
                }
            }
        }
        Ok(())
    }

    /// Check an already signed app without modifying it.
    pub fn validate_identifiers(&self) -> Result<(), Box<Error>> {
        validate_ids(&self.collect_bundles_sorted()?).map_err(Bundle::invalid_id)?;
        Ok(())
    }

    pub(crate) fn invalid_id(&self) -> Error {
        Error::InvalidBundleId(
            self.bundle_dir
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
        )
    }
}

impl PlistInfoTrait for Bundle {
    fn info_string(&self, key: &str) -> Option<String> {
        let info = Value::from_file(&self.info_plist_path).ok()?;
        Some(info.as_dictionary()?.get(key)?.as_string()?.to_owned())
    }
}

fn suffix<'a>(parent: &str, child: &'a str) -> Option<&'a str> {
    child
        .strip_prefix(parent)?
        .strip_prefix('.')
        .filter(|s| !s.is_empty())
}

fn child_id(old_parent: &str, new_parent: &str, child: &str) -> String {
    let tail = suffix(old_parent, child).unwrap_or_else(|| {
        log::warn!(
            "Bundle ID {child} doesn't start with '{old_parent}.'; keeping its last component"
        );
        child.rsplit('.').next().unwrap()
    });
    format!("{new_parent}.{tail}")
}

/// The signing order reversed puts parents first. Keep original IDs by path, not by guessing a
/// parent from an ID prefix: injected extensions often have unrelated IDs.
fn identifiers<'a>(
    parts: &'a [Bundle],
    new_root: Option<&str>,
) -> Result<HashMap<String, String>, &'a Bundle> {
    let mut originals = HashMap::<&Path, String>::new();
    let mut changes = HashMap::<String, String>::new();
    for part in parts
        .iter()
        .rev()
        .filter(|p| p.bundle_type.should_have_entitlements())
    {
        let old = part
            .get_bundle_identifier()
            .filter(|s| !s.is_empty())
            .ok_or(part)?;
        let parent = part
            .bundle_dir
            .ancestors()
            .skip(1)
            .find_map(|p| originals.get(p));
        match (new_root, parent) {
            (Some(new), None) if old != new => {
                changes.insert(old.clone(), new.to_owned());
            }
            (Some(_), Some(id)) if changes.contains_key(id) || suffix(id, &old).is_none() => {
                let new = child_id(id, changes.get(id).unwrap_or(id), &old);
                if old == *id || new.ends_with('.') {
                    return Err(part);
                }
                changes.insert(old.clone(), new);
            }
            (None, Some(id)) if suffix(id, &old).is_none() => return Err(part),
            _ => {}
        }
        originals.insert(&part.bundle_dir, old);
    }
    Ok(changes)
}

/// Return the offending bundle, if any, before registering or signing even the first part.
pub(crate) fn validate_ids(parts: &[Bundle]) -> Result<(), &Bundle> {
    identifiers(parts, None).map(|_| ())
}

/// Only whole ID values are references. Don't replace substrings in URLs or unrelated identifiers.
fn replace_ids(value: &mut Value, changes: &HashMap<String, String>) -> bool {
    let mut changed = false;
    match value {
        Value::String(id) => {
            if let Some(new) = changes.get(id) {
                id.clone_from(new);
                changed = true;
            }
        }
        Value::Dictionary(keys) => {
            for (key, value) in keys.iter_mut() {
                if !matches!(
                    key.as_str(),
                    "CFBundleExecutable" | "CFBundleDisplayName" | "CFBundleName"
                ) {
                    changed |= replace_ids(value, changes);
                }
            }
        }
        Value::Array(values) => {
            for value in values {
                changed |= replace_ids(value, changes);
            }
        }
        _ => {}
    }
    changed
}

/// Include the contents of nested apps too. Never follow a link back into the tree.
fn parts_inside(folder: &Path, found: &mut Vec<Bundle>) -> Result<(), Error> {
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_symlink() {
            continue;
        }
        let path = entry.path();
        if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
            if kind.is_file() && is_library(&path, name) {
                found.push(Bundle {
                    bundle_dir: path,
                    bundle_type: BundleType::Dylib,
                    info_plist_path: PathBuf::new(),
                });
                continue;
            }
            if kind.is_dir() && name.contains('.') {
                match Bundle::new(&path) {
                    Ok(bundle) => found.push(bundle),
                    Err(_) if name.ends_with(".appex") || name.ends_with(".app") => {
                        return Err(Error::InvalidBundleId(name.to_owned()));
                    }
                    Err(_) => {}
                }
            }
        }
        if kind.is_dir() {
            parts_inside(&path, found)?;
        }
    }
    Ok(())
}

/// A real file (not a link) named as a library, starting with a Mach-O or universal program's magic number in
/// either byte order.
fn is_library(path: &Path, name: &str) -> bool {
    if !(name.ends_with(".dylib") || name.ends_with(".so")) {
        return false;
    }
    let mut magic = [0; 4];
    let read = fs::File::open(path).and_then(|mut file| file.read_exact(&mut magic));
    let known = |m: u32| matches!(m, MH_MAGIC | MH_MAGIC_64 | FAT_MAGIC);
    read.is_ok() && (known(u32::from_be_bytes(magic)) || known(u32::from_le_bytes(magic)))
}

#[cfg(test)]
mod tests {
    use super::child_id;

    #[test]
    fn child_ids_follow_their_parent() {
        assert_eq!(child_id("a.b", "new", "a.b.share"), "new.share");
        assert_eq!(child_id("a.b", "a.b", "a.b.share"), "a.b.share");
        assert_eq!(
            child_id("a.b", "new", "a.bad.external.widget"),
            "new.widget"
        );
        assert_eq!(child_id("a.b", "new", "a.b.clip.small"), "new.clip.small");
        let watch = child_id("a.b", "a.b.TEAM", "a.b.watch");
        assert_eq!(
            child_id("a.b.watch", &watch, "a.b.watch.widget"),
            "a.b.TEAM.watch.widget"
        );
    }
}
