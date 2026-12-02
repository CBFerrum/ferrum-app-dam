//! Assets handed outside the workspace. A Brand Manager shares an approved asset with someone, for a
//! use within its rights, until a day no later than its last: a link shown once, of which only a
//! digest is kept, and a usage recorded. Opened at `/api/site/{workspace}/dam/s/{token}` by anyone
//! holding it, it gives the version approved, as the stored file, while the link is not stopped,
//! its day has not passed, its downloads last, and the asset stays approved with that version; every
//! other case answers as an unknown link does.

use crate::{drive, obj};
use chrono::{NaiveDate, Utc};
use ferrum_domain::util::{elevated, id, s};
use ferrum_kernel::{Ctx, Doc, Error, HookCtx, Kernel, Result, Site, SiteRequest, SiteResponse, Tx};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

/// Downloads a link allows when none are given, and the most it may.
const DOWNLOADS: i64 = 20;
const MOST_DOWNLOADS: i64 = 1000;
/// A link to several assets, or a collection, and how many assets a selection holds; a page of its listing.
const SET_DOWNLOADS: i64 = 200;
const SET_MOST: i64 = 5000;
const MOST_ASSETS: usize = 200;
const PAGE: i64 = 100;
const CHANNELS: &[&str] = &["Web", "Social", "Print", "Advertising", "Email", "Internal"];

pub(crate) fn digest(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

/// A link's token: 64 hexadecimal characters from the system's random source.
fn token() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

/// What a person asks of a link: for whom, for what, until when, how many downloads, marked how.
struct Terms {
    recipient: String,
    channel: String,
    until: NaiveDate,
    downloads: i64,
    watermark: Option<String>,
    today: NaiveDate,
}

fn terms(hc: &HookCtx<'_>, params: &Value, default: i64, most: i64) -> Result<Terms> {
    let recipient = params.get("recipient").and_then(Value::as_str).map(str::trim).filter(|r| !r.is_empty());
    let recipient = recipient.ok_or_else(|| Error::field("recipient", "says who the link is for"))?;
    let channel =
        params.get("channel").and_then(Value::as_str).filter(|c| CHANNELS.contains(c)).ok_or_else(|| Error::field("channel", "says what it is used for"))?;
    let until = params
        .get("expires_on")
        .and_then(Value::as_str)
        .and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok())
        .ok_or_else(|| Error::field("expires_on", "is the link's last day, YYYY-MM-DD"))?;
    let today = hc.ctx.today();
    if until < today {
        return Err(Error::field("expires_on", "is today or later"));
    }
    let downloads = params.get("max_downloads").and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok()))).unwrap_or(default);
    if !(1..=most).contains(&downloads) {
        return Err(Error::field("max_downloads", format!("is from 1 to {most}")));
    }
    let watermark = params.get("watermark").and_then(Value::as_str).map(str::trim).filter(|w| !w.is_empty());
    if watermark.is_some_and(|w| w.chars().count() > 60) {
        return Err(Error::field("watermark", "is 60 letters at most"));
    }
    Ok(Terms { recipient: recipient.into(), channel: channel.into(), until, downloads, watermark: watermark.map(str::to_string), today })
}

/// The link for `token`: a single asset's is the file itself; a set's is the page that lists it (or its listing when
/// the installation has no public address).
async fn link(hc: &mut HookCtx<'_>, token: &str, set: bool) -> Result<String> {
    let slug: String = sqlx::query_scalar("select slug from tenant where id = $1").bind(hc.ctx.tenant).fetch_one(&mut **hc.tx).await?;
    let base = hc.kernel.settings.public_url.as_deref().map(|b| b.trim_end_matches('/').to_string());
    Ok(match (set, base) {
        (true, Some(base)) => format!("{base}/dam/s/{slug}/{token}"),
        (true, None) => format!("/api/site/{slug}/dam/set/{token}"),
        (false, Some(base)) => format!("{base}/api/site/{slug}/dam/s/{token}"),
        (false, None) => format!("/api/site/{slug}/dam/s/{token}"),
    })
}

