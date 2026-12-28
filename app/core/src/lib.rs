pub mod agent;
pub mod ai_match;
pub mod assistant;
pub mod catalog;
pub mod installs;
pub mod inventory;
pub mod inventory_linux;
pub mod inventory_macos;
mod inventory_msix;
pub mod maintenance;
pub mod model;
pub mod planner;
pub mod program_updates;
pub mod store;
pub mod suggestions;

pub fn new_device_id() -> String {
    uuid::Uuid::new_v4().to_string()
}
