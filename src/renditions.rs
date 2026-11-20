//! Renditions, and what a file says of itself. Each round, the assets whose file changed since they
//! were last looked at (new assets, and new versions) are read, a few at a time:
//!
//! * an image gets a thumbnail (320 pixels on its longest side) and a preview (1280 at most), turned
//!   the way the camera was held, as JPEG, or as PNG when it has transparency;
//! * its size in pixels, when it was taken (in the camera's own time), the camera, and the creator
//!   and copyright it names are kept on the asset. Where it was taken never is: the asset only says
//!   the file records it, so the place can be removed before the file goes out.
//! * any file's XMP, and a JPEG's IPTC, give its title, caption and keywords, and the creator and
//!   copyright EXIF leaves unsaid (`embedded`); its keywords become its tags when it has none.
//!
//! A PDF's renditions are made of its first page, drawn on white (hayro, in pure Rust); an
//! encrypted PDF, or one that cannot be read, keeps a note. An office document's are made of the
//! picture of its first page it carries, when it carries one. Other files, images over 40
//! megapixels or 50 MB, and files that cannot be read as images keep a note saying why they have
//! no renditions. A new version is looked at again, and the
//! renditions of the one before are removed.

use crate::obj;
use exif::{In, Tag};
use ferrum_kernel::{Ctx, Error, Kernel, Result};
use image::imageops::FilterType;
use image::{DynamicImage, ImageFormat, ImageReader, Limits};
use serde_json::{Value, json};
use std::io::Cursor;
use uuid::Uuid;

/// Assets looked at in a round, at most.
const PER_ROUND: i64 = 10;
/// The longest side of a thumbnail, and of a preview, in pixels.
const THUMBNAIL: u32 = 320;
const PREVIEW: u32 = 1280;
/// The largest images renditions are made of.
const MAX_BYTES: i64 = 50 << 20;
const MAX_PIXELS: u64 = 40_000_000;

/// What a file's EXIF says of it, and its XMP or IPTC.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Facts {
    pub taken: Option<String>,
    pub camera: Option<String>,
    pub credit: Option<String>,
    pub copyright: Option<String>,
    pub orientation: Option<u8>,
    pub located: bool,
    pub title: Option<String>,
    pub caption: Option<String>,
    pub keywords: Vec<String>,
    pub place: Option<String>,
    pub people: Vec<String>,
    pub terms: Option<String>,
    pub licence: Option<String>,
}

/// When the file was taken, with what, by whom, under whose copyright, how the camera was held, and
/// whether it records where (EXIF); its title, caption and keywords (XMP or IPTC), which also give
/// the creator and copyright EXIF leaves unsaid.
pub(crate) fn facts(bytes: &[u8]) -> Facts {
    let said = crate::embedded::said(bytes);
    let f = exif_facts(bytes);
    Facts {
        credit: f.credit.or(said.creator).or(said.credit),
        copyright: f.copyright.or(said.copyright),
        title: said.title,
        caption: said.caption,
        keywords: said.keywords,
        place: said.place,
        people: said.people,
        terms: said.terms,
        licence: said.licence,
        ..f
    }
}

