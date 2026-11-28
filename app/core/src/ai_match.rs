//! AI-suggested cross-OS matches for apps the deterministic catalog cannot identify.
//!
//! A model may only pick one of the locally retrieved candidates (or `none`).
//! Results are labelled "AI-suggested match", are never "reviewed", never turn
//! anything into `Unavailable`, never override a deterministic match, and only
//! affect plans after the user explicitly confirms them. Decisions stay local.
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{Read, Write},
    path::Path,
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    catalog::{Catalog, InstallTarget, MatchOutcome, search::Candidate},
    model::{InstalledApp, InventorySnapshot, Platform},
    planner::{PlanEntry, PlanStatus},
};

pub const LABEL: &str = "AI-suggested match";
pub const CONFIRMED_REASON: &str = "AI-suggested, user-confirmed";
pub const MIN_CONFIDENCE: f64 = 0.75;
pub const MAX_RATIONALE_CHARS: usize = 300;
pub const TOOL_NAME: &str = "choose_match";
const NONE: &str = "none";
const MAX_STORE_BYTES: u64 = 512 * 1024;
const MAX_DECISIONS: usize = 2_000;
pub const STORE_FILE: &str = "ai-matches.json";

/// What the user selected. `device_id` and `app_id` key local decisions only;
/// neither is ever serialized into a request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MatchSubject {
    pub device_id: String,
    pub app_id: String,
    pub name: String,
    pub publisher: Option<String>,
    pub version: Option<String>,
    pub source: Platform,
    pub target: Platform,
}

impl MatchSubject {
    pub fn new(device_id: &str, source: Platform, app: &InstalledApp, target: Platform) -> Self {
        Self {
            device_id: device_id.to_owned(),
            app_id: app.id.clone(),
            name: app.name.clone(),
            publisher: app.publisher.clone(),
            version: app.version.clone(),
            source,
            target,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MatchError {
    NoCandidates,
}

impl std::fmt::Display for MatchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NoCandidates => {
                "No catalog products share words with this app's name, so nothing was sent."
            }
        })
    }
}

/// A prepared, bounded request. Candidates were retrieved locally by code.
#[derive(Clone, Debug)]
pub struct MatchRequest {
    pub subject: MatchSubject,
    pub candidates: Vec<Candidate>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AiMatch {
    pub product_id: String,
    pub product_name: String,
    /// Resolved by `Product::install_target(target)`; never model-provided.
    pub install: Option<InstallTarget>,
    pub confidence: f64,
    pub rationale: String,
    /// Model that actually answered (server-side fallbacks may differ).
    pub model: String,
    pub target: Platform,
}

#[derive(Clone, Debug, PartialEq)]
pub enum MatchVerdict {
    Matched(AiMatch),
    /// User-facing reason. Abstaining is a valid, expected outcome.
    Abstained(String),
}

impl MatchRequest {
    pub fn prepare(catalog: &Catalog, subject: MatchSubject) -> Result<Self, MatchError> {
        let candidates = catalog.search_candidates(
            &subject.name,
            subject.publisher.as_deref(),
            Some(subject.target),
            crate::catalog::search::MAX_CANDIDATES,
        );
        if candidates.is_empty() {
            return Err(MatchError::NoCandidates);
        }
        Ok(Self {
            subject,
            candidates,
        })
    }

