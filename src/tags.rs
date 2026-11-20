//! Collections inside collections, and a vocabulary of tags. A collection keeps its path (the ids from the top
//! down) so that everything below one is a single `like` filter; an asset keeps its collection's path and the text
//! of its tags, for search. Free text typed before the vocabulary existed becomes tags, once, by the upkeep.

use crate::obj;
use async_trait::async_trait;
use ferrum_domain::util::{id, rows, s};
use ferrum_kernel::{Ctx, Doc, DocHook, Error, HookCtx, Kernel, Result, Tx};
use serde_json::{Value, json};
use uuid::Uuid;

const DEEPEST: i64 = 8;
const TEXT: usize = 2000;

pub(crate) fn child_table(ctx: &Ctx, entity: &str, field: &str) -> Result<String> {
    ctx.schema
        .entity(entity)
        .and_then(|e| e.children.get(field))
        .map(|c| ferrum_kernel::ddl::q(&c.table))
        .ok_or_else(|| Error::internal(format!("{entity}.{field} is not a table")))
}

/// Words separated by commas, trimmed, without empties or repeats (any case).
fn words(text: Option<&str>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for w in text.unwrap_or_default().split(',').map(str::trim).filter(|w| !w.is_empty()) {
        if !out.iter().any(|o| o.eq_ignore_ascii_case(w)) {
            out.push(w.to_string());
        }
    }
    out
}

/// The text search reads for these tags: each name, then its synonyms.
async fn text_of(tx: &mut Tx, tenant: Uuid, tags: &[Uuid]) -> Result<String> {
    let found: Vec<(String, Option<String>)> =
        sqlx::query_as("select tag_name, synonyms from e_asset_tag where tenant_id = $1 and id = any($2) order by tag_name, id")
            .bind(tenant)
            .bind(tags)
            .fetch_all(&mut **tx)
            .await?;
    let mut out: Vec<String> = Vec::new();
    for (name, synonyms) in found {
        out.push(name);
        out.extend(words(synonyms.as_deref()));
    }
    let mut text = out.join(", ");
    while text.len() > TEXT {
        text.pop();
    }
    Ok(text)
}

/// An asset's collection path and tag text, kept as it is saved; a second row of one tag is dropped.
pub(crate) async fn keep(hc: &mut HookCtx<'_>, doc: &mut Doc) -> Result<()> {
    let path: Option<String> = match id(doc, "collection") {
        Some(c) => sqlx::query_scalar::<_, Option<String>>("select path from e_asset_collection where tenant_id = $1 and id = $2")
            .bind(hc.ctx.tenant)
            .bind(c)
            .fetch_optional(&mut **hc.tx)
            .await?
            .flatten(),
        None => None,
    };
    doc.insert("collection_path".into(), json!(path));
    let mut picked: Vec<Uuid> = Vec::new();
    let mut kept: Vec<Value> = Vec::new();
    for r in rows(doc, "tag_list") {
        if let Some(tag) = id(&r, "tag")
            && !picked.contains(&tag)
        {
            picked.push(tag);
            kept.push(Value::Object(r));
        }
    }
    // Free text from before the vocabulary stays until the upkeep has made it tags.
    if !picked.is_empty() {
        doc.insert("tag_list".into(), Value::Array(kept));
        let text = text_of(hc.tx, hc.ctx.tenant, &picked).await?;
        doc.insert("tags".into(), json!(text));
    }
    Ok(())
}

/// The tags a file's keywords name, by name or synonym, any case: only those become tags.
pub(crate) async fn known(tx: &mut Tx, tenant: Uuid, keywords: &[String]) -> Result<Vec<Uuid>> {
    let all: Vec<(Uuid, String, Option<String>)> =
        sqlx::query_as("select id, tag_name, synonyms from e_asset_tag where tenant_id = $1").bind(tenant).fetch_all(&mut **tx).await?;
    let mut out = Vec::new();
    for (tag, name, synonyms) in all {
        let mine = std::iter::once(name).chain(words(synonyms.as_deref()));
        if mine.into_iter().any(|m| keywords.iter().any(|k| k.eq_ignore_ascii_case(&m))) {
            out.push(tag);
        }
    }
    Ok(out)
}