fn exif_facts(bytes: &[u8]) -> Facts {
    let Ok(exif) = exif::Reader::new().read_from_container(&mut Cursor::new(bytes)) else { return Facts::default() };
    let ascii = |tag: Tag| match exif.get_field(tag, In::PRIMARY).map(|f| &f.value) {
        Some(exif::Value::Ascii(v)) => v.first().cloned(),
        _ => None,
    };
    let text =
        |tag: Tag| ascii(tag).map(|b| String::from_utf8_lossy(&b).trim_matches(|c: char| c.is_whitespace() || c == '\0').to_string()).filter(|t| !t.is_empty());
    let taken = ascii(Tag::DateTimeOriginal)
        .and_then(|b| exif::DateTime::from_ascii(&b).ok())
        .map(|d| format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", d.year, d.month, d.day, d.hour, d.minute, d.second));
    let camera = match (text(Tag::Make), text(Tag::Model)) {
        (Some(make), Some(model)) if model.starts_with(&make) => Some(model),
        (Some(make), Some(model)) => Some(format!("{make} {model}")),
        (make, model) => make.or(model),
    };
    Facts {
        taken,
        camera,
        credit: text(Tag::Artist),
        copyright: text(Tag::Copyright),
        orientation: exif.get_field(Tag::Orientation, In::PRIMARY).and_then(|f| f.value.get_uint(0)).and_then(|o| u8::try_from(o).ok()),
        located: exif.get_field(Tag::GPSLatitude, In::PRIMARY).is_some() || exif.get_field(Tag::GPSLongitude, In::PRIMARY).is_some(),
        ..Facts::default()
    }
}

/// An image's renditions, and its size as it is shown.
#[derive(Debug)]
pub(crate) struct Rendered {
    pub width: u32,
    pub height: u32,
    pub thumbnail: Vec<u8>,
    pub preview: Vec<u8>,
    /// PNG (it has transparency), else JPEG.
    pub png: bool,
}

/// Renditions of `bytes`, turned by the EXIF `orientation`; why not, as a note, when there are none.
pub(crate) fn render(bytes: &[u8], orientation: Option<u8>) -> std::result::Result<Rendered, String> {
    let unread = |e: image::ImageError| format!("could not be read as an image: {e}");
    let reader = || {
        let mut r = ImageReader::new(Cursor::new(bytes)).with_guessed_format().map_err(|e| format!("could not be read: {e}"))?;
        let mut limits = Limits::default();
        limits.max_alloc = Some(512 << 20);
        r.limits(limits);
        Ok::<_, String>(r)
    };
    let (w, h) = reader()?.into_dimensions().map_err(unread)?;
    if u64::from(w) * u64::from(h) > MAX_PIXELS {
        return Err(format!("is {w} by {h} pixels, more than renditions are made of ({} megapixels)", MAX_PIXELS / 1_000_000));
    }
    let mut img = reader()?.decode().map_err(unread)?;
    if let Some(o) = orientation.and_then(image::metadata::Orientation::from_exif) {
        img.apply_orientation(o);
    }
    let png = img.color().has_alpha();
    let fit = |side: u32, fast: bool| match (img.width() <= side && img.height() <= side, fast) {
        (true, _) => img.clone(),
        (false, true) => img.thumbnail(side, side),
        (false, false) => img.resize(side, side, FilterType::Triangle),
    };
    let encode = |r: DynamicImage| {
        let mut out = Vec::new();
        let done = if png {
            DynamicImage::ImageRgba8(r.to_rgba8()).write_to(Cursor::new(&mut out), ImageFormat::Png)
        } else {
            DynamicImage::ImageRgb8(r.to_rgb8()).write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 82))
        };
        done.map(|_| out).map_err(|e| format!("its renditions could not be written: {e}"))
    };
    Ok(Rendered { width: img.width(), height: img.height(), thumbnail: encode(fit(THUMBNAIL, true))?, preview: encode(fit(PREVIEW, false))?, png })
}

/// A PDF's first page drawn on white, its longest side the preview's, as PNG: what its renditions
/// are made of.
// ponytail: drawn in full on the round's blocking thread; a page heavy enough to matter would want
// a time limit, which hayro does not offer.
pub(crate) fn pdf_first_page(bytes: &[u8]) -> std::result::Result<Vec<u8>, String> {
    use hayro::hayro_syntax::{LoadPdfError, Pdf};
    let pdf = Pdf::new(bytes.to_vec()).map_err(|e| match e {
        LoadPdfError::Decryption(_) => "is encrypted, so its first page cannot be drawn".to_string(),
        LoadPdfError::Invalid => "could not be read as a PDF".to_string(),
    })?;
    let page = pdf.pages().first().ok_or("has no pages")?;
    let (w, h) = page.render_dimensions();
    if !(w > 0.0 && h > 0.0) {
        return Err("has a first page with no size".into());
    }
    let scale = PREVIEW as f32 / w.max(h);
    let settings = hayro::PixmapSettings { x_scale: scale, y_scale: scale, bg_color: hayro::vello_cpu::color::palette::css::WHITE };
    let pixmap = hayro::render(page, &hayro::RenderCache::new(), &Default::default(), &hayro::RenderSettings::default(), &settings);
    pixmap.into_png().map_err(|e| format!("its first page could not be written: {e}"))
}

