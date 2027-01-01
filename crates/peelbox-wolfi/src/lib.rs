//! The Wolfi package index: which packages exist, and which versions of a versioned package
//! (`nodejs-22`, `python-3.13`). Detection picks toolchain and runtime packages from it, and
//! validation checks every package it chose against it.
//!
//! This crate only parses. The caller fetches [`apkindex_url`] and hands the bytes to
//! [`WolfiPackageIndex::from_apkindex`], so detection itself never touches the network.

use std::collections::HashSet;
use std::io::Read;

use anyhow::{Context, Result};

/// Where Wolfi publishes the index for an APK architecture (`x86_64`, `aarch64`).
pub fn apkindex_url(apk_arch: &str) -> String {
    format!("https://packages.wolfi.dev/os/{apk_arch}/APKINDEX.tar.gz")
}

/// The APK architecture name of an OCI architecture (`amd64` is `x86_64`).
pub fn apk_arch(oci_arch: &str) -> Option<&'static str> {
    match oci_arch {
        "amd64" => Some("x86_64"),
        "arm64" => Some("aarch64"),
        _ => None,
    }
}

#[derive(Clone)]
pub struct WolfiPackageIndex {
    packages: HashSet<String>,
}

impl WolfiPackageIndex {
    /// Parses `APKINDEX.tar.gz` as Wolfi serves it.
    pub fn from_apkindex(tar_gz: &[u8]) -> Result<Self> {
        if tar_gz.is_empty() {
            anyhow::bail!("the APKINDEX archive is empty");
        }
        let mut tar_data = Vec::new();
        flate2::read::MultiGzDecoder::new(tar_gz)
            .read_to_end(&mut tar_data)
            .context("decompress APKINDEX.tar.gz")?;

        let mut archive = tar::Archive::new(&tar_data[..]);
        for entry in archive.entries().context("read APKINDEX.tar.gz")? {
            let mut entry = entry.context("read an APKINDEX.tar.gz entry")?;
            if entry.path().context("read an entry path")?.to_str() != Some("APKINDEX") {
                continue;
            }
            let mut content = String::new();
            entry
                .read_to_string(&mut content)
                .context("read APKINDEX: not UTF-8 text")?;
            let index = Self::from_names(
                content
                    .lines()
                    .filter_map(|line| line.strip_prefix("P:"))
                    .map(str::trim),
            );
            if index.packages.is_empty() {
                anyhow::bail!("APKINDEX lists no packages (no `P:<name>` lines)");
            }
            return Ok(index);
        }
        anyhow::bail!("APKINDEX.tar.gz holds no APKINDEX file")
    }

    /// An index of these package names; empty names are dropped.
    pub fn from_names<S: AsRef<str>>(names: impl IntoIterator<Item = S>) -> Self {
        Self {
            packages: names
                .into_iter()
                .map(|n| n.as_ref().to_string())
                .filter(|n| !n.is_empty())
                .collect(),
        }
    }

    /// Get versions for package prefix, sorted descending with semantic versioning.
    /// Filters out non-numeric versions and package variants.
    pub fn get_versions(&self, package_prefix: &str) -> Vec<String> {
        let mut versions = Vec::new();
        let prefix_with_dash = format!("{}-", package_prefix);

        for package in &self.packages {
            if let Some(version) = package.strip_prefix(&prefix_with_dash) {
                if !version.chars().next().is_some_and(|c| c.is_ascii_digit()) {
                    continue;
                }

                if version.contains('-') {
                    continue;
                }

                versions.push(version.to_string());
            }
        }

        versions.sort_by(|a, b| {
            let parse_version = |v: &str| -> Vec<u32> {
                v.split('.').filter_map(|s| s.parse::<u32>().ok()).collect()
            };

            let a_parts = parse_version(a);
            let b_parts = parse_version(b);

            for i in 0..a_parts.len().max(b_parts.len()) {
                let a_part = a_parts.get(i).copied().unwrap_or(0);
                let b_part = b_parts.get(i).copied().unwrap_or(0);

                match b_part.cmp(&a_part) {
                    std::cmp::Ordering::Equal => continue,
                    other => return other,
                }
            }

            std::cmp::Ordering::Equal
        });

        versions
    }

    /// Get latest version for package prefix (e.g., "nodejs" → "nodejs-22").
    pub fn get_latest_version(&self, package_prefix: &str) -> Option<String> {
        self.get_versions(package_prefix)
            .first()
            .map(|version| format!("{}-{}", package_prefix, version))
    }

    /// Get the preferred stable version for a package prefix.
    ///
    /// For ecosystems where the very latest version often lacks broad package
    /// compatibility (Python, Elixir), this returns the second-latest minor
    /// version — matching how PaaS providers like Heroku and Railway default
    /// to a well-established stable release rather than bleeding edge.
    ///
    /// Falls back to `get_latest_version` if fewer than 2 versions are available.
    pub fn get_preferred_stable_version(&self, package_prefix: &str) -> Option<String> {
        self.get_stable_version_at_offset(package_prefix, 1)
    }

