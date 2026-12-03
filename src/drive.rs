//! What Digital Assets asks of Drive, and what it is told. Drive's operations are called through the gate
//! (`uses` in the package): no table of Drive's is read here. Facts kept on an asset are kept current by Drive's
//! events and by a fresh answer at every save; the checks that guard rights (a usage, an approval, a shared link)
//! ask Drive at the moment they decide.

use crate::obj;
use async_trait::async_trait;
use ferrum_kernel::capability::Invocation;
use ferrum_kernel::outbox::Event;
use ferrum_kernel::{Ctx, Error, EventSink, HookCtx, Kernel, Result, Tx};
use serde_json::{Value, json};
use uuid::Uuid;

const FACTS: &str = "drive.drive_file.facts";
const SPACES: &str = "drive.drive_space.list";
const ITEM: &str = "drive.drive_space.item_info";
const CREATE: &str = "drive.drive_derivative_request.create";
const RESULT: &str = "drive.drive_derivative_request.result";

/// Drive's answer for one file.
pub(crate) struct FileFacts {
    pub name: Option<String>,
    pub kind: Option<String>,
    pub content_type: Option<String>,
    pub size: i64,
    pub sha256: Option<String>,
    pub version_no: i64,
    pub trashed: bool,
    /// The stored file of the current version.
    pub stored_file: Option<Uuid>,
    /// The stored file of the version asked for, when one was.
    pub asked: Option<Uuid>,
}

impl FileFacts {
    /// The values an asset keeps of its file.
    pub(crate) fn values(&self) -> Value {
        json!({"kind": self.kind, "content_type": self.content_type, "size": self.size, "sha256": self.sha256, "file_version": self.version_no})
    }
}

async fn call(k: &Kernel, ctx: &Ctx, tx: &mut Tx, capability: &str, input: Value) -> Result<Value> {
    Ok(k.call_tx(&crate::keys::handle()?, ctx, tx, &Invocation::new(capability, input)).await?.result)
}

fn uuid(v: &Value) -> Option<Uuid> {
    v.as_str().and_then(|v| v.parse().ok())
}

/// What Drive says of `file` (and of `version`): none when Drive has no such file.
pub(crate) async fn facts(k: &Kernel, ctx: &Ctx, tx: &mut Tx, file: Uuid, version: Option<i64>) -> Result<Option<FileFacts>> {
    let params = version.map_or_else(|| json!({}), |v| json!({"version": v}));
    let r = match call(k, ctx, tx, FACTS, json!({"id": file, "params": params})).await {
        Ok(r) => r,
        Err(Error::NotFound(_)) => return Ok(None),
        Err(e) => return Err(e),
    };
    let text = |f: &str| r.get(f).and_then(Value::as_str).map(str::to_string);
    Ok(Some(FileFacts {
        name: text("name"),
        kind: text("file_type"),
        content_type: text("content_type"),
        size: r["size"].as_i64().unwrap_or(0),
        sha256: text("sha256"),
        version_no: r["version_no"].as_i64().unwrap_or(0),
        trashed: r["trashed"].as_bool().unwrap_or(false),
        stored_file: uuid(&r["stored_file"]),
        asked: uuid(&r["version"]["stored_file"]),
    }))
}

/// What came of asking Drive for a picture or the words of a file.
pub(crate) enum Asked {
    Yes,
    /// Drive refused for good (the words say why).
    No(String),
    /// Drive is busy or away: ask again in a later round.
    Later,
}

/// One request to Drive for `kind` of `source` (a stored file), tied to `asset`, in the caller's transaction. The one place
/// the create operation is called. The key makes a second ask of the same thing the same request.
pub(crate) async fn ask(k: &Kernel, ctx: &Ctx, tx: &mut Tx, asset: Uuid, source: Uuid, kind: &str) -> Result<Asked> {
    let inv = Invocation::new(CREATE, json!({"values": {"source": source, "kind": kind, "for_entity": "MediaAsset", "for_record": asset}}))
        .key(format!("dam:rendition:{asset}:{source}:{kind}"));
    match k.call_tx(&crate::keys::handle()?, ctx, tx, &inv).await {
        Ok(_) => Ok(Asked::Yes),
        Err(Error::Unavailable(_) | Error::RetryAfter(..) | Error::Wait(..) | Error::Retryable(_) | Error::TooManyRequests(_)) => Ok(Asked::Later),
        Err(e @ (Error::Forbidden(_) | Error::Refused { .. } | Error::Invalid(_) | Error::Validation(_) | Error::NotFound(_))) => Ok(Asked::No(e.to_string())),
        Err(e) => Err(e),
    }
}

