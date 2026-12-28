//! Local, offline candidate retrieval over the bundled catalog.
//!
//! Token overlap on names and publishers is used ONLY to shortlist candidates
//! for an explicit, user-requested AI comparison or an assistant search. It
//! never creates a match by itself and never authorizes an installation.
use std::collections::{BTreeSet, HashMap};

use serde::Serialize;

use super::{Availability, Catalog, Evidence, PackageReference, PlatformSupport, Product, winget};
use crate::model::Platform;

/// Upper bound on candidates returned by one retrieval.
pub const MAX_CANDIDATES: usize = 20;

const STOP_WORDS: &[&str] = &[
    "the",
    "and",
    "for",
    "of",
    "inc",
    "llc",
    "ltd",
    "corp",
    "corporation",
    "co",
    "gmbh",
    "ag",
    "sa",
    "bv",
    "pty",
    "limited",
    "company",
    "x64",
    "x86",
    "amd64",
    "arm64",
    "bit",
    "64bit",
    "32bit",
    "setup",
    "installer",
    "version",
    "user",
    "machine",
    "edition",
    "app",
    "application",
];

/// One shortlisted catalog product. Package references are catalog data
/// resolved by code; they are never produced by a model.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Candidate {
    pub id: String,
    pub name: String,
    pub publisher: Option<String>,
    pub packages: Vec<CandidatePackage>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CandidatePackage {
    pub manager: String,
    pub id: String,
}

/// Lowercase alphanumeric words without generic corporate or build suffixes.
pub fn tokens(text: &str) -> BTreeSet<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .filter(|word| {
            word.chars().count() >= 2
                && !word.chars().all(|c| c.is_ascii_digit())
                && !STOP_WORDS.contains(&word.as_str())
        })
        .collect()
}

#[derive(Default)]
struct Scored {
    /// (name overlap * 2 + publisher overlap, -candidate name token count)
    score: (usize, isize),
    name: String,
    publisher: Option<String>,
}

impl Catalog {
    /// Shortlists up to `limit` (at most [`MAX_CANDIDATES`]) catalog products whose
    /// names share at least one token with `name`. Publisher overlap only ranks.
    /// Ties prefer products with a single installable package for `target`.
    pub fn search_candidates(
        &self,
        name: &str,
        publisher: Option<&str>,
        target: Option<Platform>,
        limit: usize,
    ) -> Vec<Candidate> {
        let limit = limit.min(MAX_CANDIDATES);
        let query = tokens(name);
        if query.is_empty() || limit == 0 {
            return Vec::new();
        }
        let publisher = publisher.map(tokens).unwrap_or_default();
        let mut best: HashMap<String, Scored> = HashMap::new();
        let mut consider = |id: String,
                            label: &str,
                            publisher_text: &str,
                            display: &str,
                            publisher_display: Option<&str>| {
            let candidate = tokens(label);
            let name_overlap = candidate.intersection(&query).count();
            if name_overlap == 0 {
                return;
            }
            let publisher_tokens = tokens(publisher_text);
            let publisher_overlap = publisher
                .iter()
                .filter(|token| publisher_tokens.contains(*token) || candidate.contains(*token))
                .count();
            let score = (
                name_overlap * 2 + publisher_overlap,
                -(candidate.len() as isize),
            );
            let entry = best.entry(id).or_default();
            if entry.name.is_empty() || score > entry.score {
                entry.score = score;
                if entry.name.is_empty() {
                    entry.name = display.to_owned();
                    entry.publisher = publisher_display.map(str::to_owned);
                }
            }
        };
        for product in &self.products {
            consider(
                product.id.clone(),
                &product.name,
                &product.publisher,
                &product.name,
                Some(&product.publisher),
            );
            for rule in &product.match_rules {
                consider(
                    product.id.clone(),
                    &rule.name,
                    &rule.publisher,
                    &product.name,
                    Some(&product.publisher),
                );
            }
        }
        let curated = |id: &str| self.products.iter().find(|product| product.id == id);
        if let Some(index) = self.providers {
            for (canonical, _, package_id, names) in index.search_entries() {
                let (display, publisher_display) = match curated(canonical) {
                    Some(product) => (product.name.as_str(), Some(product.publisher.as_str())),
                    None => (names[0].as_str(), None),
                };
                for label in names {
                    consider(
                        canonical.to_owned(),
                        label,
                        package_id,
                        display,
                        publisher_display,
                    );
                }
            }
        }
        if let Some(index) = self.winget {
            for (package_id, label) in index.package_entries() {
                let id = self
                    .products
                    .iter()
                    .find(|product| product.winget_id.as_deref() == Some(package_id))
                    .map_or_else(
                        || format!("winget:{package_id}"),
                        |product| product.id.clone(),
                    );
                // The first identifier segment is the publisher namespace.
                let namespace = package_id.split('.').next().unwrap_or_default();
                consider(id, label, namespace, label, None);
            }
        }
        let mut ranked: Vec<_> = best.into_iter().collect();
        ranked.sort_by(|(a_id, a), (b_id, b)| b.score.cmp(&a.score).then_with(|| a_id.cmp(b_id)));
        let mut resolved: Vec<_> = ranked
            .into_iter()
            .take(limit * 2)
            .filter_map(|(id, scored)| {
                let product = self.product(&id)?;
                let installable = target.is_some_and(|t| product.install_target(t).is_some());
                Some((scored.score, installable, id, scored, product))
            })
            .collect();
        resolved.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| b.1.cmp(&a.1))
                .then_with(|| a.2.cmp(&b.2))
        });
        resolved
            .into_iter()
            .take(limit)
            .map(|(_, _, id, scored, product)| Candidate {
                id,
                name: scored.name,
                publisher: scored.publisher,
                packages: product
                    .packages
                    .iter()
                    .map(|package| CandidatePackage {
                        manager: package.manager.clone(),
                        id: package.id.clone(),
                    })
                    .collect(),
            })
            .collect()
    }

    /// Resolves a catalog product id (curated id, `winget:<id>` or a provider
    /// canonical id) to the same enriched product shape `match_app` returns.
    pub fn product(&self, id: &str) -> Option<Product> {
        let mut product = if let Some(curated) = self.products.iter().find(|p| p.id == id) {
            curated.clone()
        } else if let Some(winget_id) = id.strip_prefix("winget:") {
            let (package_id, name) = self
                .winget?
                .package_entries()
                .iter()
                .find(|(candidate, _)| candidate == winget_id)?;
            if let Some(curated) = self
                .products
                .iter()
                .find(|p| p.winget_id.as_deref() == Some(package_id))
            {
                curated.clone()
            } else {
                synthesized(id, name, Some(package_id.clone()))
            }
        } else {
            let name = self.providers?.group_name(id)?;
            synthesized(id, name, None)
        };
        // Mirrors the enrichment in `Catalog::match_app`; a test guards drift.
        if let Some(index) = self.providers {
            index.enrich(&mut product);
        }
        if let Some(id) = product.winget_id.clone() {
            let url = winget::package_url(&id);
            product.packages.push(PackageReference {
                manager: "WinGet".into(),
                id,
                url: url.clone(),
            });
            let support = &mut product.platforms[0];
            if support.availability == Availability::Unknown
                && let Some(index) = self.winget
            {
                support.availability = Availability::Available;
                support.evidence.push(Evidence { url, reviewed_on: index.generated_on().to_owned(), summary: "Exact package listed in Microsoft's WinGet community catalog. This does not verify the installed binary or target requirements.".into() });
                support.compatibility_note = "WinGet package exists for Windows. Review architecture, Windows release, publisher and installer requirements before use.".into();
            }
        }
        Some(product)
    }
}

