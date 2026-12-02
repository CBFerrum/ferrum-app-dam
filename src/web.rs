//! An asset on the web: `publish_web` records a Web usage and gives its address, `GET w/{usage}` serves the version
//! approved while the asset is approved and within its days, and counts each answer for the day. Deleting the usage
//! stops the address. A kind a page cannot show safely (a page, an SVG) is never served this way.

use crate::drive;
use crate::obj;
use ferrum_domain::util::{elevated, id};
use ferrum_kernel::{Ctx, Doc, Error, HookCtx, Kernel, Result, SiteRequest, SiteResponse};
use serde_json::{Value, json};
use uuid::Uuid;

fn gone() -> Error {
    Error::NotFound("address".into())
}

/// `publish_web`: the Web usage of this asset for the placement (the one already there when the same placement is
/// published again) and the address that serves it.
pub(crate) async fn publish(hc: &mut HookCtx<'_>, doc: &Doc, params: &Value) -> Result<Value> {
    let asset = id(doc, "id").ok_or_else(|| Error::internal("an asset without an id"))?;
    let placement = params.get("placement").and_then(Value::as_str).map(str::trim).filter(|p| !p.is_empty());
    let placement = placement.ok_or_else(|| Error::field("placement", "says where it goes"))?;
    if placement.chars().count() > 140 {
        return Err(Error::field("placement", "is 140 letters at most"));
    }
    let slug: String = sqlx::query_scalar("select slug from tenant where id = $1").bind(hc.ctx.tenant).fetch_one(&mut **hc.tx).await?;
    let existing: Option<Uuid> = sqlx::query_scalar(
        "select id from e_asset_usage where tenant_id = $1 and asset = $2 and placement = $3 and coalesce(web, false) order by created_at, id limit 1 for update",
    )
    .bind(hc.ctx.tenant)
    .bind(asset)
    .bind(placement)
    .fetch_optional(&mut **hc.tx)
    .await?;
    let usage = match existing {
        Some(u) => u,
        None => {
            let system = elevated(hc.ctx);
            let made = hc
                .kernel
                .insert_tx(
                    &system,
                    hc.tx,
                    "AssetUsage",
                    obj(json!({"asset": asset.to_string(), "channel": "Web", "used_on": hc.ctx.today().to_string(), "placement": placement, "web": true})),
                )
                .await?;
            let u = id(&made, "id").ok_or_else(|| Error::internal("a usage without an id"))?;
            hc.kernel.set_values_tx(&system, hc.tx, "AssetUsage", u, obj(json!({"url": format!("/api/site/{slug}/dam/w/{u}")}))).await?;
            u
        }
    };
    Ok(json!({"url": format!("/api/site/{slug}/dam/w/{usage}"), "usage": usage.to_string()}))
}

/// `GET w/{usage}`: anyone's request for the asset of a usage that is on the web. Anything not exactly that answers
/// as an unknown address does.
pub(crate) async fn serve(k: &Kernel, req: &SiteRequest, usage: &str) -> Result<SiteResponse> {
    k.rate_limit(&format!("dam|web|{}|{}", req.tenant, req.client_ip), std::time::Duration::from_secs(60), 600, "too many requests: try again in a minute")
        .await?;
    let usage: Uuid = usage.parse().map_err(|_| gone())?;
    let ctx = Ctx::system(req.tenant, k.registry.schema(req.tenant).await?);
    let today = ctx.today();
    let mut tx = k.db.tenant_tx(req.tenant).await?;
    let asset: Option<(Uuid, bool)> = sqlx::query_as("select asset, coalesce(web, false) from e_asset_usage where tenant_id = $1 and id = $2")
        .bind(req.tenant)
        .bind(usage)
        .fetch_optional(&mut *tx)
        .await?;
    let Some((asset, true)) = asset else { return Err(gone()) };
    let row: Option<(Option<String>, Option<Uuid>, Option<i64>, Option<chrono::NaiveDate>, Option<chrono::NaiveDate>)> =
        sqlx::query_as("select status, drive_file, approved_version, usage_expires_on, usable_from from e_media_asset where tenant_id = $1 and id = $2")
            .bind(req.tenant)
            .bind(asset)
            .fetch_optional(&mut *tx)
            .await?;
    let Some((status, Some(file), Some(version), last, from)) = row else { return Err(gone()) };
    if !crate::assets::usable_now(status.as_deref(), last, from, today) {
        return Err(gone());
    }
    // Drive says now whether its file is still the version approved.
    let facts = drive::facts(k, &ctx, &mut tx, file, Some(version)).await?.ok_or_else(gone)?;
    if facts.trashed || facts.version_no != version {
        return Err(gone());
    }
    let object: Uuid = facts.asked.ok_or_else(gone)?;
    let info = k.file_info(&ctx, object).await?;
    if !crate::preview::previewable(&info.content_type) {
        return Err(gone());
    }
    sqlx::query(
        "insert into dam_web_view (tenant_id, usage_id, day, views) values ($1, $2, $3, 1) \
         on conflict (tenant_id, usage_id, day) do update set views = dam_web_view.views + 1",
    )
    .bind(req.tenant)
    .bind(usage)
    .bind(today)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    let name: String = info.name.chars().filter(|c| !c.is_control() && *c != '"' && *c != '\\').collect();
    Ok(SiteResponse::file(
        200,
        &info.content_type,
        vec![
            ("content-disposition".into(), format!("inline; filename=\"{name}\"")),
            // An hour: a right that ends stops showing within it.
            ("cache-control".into(), "public, max-age=3600".into()),
            ("x-content-type-options".into(), "nosniff".into()),
            ("cross-origin-resource-policy".into(), "cross-origin".into()),
        ],
        object,
    ))
}