/// A 64-bit difference hash of how a picture looks: its luminance at 9 by 8, each bit saying whether a pixel is brighter
/// than the one to its right. Pictures that look alike (re-saved, resized) differ in few bits. None when it is no picture.
pub(crate) fn dhash(picture: &[u8]) -> Option<i64> {
    let img = image::load_from_memory(picture).ok()?;
    let g = image::imageops::resize(&img.to_luma8(), 9, 8, FilterType::Triangle);
    let mut bits: u64 = 0;
    for y in 0..8 {
        for x in 0..8 {
            bits = (bits << 1) | u64::from(g.get_pixel(x, y).0[0] > g.get_pixel(x + 1, y).0[0]);
        }
    }
    Some(bits as i64)
}

/// The assets whose pictures differ from `hash` in at most `within` bits, nearest first: id and distance. A blank
/// picture (no bits, or all) never matches and is never matched.
// ponytail: a scan of the workspace's hashes, one XOR and a bit count per row; fine to a few hundred thousand assets.
// Past that: split the hash into four 16-bit bands in indexed columns and look up by band.
pub(crate) async fn nearest(tx: &mut ferrum_kernel::Tx, tenant: Uuid, asset: Uuid, hash: i64, within: i64, limit: i64) -> Result<Vec<(Uuid, i64)>> {
    if hash == 0 || hash == -1 {
        return Ok(Vec::new());
    }
    Ok(sqlx::query_as(
        "select id, bit_count((phash # $3)::bit(64))::bigint as d from e_media_asset where tenant_id = $1 and id <> $2 and phash is not null \
         and phash not in (0, -1) and status <> 'Archived' and bit_count((phash # $3)::bit(64)) <= $4 order by d, id limit $5",
    )
    .bind(tenant)
    .bind(asset)
    .bind(hash)
    .bind(within)
    .bind(limit)
    .fetch_all(&mut **tx)
    .await?)
}

/// Assets made before the hash existed: those with a thumbnail and no hash, 50 a run, from the thumbnail they have.
pub(crate) async fn catch_up_hashes(k: &Kernel, ctx: &Ctx) -> Result<()> {
    let mut tx = k.db.tenant_tx(ctx.tenant).await?;
    let due: Vec<(Uuid, Option<String>)> =
        sqlx::query_as("select id, thumbnail from e_media_asset where tenant_id = $1 and thumbnail is not null and phash is null order by id limit 50")
            .bind(ctx.tenant)
            .fetch_all(&mut *tx)
            .await?;
    tx.commit().await?;
    for (asset, url) in due {
        let hash = match stored(url.as_deref()) {
            Some(o) => match k.read_file(ctx, o).await {
                Ok((_, _, bytes)) => dhash(&bytes),
                Err(e @ Error::Unavailable(_)) => return Err(e),
                Err(_) => None,
            },
            None => None,
        };
        // A thumbnail that cannot be read gets the blank hash, so it is not asked again every run.
        let hash = hash.unwrap_or(0);
        let mut tx = k.db.tenant_tx(ctx.tenant).await?;
        let near = nearest(&mut tx, ctx.tenant, asset, hash, 4, 1).await?.into_iter().next();
        k.set_values_tx(ctx, &mut tx, "MediaAsset", asset, obj(json!({"phash": hash, "similar_to": near.map(|n| n.0.to_string())}))).await?;
        tx.commit().await?;
    }
    Ok(())
}

/// A stored file's id from its address (`/files/{id}`).
pub(crate) fn stored(url: Option<&str>) -> Option<Uuid> {
    url?.strip_prefix("/files/")?.parse().ok()
}

/// One round in a workspace: renditions and facts for the assets whose file changed since they were
/// last looked at. A store that is unavailable stops the round, to be tried again; any other file
/// that cannot be read keeps a note.
pub(crate) async fn round(k: &Kernel, ctx: &Ctx) -> Result<usize> {
    // A backlog drains at the speed the files can be read, well inside the upkeep's 270 seconds.
    // ponytail: S7's X1 moves this work to Drive's jobs; until then batches repeat for at most 40 seconds.
    let began = std::time::Instant::now();
    let mut total = 0;
    loop {
        let n = batch(k, ctx).await?;
        total += n;
        if (n as i64) < PER_ROUND || began.elapsed() >= std::time::Duration::from_secs(40) {
            return Ok(total);
        }
    }
}