/// Upkeep: what was made before the newer parts is brought in line, each step bounded and idempotent.
pub(crate) async fn tidy(k: &Kernel, ctx: &Ctx, tx: &mut Tx) -> Result<()> {
    // 1. Collections without a path, parents first.
    let bare: Vec<(Uuid, Option<Uuid>)> =
        sqlx::query_as("select id, parent from e_asset_collection where tenant_id = $1 and path is null order by id limit 50 for update")
            .bind(ctx.tenant)
            .fetch_all(&mut **tx)
            .await?;
    for _ in 0..DEEPEST {
        let todo: Vec<(Uuid, Option<Uuid>)> =
            sqlx::query_as("select id, parent from e_asset_collection where tenant_id = $1 and path is null and id = any($2)")
                .bind(ctx.tenant)
                .bind(bare.iter().map(|b| b.0).collect::<Vec<_>>())
                .fetch_all(&mut **tx)
                .await?;
        if todo.is_empty() {
            break;
        }
        for (c, parent) in todo {
            let above: Option<Option<String>> = match parent {
                Some(p) => {
                    sqlx::query_scalar("select path from e_asset_collection where tenant_id = $1 and id = $2")
                        .bind(ctx.tenant)
                        .bind(p)
                        .fetch_optional(&mut **tx)
                        .await?
                }
                None => Some(Some("/".into())),
            };
            // A parent that has no path yet waits for the next pass.
            if let Some(Some(above)) = above {
                sqlx::query("update e_asset_collection set path = $3 where tenant_id = $1 and id = $2")
                    .bind(ctx.tenant)
                    .bind(c)
                    .bind(format!("{above}{c}/"))
                    .execute(&mut **tx)
                    .await?;
            }
        }
    }
    // 2. Assets whose collection's path is not on them.
    sqlx::query(
        "update e_media_asset a set collection_path = c.path from e_asset_collection c where a.tenant_id = $1 and c.tenant_id = a.tenant_id and c.id = a.collection \
         and c.path is not null and a.collection_path is distinct from c.path and a.id in (select id from e_media_asset where tenant_id = $1 and collection is not null \
         and collection_path is null order by id limit 200)",
    )
    .bind(ctx.tenant)
    .execute(&mut **tx)
    .await?;
    // 2b. Assets made before the first day existed: it is the day they were made, so a rule can read the clock against it.
    sqlx::query(
        "update e_media_asset set usable_from = created_at::date where tenant_id = $1 and id in (select id from e_media_asset where tenant_id = $1 and usable_from is null order by id limit 200)",
    )
    .bind(ctx.tenant)
    .execute(&mut **tx)
    .await?;
    // 3. Free text becomes tags: once, for assets without rows.
    let rows_table = child_table(ctx, "MediaAsset", "tag_list")?;
    let sql = format!(
        "select a.id, a.tags from e_media_asset a where a.tenant_id = $1 and coalesce(a.tags, '') <> '' \
         and not exists (select 1 from {rows_table} r where r.tenant_id = a.tenant_id and r.parent_id = a.id) order by a.id limit 50 for update of a"
    );
    let legacy: Vec<(Uuid, Option<String>)> = sqlx::query_as(&sql).bind(ctx.tenant).fetch_all(&mut **tx).await?;
    for (asset, text) in legacy {
        let text = text.unwrap_or_default();
        let list: Vec<String> = if text.contains(',') { words(Some(&text)) } else { text.split_whitespace().map(str::to_string).collect() };
        let mut picked: Vec<Uuid> = Vec::new();
        for word in list {
            let word: String = word.chars().take(60).collect();
            let found = known(tx, ctx.tenant, std::slice::from_ref(&word)).await?;
            let tag = match found.first() {
                Some(t) => *t,
                None => {
                    id(&k.insert_tx(ctx, tx, "AssetTag", obj(json!({"tag_name": word}))).await?, "id").ok_or_else(|| Error::internal("a tag without an id"))?
                }
            };
            if !picked.contains(&tag) {
                picked.push(tag);
            }
        }
        let rows: Vec<Value> = picked.iter().map(|t| json!({"tag": t.to_string()})).collect();
        k.update_tx(ctx, tx, "MediaAsset", asset, obj(json!({"tag_list": rows})), None).await?;
    }
    Ok(())
}