    /// The complete data sent to the model about this app.
    pub fn payload(&self) -> Value {
        json!({
            "app": {
                "name": self.subject.name,
                "publisher": self.subject.publisher,
                "version": self.subject.version,
                "source_os": self.subject.source.label(),
            },
            "target_os": self.subject.target.label(),
            "candidates": self.candidates.iter().map(|c| json!({
                "id": c.id,
                "name": c.name,
                "publisher": c.publisher,
                "packages": c.packages.iter().map(|p| json!({"manager": p.manager, "id": p.id})).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
        })
    }

    /// Strict tool. Bounds are enforced in code, not through schema keywords.
    pub fn tool(&self) -> Value {
        let mut ids: Vec<_> = self.candidates.iter().map(|c| c.id.clone()).collect();
        ids.push(NONE.into());
        json!({
            "name": TOOL_NAME,
            "description": "Record which candidate is the same software product as the selected app, or \"none\" when no candidate clearly is. Call this exactly once.",
            "strict": true,
            "input_schema": {
                "type": "object",
                "properties": {
                    "candidate_id": {"type": "string", "enum": ids, "description": "A candidate id from the list, or \"none\"."},
                    "confidence": {"type": "number", "description": "Probability from 0 to 1 that the chosen candidate is the same product."},
                    "rationale": {"type": "string", "description": "At most 300 characters explaining the choice."}
                },
                "required": ["candidate_id", "confidence", "rationale"],
                "additionalProperties": false
            }
        })
    }

    /// Validates a `choose_match` tool input. Anything unexpected abstains.
    pub fn finish(&self, catalog: &Catalog, input: &Value, model: &str) -> MatchVerdict {
        let abstain = |reason: &str| MatchVerdict::Abstained(reason.to_owned());
        let Some(object) = input.as_object() else {
            return abstain("Claude returned an invalid answer, so Kitlane abstained.");
        };
        if object.len() != 3 {
            return abstain("Claude returned an invalid answer, so Kitlane abstained.");
        }
        let (Some(id), Some(confidence), Some(rationale)) = (
            object.get("candidate_id").and_then(Value::as_str),
            object.get("confidence").and_then(Value::as_f64),
            object.get("rationale").and_then(Value::as_str),
        ) else {
            return abstain("Claude returned an invalid answer, so Kitlane abstained.");
        };
        if !confidence.is_finite() || !(0.0..=1.0).contains(&confidence) {
            return abstain("Claude returned an out-of-range confidence, so Kitlane abstained.");
        }
        if rationale.chars().count() > MAX_RATIONALE_CHARS {
            return abstain(
                "Claude's explanation exceeded the permitted length, so Kitlane abstained.",
            );
        }
        if id == NONE {
            return abstain("Claude found no matching product among the catalog candidates.");
        }
        if !self.candidates.iter().any(|c| c.id == id) {
            return abstain("Claude chose a product that was not offered, so Kitlane abstained.");
        }
        if confidence < MIN_CONFIDENCE {
            return abstain(
                "Claude was not confident enough in any candidate, so Kitlane abstained.",
            );
        }
        let Some(product) = catalog.product(id) else {
            return abstain(
                "The chosen product is no longer in the catalog, so Kitlane abstained.",
            );
        };
        MatchVerdict::Matched(AiMatch {
            install: product.install_target(self.subject.target),
            product_id: product.id,
            product_name: product.name,
            confidence,
            rationale: clean(rationale),
            model: clean(model),
            target: self.subject.target,
        })
    }
}

/// Removes control characters from model-provided display text.
fn clean(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .trim()
        .to_owned()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Confirmed,
    Rejected,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MatchDecision {
    pub device_id: String,
    pub app_id: String,
    /// Must still equal the inventory name for the decision to apply.
    pub app_name: String,
    pub product_id: String,
    pub decision: Decision,
    pub confidence: f64,
    pub rationale: String,
    pub model: String,
    pub decided_at: u64,
}

/// Local-only decisions. Unknown fields are ignored so newer files stay readable;
/// new fields must be optional with serde defaults.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MatchStore {
    pub schema_version: u32,
    #[serde(default)]
    pub decisions: Vec<MatchDecision>,
}

fn valid_text(value: &str, max: usize) -> bool {
    !value.is_empty() && value.len() <= max && !value.chars().any(char::is_control)
}

impl MatchStore {
    pub fn new() -> Self {
        Self {
            schema_version: 1,
            decisions: Vec::new(),
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != 1 || self.decisions.len() > MAX_DECISIONS {
            return Err("AI match decisions use an unsupported schema or count".into());
        }
        let mut keys = BTreeSet::new();
        for d in &self.decisions {
            if !valid_text(&d.device_id, 128)
                || !valid_text(&d.app_id, 1024)
                || !valid_text(&d.app_name, 512)
                || !valid_text(&d.product_id, 256)
                || !d.confidence.is_finite()
                || !(0.0..=1.0).contains(&d.confidence)
                || d.rationale.chars().count() > MAX_RATIONALE_CHARS
                || d.rationale.chars().any(char::is_control)
                || d.model.len() > 128
                || !keys.insert((&d.device_id, &d.app_id))
            {
                return Err("AI match decisions are invalid".into());
            }
        }
        Ok(())
    }

    /// Missing file means no decisions. Corrupt files are preserved, never overwritten.
    pub fn load(path: &Path) -> Result<Self, String> {
        let file = match File::open(path) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::new()),
            Err(_) => return Err("Cannot read saved AI match decisions".into()),
        };
        let mut bytes = Vec::new();
        file.take(MAX_STORE_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| "Cannot read saved AI match decisions".to_owned())?;
        if bytes.len() as u64 > MAX_STORE_BYTES {
            return Err("Saved AI match decisions exceed the size limit; file preserved".into());
        }
        let store: Self = serde_json::from_slice(&bytes)
            .map_err(|_| "Saved AI match decisions are corrupt; file preserved".to_owned())?;
        store.validate()?;
        Ok(store)
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        self.validate()?;
        let bytes = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        if bytes.len() as u64 > MAX_STORE_BYTES {
            return Err("AI match decisions exceed the size limit".into());
        }
        let directory = path.parent().ok_or("Invalid AI match decision path")?;
        fs::create_dir_all(directory).map_err(|_| "Cannot create local storage".to_owned())?;
        let temporary = directory.join(format!("ai-matches-{}.tmp", uuid::Uuid::new_v4()));
        let write = (|| -> std::io::Result<()> {
            let mut file = File::create_new(&temporary)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            drop(file);
            fs::rename(&temporary, path)
        })();
        if write.is_err() {
            let _ = fs::remove_file(&temporary);
            return Err("Cannot save AI match decisions".into());
        }
        Ok(())
    }

    /// Records a decision, replacing any earlier one for the same app.
    pub fn record(&mut self, decision: MatchDecision) -> Result<(), String> {
        let mut next = self.clone();
        if next.schema_version == 0 {
            next.schema_version = 1;
        }
        next.decisions
            .retain(|d| (&d.device_id, &d.app_id) != (&decision.device_id, &decision.app_id));
        next.decisions.push(decision);
        next.validate()?;
        *self = next;
        Ok(())
    }

    pub fn forget(&mut self, device_id: &str, app_id: &str) {
        self.decisions
            .retain(|d| (d.device_id.as_str(), d.app_id.as_str()) != (device_id, app_id));
    }

    /// The decision for this app, only while its inventory name is unchanged.
    pub fn decision(&self, device_id: &str, app: &InstalledApp) -> Option<&MatchDecision> {
        self.decisions
            .iter()
            .find(|d| d.device_id == device_id && d.app_id == app.id && d.app_name == app.name)
    }

    pub fn confirmed(&self, device_id: &str, app: &InstalledApp) -> Option<&MatchDecision> {
        self.decision(device_id, app)
            .filter(|d| d.decision == Decision::Confirmed)
    }
}

/// Apps on `device` behind an Unknown plan entry: same name, and no
/// deterministic catalog match. Several results mean the entry is ambiguous.
pub fn unknown_entry_apps<'a>(
    catalog: &Catalog,
    snapshot: &'a InventorySnapshot,
    name: &str,
) -> Vec<&'a InstalledApp> {
    snapshot
        .apps
        .iter()
        .filter(|app| {
            app.name == name && !matches!(catalog.match_app(app), MatchOutcome::Matched(_))
        })
        .collect()
}

/// Applies user-confirmed AI matches to a deterministic `build_plan` result.
/// Pure: only Unknown entries change; deterministic entries are never touched.
/// Returns the new plan and the indices of entries derived from AI matches.
pub fn apply_confirmed_matches(
    catalog: &Catalog,
    target: &InventorySnapshot,
    peers: &[InventorySnapshot],
    plan: Vec<PlanEntry>,
    store: &MatchStore,
) -> (Vec<PlanEntry>, BTreeSet<usize>) {
    let platform = target.device.platform;
    let mut present: BTreeSet<String> = BTreeSet::new();
    for app in &target.apps {
        match catalog.match_app(app) {
            MatchOutcome::Matched(product) => {
                present.insert(product.id);
            }
            MatchOutcome::Unknown(_) => {
                if let Some(d) = store.confirmed(&target.device.id, app) {
                    present.insert(d.product_id.clone());
                }
            }
        }
    }
    let listed: BTreeSet<String> = plan
        .iter()
        .filter_map(|entry| entry.product_id.clone())
        .collect();
    let mut output: Vec<PlanEntry> = Vec::with_capacity(plan.len());
    let mut ai = BTreeSet::new();
    // product id -> output index of the AI-derived entry already emitted.
    let mut merged: BTreeMap<String, usize> = BTreeMap::new();
    for entry in plan {
        let upgrade = (|| {
            if entry.status != PlanStatus::Unknown
                || entry.product_id.is_some()
                || entry.source_devices.len() != 1
            {
                return None;
            }
            let device = &entry.source_devices[0];
            let peer = peers.iter().find(|peer| &peer.device.id == device)?;
            let apps = unknown_entry_apps(catalog, peer, &entry.name);
            let mut product_id = None;
            for app in &apps {
                let confirmed = store.confirmed(device, app)?;
                if product_id.is_some_and(|id: &String| id != &confirmed.product_id) {
                    return None; // Same-named apps disagree: ambiguous.
                }
                product_id = Some(&confirmed.product_id);
            }
            catalog.product(product_id?)
        })();
        let Some(product) = upgrade else {
            output.push(entry);
            continue;
        };
        if let Some(&index) = merged.get(&product.id) {
            let existing: &mut PlanEntry = &mut output[index];
            existing.source_devices.extend(entry.source_devices);
            existing.source_devices.sort();
            existing.source_devices.dedup();
            continue;
        }
        let prefix = format!(
            "{CONFIRMED_REASON} match: {} → {}.",
            entry.name, product.name
        );
        let mut next = PlanEntry {
            product_id: Some(product.id.clone()),
            name: product.name.clone(),
            status: PlanStatus::Unknown,
            reason: String::new(),
            source_devices: entry.source_devices,
            install: None,
        };
        if listed.contains(&product.id) {
            next.product_id = None;
            next.name = entry.name;
            next.reason =
                format!("{prefix} This product already has its own proposal in this list.");
        } else if present.contains(&product.id) {
            next.status = PlanStatus::AlreadyPresent;
            next.reason =
                format!("{prefix} It already appears on this device. No reinstall proposed.");
        } else if let Some(install) = product.install_target(platform) {
            next.status = PlanStatus::ReviewRequired;
            next.reason = format!(
                "{prefix} A {} package is listed for {}. The match is not reviewed: check that it is the same software, plus CPU architecture, OS version, license and package origin before installation.",
                install.manager.label(),
                platform.label()
            );
            next.install = Some(install);
        } else {
            next.reason = format!(
                "{prefix} No single catalog package is listed for {}, so availability stays unknown.",
                platform.label()
            );
        }
        merged.insert(product.id, output.len());
        ai.insert(output.len());
        output.push(next);
    }
    (output, ai)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        model::{DeviceInfo, InstallScope, InventorySource},
        planner::build_plan,
    };

