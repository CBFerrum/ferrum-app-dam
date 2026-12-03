//! What a file says of itself, and the asking of Drive for its pictures and words. Each round, the assets whose file changed
//! since they were last looked at (new assets, and new versions) are read, a few at a time:
//!
//! * its size in pixels (from the picture's header, nothing is decoded here), when it was taken (in the camera's own time),
//!   the camera, and the creator and copyright it names are kept on the asset. Where it was taken never is: the asset only
//!   says the file records it, so the place can be removed before the file goes out.
//! * any file's XMP, and a JPEG's IPTC, give its title, caption and keywords, and the creator and copyright EXIF leaves
//!   unsaid (`embedded`); its keywords become its tags when it has none.
//! * its thumbnail, its preview and the words inside it are asked of Drive (`drive::ask`), which makes them in a confined
//!   helper, once, and tells (`drive::Results`) when each is ready; they are kept on the asset as they come, if the file is
//!   still the one asked about. A file Drive cannot make them of keeps a note saying why. A new version is looked at again,
//!   and the pictures of the one before are removed.

use crate::obj;
use exif::{In, Tag};
use ferrum_kernel::{Ctx, Error, Kernel, Result};
use image::ImageReader;
use image::imageops::FilterType;
use serde_json::{Value, json};
use std::io::Cursor;
use uuid::Uuid;

/// Assets looked at in a round, at most: the work of making pictures is Drive's.
const PER_ROUND: i64 = 50;
/// The largest files read here for what they say of themselves.
const MAX_BYTES: i64 = 50 << 20;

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

/// The kinds of picture and words Drive is asked for, by the kind of file it says this is.
fn kinds(file_type: Option<&str>) -> &'static [&'static str] {
    match file_type {
        Some("Image" | "Video") => &["thumbnail", "preview"],
        Some("PDF" | "Document" | "Spreadsheet" | "Presentation") => &["thumbnail", "preview", "text"],
        Some("Text") => &["text"],
        _ => &[],
    }
}