/// A collection keeps its path and never sits inside itself.
pub struct CollectionHook;

#[async_trait]
impl DocHook for CollectionHook {
    fn name(&self) -> &'static str {
        "dam.collection"
    }

    fn fills(&self) -> &'static [&'static str] {
        &["path"]
    }

    async fn validate(&self, hc: &mut HookCtx<'_>, doc: &Doc) -> Result<()> {
        let Some(parent) = id(doc, "parent") else { return Ok(()) };
        // One change of the tree at a time in a workspace: two moves that would close a cycle between them see each other.
        sqlx::query("select pg_advisory_xact_lock(hashtext('dam.collections'), hashtext($1::text))")
            .bind(hc.ctx.tenant.to_string())
            .execute(&mut **hc.tx)
            .await?;
        let me = id(doc, "id");
        let (mut seen, mut at) = (0, Some(parent));
        while let Some(c) = at {
            if Some(c) == me {
                return Err(Error::field("parent", "a collection cannot be inside itself or one of its own"));
            }
            seen += 1;
            if seen > DEEPEST - 1 {
                return Err(Error::field("parent", format!("collections nest at most {DEEPEST} deep")));
            }
            at = sqlx::query_scalar::<_, Option<Uuid>>("select parent from e_asset_collection where tenant_id = $1 and id = $2")
                .bind(hc.ctx.tenant)
                .bind(c)
                .fetch_optional(&mut **hc.tx)
                .await?
                .flatten();
        }
        // What is below it goes with it.
        if let Some(me) = me {
            let below: Option<i64> = sqlx::query_scalar(
                "select max(length(path) - length(replace(path, '/', '')) - 1) - (select length(path) - length(replace(path, '/', '')) - 1 from e_asset_collection where tenant_id = $1 and id = $2) \
                 from e_asset_collection where tenant_id = $1 and path like '%/' || $2::text || '/%' and id <> $2",
            )
            .bind(hc.ctx.tenant)
            .bind(me)
            .fetch_one(&mut **hc.tx)
            .await
            .unwrap_or(None);
            if below.is_some_and(|b| seen + 1 + b > DEEPEST) {
                return Err(Error::field("parent", format!("collections nest at most {DEEPEST} deep")));
            }
        }
        Ok(())
    }

    async fn after_save(&self, hc: &mut HookCtx<'_>, doc: &Doc, old: Option<&Doc>) -> Result<()> {
        let Some(me) = id(doc, "id") else { return Ok(()) };
        let above: String = match id(doc, "parent") {
            Some(p) => sqlx::query_scalar::<_, Option<String>>("select path from e_asset_collection where tenant_id = $1 and id = $2")
                .bind(hc.ctx.tenant)
                .bind(p)
                .fetch_optional(&mut **hc.tx)
                .await?
                .flatten()
                .unwrap_or_else(|| "/".into()),
            None => "/".into(),
        };
        let new = format!("{above}{me}/");
        let was = old.and_then(|o| s(o, "path")).map(str::to_string);
        if was.as_deref() == Some(new.as_str()) {
            return Ok(());
        }
        hc.kernel.set_values_tx(&ferrum_domain::util::elevated(hc.ctx), hc.tx, "AssetCollection", me, obj(json!({"path": new}))).await?;
        if let Some(was) = was {
            // The ids are UUIDs: nothing in a path needs escaping in a like.
            sqlx::query("update e_asset_collection set path = $3 || substr(path, length($4) + 1) where tenant_id = $1 and path like $4 || '%' and id <> $2")
                .bind(hc.ctx.tenant)
                .bind(me)
                .bind(&new)
                .bind(&was)
                .execute(&mut **hc.tx)
                .await?;
            sqlx::query("update e_media_asset set collection_path = $2 || substr(collection_path, length($3) + 1) where tenant_id = $1 and collection_path like $3 || '%'")
                .bind(hc.ctx.tenant)
                .bind(&new)
                .bind(&was)
                .execute(&mut **hc.tx)
                .await?;
        }
        Ok(())
    }

    async fn action(&self, hc: &mut HookCtx<'_>, name: &str, doc: &Doc, params: &Value) -> Result<Option<Value>> {
        if name == "add_assets" {
            return Ok(Some(crate::bulk::add_assets(hc, doc, params).await?));
        }
        if name != "share_collection" {
            return Ok(None);
        }
        if !crate::assets::decides(hc.ctx) {
            return Err(Error::Forbidden("a Brand Manager shares a collection outside".into()));
        }
        Ok(Some(crate::sharing::share_collection(hc, doc, params).await?))
    }

    async fn before_delete(&self, hc: &mut HookCtx<'_>, doc: &Doc) -> Result<()> {
        let Some(me) = id(doc, "id") else { return Ok(()) };
        let inside: bool = sqlx::query_scalar(
            "select exists (select 1 from e_asset_collection where tenant_id = $1 and parent = $2) or exists (select 1 from e_media_asset where tenant_id = $1 and collection = $2)",
        )
        .bind(hc.ctx.tenant)
        .bind(me)
        .fetch_one(&mut **hc.tx)
        .await?;
        if inside {
            return Err(Error::invalid("move what is in it first"));
        }
        Ok(())
    }
}