    fn app(id: &str, name: &str, publisher: &str, source: InventorySource) -> InstalledApp {
        InstalledApp {
            id: id.into(),
            name: name.into(),
            publisher: Some(publisher.into()),
            version: Some("1.0".into()),
            scope: InstallScope::User,
            source,
            native_id: None,
            origin: None,
        }
    }

    fn snapshot(n: u128, platform: Platform, apps: Vec<InstalledApp>) -> InventorySnapshot {
        InventorySnapshot {
            device: DeviceInfo {
                id: uuid::Uuid::from_u128(n).to_string(),
                name: format!("Device {n}"),
                platform,
                architecture: "x86_64".into(),
            },
            scanned_at_unix_secs: 0,
            apps,
            warnings: vec![],
        }
    }

    fn decision(
        device: &str,
        app: &InstalledApp,
        product: &str,
        decision: Decision,
    ) -> MatchDecision {
        MatchDecision {
            device_id: device.into(),
            app_id: app.id.clone(),
            app_name: app.name.clone(),
            product_id: product.into(),
            decision,
            confidence: 0.9,
            rationale: "Same vendor and product line.".into(),
            model: "claude-opus-5-5".into(),
            decided_at: 1,
        }
    }

    fn request(catalog: &Catalog) -> MatchRequest {
        MatchRequest::prepare(
            catalog,
            MatchSubject {
                device_id: "secret-device-uuid".into(),
                app_id: "HKLM-secret-registry-key".into(),
                name: "VLC media player".into(),
                publisher: Some("VideoLAN".into()),
                version: Some("3.0.21".into()),
                source: Platform::Windows,
                target: Platform::Macos,
            },
        )
        .unwrap()
    }

