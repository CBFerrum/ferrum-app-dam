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
                tracing::warn!("a file_changed event without its file or version was dropped");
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
