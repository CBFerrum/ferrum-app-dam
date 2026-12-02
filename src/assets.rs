//! Assets and their usage. An asset is a Drive file with its rights: what it is is read from the
//! file, never typed in. A licensed asset names its licensor and the last day it may be used; a
//! Creative Commons one names whom it credits. Approval is a Brand Manager's, of the file's version
//! then; a new version of the file sends the asset back for review, and its last day passing
//! expires it. A usage is of an approved asset, of the version approved, within its days, and an
//! editorial-only asset is not used to sell.

use crate::drive;
use crate::obj;
use async_trait::async_trait;
use chrono::NaiveDate;
use ferrum_domain::util::{b, elevated, id, s};
use ferrum_kernel::messages::{Message, Recipient};
use ferrum_kernel::{Ctx, Doc, DocHook, Error, HookCtx, Kernel, Result, Tx};
use serde_json::{Value, json};
use uuid::Uuid;

/// The one rule of whether an asset may be used now, by its record: approved, its last day not past, its first day come.
/// Every door that serves, lists or shares an asset to someone who only uses assets asks this (`servable`, or
/// `NOW_SQL` where a query decides); only a Brand Manager sees an asset outside it.
pub(crate) fn usable_now(status: Option<&str>, last_day: Option<NaiveDate>, usable_from: Option<NaiveDate>, today: NaiveDate) -> bool {
    status == Some("Approved") && within_days(last_day, usable_from, today)
}

/// Its last day not past and its first day come.
fn within_days(last_day: Option<NaiveDate>, usable_from: Option<NaiveDate>, today: NaiveDate) -> bool {
    last_day.is_none_or(|l| l >= today) && usable_from.is_none_or(|f| f <= today)
}

/// `usable_now` for a query over `e_media_asset a`, as of the date `$today` names.
pub(crate) fn now_sql(today: &str) -> String {
    format!("a.status = 'Approved' and (a.usage_expires_on is null or a.usage_expires_on >= {today}) and (a.usable_from is null or a.usable_from <= {today})")
}

/// May `ctx` be served this asset (its picture, its preview) now? A Brand Manager always; anyone else only within its rights
/// and days, whatever else they may read of its record.
pub(crate) fn servable(ctx: &Ctx, doc: &Doc) -> bool {
    let date = |f: &str| s(doc, f).and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok());
    // What the record's own scope lets the caller read of it (a draft of their own, say) is theirs to be served; this adds
    // only the rights: not expired or archived, within its days.
    decides(ctx) || (!matches!(s(doc, "status"), Some("Expired" | "Archived")) && within_days(date("usage_expires_on"), date("usable_from"), ctx.today()))
}

pub(crate) fn decides(ctx: &Ctx) -> bool {
    ctx.is_admin || ctx.roles.iter().any(|r| r == "Brand Manager")
}

pub struct AssetHook;