/// Keeps the link: only its digest.
async fn keep(hc: &mut HookCtx<'_>, t: &Terms, token: &str, extra: Value) -> Result<()> {
    let mut v = json!({"recipient": t.recipient, "channel": t.channel, "expires_on": t.until.to_string(), "max_downloads": t.downloads,
                       "downloads": 0, "shared_by": hc.ctx.email.to_lowercase(), "revoked": false, "token_hash": digest(token), "watermark": t.watermark});
    if let (Some(v), Some(e)) = (v.as_object_mut(), extra.as_object()) {
        v.extend(e.clone());
    }
    hc.kernel.insert_tx(&elevated(hc.ctx), hc.tx, "AssetShare", obj(v)).await?;
    Ok(())
}

fn day(doc: &Doc, field: &str) -> Option<NaiveDate> {
    s(doc, field).and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok())
}

/// `share_asset` on an approved asset: the link, shown once. With `with`, one link gives these assets too.
pub(crate) async fn share(hc: &mut HookCtx<'_>, doc: &Doc, params: &Value) -> Result<Value> {
    let asset = id(doc, "id").ok_or_else(|| Error::internal("an asset without an id"))?;
    let with = params.get("with").filter(|v| !v.is_null());
    let t = if with.is_some() { terms(hc, params, SET_DOWNLOADS, SET_MOST)? } else { terms(hc, params, DOWNLOADS, MOST_DOWNLOADS)? };
    if day(doc, "usage_expires_on").is_some_and(|last| t.until > last) {
        return Err(Error::field("expires_on", "is after the last day the asset may be used"));
    }
    let token = token();
    if let Some(with) = with {
        // A selection is fixed now: each asset readable by the caller, approved, within the link's days.
        let mut ids: Vec<Uuid> = Vec::new();
        for v in with.as_array().ok_or_else(|| Error::field("with", "is a list of asset ids"))? {
            let one: Uuid = v.as_str().and_then(|s| s.parse().ok()).ok_or_else(|| Error::field("with", "is a list of asset ids"))?;
            if one != asset && !ids.contains(&one) {
                ids.push(one);
            }
        }
        if ids.len() > MOST_ASSETS {
            return Err(Error::field("with", format!("{MOST_ASSETS} assets at most")));
        }
        for one in &ids {
            let a = hc.kernel.get_tx(hc.ctx, hc.tx, "MediaAsset", *one, false).await.map_err(|e| match e {
                Error::NotFound(_) | Error::Forbidden(_) => Error::field("with", format!("{one} is not an asset you can see")),
                e => e,
            })?;
            let title = s(&a, "title").unwrap_or("it");
            if s(&a, "status") != Some("Approved") {
                return Err(Error::field("with", format!("“{title}” is not approved")));
            }
            if let Some(last) = day(&a, "usage_expires_on").filter(|l| t.until > *l) {
                return Err(Error::field("with", format!("“{title}” may be used only until {last}")));
            }
            if s(&a, "license") == Some("Editorial Only") && matches!(t.channel.as_str(), "Advertising" | "Social") {
                return Err(Error::field("with", format!("“{title}” is editorial only")));
            }
        }
        let items: Vec<Value> = std::iter::once(asset).chain(ids).map(|a| json!({"asset": a.to_string()})).collect();
        keep(hc, &t, &token, json!({"asset": asset.to_string(), "items": items})).await?;
        let link = link(hc, &token, true).await?;
        return Ok(json!({"link": link, "works_until": t.until.to_string(), "downloads": t.downloads, "note": "Shown once: copy it now"}));
    }
    // A use like any other: within the asset's rights and days, of the version approved.
    hc.kernel
        .insert_tx(
            &elevated(hc.ctx),
            hc.tx,
            "AssetUsage",
            obj(json!({"asset": asset.to_string(), "channel": t.channel, "used_on": t.today.to_string(), "placement": format!("Shared with {} until {}", t.recipient, t.until)})),
        )
        .await?;
    keep(hc, &t, &token, json!({"asset": asset.to_string()})).await?;
    let link = link(hc, &token, false).await?;
    Ok(json!({"link": link, "works_until": t.until.to_string(), "downloads": t.downloads, "note": "Shown once: copy it now"}))
}