/// One round in a workspace: facts for the assets whose file changed since they were last looked at, and Drive asked for
/// their pictures and words. A store that is unavailable stops the round, to be tried again; any other file that cannot
/// be read keeps a note.
pub(crate) async fn round(k: &Kernel, ctx: &Ctx) -> Result<usize> {
    batch(k, ctx).await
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
        // What Drive says of the file now: a late event costs nothing, the facts are written with the asking.
        let mut ask = k.db.tenant_tx(ctx.tenant).await?;
        let drive = crate::drive::facts(k, ctx, &mut ask, file, None).await?;
        ask.commit().await?;
        let (sha, object, size, file_type) = match &drive {
            Some(f) => (f.sha256.clone(), f.stored_file, Some(f.size), f.kind.clone()),
            None => (own_sha, None, None, None),
        };
        let mut values = json!({"renditions_of": sha, "width": null, "height": null, "taken": null, "camera": null, "file_credit": null,
                                "file_copyright": null, "file_title": null, "file_caption": null, "file_keywords": null, "has_location": false,
                                "file_place": null, "file_people": null, "file_usage_terms": null, "file_licence": null,
                                "thumbnail": null, "preview": null, "rendition_note": null, "phash": null, "similar_to": null,
                                "file_text": null, "rendition_source": object.map(|o| o.to_string())});
        let mut keywords: Vec<String> = Vec::new();
        if let Some(f) = &drive
            && let Some(v) = values.as_object_mut()
        {
            v.extend(obj(f.values()));
        }
        let wanted = kinds(file_type.as_deref());
        let mut ask_drive = object.is_some() && !wanted.is_empty();
        let note = |v: &mut Value, why: String| v["rendition_note"] = json!(why);
        if wanted.is_empty() {
            note(
                &mut values,
                format!(
                    "Renditions are made of images, PDFs, and documents that carry a picture of their first page; this file is {}",
                    file_type.as_deref().map(str::to_lowercase).unwrap_or_else(|| "of no known kind".into())
                ),
            );
        }
        // Any file is read for what it says of itself; Drive makes its pictures and words.
        match object {
            None => {
                if !wanted.is_empty() || values["rendition_note"].is_null() {
                    note(&mut values, "Its file's content is missing".into());
                }
            }
            Some(_) if size.unwrap_or(0) > MAX_BYTES => {
                ask_drive = false;
                note(&mut values, format!("It is larger than {} MB, more than renditions are made of", MAX_BYTES >> 20));
            }
            Some(object) => match k.read_file(ctx, object).await {
                Err(e @ Error::Unavailable(_)) => return Err(e),
                Err(e) => {
                    ask_drive = false;
                    note(&mut values, format!("Its file could not be read: {e}"));
                }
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
                    // An image's size as it is shown: from its header (nothing is decoded here), turned as the camera was held.
                    if file_type.as_deref() == Some("Image")
                        && let Some((w, h)) = ImageReader::new(Cursor::new(&bytes)).with_guessed_format().ok().and_then(|r| r.into_dimensions().ok())
                    {
                        let turned = f.orientation.is_some_and(|o| (5..=8).contains(&o));
                        let (w, h) = if turned { (h, w) } else { (w, h) };
                        values["width"] = json!(w);
                        values["height"] = json!(h);
                    }
                }
            },
        }
        let mut tx = k.db.tenant_tx(ctx.tenant).await?;
        // Drive is asked in the transaction that records what was asked: busy, the asset waits for the next round untouched.
        if ask_drive && let Some(source) = object {
            let mut why: Option<String> = None;
            let mut refused = 0;
            let mut later = false;
            for kind in wanted {
                match crate::drive::ask(k, ctx, &mut tx, asset, source, kind).await? {
                    crate::drive::Asked::Yes => {}
                    crate::drive::Asked::No(w) => {
                        refused += 1;
                        why.get_or_insert(w);
                    }
                    crate::drive::Asked::Later => {
                        later = true;
                        break;
                    }
                }
            }
            if later {
                drop(tx);
                continue;
            }
            if refused == wanted.len()
                && let Some(w) = why
            {
                note(&mut values, format!("Drive did not make its pictures: {w}"));
            }
        }
        k.set_values_tx(ctx, &mut tx, "MediaAsset", asset, obj(values)).await?;
        if !keywords.is_empty() {
            let known = crate::tags::known(&mut tx, ctx.tenant, &keywords).await?;
            if !known.is_empty() {
                let rows: Vec<Value> = known.iter().map(|t| json!({"tag": t.to_string()})).collect();
                k.update_tx(ctx, &mut tx, "MediaAsset", asset, obj(json!({"tag_list": rows})), None).await?;
            }
        }
        tx.commit().await?;
        // The pictures of the version before, no longer the asset's.
        for old in [old_thumbnail, old_preview].iter().filter_map(|u| stored(u.as_deref())) {
            let _ = k.remove_file(ctx, old).await;
        }
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{DynamicImage, Rgb, RgbImage};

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

    #[test]
    fn a_file_with_no_exif_says_nothing() {
        assert_eq!(facts(&scene(10, 10, 90)), Facts::default(), "no EXIF, nothing said");
    }

    #[test]
    fn what_drive_is_asked_for_each_kind_of_file() {
        assert_eq!(kinds(Some("Image")), ["thumbnail", "preview"]);
        assert_eq!(kinds(Some("PDF")), ["thumbnail", "preview", "text"]);
        assert_eq!(kinds(Some("Video")), ["thumbnail", "preview"]);
        assert_eq!(kinds(Some("Text")), ["text"]);
        assert!(kinds(Some("Archive")).is_empty() && kinds(None).is_empty());
    }

    #[test]
    fn files_addressed_by_id() {
        let id = Uuid::now_v7();
        assert_eq!(stored(Some(&format!("/files/{id}"))), Some(id));
        assert_eq!((stored(Some("/files/nope")), stored(Some("https://elsewhere.test/x")), stored(None)), (None, None, None));
    }
}