/// What Drive made for a request: its state, the stored file, the words, and why there is none. None when Drive does not say.
pub(crate) async fn made(k: &Kernel, ctx: &Ctx, tx: &mut Tx, request: Uuid) -> Result<Option<(String, Option<Uuid>, Option<String>, Option<String>)>> {
    let r = match call(k, ctx, tx, RESULT, json!({"id": request})).await {
        Ok(r) => r,
        Err(Error::NotFound(_) | Error::Forbidden(_) | Error::Refused { .. }) => return Ok(None),
        Err(e) => return Err(e),
    };
    let text = |f: &str| r.get(f).and_then(Value::as_str).map(str::to_string);
    Ok(Some((text("state").unwrap_or_default(), uuid(&r["file"]), text("text"), text("note"))))
}

/// The most characters of a file's words an asset keeps for search.
const WORDS: usize = 200_000;

/// Whether the person behind the save may open `file` in Drive: they have a space, and Drive shows them the item.
pub(crate) async fn may_open(hc: &mut HookCtx<'_>, file: Uuid) -> Result<bool> {
    let email = hc.ctx.email.to_lowercase();
    let spaces = call(hc.kernel, hc.ctx, hc.tx, SPACES, json!({"filters": [["owner", "eq", email]], "limit": 1})).await?;
    let Some(space) = spaces.as_array().and_then(|a| a.first()).and_then(|r| uuid(&r["id"])) else { return Ok(false) };
    match call(hc.kernel, hc.ctx, hc.tx, ITEM, json!({"id": space, "params": {"item": file}})).await {
        Ok(_) => Ok(true),
        Err(Error::NotFound(_) | Error::Forbidden(_)) => Ok(false),
        Err(e) => Err(e),
    }
}

/// Drive's announcements: a new version of a file, and files deleted for good.
pub struct FileChanges;

#[async_trait]
impl EventSink for FileChanges {
    async fn on_event(&self, k: &Kernel, ev: &Event) -> Result<()> {
        if ev.topic != "drive.file_changed" && ev.topic != "drive.files_removed" {
            return Ok(());
        }
        let tenant = ev.tenant_id;
        let schema = k.registry.schema(tenant).await?;
        if schema.entity("MediaAsset").is_none() {
            return Ok(());
        }
        let ctx = Ctx::system(tenant, schema);
        let mut tx = k.db.tenant_tx(tenant).await?;
        if ev.topic == "drive.file_changed" {
            let p = &ev.payload;
            let (Some(file), Some(version)) = (uuid(&p["file"]), p["version_no"].as_i64()) else {
                // Retrying cannot mend it: dropped.
                return Ok(());
            };
            let assets: Vec<Uuid> =
                sqlx::query_scalar("select id from e_media_asset where tenant_id = $1 and drive_file = $2 and coalesce(file_version, 0) < $3 for update")
                    .bind(tenant)
                    .bind(file)
                    .bind(version)
                    .fetch_all(&mut *tx)
                    .await?;
            for a in assets {
                let values =
                    json!({"kind": p["file_type"], "content_type": p["content_type"], "size": p["size"], "sha256": p["sha256"], "file_version": version});
                k.set_values_tx(&ctx, &mut tx, "MediaAsset", a, obj(values)).await?;
            }
        } else {
            let files: Vec<Uuid> = ev.payload["files"].as_array().map(|a| a.iter().filter_map(uuid).collect()).unwrap_or_default();
            if files.is_empty() {
                return Ok(());
            }
            let assets: Vec<(Uuid, String)> = sqlx::query_as(
                "select id, status from e_media_asset where tenant_id = $1 and drive_file = any($2) and file_version is distinct from 0 for update",
            )
            .bind(tenant)
            .bind(&files)
            .fetch_all(&mut *tx)
            .await?;
            for (a, status) in assets {
                let values = if status == "Approved" {
                    json!({"file_version": 0, "status": "In Review", "review_note": "Its file was deleted from Drive"})
                } else {
                    json!({"file_version": 0})
                };
                k.set_values_tx(&ctx, &mut tx, "MediaAsset", a, obj(values)).await?;
            }
        }
        tx.commit().await?;
        Ok(())
    }
}

/// What Drive made for the assets that asked it: the pictures and the words of their files, as each request ends. Only what
/// is still the asset's own is kept: a result for a file the asset no longer has is dropped, and the copy removed.
pub struct Results;