/// `share_collection`: one link to what is approved in a collection (and, if asked, the collections inside it), as the
/// collection stands whenever the link is opened.
pub(crate) async fn share_collection(hc: &mut HookCtx<'_>, doc: &Doc, params: &Value) -> Result<Value> {
    let collection = id(doc, "id").ok_or_else(|| Error::internal("a collection without an id"))?;
    let t = terms(hc, params, SET_DOWNLOADS, SET_MOST)?;
    let below = params.get("with_below").is_some_and(|v| v.as_bool().unwrap_or_else(|| v.as_str() == Some("true")));
    let token = token();
    keep(hc, &t, &token, json!({"collection": collection.to_string(), "with_below": below})).await?;
    let link = link(hc, &token, true).await?;
    Ok(json!({"link": link, "works_until": t.until.to_string(), "downloads": t.downloads, "note": "Shown once: copy it now"}))
}

/// One link as the public routes see it.
struct ShareRow {
    id: Uuid,
    asset: Option<Uuid>,
    collection: Option<Uuid>,
    below: bool,
    channel: Option<String>,
    recipient: Option<String>,
    until: NaiveDate,
    downloads: i64,
    most: i64,
    watermark: Option<String>,
    set: bool,
}

type RawShare = (Uuid, Option<Uuid>, Option<Uuid>, bool, Option<String>, Option<String>, NaiveDate, i64, i64, Option<String>, bool);

/// The link for `token`: not stopped and not past its day. `counted` also needs a download left, and `lock` holds the
/// row while one is counted: two at once never pass its downloads.
async fn find(ctx: &Ctx, tx: &mut Tx, token: &str, counted: bool, lock: bool) -> Result<Option<ShareRow>> {
    let items = crate::tags::child_table(ctx, "AssetShare", "items")?;
    let sql = format!(
        "select s.id, s.asset, s.collection, coalesce(s.with_below, false), s.channel, s.recipient, s.expires_on, coalesce(s.downloads, 0)::bigint, \
         coalesce(s.max_downloads, $4)::bigint, s.watermark, exists (select 1 from {items} i where i.tenant_id = s.tenant_id and i.parent_id = s.id) \
         from e_asset_share s where s.tenant_id = $1 and s.token_hash = $2 and not coalesce(s.revoked, false) and s.expires_on >= $3 {} {}",
        if counted { "and coalesce(s.downloads, 0) < coalesce(s.max_downloads, $4)" } else { "" },
        if lock { "for update of s" } else { "" }
    );
    let row: Option<RawShare> = sqlx::query_as(sqlx::AssertSqlSafe(sql.clone()))
        .bind(ctx.tenant)
        .bind(digest(token))
        .bind(ctx.today())
        .bind(DOWNLOADS)
        .fetch_optional(&mut **tx)
        .await?;
    Ok(row.map(|r| ShareRow {
        id: r.0,
        asset: r.1,
        collection: r.2,
        below: r.3,
        channel: r.4,
        recipient: r.5,
        until: r.6,
        downloads: r.7,
        most: r.8,
        watermark: r.9,
        set: r.2.is_some() || r.10,
    }))
}

