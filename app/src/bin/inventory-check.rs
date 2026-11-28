use kitlane_core::{
    catalog::{AssociationSource, Catalog, MatchOutcome},
    inventory,
    model::{DeviceInfo, InventorySource, Platform},
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let platform = Platform::current().ok_or("Unsupported operating system")?;
    // Same coverage as a Library scan; icon sources stay local and are discarded.
    let snapshot = inventory::scan_with_icons(DeviceInfo {
        id: kitlane_core::new_device_id(),
        name: "Inventory diagnostic".into(),
        platform,
        architecture: std::env::consts::ARCH.into(),
    })?
    .snapshot;
    let catalog = Catalog::bundled()?;
    let outcomes: Vec<_> = snapshot
        .apps
        .iter()
        .map(|app| (app.source, catalog.match_app(app)))
        .collect();
    let count = |association: AssociationSource| {
        outcomes
            .iter()
            .filter(|(_, outcome)| matches!(outcome, MatchOutcome::Matched(product) if product.association == association))
            .count()
    };
    let matches = outcomes
        .iter()
        .filter(|(_, outcome)| matches!(outcome, MatchOutcome::Matched(_)))
        .count();
    let store = outcomes
        .iter()
        .filter(|(source, _)| *source == InventorySource::WindowsMsix)
        .count();
    let store_matches = outcomes
        .iter()
        .filter(|(source, outcome)| {
            *source == InventorySource::WindowsMsix && matches!(outcome, MatchOutcome::Matched(_))
        })
        .count();
    println!(
        "Read-only scan: {} applications ({} MSIX/Store); {} catalog matches ({} via WinGet identifiers, {} via WinGet name/publisher metadata, {} of {} MSIX/Store apps via package family names); {} coverage warnings.",
        snapshot.apps.len(),
        store,
        matches,
        count(AssociationSource::WingetProductCode),
        count(AssociationSource::WingetMetadata),
        store_matches,
        store,
        snapshot.warnings.len()
    );
    Ok(())
}