#[async_trait]
impl DocHook for AssetHook {
    fn name(&self) -> &'static str {
        "dam.asset"
    }

    fn fills(&self) -> &'static [&'static str] {
        &["kind", "content_type", "size", "sha256", "file_version", "rights_contact", "collection_path", "tags", "usable_from"]
    }

    async fn before_validate(&self, hc: &mut HookCtx<'_>, doc: &mut Doc) -> Result<()> {
        if let Some(file) = id(doc, "drive_file")
            && let Some(f) = drive::facts(hc.kernel, &elevated(hc.ctx), hc.tx, file, None).await?
            && !f.trashed
        {
            doc.extend(obj(f.values()));
        }
        // Whoever adds an asset is told before its rights end, until another is named.
        if doc.get("created_at").is_none_or(Value::is_null) && s(doc, "rights_contact").is_none() && !hc.ctx.email.is_empty() {
            doc.insert("rights_contact".into(), json!(hc.ctx.email.to_lowercase()));
        }
        // Empty means usable now: the first day is kept, so a rule can read the clock against it.
        if s(doc, "usable_from").is_none() {
            doc.insert("usable_from".into(), json!(hc.ctx.today().to_string()));
        }
        crate::tags::keep(hc, doc).await?;
        Ok(())
    }

    async fn validate(&self, hc: &mut HookCtx<'_>, doc: &Doc) -> Result<()> {
        // The upkeep's own saves (the system) do not ask again: a file gone from Drive is the sink's to mark.
        if !hc.ctx.is_system {
            let there = match id(doc, "drive_file") {
                Some(file) => drive::facts(hc.kernel, &elevated(hc.ctx), hc.tx, file, None).await?.is_some_and(|f| !f.trashed),
                None => false,
            };
            if !there {
                return Err(Error::field("drive_file", "is not a file in Drive, or it is in the trash"));
            }
        }
        match s(doc, "license") {
            Some("Licensed") if s(doc, "licensor").is_none() || s(doc, "usage_expires_on").is_none() => {
                Err(Error::field("licensor", "a licensed asset names its licensor and the last day it may be used"))
            }
            Some("Creative Commons") if s(doc, "licensor").is_none() => Err(Error::field("licensor", "a Creative Commons asset names whom it credits")),
            _ => Ok(()),
        }
    }

    async fn validate_change(&self, hc: &mut HookCtx<'_>, old: Option<&Doc>, doc: &Doc) -> Result<()> {
        // The same file twice is refused unless allowed. A courtesy, not a key: two saves at the same second may both pass.
        if old.is_none_or(|o| id(o, "drive_file") != id(doc, "drive_file"))
            && !b(doc, "allow_duplicate")
            && let Some(sha) = s(doc, "sha256")
        {
            // Only a twin the caller may read refuses (and is named): a refusal must not tell of an asset they cannot see.
            let twins: Vec<(Uuid, String, String)> = sqlx::query_as(
                "select id, title, status from e_media_asset where tenant_id = $1 and sha256 = $2 and id is distinct from $3 and status <> 'Archived' order by created_at, id limit 5",
            )
            .bind(hc.ctx.tenant)
            .bind(sha)
            .bind(id(doc, "id"))
            .fetch_all(&mut **hc.tx)
            .await?;
            for (other, title, status) in twins {
                if hc.kernel.get_tx(hc.ctx, hc.tx, "MediaAsset", other, false).await.is_ok() {
                    return Err(Error::field(
                        "drive_file",
                        format!("the same file is already in the library as “{title}” ({status}); tick Allow Duplicate to add it again"),
                    ));
                }
            }
        }
        if hc.ctx.is_system {
            return Ok(());
        }
        // Only a file the person may open in Drive: they could not otherwise see what they publish.
        if old.is_none_or(|o| id(o, "drive_file") != id(doc, "drive_file"))
            && let Some(file) = id(doc, "drive_file")
            && !drive::may_open(hc, file).await?
        {
            return Err(Error::field("drive_file", "is not a file you can open in Drive"));
        }
        if let Some(o) = old
            && s(o, "status") == Some("Approved")
            // An asset made before the first day existed has none: giving it today changes nothing.
            && ["drive_file", "license", "licensor", "usage_expires_on", "territories", "usable_from"].iter().any(|k| s(o, k) != s(doc, k) && !(*k == "usable_from" && s(o, k).is_none()))
        {
            return Err(Error::invalid("an approved asset keeps its file and rights: send it back for review to change them"));
        }
        Ok(())
    }

    async fn action(&self, hc: &mut HookCtx<'_>, name: &str, doc: &Doc, params: &Value) -> Result<Option<Value>> {
        let asset = id(doc, "id").ok_or_else(|| Error::internal("an asset without an id"))?;
        let system = elevated(hc.ctx);
        let values = match name {
            "submit_asset" => json!({"status": "In Review", "review_note": null}),
            "approve_asset" | "reject_asset" => {
                if !decides(hc.ctx) {
                    return Err(Error::Forbidden("a Brand Manager decides an asset".into()));
                }
                if name == "approve_asset" {
                    // Its file names people it shows: their releases are held before it is used.
                    if s(doc, "file_people").is_some_and(|p| !p.trim().is_empty()) && !b(doc, "people_released") {
                        return Err(Error::invalid("its file names people it shows: hold their releases (Releases Held) before approving it"));
                    }
                    let version = match id(doc, "drive_file") {
                        Some(file) => drive::facts(hc.kernel, &elevated(hc.ctx), hc.tx, file, None).await?.filter(|f| !f.trashed).map(|f| f.version_no),
                        None => None,
                    };
                    json!({"status": "Approved", "approved_by": hc.ctx.email, "approved_version": version})
                } else {
                    let why = params
                        .get("note")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|n| !n.is_empty())
                        .ok_or_else(|| Error::field("note", "sending it back says why"))?;
                    json!({"status": "Draft", "review_note": why})
                }
            }
            "archive_asset" => json!({"status": "Archived"}),
            "find_similar" => return Ok(Some(similar(hc, doc, params).await?)),
            "publish_web" => return Ok(Some(crate::web::publish(hc, doc, params).await?)),
            "share_asset" => {
                if !decides(hc.ctx) {
                    return Err(Error::Forbidden("a Brand Manager shares an asset outside".into()));
                }
                return Ok(Some(crate::sharing::share(hc, doc, params).await?));
            }
            _ => return Ok(None),
        };
        let status = values["status"].clone();
        hc.kernel.set_values_tx(&system, hc.tx, "MediaAsset", asset, obj(values)).await?;
        Ok(Some(json!({"status": status})))
    }
}