    #[test]
    fn payload_and_tool_contain_only_permitted_fields() {
        let catalog = Catalog::bundled().unwrap();
        let request = request(&catalog);
        let text = format!("{}{}", request.payload(), request.tool());
        assert!(!text.contains("secret-device-uuid") && !text.contains("HKLM-secret"));
        assert!(text.contains("VLC media player") && text.contains("macOS"));
        let tool = request.tool();
        assert_eq!(tool["strict"], true);
        assert_eq!(tool["input_schema"]["additionalProperties"], false);
        assert_eq!(
            tool["input_schema"]["required"].as_array().unwrap().len(),
            3
        );
        let ids = tool["input_schema"]["properties"]["candidate_id"]["enum"]
            .as_array()
            .unwrap();
        assert_eq!(ids.len(), request.candidates.len() + 1);
        assert!(request.candidates.len() <= 20);
        let no_candidates = MatchRequest::prepare(
            &catalog,
            MatchSubject {
                name: "zzqx vvkp".into(),
                ..request.subject.clone()
            },
        );
        assert_eq!(no_candidates.err(), Some(MatchError::NoCandidates));
    }

    #[test]
    fn choose_match_validation_and_thresholds() {
        let catalog = Catalog::bundled().unwrap();
        let request = request(&catalog);
        let id = request.candidates[0].id.clone();
        let input = |id: &str, confidence: Value, rationale: &str| json!({"candidate_id": id, "confidence": confidence, "rationale": rationale});
        let MatchVerdict::Matched(found) = request.finish(
            &catalog,
            &input(&id, json!(0.75), "Same product.\n"),
            "claude-opus-5-5",
        ) else {
            panic!("threshold confidence must match");
        };
        assert_eq!(found.product_id, "vlc-media-player");
        assert_eq!(found.rationale, "Same product.");
        assert_eq!(
            found.install.unwrap().id,
            "vlc",
            "install comes from the resolver"
        );
        for bad in [
            input(&id, json!(0.749), "x"),
            input(&id, json!(1.5), "x"),
            input(&id, json!(-0.1), "x"),
            input(&id, json!("0.9"), "x"),
            input("none", json!(0.99), "x"),
            input("invented-product", json!(0.99), "x"),
            input(&id, json!(0.9), &"x".repeat(301)),
            json!({"candidate_id": id, "confidence": 0.9}),
            json!({"candidate_id": id, "confidence": 0.9, "rationale": "x", "install": "brew"}),
            json!([id]),
        ] {
            assert!(
                matches!(
                    request.finish(&catalog, &bad, "m"),
                    MatchVerdict::Abstained(_)
                ),
                "{bad}"
            );
        }
        assert!(matches!(
            request.finish(&catalog, &input(&id, json!(0.8), &"é".repeat(300)), "m"),
            MatchVerdict::Matched(_)
        ));
    }

