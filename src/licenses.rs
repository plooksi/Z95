//! Dependency license listing shown in Settings.
//!
//! The data is generated at development time with cargo-about (see `about.toml`
//! for the accepted-license configuration) and slimmed to the fields this
//! module needs:
//!
//! ```text
//! cargo install --locked --features cli cargo-about
//! cargo about generate --format json -o licenses.raw.json --locked
//! python tools/slim_licenses.py licenses.raw.json assets/licenses.json
//! ```
//!
//! The result (`assets/licenses.json`) is embedded with `include_str!`, so the
//! shipped app needs nothing at run time. Regenerate it whenever dependencies
//! change.

use std::sync::OnceLock;

use serde::Deserialize;

const RAW: &str = include_str!("../assets/licenses.json");

/// One dependency crate in the listing.
#[derive(Debug, Clone, Deserialize)]
pub struct Dependency {
    pub name: String,
    pub version: String,
    pub authors: String,
    /// License expression from the crate's metadata, e.g. "MIT OR Apache-2.0".
    pub license: String,
    pub repository: String,
    /// Indices into [`Data::licenses`] for the license text(s) cargo-about
    /// associates with this crate (its primary license file in practice).
    pub licenses: Vec<usize>,
}

/// One license text (de-duplicated by id + text).
#[derive(Debug, Clone, Deserialize)]
pub struct LicenseText {
    pub id: String,
    pub name: String,
    pub text: String,
}

#[derive(Debug, Default, Deserialize)]
pub struct Data {
    pub crates: Vec<Dependency>,
    pub licenses: Vec<LicenseText>,
}

static DATA: OnceLock<Data> = OnceLock::new();

/// The embedded listing, parsed once on first use. Falls back to an empty
/// listing rather than failing if the generated file is ever malformed —
/// but says so: silently empty looked exactly like "no dependencies", and
/// the completeness test below is the guard that keeps this honest.
pub fn data() -> &'static Data {
    DATA.get_or_init(|| match serde_json::from_str(RAW) {
        Ok(data) => data,
        Err(e) => {
            eprintln!("z95: embedded licenses listing is malformed ({e}); showing none");
            Data::default()
        }
    })
}

#[cfg(test)]
mod tests {
    use super::{data};

    /// The embedded generated listing must actually be there and self-consistent:
    /// every crate points at license texts that exist and are non-empty. (Counts
    /// themselves are not asserted — they change with the dependency tree.)
    #[test]
    fn embedded_listing_is_complete_and_consistent() {
        let data = data();
        assert!(!data.crates.is_empty(), "no dependency crates embedded");
        assert!(!data.licenses.is_empty(), "no license texts embedded");
        for dep in &data.crates {
            assert!(!dep.license.is_empty(), "{} has no license expression", dep.name);
            assert!(
                !dep.licenses.is_empty(),
                "{} has no license text",
                dep.name
            );
            for idx in &dep.licenses {
                let text = &data.licenses[*idx];
                assert!(!text.id.is_empty());
                assert!(!text.text.trim().is_empty(), "{} license {} is empty", dep.name, text.id);
            }
        }
    }
}