/// A tag is one spelling; its synonyms find it and are no other tag's word.
pub struct TagHook;

#[async_trait]
impl DocHook for TagHook {
    fn name(&self) -> &'static str {
        "dam.tag"
    }

    async fn before_validate(&self, hc: &mut HookCtx<'_>, doc: &mut Doc) -> Result<()> {
        let name = s(doc, "tag_name").map(|n| n.trim().to_string()).unwrap_or_default();
        let mine = words(s(doc, "synonyms"));
        let me = id(doc, "id");
        let others: Vec<(String, Option<String>)> =
            sqlx::query_as("select tag_name, synonyms from e_asset_tag where tenant_id = $1 and id is distinct from $2")
                .bind(hc.ctx.tenant)
                .bind(me)
                .fetch_all(&mut **hc.tx)
                .await?;
        for (other, synonyms) in &others {
            let theirs = words(synonyms.as_deref());
            let theirs = |w: &String| theirs.iter().any(|x| x.eq_ignore_ascii_case(w));
            let clash = std::iter::once(&name).filter(|w| theirs(w)).chain(mine.iter().filter(|w| w.eq_ignore_ascii_case(other) || theirs(w))).next();
            if let Some(word) = clash {
                return Err(Error::field("synonyms", format!("“{word}” is already the tag {other}")));
            }
        }
        doc.insert("tag_name".into(), json!(name));
        let synonyms: Vec<String> = mine.into_iter().filter(|w| !w.eq_ignore_ascii_case(&name)).collect();
        doc.insert("synonyms".into(), if synonyms.is_empty() { Value::Null } else { json!(synonyms.join(", ")) });
        Ok(())
    }

    async fn after_save(&self, hc: &mut HookCtx<'_>, doc: &Doc, old: Option<&Doc>) -> Result<()> {
        let (Some(me), Some(old)) = (id(doc, "id"), old) else { return Ok(()) };
        if s(old, "tag_name") == s(doc, "tag_name") && s(old, "synonyms") == s(doc, "synonyms") {
            return Ok(());
        }
        let table = child_table(hc.ctx, "MediaAsset", "tag_list")?;
        let sql = format!("select distinct parent_id from {table} where tenant_id = $1 and tag = $2 limit 5000");
        let assets: Vec<Uuid> = sqlx::query_scalar(&sql).bind(hc.ctx.tenant).bind(me).fetch_all(&mut **hc.tx).await?;
        let sql = format!("select tag from {table} where tenant_id = $1 and parent_id = $2");
        for a in assets {
            let tags: Vec<Uuid> = sqlx::query_scalar(&sql).bind(hc.ctx.tenant).bind(a).fetch_all(&mut **hc.tx).await?;
            let text = text_of(hc.tx, hc.ctx.tenant, &tags).await?;
            hc.kernel.set_values_tx(&ferrum_domain::util::elevated(hc.ctx), hc.tx, "MediaAsset", a, obj(json!({"tags": text}))).await?;
        }
        Ok(())
    }
}