/// The assets a set link gives right now: one builder for its listing, its thumbnails and its downloads. Approved, within
/// their days, and not editorial-only for a channel that sells.
async fn in_set<T>(ctx: &Ctx, tx: &mut Tx, sh: &ShareRow, select: &str, tail: &str, asset: Option<Uuid>) -> Result<Vec<T>>
where
    T: for<'r> sqlx::FromRow<'r, sqlx::postgres::PgRow> + Send + Unpin,
{
    let items = crate::tags::child_table(ctx, "AssetShare", "items")?;
    let (scope, key, path) = match sh.collection {
        Some(c) if sh.below => {
            let path: Option<String> = sqlx::query_scalar("select path from e_asset_collection where tenant_id = $1 and id = $2")
                .bind(ctx.tenant)
                .bind(c)
                .fetch_optional(&mut **tx)
                .await?
                .flatten();
            // A collection without a path yet gives nothing below it (never everything).
            ("a.collection_path like $5 || '%' and $4::uuid is not null".to_string(), c, path.filter(|p| p.len() > 1).unwrap_or_else(|| "~none~".into()))
        }
        Some(c) => ("a.collection = $4 and $5::text is not null".to_string(), c, String::new()),
        None => (format!("a.id in (select i.asset from {items} i where i.tenant_id = $1 and i.parent_id = $4) and $5::text is not null"), sh.id, String::new()),
    };
    let sql = format!(
        "select {select} from e_media_asset a where a.tenant_id = $1 and {now} \
         and not (a.license = 'Editorial Only' and $3::text in ('Advertising', 'Social')) and {scope} {} {tail}",
        if asset.is_some() { "and a.id = $6" } else { "" },
        now = crate::assets::now_sql("$2"),
    );
    let q = sqlx::query_as::<_, T>(sqlx::AssertSqlSafe(sql.clone()))
        .bind(ctx.tenant)
        .bind(ctx.today())
        .bind(sh.channel.clone().unwrap_or_default())
        .bind(key)
        .bind(path);
    let q = if let Some(a) = asset { q.bind(a) } else { q };
    Ok(q.fetch_all(&mut **tx).await?)
}

pub struct DamSite;

#[async_trait::async_trait]
impl Site for DamSite {
    async fn handle(&self, k: &Kernel, req: SiteRequest) -> Result<SiteResponse> {
        let segs: Vec<&str> = req.path.split('/').filter(|p| !p.is_empty()).collect();
        match (req.method.as_str(), segs.as_slice()) {
            ("GET", ["s", token]) => open(k, &req, token).await,
            ("GET", ["set", token]) => listing(k, &req, token).await,
            ("GET", ["set", token, asset, "thumbnail"]) => thumbnail(k, &req, token, asset).await,
            ("GET", ["set", token, asset]) => download(k, req.tenant, token, Some(asset.parse().map_err(|_| Error::NotFound("link".into()))?)).await,
            ("GET", ["preview", asset]) => crate::preview::preview(k, &req, asset).await,
            ("GET", ["w", usage]) => crate::web::serve(k, &req, usage).await,
            _ => Err(Error::NotFound(format!("dam endpoint {} {}", req.method, req.path))),
        }
    }
}

fn gone() -> Error {
    Error::NotFound("link".into())
}

/// A link opened: a single asset's, the version approved as the stored file; a set's, the page that lists it.
async fn open(k: &Kernel, req: &SiteRequest, token: &str) -> Result<SiteResponse> {
    let ctx = Ctx::system(req.tenant, k.registry.schema(req.tenant).await?);
    let mut tx = k.db.tenant_tx(req.tenant).await?;
    let share = find(&ctx, &mut tx, token, false, false).await?;
    tx.commit().await?;
    match share {
        Some(sh) if sh.set => match &k.settings.public_url {
            Some(base) => {
                let slug: String = sqlx::query_scalar("select slug from tenant where id = $1").bind(req.tenant).fetch_one(&k.db.pool).await?;
                Ok(SiteResponse {
                    status: 302,
                    content_type: "text/plain".into(),
                    headers: vec![("location".into(), format!("{}/dam/s/{slug}/{token}", base.trim_end_matches('/')))],
                    body: Vec::new(),
                })
            }
            None => listing(k, req, token).await,
        },
        _ => download(k, req.tenant, token, None).await,
    }
}

type Listed = (Uuid, String, Option<String>, Option<i64>, Option<String>, Option<String>);