/// `find_similar`: the assets whose pictures look like this one's, nearest first, among those the caller may read.
async fn similar(hc: &mut HookCtx<'_>, doc: &Doc, params: &Value) -> Result<Value> {
    let asset = id(doc, "id").ok_or_else(|| Error::internal("an asset without an id"))?;
    let distance = match params.get("distance").filter(|v| !v.is_null()) {
        None => 8,
        Some(v) => v
            .as_i64()
            .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
            .filter(|d| (0..=16).contains(d))
            .ok_or_else(|| Error::field("distance", "is from 0 to 16"))?,
    };
    let Some(hash) = doc.get("phash").and_then(Value::as_i64) else { return Ok(json!({"assets": []})) };
    let mut out = Vec::new();
    for (other, d) in crate::renditions::nearest(hc.tx, hc.ctx.tenant, asset, hash, distance, 200).await? {
        if let Ok(a) = hc.kernel.get_tx(hc.ctx, hc.tx, "MediaAsset", other, false).await {
            out.push(json!({"id": other, "title": s(&a, "title"), "status": s(&a, "status"), "distance": d}));
            if out.len() == 50 {
                break;
            }
        }
    }
    Ok(json!({"assets": out}))
}

pub struct UsageHook;

#[async_trait]
impl DocHook for UsageHook {
    fn name(&self) -> &'static str {
        "dam.usage"
    }

    fn fills(&self) -> &'static [&'static str] {
        &["used_by"]
    }

    async fn before_validate(&self, hc: &mut HookCtx<'_>, doc: &mut Doc) -> Result<()> {
        if s(doc, "used_by").is_none() && !hc.ctx.email.is_empty() {
            doc.insert("used_by".into(), json!(hc.ctx.email));
        }
        Ok(())
    }

    async fn validate(&self, hc: &mut HookCtx<'_>, doc: &Doc) -> Result<()> {
        let asset =
            hc.kernel.get_tx(&elevated(hc.ctx), hc.tx, "MediaAsset", id(doc, "asset").ok_or_else(|| Error::field("asset", "is required"))?, false).await?;
        if s(&asset, "status") != Some("Approved") {
            return Err(Error::field("asset", "is not approved for use"));
        }
        let on = s(doc, "used_on").and_then(|v| NaiveDate::parse_from_str(v, "%Y-%m-%d").ok()).ok_or_else(|| Error::field("used_on", "is required"))?;
        if s(&asset, "usage_expires_on").and_then(|v| NaiveDate::parse_from_str(v, "%Y-%m-%d").ok()).is_some_and(|last| on > last) {
            return Err(Error::field("used_on", "is after the last day the asset may be used"));
        }
        if s(&asset, "usable_from").and_then(|v| NaiveDate::parse_from_str(v, "%Y-%m-%d").ok()).is_some_and(|first| on < first) {
            return Err(Error::field("used_on", "is before the day the asset may first be used"));
        }
        let now = match id(&asset, "drive_file") {
            Some(file) => drive::facts(hc.kernel, &elevated(hc.ctx), hc.tx, file, None).await?.filter(|f| !f.trashed).map(|f| f.version_no),
            None => None,
        };
        if now != asset.get("approved_version").and_then(Value::as_i64) {
            return Err(Error::field("asset", "its file changed since it was approved"));
        }
        if s(&asset, "license") == Some("Editorial Only") && matches!(s(doc, "channel"), Some("Advertising" | "Social")) {
            return Err(Error::field("channel", "an editorial-only asset is not used to sell"));
        }
        Ok(())
    }

    async fn after_save(&self, hc: &mut HookCtx<'_>, doc: &Doc, _old: Option<&Doc>) -> Result<()> {
        let Some(asset) = id(doc, "asset") else { return Ok(()) };
        let n: i64 = sqlx::query_scalar("select count(*) from e_asset_usage where tenant_id = $1 and asset = $2")
            .bind(hc.ctx.tenant)
            .bind(asset)
            .fetch_one(&mut **hc.tx)
            .await?;
        hc.kernel.set_values_tx(&elevated(hc.ctx), hc.tx, "MediaAsset", asset, obj(json!({"usages": n}))).await
    }
}

