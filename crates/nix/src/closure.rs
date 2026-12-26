use std::collections::{BTreeMap, BTreeSet};

use flake_updater_contracts::status::{ChangeKind, ClosureDiff, PackageChange};

use crate::{NixError, NixTools, run_nix};

struct Entry {
    name: String,
    version: Option<String>,
    size: u64,
}

/// Closure diff per the Nix rules: `nix path-info -r -s <path>` lines are
/// `<path> <narSize>`. The name is derived from the store path basename by
/// dropping the hash, stripping one trailing output suffix, then splitting
/// at the first `-` not followed by a letter. Names without a version on
/// either side are dropped, since there is nothing to compare.
pub fn closure_diff(tools: &NixTools, old: &str, new: &str) -> Result<ClosureDiff, NixError> {
    let old_entries = path_info(tools, old)?;
    let new_entries = path_info(tools, new)?;
    let old_size = old_entries.iter().map(|entry| entry.size).sum();
    let new_size = new_entries.iter().map(|entry| entry.size).sum();

    let old_versions = group_versions(&old_entries);
    let new_versions = group_versions(&new_entries);

    let mut names: BTreeSet<&String> = old_versions.keys().collect();
    names.extend(new_versions.keys());

    let mut packages = Vec::new();
    for name in names {
        let old_set = old_versions.get(name).cloned().unwrap_or_default();
        let new_set = new_versions.get(name).cloned().unwrap_or_default();
        if old_set == new_set {
            continue;
        }
        let kind = if old_set.is_empty() {
            ChangeKind::Added
        } else if new_set.is_empty() {
            ChangeKind::Removed
        } else {
            ChangeKind::Changed
        };
        packages.push(PackageChange {
            name: name.clone(),
            kind,
            old: old_set.into_iter().collect(),
            new: new_set.into_iter().collect(),
        });
    }

    Ok(ClosureDiff {
        packages,
        old_size,
        new_size,
    })
}

fn path_info(tools: &NixTools, path: &str) -> Result<Vec<Entry>, NixError> {
    let output = run_nix(tools, &["path-info", "-r", "-s", path])?;
    let mut entries = Vec::new();
    for line in output.lines() {
        let mut parts = line.split_whitespace();
        let (Some(store_path), Some(size)) = (parts.next(), parts.next()) else {
            continue;
        };
        let Ok(size) = size.parse::<u64>() else {
            continue;
        };
        let (name, version) = derive_name(store_path);
        entries.push(Entry {
            name,
            version,
            size,
        });
    }
    Ok(entries)
}

fn group_versions(entries: &[Entry]) -> BTreeMap<String, BTreeSet<String>> {
    let mut grouped: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for entry in entries {
        if let Some(version) = &entry.version {
            grouped
                .entry(entry.name.clone())
                .or_default()
                .insert(version.clone());
        }
    }
    grouped
}

/// `(name, version)` derived from a store path's basename.
fn derive_name(store_path: &str) -> (String, Option<String>) {
    let basename = store_path.rsplit('/').next().unwrap_or(store_path);
    match basename.split_once('-') {
        Some((_hash, rest)) => split_name_version(strip_output_suffix(rest)),
        None => (basename.to_string(), None),
    }
}

fn strip_output_suffix(rest: &str) -> &str {
    if let Some(dash) = rest.rfind('-') {
        let suffix = &rest[dash + 1..];
        let is_output_suffix = suffix == "lib32"
            || suffix == "lib64"
            || (!suffix.is_empty() && suffix.chars().all(|c| c.is_ascii_lowercase()));
        if is_output_suffix {
            return &rest[..dash];
        }
    }
    rest
}

fn split_name_version(rest: &str) -> (String, Option<String>) {
    let mut search_from = 0;
    while let Some(offset) = rest[search_from..].find('-') {
        let position = search_from + offset;
        let next_is_letter = rest[position + 1..]
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic());
        if !next_is_letter {
            return (
                rest[..position].to_string(),
                Some(rest[position + 1..].to_string()),
            );
        }
        search_from = position + 1;
    }
    (rest.to_string(), None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_a_simple_name_and_version() {
        assert_eq!(
            derive_name("/nix/store/abcdefghijklmnopqrstuvwxyz012345-hello-2.12"),
            ("hello".to_string(), Some("2.12".to_string()))
        );
    }

    #[test]
    fn keeps_hyphenated_names_together() {
        assert_eq!(
            derive_name("/nix/store/abcdefghijklmnopqrstuvwxyz012345-linux-firmware-20230625"),
            ("linux-firmware".to_string(), Some("20230625".to_string()))
        );
    }

    #[test]
    fn strips_a_trailing_output_suffix_before_splitting() {
        assert_eq!(
            derive_name("/nix/store/abcdefghijklmnopqrstuvwxyz012345-openssl-3.0.9-dev"),
            ("openssl".to_string(), Some("3.0.9".to_string()))
        );
    }

    #[test]
    fn strips_lib32_and_lib64_suffixes() {
        assert_eq!(
            derive_name("/nix/store/abcdefghijklmnopqrstuvwxyz012345-glibc-2.38-lib32"),
            ("glibc".to_string(), Some("2.38".to_string()))
        );
        assert_eq!(
            derive_name("/nix/store/abcdefghijklmnopqrstuvwxyz012345-glibc-2.38-lib64"),
            ("glibc".to_string(), Some("2.38".to_string()))
        );
    }

    #[test]
    fn a_name_without_a_dash_has_no_version() {
        assert_eq!(
            derive_name("/nix/store/abcdefghijklmnopqrstuvwxyz012345-source"),
            ("source".to_string(), None)
        );
    }

    #[test]
    fn grouping_drops_names_without_a_version_on_either_side() {
        let entries = vec![
            Entry {
                name: "source".to_string(),
                version: None,
                size: 0,
            },
            Entry {
                name: "hello".to_string(),
                version: Some("2.12".to_string()),
                size: 0,
            },
        ];
        let grouped = group_versions(&entries);
        assert!(!grouped.contains_key("source"));
        assert_eq!(
            grouped.get("hello"),
            Some(&BTreeSet::from(["2.12".to_string()]))
        );
    }
}