/// What a set link gives: a page of it, nothing written. Every failure is an unknown link.
async fn listing(k: &Kernel, req: &SiteRequest, token: &str) -> Result<SiteResponse> {
    k.rate_limit(&format!("dam|set|{}|{}", req.tenant, req.client_ip), std::time::Duration::from_secs(60), 300, "too many requests: try again in a minute")
        .await?;
    let offset =
        req.query.get("offset").and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok()))).filter(|o| (0..=100_000).contains(o)).unwrap_or(0);
    let ctx = Ctx::system(req.tenant, k.registry.schema(req.tenant).await?);
    let mut tx = k.db.tenant_tx(req.tenant).await?;
    let sh = find(&ctx, &mut tx, token, false, false).await?.filter(|s| s.set).ok_or_else(gone)?;
    let all: Vec<(Uuid,)> = in_set(&ctx, &mut tx, &sh, "a.id", "", None).await?;
    let page: Vec<Listed> = in_set(
        &ctx,
        &mut tx,
        &sh,
        "a.id, a.title, a.kind, a.size::bigint, a.content_type, a.thumbnail",
        &format!("order by a.title, a.id limit {PAGE} offset {offset}"),
        None,
    )
    .await?;
    tx.commit().await?;
    let assets: Vec<Value> = page
        .into_iter()
        .map(|(id, title, kind, size, ctype, thumb)| json!({"id": id, "title": title, "kind": kind, "size": size, "content_type": ctype, "thumbnail": thumb.is_some()}))
        .collect();
    Ok(SiteResponse::json(
        200,
        &json!({"for": sh.recipient, "works_until": sh.until.to_string(), "downloads_left": (sh.most - sh.downloads).max(0), "total": all.len(), "assets": assets}),
    ))
}

/// One asset's thumbnail through a set link (not counted).
async fn thumbnail(k: &Kernel, req: &SiteRequest, token: &str, asset: &str) -> Result<SiteResponse> {
    k.rate_limit(&format!("dam|set|{}|{}", req.tenant, req.client_ip), std::time::Duration::from_secs(60), 300, "too many requests: try again in a minute")
        .await?;
    let asset: Uuid = asset.parse().map_err(|_| gone())?;
    let ctx = Ctx::system(req.tenant, k.registry.schema(req.tenant).await?);
    let mut tx = k.db.tenant_tx(req.tenant).await?;
    let sh = find(&ctx, &mut tx, token, false, false).await?.filter(|s| s.set).ok_or_else(gone)?;
    let found: Vec<(Option<String>,)> = in_set(&ctx, &mut tx, &sh, "a.thumbnail", "", Some(asset)).await?;
    tx.commit().await?;
    let object = found.into_iter().next().and_then(|r| crate::renditions::stored(r.0.as_deref())).ok_or_else(gone)?;
    let info = k.file_info(&ctx, object).await?;
    Ok(SiteResponse::file(
        200,
        &info.content_type,
        vec![
            ("cache-control".into(), "private, max-age=300".into()),
            ("x-content-type-options".into(), "nosniff".into()),
            ("x-robots-tag".into(), "noindex".into()),
        ],
        object,
    ))
}