    #[test]
    fn store_round_trip_is_validated_and_backward_compatible() {
        let directory = std::env::temp_dir().join(format!("kitlane-ai-{}", uuid::Uuid::new_v4()));
        let path = directory.join(STORE_FILE);
        assert_eq!(MatchStore::load(&path).unwrap(), MatchStore::new());
        let mut store = MatchStore::new();
        let app = app(
            "a1",
            "Mystery Editor",
            "Acme",
            InventorySource::WindowsRegistry,
        );
        store
            .record(decision(
                "dev",
                &app,
                "vlc-media-player",
                Decision::Rejected,
            ))
            .unwrap();
        store
            .record(decision(
                "dev",
                &app,
                "vlc-media-player",
                Decision::Confirmed,
            ))
            .unwrap();
        assert_eq!(
            store.decisions.len(),
            1,
            "a new decision replaces the old one"
        );
        store.save(&path).unwrap();
        let loaded = MatchStore::load(&path).unwrap();
        assert_eq!(loaded, store);
        assert!(loaded.confirmed("dev", &app).is_some());
        let mut renamed = app.clone();
        renamed.name = "Other".into();
        assert!(loaded.confirmed("dev", &renamed).is_none());
        // Unknown future fields are ignored; missing decisions default to empty.
        fs::write(&path, br#"{"schema_version":1,"future":true}"#).unwrap();
        assert!(MatchStore::load(&path).unwrap().decisions.is_empty());
        for corrupt in [&b"{"[..], br#"{"schema_version":2}"#] {
            fs::write(&path, corrupt).unwrap();
            assert!(MatchStore::load(&path).is_err());
            assert_eq!(fs::read(&path).unwrap(), corrupt, "corrupt file preserved");
        }
        let mut bad = decision("dev", &app, "x", Decision::Confirmed);
        bad.confidence = f64::NAN;
        assert!(store.record(bad).is_err());
        let _ = fs::remove_dir_all(directory);
    }

    #[test]
    fn confirmed_matches_upgrade_only_unknown_entries() {
        let catalog = Catalog::bundled().unwrap();
        let mystery = app(
            "m1",
            "VLC Portable Custom Build",
            "Somebody",
            InventorySource::WindowsRegistry,
        );
        let rejected = app(
            "m2",
            "Unmatched Thing",
            "Somebody",
            InventorySource::WindowsRegistry,
        );
        let peer = snapshot(
            2,
            Platform::Windows,
            vec![mystery.clone(), rejected.clone()],
        );
        let target = snapshot(1, Platform::Macos, vec![]);
        let plan = build_plan(&catalog, &target, std::slice::from_ref(&peer)).unwrap();
        assert!(plan.iter().all(|e| e.status == PlanStatus::Unknown));
        let device = peer.device.id.clone();
        // Unconfirmed: nothing changes.
        let (same, ai) = apply_confirmed_matches(
            &catalog,
            &target,
            std::slice::from_ref(&peer),
            plan.clone(),
            &MatchStore::new(),
        );
        assert_eq!(same, plan);
        assert!(ai.is_empty());
        let mut store = MatchStore::new();
        store
            .record(decision(
                &device,
                &mystery,
                "vlc-media-player",
                Decision::Confirmed,
            ))
            .unwrap();
        store
            .record(decision(
                &device,
                &rejected,
                "vlc-media-player",
                Decision::Rejected,
            ))
            .unwrap();
        let (upgraded, ai) = apply_confirmed_matches(
            &catalog,
            &target,
            std::slice::from_ref(&peer),
            plan.clone(),
            &store,
        );
        assert_eq!(ai.len(), 1);
        let entry = &upgraded[*ai.first().unwrap()];
        assert_eq!(entry.status, PlanStatus::ReviewRequired);
        assert!(entry.reason.starts_with(CONFIRMED_REASON));
        assert_eq!(entry.install.as_ref().unwrap().id, "vlc");
        assert_eq!(entry.product_id.as_deref(), Some("vlc-media-player"));
        assert!(
            upgraded
                .iter()
                .any(|e| e.name == "Unmatched Thing" && e.status == PlanStatus::Unknown)
        );
        assert!(upgraded.iter().all(|e| e.status != PlanStatus::Unavailable));

        // Already present on target: no install proposed.
        let vlc_mac = InstalledApp {
            source: InventorySource::Flatpak,
            native_id: Some("org.videolan.VLC/x86_64/stable".into()),
            ..app("v", "VLC", "VideoLAN", InventorySource::Flatpak)
        };
        let linux = snapshot(3, Platform::Linux, vec![vlc_mac]);
        let plan = build_plan(&catalog, &linux, std::slice::from_ref(&peer)).unwrap();
        let (present, ai) =
            apply_confirmed_matches(&catalog, &linux, std::slice::from_ref(&peer), plan, &store);
        let entry = &present[*ai.first().unwrap()];
        assert_eq!(entry.status, PlanStatus::AlreadyPresent);
        assert!(entry.install.is_none());

        // A deterministic entry for the same product is never overridden or duplicated.
        let real = app(
            "r",
            "VLC media player",
            "VideoLAN",
            InventorySource::WindowsRegistry,
        );
        let both = snapshot(2, Platform::Windows, vec![mystery.clone(), real]);
        let plan = build_plan(&catalog, &target, std::slice::from_ref(&both)).unwrap();
        let deterministic = plan
            .iter()
            .find(|e| e.product_id.is_some())
            .unwrap()
            .clone();
        let (merged, ai) =
            apply_confirmed_matches(&catalog, &target, std::slice::from_ref(&both), plan, &store);
        assert!(merged.contains(&deterministic));
        let entry = &merged[*ai.first().unwrap()];
        assert_eq!(
            (entry.status, entry.install.as_ref()),
            (PlanStatus::Unknown, None)
        );
        assert_eq!(merged.iter().filter(|e| e.install.is_some()).count(), 1);

        // Two same-named unknown apps on one device are ambiguous unless both agree.
        let twin = app(
            "m3",
            mystery.name.as_str(),
            "Somebody",
            InventorySource::WindowsRegistry,
        );
        let twins = snapshot(2, Platform::Windows, vec![mystery.clone(), twin.clone()]);
        let plan = build_plan(&catalog, &target, std::slice::from_ref(&twins)).unwrap();
        let (_, ai) = apply_confirmed_matches(
            &catalog,
            &target,
            std::slice::from_ref(&twins),
            plan.clone(),
            &store,
        );
        assert!(ai.is_empty(), "one unconfirmed twin keeps both unknown");
        store
            .record(decision(
                &device,
                &twin,
                "vlc-media-player",
                Decision::Confirmed,
            ))
            .unwrap();
        let (merged, ai) = apply_confirmed_matches(
            &catalog,
            &target,
            std::slice::from_ref(&twins),
            plan,
            &store,
        );
        assert_eq!(ai.len(), 1, "agreeing twins merge into one proposal");
        assert_eq!(merged.len(), 1);
    }
}
