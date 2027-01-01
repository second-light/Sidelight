//! A device's UDID in the form Apple expects and a way to match two spellings of the same device.

use serde::{Deserialize, Deserializer};
use std::borrow::Cow;
use std::collections::{BTreeMap, btree_map::Entry};

/// Adds the hyphen after the first eight characters when `udid` is a bare 24-character hex identifier (as Windows
/// reports modern iPhones and iPads), leaving its case and every other kind of identifier as they were.
pub fn canonical(udid: &str) -> Cow<'_, str> {
    if udid.len() == 24 && udid.bytes().all(|b| b.is_ascii_hexdigit()) {
        Cow::Owned(format!("{}-{}", &udid[..8], &udid[8..]))
    } else {
        Cow::Borrowed(udid)
    }
}

/// A saved UDID, read with its hyphen: an older Sidelight could save one without.
pub fn read_udid<'de, D: Deserializer<'de>>(saved: D) -> Result<String, D::Error> {
    String::deserialize(saved).map(|udid| canonical(&udid).into_owned())
}

/// `read_udid` for a saved map by UDID. Of two entries for one device, `join` puts the bare one's into the other.
pub fn read_udid_map<'de, D, M, V>(saved: D, join: impl Fn(&mut V, V)) -> Result<M, D::Error>
where
    D: Deserializer<'de>,
    M: FromIterator<(String, V)>,
    V: Deserialize<'de>,
{
    let mut joined = BTreeMap::new();
    // Sorted, so the one with the hyphen comes first.
    for (udid, value) in BTreeMap::<String, V>::deserialize(saved)? {
        match joined.entry(canonical(&udid).into_owned()) {
            Entry::Vacant(new) => drop(new.insert(value)),
            Entry::Occupied(mut whole) => join(whole.get_mut(), value),
        }
    }
    Ok(joined.into_iter().collect())
}

/// `read_udid_map`, keeping only the one with the hyphen.
pub fn read_udid_keys<'de, D, M, V>(saved: D) -> Result<M, D::Error>
where
    D: Deserializer<'de>,
    M: FromIterator<(String, V)>,
    V: Deserialize<'de>,
{
    read_udid_map(saved, |_, _| {})
}

/// Whether `a` and `b` name the same device, treating a bare 24-character hex UDID and its `8-16` hyphenated form as
/// the same, and ignoring ASCII letter case.
pub(crate) fn same(a: &str, b: &str) -> bool {
    match (modern_parts(a), modern_parts(b)) {
        (Some((a_head, a_tail)), Some((b_head, b_tail))) => {
            a_head.eq_ignore_ascii_case(b_head) && a_tail.eq_ignore_ascii_case(b_tail)
        }
        _ => a.eq_ignore_ascii_case(b),
    }
}

/// The `8` and `16` ASCII hex halves of a modern UDID, whether it has its hyphen or not.
fn modern_parts(udid: &str) -> Option<(&str, &str)> {
    if udid.len() == 24 && udid.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Some((&udid[..8], &udid[8..]));
    }
    if udid.len() == 25
        && let Some((head, tail)) = udid.split_once('-')
        && head.len() == 8
        && tail.len() == 16
        && head.bytes().all(|b| b.is_ascii_hexdigit())
        && tail.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Some((head, tail));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_inserts_hyphen_only_into_bare_24_hex_preserving_case_and_zeros() {
        let bare = "00008030001a2B3c4D5e802E";
        let canonical_form = canonical(bare);
        assert!(matches!(canonical_form, Cow::Owned(_)));
        assert_eq!(canonical_form, "00008030-001a2B3c4D5e802E");

        let leading_zeros = canonical("000080000000000000000001");
        assert!(matches!(leading_zeros, Cow::Owned(_)));
        assert_eq!(leading_zeros, "00008000-0000000000000001");
    }

    #[test]
    fn canonical_borrows_everything_else_unchanged() {
        for other in [
            "00008030-001A2B3C4D5E802E",
            "2b6f0cc904d137be2e1730235f5664094b831186",
            "11111111-2222-3333-4444-555555555555",
            "0000803-0001A2B3C4D5E802E",
            "000080300-01A2B3C4D5E802E",
            "00008000-00000000-00000001",
            "00008000-000000000000000g",
            "00008000000000000000000g",
            "00008000０000000000000001",
            " 000080000000000000000001",
            "000080000000000000000001 ",
            "00008000000000000000001",
            "0000800000000000000000001",
            "",
        ] {
            let result = canonical(other);
            assert!(matches!(result, Cow::Borrowed(_)), "{other}");
            assert_eq!(result, other);
        }
    }

    #[test]
    fn same_matches_compact_and_hyphenated_modern_udids_regardless_of_case() {
        let compact = "00008030001a2B3c4D5e802e";
        let dashed = "00008030-001A2b3C4d5E802E";
        assert!(same(compact, dashed));
        assert!(same(dashed, compact));
        assert!(same(compact, "00008030001A2B3C4D5E802E"));
        assert!(same(dashed, "00008030-001a2b3c4d5e802e"));
        assert!(same(
            "000080000000000000000001",
            "00008000-0000000000000001"
        ));
    }

    #[test]
    fn same_handles_legacy_uuids_and_rejects_mismatches() {
        let legacy = "2b6f0cc904d137be2e1730235f5664094b831186";
        assert!(same(legacy, "2B6F0CC904D137BE2E1730235F5664094B831186"));
        let uuid = "11111111-2222-3333-4444-555555555555";
        assert!(same(uuid, "11111111-2222-3333-4444-555555555555"));
        assert!(same("", ""));

        for (a, b) in [
            ("00008000-0000000000000001", "000080000000000000000002"),
            ("000080000000000000000001", "00008000-0000000000000002"),
            ("0000800-00000000000000001", "000080000000000000000001"),
            ("000080000-000000000000001", "000080000000000000000001"),
            ("00008000-00000000-00000001", "000080000000000000000001"),
            ("00008000-00000000-00000001", "00008000-0000000000000001"),
            ("00008000０000000000000001", "00008000-0000000000000001"),
            (" 000080000000000000000001", "00008000-0000000000000001"),
            ("000080000000000000000001 ", "00008000-0000000000000001"),
            ("00008000000000000000001", "00008000-0000000000000001"),
            ("", "00008000-0000000000000001"),
            (legacy, "2b6f0cc9-04d137be2e1730235f5664094b831186"),
            (uuid, "11111111222233334444555555555555"),
        ] {
            assert!(!same(a, b), "{a} vs {b}");
            assert!(!same(b, a), "{b} vs {a}");
        }
    }
}