/// A download, counted: the version approved, as the stored file, or what an unknown link answers. Through a set link,
/// `only` names the asset, and the first download of it through this link is recorded as a use.
async fn download(k: &Kernel, tenant: Uuid, token: &str, only: Option<Uuid>) -> Result<SiteResponse> {
    let ctx = Ctx::system(tenant, k.registry.schema(tenant).await?);
    let today = ctx.today();
    let mut tx = k.db.tenant_tx(tenant).await?;
    // Held while it is counted: two at once never pass its downloads.
    let sh = find(&ctx, &mut tx, token, true, true).await?.ok_or_else(gone)?;
    // The asset still approved, within its days, its file still the version approved.
    let (asset, file, version) = if sh.set {
        let found: Vec<(Uuid, Option<Uuid>, Option<i64>)> =
            in_set(&ctx, &mut tx, &sh, "a.id, a.drive_file, a.approved_version", "", Some(only.ok_or_else(gone)?)).await?;
        match found.into_iter().next() {
            Some((a, Some(f), Some(v))) => (a, f, v),
            _ => return Err(gone()),
        }
    } else {
        if only.is_some() {
            return Err(gone());
        }
        let asset = sh.asset.ok_or_else(gone)?;
        let approved: Option<(Option<String>, Option<Uuid>, Option<i64>, Option<NaiveDate>, Option<NaiveDate>)> =
            sqlx::query_as("select status, drive_file, approved_version, usage_expires_on, usable_from from e_media_asset where tenant_id = $1 and id = $2")
                .bind(tenant)
                .bind(asset)
                .fetch_optional(&mut *tx)
                .await?;
        let Some((Some(status), Some(file), Some(version), last, from)) = approved else { return Err(gone()) };
        if !crate::assets::usable_now(Some(&status), last, from, today) {
            return Err(gone());
        }
        (asset, file, version)
    };
    // Drive says now whether its file is still the version approved: never a version kept from an earlier answer.
    let facts = drive::facts(k, &ctx, &mut tx, file, Some(version)).await?.ok_or_else(gone)?;
    if facts.trashed || facts.version_no != version {
        return Err(gone());
    }
    let object: Uuid = facts.asked.ok_or_else(gone)?;
    if sh.set {
        // The first download of an asset through this link is a use like any other, decided by the usage's own rules.
        let used: bool = sqlx::query_scalar("select exists (select 1 from e_asset_usage where tenant_id = $1 and share = $2 and asset = $3)")
            .bind(tenant)
            .bind(sh.id)
            .bind(asset)
            .fetch_one(&mut *tx)
            .await?;
        if !used {
            let placement = format!("Shared with {} until {}", sh.recipient.clone().unwrap_or_default(), sh.until);
            let usage =
                json!({"asset": asset.to_string(), "channel": sh.channel, "used_on": today.to_string(), "placement": placement, "share": sh.id.to_string()});
            k.insert_tx(&ctx, &mut tx, "AssetUsage", obj(usage)).await.map_err(|_| gone())?;
        }
    }
    sqlx::query("update e_asset_share set downloads = coalesce(downloads, 0) + 1, last_downloaded_at = $3 where tenant_id = $1 and id = $2")
        .bind(tenant)
        .bind(sh.id)
        .bind(Utc::now())
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    serve(k, &ctx, object, sh.watermark).await
}

/// The stored file as a download; a picture shared with a watermark goes out marked, never as it is.
async fn serve(k: &Kernel, ctx: &Ctx, object: Uuid, watermark: Option<String>) -> Result<SiteResponse> {
    let info = k.file_info(ctx, object).await?;
    let name: String = info.name.chars().filter(|c| !c.is_control() && *c != '"' && *c != '\\').collect();
    let headers = |name: &str| {
        vec![
            ("content-disposition".to_string(), format!("attachment; filename=\"{name}\"")),
            ("cache-control".to_string(), "no-store".to_string()),
            ("x-robots-tag".to_string(), "noindex".to_string()),
        ]
    };
    if let Some(words) = watermark.filter(|w| !w.trim().is_empty())
        && info.content_type.starts_with("image/")
    {
        let (_, _, bytes) = k.read_file(ctx, object).await?;
        let (body, ctype) = tokio::task::spawn_blocking(move || crate::watermark::watermarked(&bytes, &words))
            .await
            .map_err(|e| Error::internal(e.to_string()))?
            .map_err(|why| Error::invalid(format!("The picture {why}")))?;
        let stem = name.rsplit_once('.').map_or(name.as_str(), |(stem, _)| stem);
        let ext = if ctype == "image/png" { "png" } else { "jpg" };
        return Ok(SiteResponse { status: 200, content_type: ctype.to_string(), headers: headers(&format!("{stem}.{ext}")), body });
    }
    Ok(SiteResponse::file(200, &info.content_type, headers(&name), object))
}

/// `revoke_share`: the link stops working.
pub(crate) async fn revoke(k: &Kernel, ctx: &Ctx, tx: &mut Tx, share: Uuid) -> Result<Value> {
    k.set_values_tx(ctx, tx, "AssetShare", share, obj(json!({"revoked": true}))).await?;
    Ok(json!({"revoked": true}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_and_their_digests() {
        let (a, b) = (token(), token());
        assert_eq!(a.len(), 64);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
        assert_eq!(digest(&a), digest(&a));
        assert_eq!(digest(&a).len(), 64);
        assert_ne!(digest(&a), a, "only a digest is kept");
    }
}
