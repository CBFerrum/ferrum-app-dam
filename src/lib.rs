//! Digital asset management (FERRUM-ECOSYSTEM-012) on Drive: assets with their rights, approved
//! by version, collections, and usage kept within the rights.
//!
//! * `assets`: what an asset is read from its Drive file; licences that name their licensor and
//!   days; approval by a Brand Manager of the file's version then; a new version back to review;
//!   expiry; usages only of the approved version, within its days, and editorial-only assets not
//!   used to sell.
//! * `renditions`: what each file says of itself (its size, when it was taken, the camera, the creator and
//!   copyright it names, whether it records where), read again for each new version, and Drive asked for its
//!   thumbnail, its preview and the words inside it, which `drive::Results` keeps as Drive makes them.
//! * `web`: an asset's usage on the web, with an address that serves the version approved and counts its views.
//! * `sharing`: approved assets handed outside by links shown once, each a usage, giving the
//!   version approved while the link and the asset allow.
//!
//! This app's own design; no code was copied (docs/PROVENANCE.md). Hooks are registered per entity,
//! so a workspace without the `dam` package never runs them.

mod assets;
mod bulk;
mod drive;
mod embedded;
mod keys;
mod preview;
mod renditions;
mod sharing;
mod tags;
mod watermark;
mod web;

use chrono::NaiveDate;
use ferrum_domain::reports::ReportSource;
use ferrum_kernel::{Ctx, Doc, HookRegistry, Kernel, Result};
use serde_json::Value;
use std::sync::Arc;
use uuid::Uuid;

pub use drive::{FileChanges, Results};

include!(concat!(env!("OUT_DIR"), "/packages.rs"));
include!(concat!(env!("OUT_DIR"), "/ui.rs"));

/// This app's manifest (`app.yaml`).
pub const MANIFEST: &str = include_str!("../app.yaml");

/// This app's metadata packages, embedded at build time.
pub fn packages() -> std::result::Result<Vec<ferrum_meta::Package>, ferrum_meta::MetaError> {
    ferrum_meta::catalog::load_embedded(EMBEDDED)
}

/// Registers this app's document hooks, and the shared links' public route.
pub fn register(hooks: &mut HookRegistry) {
    keys::remember(hooks.vault());
    hooks
        .register("MediaAsset", Arc::new(assets::AssetHook))
        .register("AssetCollection", Arc::new(tags::CollectionHook))
        .register("AssetTag", Arc::new(tags::TagHook))
        .register("AssetUsage", Arc::new(assets::UsageHook))
        .register("AssetShare", Arc::new(assets::ShareHook));
    hooks.add_site("dam", Arc::new(sharing::DamSite));
    hooks.add_event_sink(Arc::new(drive::FileChanges));
    hooks.add_event_sink(Arc::new(drive::Results));
}

/// This app's reports: none of its own yet.
pub fn reports() -> Vec<Arc<dyn ReportSource>> {
    vec![]
}

/// Upkeep of one workspace: approved assets expired, or back to review when their file has changed; and renditions
/// of the assets whose file changed, a few each round. As of the workspace's own day.
pub async fn maintenance(k: &Kernel, tenant: Uuid) -> Result<()> {
    maintenance_on(k, tenant, None).await
}

/// [`maintenance`] as of `today`, or the workspace's own day when none is given.
pub async fn maintenance_on(k: &Kernel, tenant: Uuid, today: Option<NaiveDate>) -> Result<()> {
    let ctx = Ctx::system(tenant, k.registry.schema(tenant).await?);
    let mut tx = k.db.tenant_tx(tenant).await?;
    assets::upkeep(k, &ctx, &mut tx, today.unwrap_or_else(|| ctx.today())).await?;
    tx.commit().await?;
    renditions::round(k, &ctx).await?;
    renditions::catch_up_hashes(k, &ctx).await?;
    Ok(())
}

/// A document from JSON.
pub(crate) fn obj(v: Value) -> Doc {
    v.as_object().cloned().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_source_file_reads_drives_tables() {
        for (name, source) in [
            ("assets.rs", include_str!("assets.rs")),
            ("sharing.rs", include_str!("sharing.rs")),
            ("preview.rs", include_str!("preview.rs")),
            ("renditions.rs", include_str!("renditions.rs")),
            ("drive.rs", include_str!("drive.rs")),
            ("tags.rs", include_str!("tags.rs")),
            ("bulk.rs", include_str!("bulk.rs")),
            ("web.rs", include_str!("web.rs")),
        ] {
            assert!(!source.contains("e_drive_"), "{name} reads a table of Drive's: ask Drive through the gate");
        }
    }

    #[test]
    fn the_interface_is_a_release_the_platform_takes() {
        let m = ferrum_apps::AppManifest::parse(MANIFEST).expect("app.yaml");
        assert_eq!(m.routes(), vec![("dam".to_string(), vec![])]);
        let files = UI.iter().map(|(p, b)| (p.to_string(), b.to_vec())).collect();
        let ui = ferrum_apps::ui::prepare("dam", files).expect("ui/dist is an interface release");
        assert!(UI.iter().any(|(p, _)| *p == "index.html") && !UI.iter().any(|(p, _)| p.starts_with('.')), "{}", ui.digest);
    }
}