#[async_trait]
impl EventSink for Results {
    async fn on_event(&self, k: &Kernel, ev: &Event) -> Result<()> {
        let p = &ev.payload;
        if ev.topic != "drive.derivative_ready" || p["for_entity"].as_str() != Some("MediaAsset") {
            return Ok(());
        }
        let (Some(request), Some(asset), Some(kind)) = (uuid(&p["request"]), uuid(&p["for_record"]), p["kind"].as_str()) else {
            // Retrying cannot mend it: dropped.
            return Ok(());
        };
        let (source, result_file, state) = (uuid(&p["source"]), uuid(&p["result_file"]), p["state"].as_str().unwrap_or_default());
        let tenant = ev.tenant_id;
        let schema = k.registry.schema(tenant).await?;
        if schema.entity("MediaAsset").is_none() {
            return Ok(());
        }
        let ctx = Ctx::system(tenant, schema);
        // The thumbnail is read before the transaction: its hash is made from the bytes.
        let mut hash = 0;
        if state == "Done"
            && kind == "thumbnail"
            && let Some(f) = result_file
        {
            match k.read_file(&ctx, f).await {
                Ok((_, _, bytes)) => hash = crate::renditions::dhash(&bytes).unwrap_or(0),
                Err(e @ Error::Unavailable(_)) => return Err(e),
                Err(_) => {}
            }
        }
        let mut tx = k.db.tenant_tx(tenant).await?;
        let doc = match k.get_tx(&ctx, &mut tx, "MediaAsset", asset, true).await {
            Ok(d) => d,
            Err(Error::NotFound(_)) => {
                drop(tx);
                if let Some(f) = result_file {
                    let _ = k.remove_file(&ctx, f).await;
                }
                return Ok(());
            }
            Err(e) => return Err(e),
        };
        let text = |f: &str| doc.get(f).and_then(Value::as_str).map(str::to_string);
        // The asset's file changed since it asked: this is for the file before, and nobody's.
        if source.map(|s| s.to_string()) != text("rendition_source") {
            drop(tx);
            if let Some(f) = result_file {
                let _ = k.remove_file(&ctx, f).await;
            }
            return Ok(());
        }
        let mut values = serde_json::Map::new();
        let mut replaced: Option<Uuid> = None;
        match (state, kind) {
            ("Done", "thumbnail" | "preview") => {
                let Some(f) = result_file else { return Ok(()) };
                let field = kind;
                let now = format!("/files/{f}");
                if text(field).as_deref() == Some(now.as_str()) {
                    return Ok(());
                }
                replaced = crate::renditions::stored(text(field).as_deref());
                values.insert(field.into(), json!(now));
                if kind == "thumbnail" {
                    let near = crate::renditions::nearest(&mut tx, tenant, asset, hash, 4, 1).await?.into_iter().next();
                    values.insert("phash".into(), json!(hash));
                    values.insert("similar_to".into(), json!(near.map(|n| n.0.to_string())));
                }
            }
            ("Done", "text" | "ocr") => {
                let words = made(k, &ctx, &mut tx, request).await?.and_then(|m| m.2);
                let words: Option<String> = words.map(|w| w.chars().take(WORDS).collect());
                if words.is_none() || words == text("file_text") {
                    return Ok(());
                }
                values.insert("file_text".into(), json!(words));
            }
            ("Failed" | "Skipped", _) => {
                let empty = match kind {
                    "thumbnail" => text("thumbnail").is_none(),
                    "preview" => text("preview").is_none(),
                    "text" | "ocr" => text("file_text").is_none(),
                    _ => false,
                };
                let note = made(k, &ctx, &mut tx, request).await?.and_then(|m| m.3).unwrap_or_else(|| "Drive gave no reason".into());
                let note = format!("Its {kind} was not made: {note}");
                // The first reason stands: one file, one note.
                if !empty || text("rendition_note").is_some() {
                    return Ok(());
                }
                values.insert("rendition_note".into(), json!(note));
            }
            _ => return Ok(()),
        }
        k.set_values_tx(&ctx, &mut tx, "MediaAsset", asset, values).await?;
        tx.commit().await?;
        if let Some(old) = replaced {
            let _ = k.remove_file(&ctx, old).await;
        }
        Ok(())
    }
}

/// Assets made before their file's version was kept: 50 a round learn it from Drive, and have it from then on.
pub(crate) async fn catch_up(k: &Kernel, ctx: &Ctx, tx: &mut Tx) -> Result<()> {
    let due: Vec<(Uuid, Option<Uuid>)> = sqlx::query_as(
        "select id, drive_file from e_media_asset where tenant_id = $1 and file_version is null and drive_file is not null order by id limit 50 for update skip locked",
    )
    .bind(ctx.tenant)
    .fetch_all(&mut **tx)
    .await?;
    for (asset, file) in due {
        let values = match match file {
            Some(f) => facts(k, ctx, tx, f, None).await?,
            None => None,
        } {
            Some(f) if !f.trashed => f.values(),
            _ => json!({"file_version": 0}),
        };
        k.set_values_tx(ctx, tx, "MediaAsset", asset, obj(values)).await?;
    }
    Ok(())
}