/// Approved assets as of `today`: expired past their last day (and their people told, once), back to review when the
/// file's version Drive last told is newer than the one approved, and those whose rights end soon reminded, once for
/// each last day. Then what was made before the newer parts is caught up.
pub(crate) async fn upkeep(k: &Kernel, ctx: &Ctx, tx: &mut Tx, today: NaiveDate) -> Result<()> {
    drive::catch_up(k, ctx, tx).await?;
    let approved: Vec<(Uuid, Option<NaiveDate>, Option<i64>, Option<i64>, Option<String>, Option<String>)> = sqlx::query_as(
        "select a.id, a.usage_expires_on, a.approved_version, a.file_version, a.rights_contact, c.owner from e_media_asset a \
         left join e_asset_collection c on c.tenant_id = a.tenant_id and c.id = a.collection \
         where a.tenant_id = $1 and a.status = 'Approved' order by a.id for update of a",
    )
    .bind(ctx.tenant)
    .fetch_all(&mut **tx)
    .await?;
    for (asset, last, approved_version, now, contact, owner) in approved {
        let values = if last.is_some_and(|l| l < today) {
            json!({"status": "Expired"})
        } else if now.is_some_and(|n| n != 0 && Some(n) != approved_version) {
            json!({"status": "In Review", "review_note": format!("The file has a new version since version {} was approved", approved_version.unwrap_or(0))})
        } else {
            continue;
        };
        let expired = values["status"] == "Expired";
        k.set_values_tx(ctx, tx, "MediaAsset", asset, obj(values)).await?;
        // The status change is the once: the row is locked, and an expired asset is not selected again.
        if expired {
            send(k, ctx, tx, "dam.rights_expired", asset, [contact, owner]).await?;
        }
    }
    remind(k, ctx, tx, today).await?;
    crate::tags::tidy(k, ctx, tx).await
}

/// Reminders of rights ending, each once for each last day: the date reminded for is kept, so a new last day is
/// reminded again. An asset approved inside the window is reminded at the next upkeep.
async fn remind(k: &Kernel, ctx: &Ctx, tx: &mut Tx, today: NaiveDate) -> Result<()> {
    let days: i64 = sqlx::query_scalar::<_, Option<i64>>("select reminder_days::bigint from e_dam_settings where tenant_id = $1 limit 1")
        .bind(ctx.tenant)
        .fetch_optional(&mut **tx)
        .await?
        .flatten()
        .unwrap_or(30);
    if days <= 0 {
        return Ok(());
    }
    let due: Vec<(Uuid, NaiveDate, Option<String>, Option<String>)> = sqlx::query_as(
        "select a.id, a.usage_expires_on, a.rights_contact, c.owner from e_media_asset a \
         left join e_asset_collection c on c.tenant_id = a.tenant_id and c.id = a.collection \
         where a.tenant_id = $1 and a.status = 'Approved' and a.usage_expires_on >= $2 and a.usage_expires_on <= $3 \
         and a.reminded_for is distinct from a.usage_expires_on order by a.id limit 200 for update of a",
    )
    .bind(ctx.tenant)
    .bind(today)
    .bind(today + chrono::Duration::days(days))
    .fetch_all(&mut **tx)
    .await?;
    for (asset, last, contact, owner) in due {
        send(k, ctx, tx, "dam.rights_ending", asset, [contact, owner]).await?;
        k.set_values_tx(ctx, tx, "MediaAsset", asset, obj(json!({"reminded_for": last.to_string()}))).await?;
    }
    Ok(())
}

/// Message `template` about an asset to the addresses in `to`, once each, in `tx`; no one left to tell is no message.
async fn send(k: &Kernel, ctx: &Ctx, tx: &mut Tx, template: &str, asset: Uuid, to: [Option<String>; 2]) -> Result<()> {
    let mut people: Vec<String> = Vec::new();
    for e in to.into_iter().flatten().map(|e| e.trim().to_lowercase()).filter(|e| !e.is_empty()) {
        if !people.contains(&e) {
            people.push(e);
        }
    }
    if people.is_empty() {
        return Ok(());
    }
    let m = Message {
        template: template.into(),
        entity: Some("MediaAsset".into()),
        record: Some(asset),
        to: people.iter().map(|e| Recipient::address(e)).collect(),
        ..Default::default()
    };
    ferrum_kernel::messages::send(k, tx, ctx, &m).await?;
    Ok(())
}

pub struct ShareHook;

#[async_trait]
impl DocHook for ShareHook {
    fn name(&self) -> &'static str {
        "dam.share"
    }

    async fn action(&self, hc: &mut HookCtx<'_>, name: &str, doc: &Doc, _params: &Value) -> Result<Option<Value>> {
        if name != "revoke_share" {
            return Ok(None);
        }
        if !decides(hc.ctx) {
            return Err(Error::Forbidden("a Brand Manager stops a shared link".into()));
        }
        let share = id(doc, "id").ok_or_else(|| Error::internal("a link without an id"))?;
        Ok(Some(crate::sharing::revoke(hc.kernel, &elevated(hc.ctx), hc.tx, share).await?))
    }
}
