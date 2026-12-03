//! Previews. Whoever may see an asset sees its file in the page: `GET /api/app/dam/preview/{asset}`
//! answers the file of its current version, read with the person's own rights, for the kinds a
//! browser shows by itself and safely (PDF, video, audio and pictures, never a page or SVG that
//! could run in this workspace's origin).

use ferrum_domain::util::id;
use ferrum_kernel::{Ctx, Error, Kernel, Result, SiteRequest, SiteResponse};
use uuid::Uuid;

/// The kinds of file a page shows by itself, without running anything of theirs.
pub(crate) fn previewable(content_type: &str) -> bool {
    let t = content_type.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
    matches!(
        t.as_str(),
        "application/pdf"
            | "video/mp4"
            | "video/webm"
            | "video/ogg"
            | "video/quicktime"
            | "audio/mpeg"
            | "audio/mp4"
            | "audio/ogg"
            | "audio/wav"
            | "audio/webm"
            | "audio/flac"
            | "audio/aac"
            | "image/png"
            | "image/jpeg"
            | "image/gif"
            | "image/webp"
            | "image/avif"
    )
}

/// `GET preview/{asset}`: the asset's current file, for whoever may see the asset, when a page shows
/// its kind by itself.
pub(crate) async fn preview(k: &Kernel, req: &SiteRequest, asset: &str) -> Result<SiteResponse> {
    let user = req.user.as_ref().ok_or_else(|| Error::Unauthorized("sign in first".into()))?;
    let asset: Uuid = asset.parse().map_err(|_| Error::NotFound("asset".into()))?;
    // The person's own rights: an asset they cannot see is not found.
    let doc = k.get(user, "MediaAsset", asset, false).await?;
    // An asset outside its rights, or before its first day, is not served to those who only use assets.
    if !crate::assets::servable(user, &doc) {
        return Err(Error::NotFound("asset".into()));
    }
    let file = id(&doc, "drive_file").ok_or_else(|| Error::NotFound("its file".into()))?;
    let ctx = Ctx::system(user.tenant, k.registry.schema(user.tenant).await?);
    let mut tx = k.db.tenant_tx(user.tenant).await?;
    let facts = crate::drive::facts(k, &ctx, &mut tx, file, None).await?;
    tx.commit().await?;
    let object: Uuid = facts.and_then(|f| f.stored_file).ok_or_else(|| Error::NotFound("its file's content".into()))?;
    let info = k.file_info(&ctx, object).await?;
    if !previewable(&info.content_type) {
        return Err(Error::NotFound(format!("a preview of a file of type {}", info.content_type)));
    }
    let name: String = info.name.chars().filter(|c| !c.is_control() && *c != '"' && *c != '\\').collect();
    let headers = vec![
        ("content-disposition".to_string(), format!("inline; filename=\"{name}\"")),
        ("cache-control".to_string(), "private, no-store".to_string()),
        ("x-content-type-options".to_string(), "nosniff".to_string()),
        ("cross-origin-resource-policy".to_string(), "same-origin".to_string()),
    ];
    Ok(SiteResponse::file(200, &info.content_type, headers, object))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_page_shows_by_itself() {
        assert!(["application/pdf", "video/mp4", "audio/mpeg", "image/png", "Image/JPEG; charset=binary"].iter().all(|t| previewable(t)));
        assert!(!["text/html", "image/svg+xml", "application/xhtml+xml", "application/zip", "text/plain", ""].iter().any(|t| previewable(t)));
    }
}
