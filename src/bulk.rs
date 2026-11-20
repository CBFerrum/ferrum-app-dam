//! Many assets from Drive files at once: `add_assets` on a collection. Each file becomes an asset as the caller: the
//! caller's own rights, the licence rules, the file they may open and the duplicate check apply to each. A refused file
//! leaves nothing and does not stop the others.

use crate::{drive, obj, tags};
use ferrum_domain::util::{id, s};
use ferrum_kernel::ctx::Action;
use ferrum_kernel::{Doc, Error, HookCtx, Result};
use serde_json::{Map, Value, json};
use uuid::Uuid;

const MOST_FILES: usize = 200;
/// What a row may say of its own file besides which file it is.
const ROW_FIELDS: &[&str] = &["title", "license", "licensor", "usage_expires_on", "territories", "description", "allow_duplicate"];

/// Words as a list: an array of strings, or one string separated by `;` or `,`.
fn list(v: Option<&Value>) -> Vec<String> {
    let words: Vec<String> = match v {
        Some(Value::Array(a)) => a.iter().filter_map(|w| w.as_str().map(str::to_string)).collect(),
        Some(Value::String(t)) => t.split([';', ',']).map(str::to_string).collect(),
        _ => Vec::new(),
    };
    words.into_iter().map(|w| w.trim().to_string()).filter(|w| !w.is_empty()).collect()
}

/// The tags the words name (by name or synonym, any case); the first word that names none.
async fn resolve(hc: &mut HookCtx<'_>, words: &[String]) -> std::result::Result<Vec<Uuid>, String> {
    let mut out = Vec::new();
    for w in words {
        let found = tags::known(hc.tx, hc.ctx.tenant, std::slice::from_ref(w)).await.map_err(|e| e.to_string())?;
        if found.is_empty() {
            return Err(w.clone());
        }
        for t in found {
            if !out.contains(&t) {
                out.push(t);
            }
        }
    }
    Ok(out)
}

/// Why a save was refused, in the words the entity gave.
fn why(e: &Error) -> String {
    match e {
        Error::Validation(v) => v.iter().map(|f| format!("{}: {}", f.field, f.message)).collect::<Vec<_>>().join("; "),
        Error::Invalid(m) | Error::Forbidden(m) => m.clone(),
        e => e.to_string(),
    }
}

fn rows_of(tags: &[Uuid]) -> Value {
    Value::Array(tags.iter().map(|t| json!({"tag": t.to_string()})).collect())
}

pub(crate) async fn add_assets(hc: &mut HookCtx<'_>, doc: &Doc, params: &Value) -> Result<Value> {
    hc.ctx.require("MediaAsset", Action::Create)?;
    let collection = id(doc, "id").ok_or_else(|| Error::internal("a collection without an id"))?;
    let mut files: Vec<Uuid> = Vec::new();
    for v in params.get("files").and_then(Value::as_array).ok_or_else(|| Error::field("files", "is a list of Drive file ids"))? {
        let f: Uuid = v.as_str().and_then(|s| s.parse().ok()).ok_or_else(|| Error::field("files", "is a list of Drive file ids"))?;
        if !files.contains(&f) {
            files.push(f);
        }
    }
    if files.is_empty() || files.len() > MOST_FILES {
        return Err(Error::field("files", format!("1 to {MOST_FILES} files at a time")));
    }
    let mut rows: Vec<(Uuid, Map<String, Value>)> = Vec::new();
    for r in params.get("rows").and_then(Value::as_array).into_iter().flatten() {
        let o = r.as_object().ok_or_else(|| Error::field("rows", "is a list of rows"))?;
        let f: Uuid = o.get("file").and_then(Value::as_str).and_then(|s| s.parse().ok()).ok_or_else(|| Error::field("rows", "each row names its file"))?;
        if !files.contains(&f) {
            return Err(Error::field("rows", format!("{f} is not one of the files")));
        }
        rows.push((f, o.clone()));
    }
    // The defaults are checked before anything is made.
    let defaults = match resolve(hc, &list(params.get("tags"))).await {
        Ok(t) => t,
        Err(word) => return Err(Error::field("tags", format!("“{word}” is not a tag"))),
    };
    let (mut made, mut refused) = (Vec::new(), Vec::new());
    for file in files {
        let row = rows.iter().find(|r| r.0 == file).map(|r| r.1.clone()).unwrap_or_default();
        let mut v = Map::new();
        for k in ["license", "licensor", "usage_expires_on", "territories"] {
            if let Some(x) = params.get(k).filter(|x| !x.is_null() && x.as_str() != Some("")) {
                v.insert(k.into(), x.clone());
            }
        }
        for k in ROW_FIELDS {
            if let Some(x) = row.get(*k).filter(|x| !x.is_null() && x.as_str() != Some("")) {
                v.insert((*k).into(), x.clone());
            }
        }
        let mut picked = defaults.clone();
        if row.contains_key("tags") {
            match resolve(hc, &list(row.get("tags"))).await {
                Ok(t) => picked.extend(t.into_iter().filter(|t| !defaults.contains(t))),
                Err(word) => {
                    refused.push(json!({"file": file, "why": format!("tags: “{word}” is not a tag")}));
                    continue;
                }
            }
        }
        if !picked.is_empty() {
            v.insert("tag_list".into(), rows_of(&picked));
        }
        // The title is the file's name without its extension, unless its row says.
        if !v.contains_key("title") {
            let name = match drive::facts(hc.kernel, &ferrum_domain::util::elevated(hc.ctx), hc.tx, file, None).await? {
                Some(f) => f.name,
                None => None,
            };
            match name {
                Some(n) => v.insert("title".into(), json!(n.rsplit_once('.').map_or(n.as_str(), |(stem, _)| stem))),
                None => {
                    refused.push(json!({"file": file, "why": "drive_file: is not a file in Drive"}));
                    continue;
                }
            };
        }
        v.insert("drive_file".into(), json!(file.to_string()));
        v.insert("collection".into(), json!(collection.to_string()));
        // A refused file leaves nothing: its own savepoint.
        sqlx::query("savepoint dam_add").execute(&mut **hc.tx).await?;
        let title = s(&v, "title").unwrap_or_default().to_string();
        match hc.kernel.insert_tx(hc.ctx, hc.tx, "MediaAsset", obj(Value::Object(v))).await {
            Ok(asset) => {
                sqlx::query("release savepoint dam_add").execute(&mut **hc.tx).await?;
                made.push(json!({"file": file, "asset": asset.get("id"), "title": title}));
            }
            Err(e) => {
                sqlx::query("rollback to savepoint dam_add").execute(&mut **hc.tx).await?;
                sqlx::query("release savepoint dam_add").execute(&mut **hc.tx).await?;
                refused.push(json!({"file": file, "why": why(&e)}));
            }
        }
    }
    Ok(json!({"made": made, "refused": refused}))
}