    /// Get a stable version at a specific offset from the latest.
    ///
    /// - offset 0 = latest (same as `get_latest_version`)
    /// - offset 1 = second-latest (same as `get_preferred_stable_version`)
    /// - offset 2 = third-latest (e.g., Python where N-2 has broadest wheel support)
    ///
    /// Clamps to the last available version if offset exceeds the list length.
    pub fn get_stable_version_at_offset(
        &self,
        package_prefix: &str,
        offset: usize,
    ) -> Option<String> {
        let versions = self.get_versions(package_prefix);
        if versions.is_empty() {
            return None;
        }
        let idx = offset.min(versions.len() - 1);
        Some(format!("{}-{}", package_prefix, versions[idx]))
    }

    /// Check if exact package name exists (e.g., "build-base", "nodejs-22").
    pub fn has_package(&self, package_name: &str) -> bool {
        self.packages.contains(package_name)
    }

    /// Find best version match (exact or prefix match).
    pub fn match_version(
        &self,
        package_prefix: &str,
        requested: &str,
        available: &[String],
    ) -> Option<String> {
        if available.contains(&requested.to_string()) {
            return Some(format!("{}-{}", package_prefix, requested));
        }

        for version in available {
            if version.starts_with(requested) {
                return Some(format!("{}-{}", package_prefix, version));
            }
        }

        None
    }

    pub fn all_packages(&self) -> Vec<String> {
        let mut packages: Vec<_> = self.packages.iter().cloned().collect();
        packages.sort();
        packages
    }

    /// The frozen index in `testdata/wolfi-packages.txt` (one name per line), which the
    /// fixture snapshots were recorded against. `hack/update-wolfi-test-index.sh` refreshes it.
    #[cfg(any(test, feature = "test-index"))]
    pub fn for_tests() -> Self {
        Self::from_names(include_str!("../testdata/wolfi-packages.txt").lines())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_get_versions_nodejs() {
        let index = WolfiPackageIndex::for_tests();
        let versions = index.get_versions("nodejs");
        assert!(!versions.is_empty(), "Should have nodejs versions");
        assert!(versions.contains(&"22".to_string()) || versions.contains(&"23".to_string()));
    }

    #[test]
    fn test_get_versions_python() {
        let index = WolfiPackageIndex::for_tests();
        let versions = index.get_versions("python");
        assert!(!versions.is_empty(), "Should have python versions");
    }

    #[test]
    fn test_get_latest_version() {
        let index = WolfiPackageIndex::for_tests();
        assert!(index.get_latest_version("nodejs").is_some());
        assert!(index.get_latest_version("python").is_some());
        assert!(index.get_latest_version("openjdk").is_some());
    }

    #[test]
    fn test_has_package() {
        let index = WolfiPackageIndex::for_tests();
        // Real Wolfi uses versioned packages
        assert!(index.get_latest_version("rust").is_some());
        assert!(index.has_package("build-base"));
        assert!(index.has_package("ca-certificates"));
        assert!(!index.has_package("nonexistent-package-12345"));
    }

    #[test]
    fn test_match_version_exact() {
        let index = WolfiPackageIndex::for_tests();
        let available = index.get_versions("nodejs");

        if let Some(first_version) = available.first() {
            assert_eq!(
                index.match_version("nodejs", first_version, &available),
                Some(format!("nodejs-{}", first_version))
            );
        }
    }

    #[test]
    fn test_match_version_no_match() {
        let index = WolfiPackageIndex::for_tests();
        let available = vec!["22".to_string(), "20".to_string()];

        assert_eq!(index.match_version("nodejs", "99999", &available), None);
    }

    fn apkindex(content: &str) -> Vec<u8> {
        use std::io::Write;
        let mut tar = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_gnu();
        header.set_size(content.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        tar.append_data(&mut header, "APKINDEX", content.as_bytes())
            .unwrap();
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(&tar.into_inner().unwrap()).unwrap();
        gz.finish().unwrap()
    }

    #[test]
    fn parses_the_package_names_of_an_apkindex() {
        let index = WolfiPackageIndex::from_apkindex(&apkindex(
            "C:Q1abc=\nP:nodejs-22\nV:22.1.0-r0\n\nP:build-base\nV:1-r8\n",
        ))
        .unwrap();
        assert_eq!(index.all_packages(), ["build-base", "nodejs-22"]);
    }

    #[test]
    fn rejects_an_apkindex_without_packages() {
        assert!(WolfiPackageIndex::from_apkindex(&apkindex("V:1\n")).is_err());
        assert!(WolfiPackageIndex::from_apkindex(b"").is_err());
        assert!(WolfiPackageIndex::from_apkindex(b"not gzip").is_err());
    }

    #[test]
    fn the_index_url_names_the_apk_architecture() {
        assert_eq!(
            apkindex_url(apk_arch("arm64").unwrap()),
            "https://packages.wolfi.dev/os/aarch64/APKINDEX.tar.gz"
        );
        assert_eq!(apk_arch("amd64"), Some("x86_64"));
        assert_eq!(apk_arch("riscv64"), None);
    }
}