async fn batch(k: &Kernel, ctx: &Ctx) -> Result<usize> {
    let mut tx = k.db.tenant_tx(ctx.tenant).await?;
    let due: Vec<(Uuid, Uuid, Option<String>, Option<String>, Option<String>, Option<String>)> = sqlx::query_as(
        "select a.id, a.drive_file, a.thumbnail, a.preview, a.tags, a.sha256 from e_media_asset a \
         where a.tenant_id = $1 and a.drive_file is not null and coalesce(a.file_version, 1) <> 0 and a.renditions_of is distinct from a.sha256 order by a.id limit $2",
    )
    .bind(ctx.tenant)
    .bind(PER_ROUND)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    let n = due.len();
    for (asset, file, old_thumbnail, old_preview, tags, own_sha) in due {
        // What Drive says of the file now: a late event costs nothing, the facts are written with the renditions.
        let mut ask = k.db.tenant_tx(ctx.tenant).await?;
        let drive = crate::drive::facts(k, ctx, &mut ask, file, None).await?;
        ask.commit().await?;
        let (sha, object, size, file_type) = match &drive {
            Some(f) => (f.sha256.clone(), f.stored_file.map(|o| o.to_string()), Some(f.size), f.kind.clone()),
            None => (own_sha, None, None, None),
        };
        let mut values = json!({"renditions_of": sha, "width": null, "height": null, "taken": null, "camera": null, "file_credit": null,
                                "file_copyright": null, "file_title": null, "file_caption": null, "file_keywords": null, "has_location": false,
                                "file_place": null, "file_people": null, "file_usage_terms": null, "file_licence": null,
                                "thumbnail": null, "preview": null, "rendition_note": null, "phash": null, "similar_to": null});
        let mut keywords: Vec<String> = Vec::new();
        if let Some(f) = &drive {
            if let Some(v) = values.as_object_mut() {
                v.extend(obj(f.values()));
            }
        }
        let note = |v: &mut Value, why: String| v["rendition_note"] = json!(why);
        let not_image = (file_type.as_deref() != Some("Image")).then(|| {
            format!(
                "Renditions are made of images, PDFs, and documents that carry a picture of their first page; this file is {}",
                file_type.as_deref().map(str::to_lowercase).unwrap_or_else(|| "of no known kind".into())
            )
        });
        // Any file is read for what it says of itself; only an image is rendered.
        match object.as_deref().and_then(|o| o.parse::<Uuid>().ok()) {
            None => note(&mut values, not_image.unwrap_or_else(|| "Its file's content is missing".into())),
            Some(_) if size.unwrap_or(0) > MAX_BYTES => {
                note(&mut values, not_image.unwrap_or_else(|| format!("It is larger than {} MB, more than renditions are made of", MAX_BYTES >> 20)))
            }
            Some(object) => match k.read_file(ctx, object).await {
                Err(e @ Error::Unavailable(_)) => return Err(e),
                Err(e) => note(&mut values, format!("Its file could not be read: {e}")),
                Ok((_, _, bytes)) => {
                    let f = facts(&bytes);
                    values["taken"] = json!(f.taken);
                    values["camera"] = json!(f.camera);
                    values["file_credit"] = json!(f.credit);
                    values["file_copyright"] = json!(f.copyright);
                    values["file_title"] = json!(f.title);
                    values["file_caption"] = json!(f.caption);
                    values["file_place"] = json!(f.place);
                    values["file_people"] = json!((!f.people.is_empty()).then(|| f.people.join(", ")));
                    values["file_usage_terms"] = json!(f.terms);
                    values["file_licence"] = json!(f.licence);
                    values["has_location"] = json!(f.located);
                    if !f.keywords.is_empty() {
                        values["file_keywords"] = json!(f.keywords.join(", "));
                        // Those of its keywords that are tags in the vocabulary are its tags, when it has none.
                        if tags.as_deref().is_none_or(|t| t.trim().is_empty()) {
                            keywords = f.keywords.clone();
                        }
                    }
                    let orientation = f.orientation;
                    // Decoding and scaling hold a thread: not the one answering requests.
                    // A document's picture of its first page, when it carries one.
                    let picture = not_image.as_ref().and_then(|_| crate::preview::embedded_thumbnail(&bytes));
                    let image = not_image.is_none();
                    let pdf = not_image.is_some() && picture.is_none() && bytes.starts_with(b"%PDF-");
                    let made = match (not_image, picture) {
                        (Some(_), Some(picture)) => tokio::task::spawn_blocking(move || render(&picture, None))
                            .await
                            .map_err(|e| Error::internal(e.to_string()))?
                            .map_err(|why| format!("Its picture of its first page {why}")),
                        (Some(_), None) if pdf => tokio::task::spawn_blocking(move || pdf_first_page(&bytes).and_then(|page| render(&page, None)))
                            .await
                            .map_err(|e| Error::internal(e.to_string()))?
                            .map_err(|why| format!("It {why}")),
                        (Some(why), None) => Err(why),
                        (None, _) => tokio::task::spawn_blocking(move || render(&bytes, orientation))
                            .await
                            .map_err(|e| Error::internal(e.to_string()))?
                            .map_err(|why| format!("It {why}")),
                    };
                    match made {
                        Err(why) => note(&mut values, why),
                        Ok(r) => {
                            let (ext, ctype) = if r.png { ("png", "image/png") } else { ("jpg", "image/jpeg") };
                            let on = Some(("MediaAsset", asset));
                            let thumbnail = k.store_file(ctx, on, &format!("thumbnail.{ext}"), ctype, &r.thumbnail).await?;
                            let preview = k.store_file(ctx, on, &format!("preview.{ext}"), ctype, &r.preview).await?;
                            // A document's picture says nothing of the document's size.
                            if image {
                                values["width"] = json!(r.width);
                                values["height"] = json!(r.height);
                            }
                            values["thumbnail"] = thumbnail["url"].clone();
                            values["phash"] = json!(dhash(&r.thumbnail));
                            values["preview"] = preview["url"].clone();
                        }
                    }
                }
            },
        }
        let mut tx = k.db.tenant_tx(ctx.tenant).await?;
        let hash = values["phash"].as_i64();
        k.set_values_tx(ctx, &mut tx, "MediaAsset", asset, obj(values)).await?;
        if let Some(h) = hash {
            let near = nearest(&mut tx, ctx.tenant, asset, h, 4, 1).await?.into_iter().next();
            k.set_values_tx(ctx, &mut tx, "MediaAsset", asset, obj(json!({"similar_to": near.map(|n| n.0.to_string())}))).await?;
        }
        if !keywords.is_empty() {
            let known = crate::tags::known(&mut tx, ctx.tenant, &keywords).await?;
            if !known.is_empty() {
                let rows: Vec<Value> = known.iter().map(|t| json!({"tag": t.to_string()})).collect();
                k.update_tx(ctx, &mut tx, "MediaAsset", asset, obj(json!({"tag_list": rows})), None).await?;
            }
        }
        tx.commit().await?;
        // The renditions of the version before, no longer the asset's.
        for old in [old_thumbnail, old_preview].iter().filter_map(|u| stored(u.as_deref())) {
            let _ = k.remove_file(ctx, old).await;
        }
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage, Rgba, RgbaImage};

    fn jpeg(w: u32, h: u32) -> Vec<u8> {
        let mut out = Vec::new();
        DynamicImage::ImageRgb8(RgbImage::from_fn(w, h, |x, y| Rgb([(x % 256) as u8, (y % 256) as u8, 90])))
            .write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90))
            .unwrap();
        out
    }

    /// The same picture at any size: its luminance is a function of where in it a point is.
    fn scene(w: u32, h: u32, quality: u8) -> Vec<u8> {
        let mut out = Vec::new();
        DynamicImage::ImageRgb8(RgbImage::from_fn(w, h, |x, y| {
            let (nx, ny) = (f64::from(x) / f64::from(w), f64::from(y) / f64::from(h));
            let v = (128.0 + 100.0 * (7.0 * nx + 4.0 * ny).sin() * (3.0 * ny).cos()) as u8;
            Rgb([v, v, v])
        }))
        .write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality))
        .unwrap();
        out
    }

    fn bits(a: i64, b: i64) -> u32 {
        ((a ^ b) as u64).count_ones()
    }

    #[test]
    fn a_picture_and_its_resized_copy_hash_within_four_bits() {
        let (a, b) = (dhash(&scene(2000, 1000, 90)).unwrap(), dhash(&scene(640, 320, 60)).unwrap());
        assert!(bits(a, b) <= 4, "{} bits apart", bits(a, b));
    }

    #[test]
    fn different_pictures_are_far_apart() {
        let ramp = {
            let mut out = Vec::new();
            DynamicImage::ImageRgb8(RgbImage::from_fn(900, 800, |x, _| Rgb([(255 - x / 4) as u8; 3])))
                .write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90))
                .unwrap();
            out
        };
        let checks = {
            let mut out = Vec::new();
            DynamicImage::ImageRgb8(RgbImage::from_fn(900, 800, |x, y| Rgb([if (x / 100 + y / 100) % 2 == 0 { 20 } else { 230 }; 3])))
                .write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90))
                .unwrap();
            out
        };
        assert!(bits(dhash(&ramp).unwrap(), dhash(&checks).unwrap()) > 16);
    }

    #[test]
    fn a_blank_picture_hashes_to_no_bits_and_bytes_that_are_no_picture_to_none() {
        let mut out = Vec::new();
        DynamicImage::ImageRgb8(RgbImage::from_pixel(64, 64, Rgb([90, 90, 90])))
            .write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90))
            .unwrap();
        assert_eq!(dhash(&out), Some(0));
        assert_eq!(dhash(b"not a picture"), None);
    }

    fn size(bytes: &[u8]) -> (u32, u32) {
        ImageReader::new(Cursor::new(bytes)).with_guessed_format().unwrap().into_dimensions().unwrap()
    }

    #[test]
    fn renditions_of_an_image() {
        let r = render(&jpeg(2000, 1000), None).unwrap();
        assert_eq!((r.width, r.height, r.png), (2000, 1000, false));
        assert_eq!((size(&r.thumbnail), size(&r.preview)), ((320, 160), (1280, 640)), "within their sides, as it is shaped");
        // Held on its side (EXIF orientation 6), it is shown turned.
        let r = render(&jpeg(400, 200), Some(6)).unwrap();
        assert_eq!((r.width, r.height, size(&r.thumbnail), size(&r.preview)), (200, 400, (160, 320), (200, 400)), "never made larger");
        let mut out = Vec::new();
        DynamicImage::ImageRgba8(RgbaImage::from_pixel(64, 64, Rgba([0, 0, 0, 0]))).write_to(Cursor::new(&mut out), ImageFormat::Png).unwrap();
        let r = render(&out, None).unwrap();
        assert!(r.png && r.thumbnail.starts_with(b"\x89PNG"), "transparency kept");
        assert!(render(b"\x89PNG\r\n\x1a\nnot really", None).unwrap_err().starts_with("could not be read as an image"));
        assert_eq!(facts(&jpeg(10, 10)), Facts::default(), "no EXIF, nothing said");
    }

    /// A PDF of one page, `w` by `h` points, a red rectangle on it; its cross-reference worked out.
    fn pdf(w: u32, h: u32) -> Vec<u8> {
        let content = format!("1 0 0 rg 0 0 {w} {h} re f");
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {w} {h}] /Contents 4 0 R >>"),
            format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        ];
        let mut out = b"%PDF-1.4\n".to_vec();
        let mut offsets = vec![];
        for (i, o) in objects.iter().enumerate() {
            offsets.push(out.len());
            out.extend(format!("{} 0 obj\n{o}\nendobj\n", i + 1).bytes());
        }
        let xref = out.len();
        out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).bytes());
        for o in offsets {
            out.extend(format!("{o:010} 00000 n \n").bytes());
        }
        out.extend(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1).bytes());
        out
    }

    #[test]
    fn renditions_of_a_pdf_are_its_first_page() {
        let page = pdf_first_page(&pdf(200, 100)).unwrap();
        assert_eq!(size(&page), (1280, 640));
        let drawn = image::load_from_memory(&page).unwrap().to_rgb8();
        assert_eq!(drawn.get_pixel(640, 320).0, [255, 0, 0], "the page's red, drawn");
        let r = render(&page, None).unwrap();
        assert_eq!((size(&r.thumbnail), size(&r.preview)), ((320, 160), (1280, 640)));
        assert_eq!(pdf_first_page(b"%PDF-1.4 not really").unwrap_err(), "could not be read as a PDF");
    }

    #[test]
    fn files_addressed_by_id() {
        let id = Uuid::now_v7();
        assert_eq!(stored(Some(&format!("/files/{id}"))), Some(id));
        assert_eq!((stored(Some("/files/nope")), stored(Some("https://elsewhere.test/x")), stored(None)), (None, None, None));
    }
}