fn synthesized(id: &str, name: &str, winget_id: Option<String>) -> Product {
    Product {
        id: id.to_owned(),
        name: name.to_owned(),
        publisher: "Publisher unverified".into(),
        winget_id,
        packages: Vec::new(),
        association: super::AssociationSource::Curated,
        platforms: [Platform::Windows, Platform::Macos, Platform::Linux].map(|platform| {
            PlatformSupport {
                platform,
                availability: Availability::Unknown,
                evidence: Vec::new(),
                compatibility_note: "No package or vendor evidence for this OS. Absence does not establish incompatibility.".into(),
            }
        }),
        match_rules: Vec::new(),
        native_match_rules: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::MatchOutcome;
    use crate::model::{InstallScope, InstalledApp, InventorySource};

    fn app(
        name: &str,
        publisher: Option<&str>,
        source: InventorySource,
        native: Option<&str>,
    ) -> InstalledApp {
        InstalledApp {
            id: "test".into(),
            name: name.into(),
            publisher: publisher.map(str::to_owned),
            version: None,
            scope: InstallScope::User,
            source,
            native_id: native.map(str::to_owned),
            origin: None,
        }
    }

    fn shape(product: &Product) -> (Vec<(String, String)>, Vec<Availability>) {
        let mut packages: Vec<_> = product
            .packages
            .iter()
            .map(|p| (p.manager.clone(), p.id.clone()))
            .collect();
        packages.sort();
        (
            packages,
            product.platforms.iter().map(|s| s.availability).collect(),
        )
    }

    #[test]
    fn resolved_products_match_the_enrichment_of_match_app() {
        let catalog = Catalog::bundled().unwrap();
        for app in [
            app(
                "VLC media player",
                Some("VideoLAN"),
                InventorySource::WindowsRegistry,
                None,
            ),
            app(
                "calibre",
                Some("calibre"),
                InventorySource::WindowsRegistry,
                None,
            ),
            app(
                "Jan",
                None,
                InventorySource::Flatpak,
                Some("ai.jan.Jan/x86_64/stable"),
            ),
        ] {
            let MatchOutcome::Matched(matched) = catalog.match_app(&app) else {
                panic!("{} should match deterministically", app.name);
            };
            let resolved = catalog.product(&matched.id).expect("resolvable id");
            assert_eq!(resolved.id, matched.id);
            assert_eq!(shape(&resolved), shape(&matched), "{}", matched.id);
        }
        assert!(catalog.product("does-not-exist").is_none());
        assert!(catalog.product("winget:Not.A.Real.Package").is_none());
    }

    #[test]
    fn retrieval_shortlists_by_token_overlap_and_is_bounded() {
        let catalog = Catalog::bundled().unwrap();
        let found = catalog.search_candidates(
            "VLC media player",
            Some("VideoLAN"),
            Some(Platform::Macos),
            20,
        );
        assert!(!found.is_empty() && found.len() <= MAX_CANDIDATES);
        assert_eq!(found[0].id, "vlc-media-player");
        assert!(found[0].packages.iter().any(|p| p.manager == "Homebrew"));
        assert!(catalog.search_candidates("", None, None, 20).is_empty());
        assert!(
            catalog
                .search_candidates("the inc 64", None, None, 20)
                .is_empty()
        );
        assert!(catalog.search_candidates("VLC", None, None, 500).len() <= MAX_CANDIDATES);
        let ids: BTreeSet<_> = found.iter().map(|c| &c.id).collect();
        assert_eq!(ids.len(), found.len(), "candidates are unique");
    }

    #[test]
    fn tokens_drop_noise() {
        assert_eq!(
            tokens("Notepad++ (64-bit x64) 8.8"),
            ["notepad"].into_iter().map(String::from).collect()
        );
    }
}
