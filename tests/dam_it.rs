//! A brand's library (FERRUM-ECOSYSTEM-012) against a real PostgreSQL
//! (`FERRUM_DAM_TEST_DATABASE_URL`, default `postgres://ferrum:ferrum@localhost:5432/ferrum_dam_test`;
//! reset first), with Drive installed: files uploaded to Drive made assets whose type, size and
//! digest come from the file; licences naming their licensor and days; approval by a Brand Manager
//! of the file's version then; a new version sending the asset back for review; usages only of the
//! approved version within its days, editorial-only assets not used to sell; links handing an
//! approved asset outside, giving the version approved while they and the asset allow; expiry; renditions
//! and what a photo's file says of it, made again for a new version and seen by whoever sees the
//! asset; a PDF's XMP read, its keywords becoming its tags; a PDF's first page drawn as its
//! renditions; an office document's picture of its first page its renditions; the people and place a file shows and its licence's terms, approval waiting
//! for releases; previews of what a page shows by itself, for whoever sees the asset; and who sees
//! and does what.

use base64::Engine;
use chrono::{Duration, Utc};
use ferrum_kernel::tenant::NewTenant;
use ferrum_kernel::{Ctx, Db, DbConfig, Doc, Error, EventSink, HookRegistry, Kernel, KernelSettings, ListQuery, SiteRequest};
use ferrum_meta::Catalog;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

fn obj(v: Value) -> Doc {
    v.as_object().cloned().unwrap()
}

fn uid(v: &Value) -> Uuid {
    v.as_str().unwrap_or_else(|| panic!("not an id: {v}")).parse().unwrap()
}

/// An in-memory object store standing in for S3.
#[derive(Default)]
struct MemFiles(std::sync::Mutex<HashMap<String, Vec<u8>>>);

#[async_trait::async_trait]
impl ferrum_kernel::files::FileStore for MemFiles {
    async fn put(&self, key: &str, data: &[u8]) -> ferrum_kernel::Result<()> {
        self.0.lock().unwrap().insert(key.to_string(), data.to_vec());
        Ok(())
    }
    async fn get(&self, key: &str) -> ferrum_kernel::Result<Vec<u8>> {
        self.0.lock().unwrap().get(key).cloned().ok_or_else(|| Error::NotFound("object".into()))
    }
    async fn delete(&self, key: &str) -> ferrum_kernel::Result<()> {
        self.0.lock().unwrap().remove(key);
        Ok(())
    }
}

fn png(fill: u8) -> Vec<u8> {
    let mut v = b"\x89PNG\r\n\x1a\n".to_vec();
    v.resize(600, fill);
    v
}

/// A JPEG photo `w` by `h` with the EXIF a camera writes: when it was taken, with what, by whom,
/// under whose copyright, held on its side, and where.
fn photo(w: u32, h: u32, shade: u8) -> Vec<u8> {
    use exif::{Field, In, Rational, Tag, Value as Exif};
    let ascii = |tag: Tag, text: &str| Field { tag, ifd_num: In::PRIMARY, value: Exif::Ascii(vec![text.as_bytes().to_vec()]) };
    let whole = |n: u32| Rational { num: n, denom: 1 };
    let fields = [
        ascii(Tag::Make, "Canon"),
        ascii(Tag::Model, "Canon EOS R6"),
        ascii(Tag::Artist, "Jo Doe"),
        ascii(Tag::Copyright, "Brand Co"),
        ascii(Tag::DateTimeOriginal, "2026:05:01 10:30:00"),
        Field { tag: Tag::Orientation, ifd_num: In::PRIMARY, value: Exif::Short(vec![6]) },
        Field { tag: Tag::GPSLatitude, ifd_num: In::PRIMARY, value: Exif::Rational(vec![whole(26), whole(9), whole(0)]) },
    ];
    let mut writer = exif::experimental::Writer::new();
    for f in &fields {
        writer.push_field(f);
    }
    let mut tiff = std::io::Cursor::new(Vec::new());
    writer.write(&mut tiff, false).expect("EXIF");
    let tiff = tiff.into_inner();
    let mut jpeg = Vec::new();
    image::DynamicImage::ImageRgb8(image::RgbImage::from_fn(w, h, |x, y| image::Rgb([(x % 256) as u8, (y % 256) as u8, shade])))
        .write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 80))
        .unwrap();
    // The EXIF goes in an APP1 segment right after the JPEG's start.
    let mut out = vec![0xFF, 0xD8, 0xFF, 0xE1];
    out.extend_from_slice(&u16::try_from(2 + 6 + tiff.len()).unwrap().to_be_bytes());
    out.extend_from_slice(b"Exif\0\0");
    out.extend_from_slice(&tiff);
    out.extend_from_slice(&jpeg[2..]);
    out
}

/// A stored file's id from its address.
fn file_id(url: &Value) -> Uuid {
    url.as_str().and_then(|u| u.strip_prefix("/files/")).unwrap_or_else(|| panic!("not a stored file: {url}")).parse().unwrap()
}

/// An image's size in pixels.
fn pixels(bytes: &[u8]) -> (u32, u32) {
    image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().unwrap().into_dimensions().unwrap()
}

/// A shared link opened by anyone, as the platform hands it to the app: the stored file it answers
/// with, or the error.
async fn open(k: &Kernel, tenant: Uuid, link: &str) -> Result<Uuid, Error> {
    let token = link.rsplit('/').next().unwrap_or_default();
    let site = k.hooks.site("dam").cloned().expect("the shared links' route");
    let req = SiteRequest {
        tenant,
        user: None,
        method: "GET".into(),
        path: format!("/s/{token}"),
        query: Default::default(),
        headers: Default::default(),
        body: vec![],
        client_ip: "203.0.113.20".into(),
    };
    let r = site.handle(k, req).await?;
    let file = r.headers.iter().find(|(name, _)| name == ferrum_kernel::hooks::STREAM_FILE_HEADER).map(|(_, v)| v.parse().unwrap());
    Ok(file.expect("answered with the stored file"))
}

/// A set link's routes as anyone calls them: `path` is what follows `/set/{token}`.
async fn set_get(k: &Kernel, tenant: Uuid, link: &str, path: &str, query: &str) -> Result<ferrum_kernel::SiteResponse, Error> {
    let token = link.rsplit('/').next().unwrap_or_default();
    let site = k.hooks.site("dam").cloned().expect("the shared links' route");
    let mut q = serde_json::Map::new();
    if !query.is_empty() {
        q.insert("offset".into(), json!(query));
    }
    let req = SiteRequest {
        tenant,
        user: None,
        method: "GET".into(),
        path: format!("/set/{token}{path}"),
        query: q,
        headers: Default::default(),
        body: vec![],
        client_ip: "203.0.113.21".into(),
    };
    site.handle(k, req).await
}

async fn set_titles(k: &Kernel, tenant: Uuid, link: &str) -> Vec<String> {
    let r = set_get(k, tenant, link, "", "").await.expect("listed");
    let v: Value = serde_json::from_slice(&r.body).unwrap();
    v["assets"].as_array().unwrap().iter().map(|a| a["title"].as_str().unwrap().to_string()).collect()
}

/// A shared link opened by anyone, its answer whole: for a picture it marks, no stored file but the
/// marked picture itself.
async fn open_whole(k: &Kernel, tenant: Uuid, link: &str) -> Result<ferrum_kernel::SiteResponse, Error> {
    let token = link.rsplit('/').next().unwrap_or_default();
    let site = k.hooks.site("dam").cloned().expect("the shared links' route");
    let req = SiteRequest {
        tenant,
        user: None,
        method: "GET".into(),
        path: format!("/s/{token}"),
        query: Default::default(),
        headers: Default::default(),
        body: vec![],
        client_ip: "203.0.113.20".into(),
    };
    site.handle(k, req).await
}

/// `GET preview/{asset}` as the platform hands it to the app for `who` (nobody: not signed in): the
/// stored file it answers with, its type, and its headers.
async fn preview(k: &Kernel, tenant: Uuid, who: Option<&Ctx>, asset: Uuid) -> Result<(Uuid, String, Vec<(String, String)>), Error> {
    let site = k.hooks.site("dam").cloned().expect("the preview route");
    let req = SiteRequest {
        tenant,
        user: who.cloned(),
        method: "GET".into(),
        path: format!("/preview/{asset}"),
        query: Default::default(),
        headers: Default::default(),
        body: vec![],
        client_ip: "203.0.113.30".into(),
    };
    let r = site.handle(k, req).await?;
    let file = r.headers.iter().find(|(name, _)| name == ferrum_kernel::hooks::STREAM_FILE_HEADER).map(|(_, v)| v.parse().unwrap());
    Ok((file.expect("answered with the stored file"), r.content_type, r.headers))
}

/// `GET w/{usage}` as anyone calls it: the stored file it answers with and its headers.
async fn web_get(k: &Kernel, tenant: Uuid, usage: &str) -> Result<(Uuid, Vec<(String, String)>), Error> {
    let site = k.hooks.site("dam").cloned().expect("the web route");
    let req = SiteRequest {
        tenant,
        user: None,
        method: "GET".into(),
        path: format!("/w/{usage}"),
        query: Default::default(),
        headers: Default::default(),
        body: vec![],
        client_ip: "203.0.113.40".into(),
    };
    let r = site.handle(k, req).await?;
    let file = r.headers.iter().find(|(name, _)| name == ferrum_kernel::hooks::STREAM_FILE_HEADER).map(|(_, v)| v.parse().unwrap());
    Ok((file.expect("answered with the stored file"), r.headers))
}

struct T {
    k: Arc<Kernel>,
    tenant: Uuid,
    admin: Ctx,
}

impl T {
    async fn insert(&self, ctx: &Ctx, entity: &str, v: Value) -> Doc {
        self.k.insert(ctx, entity, obj(v)).await.unwrap_or_else(|e| panic!("insert {entity}: {e:?}"))
    }
    async fn get(&self, entity: &str, id: Uuid) -> Doc {
        self.k.get(&self.admin, entity, id, false).await.unwrap_or_else(|e| panic!("get {entity}: {e:?}"))
    }
    async fn user(&self, email: &str, roles: &[&str]) -> Ctx {
        let roles: Vec<String> = roles.iter().map(|r| r.to_string()).collect();
        let id = self.k.create_user(&self.admin, email, email, Some("Correct-Horse-9"), &roles, false).await.expect("user");
        let s = self.k.login("brand", email, "Correct-Horse-9").await.expect("login");
        self.k.load_ctx(self.tenant, id, Some(s.token_version), "it".into()).await.expect("ctx")
    }
    async fn act(&self, ctx: &Ctx, id: Uuid, action: &str, params: Value) -> Result<Value, Error> {
        self.k.run_action(ctx, "MediaAsset", id, action, params).await
    }
    async fn status(&self, id: Uuid) -> String {
        self.get("MediaAsset", id).await["status"].as_str().unwrap().to_string()
    }
}

fn refused<V: std::fmt::Debug>(r: Result<V, Error>, kind: &str, says: &str) {
    let msg = format!("{r:?}");
    let ok = matches!(
        (&r, kind),
        (Err(Error::Invalid(_) | Error::Validation(_)), "invalid") | (Err(Error::Forbidden(_)), "forbidden") | (Err(Error::NotFound(_)), "not found")
    );
    assert!(ok && msg.contains(says), "expected {kind} saying {says:?}, got {msg}");
}

/// Its own program (`harness = false`): Drive runs its confined helpers as this very program (`<program> __helper <name>`).
fn main() {
    let args: Vec<String> = std::env::args().collect();
    if let Some(name) = ferrum_kernel::helper::asked(&args) {
        let mut h = HookRegistry::default();
        let d: Vec<String> = ferrum_app_drive::packages().unwrap().iter().map(|p| p.name().to_string()).collect();
        h.app("drive", &d, ferrum_app_drive::register);
        ferrum_kernel::helper::serve(&h, name)
    }
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().thread_stack_size(16 << 20).build().unwrap();
    rt.block_on(async { tokio::spawn(scenario()).await.unwrap() });
    rt.block_on(async { tokio::spawn(without_the_helper_sandbox()).await.unwrap() });
    println!("dam_it: every check held");
}

async fn scenario() {
    let url = std::env::var("FERRUM_DAM_TEST_DATABASE_URL").unwrap_or_else(|_| "postgres://ferrum:ferrum@localhost:5432/ferrum_dam_test".into());
    let db = Db::connect(DbConfig { url: url.clone(), max_connections: 16, ..Default::default() }).await.expect("connect");
    sqlx::raw_sql("drop schema if exists vault cascade; drop schema if exists public cascade; create schema public;").execute(&db.pool).await.expect("reset");
    ferrum_kernel::vault::open(&db, opener(&url), false).await.expect("the vault");
    let mut packages = ferrum_domain::packages().expect("platform packages");
    packages.extend(ferrum_app_drive::packages().expect("Drive's packages"));
    packages.extend(ferrum_app_dam::packages().expect("app packages"));
    packages.extend(ferrum_studio::packages().expect("Studio's packages"));
    let catalog = Catalog::from_packages(packages).expect("catalog");
    let mut hooks = HookRegistry::default();
    ferrum_domain::register(&mut hooks);
    // As the server registers them: each app with the packages it owns, so a call through the gate knows who calls and who answers.
    let drive_packages: Vec<String> = ferrum_app_drive::packages().unwrap().iter().map(|p| p.name().to_string()).collect();
    hooks.app("drive", &drive_packages, ferrum_app_drive::register);
    hooks.own("drive", &drive_packages);
    let dam_packages: Vec<String> = ferrum_app_dam::packages().unwrap().iter().map(|p| p.name().to_string()).collect();
    hooks.app("dam", &dam_packages, ferrum_app_dam::register);
    hooks.own("dam", &dam_packages);
    let studio_packages: Vec<String> = ferrum_studio::packages().unwrap().iter().map(|p| p.name().to_string()).collect();
    hooks.app("studio", &studio_packages, ferrum_studio::register).own("studio", &studio_packages);
    let k =
        Kernel::boot(db, catalog, hooks, KernelSettings { helper_sandbox: Some(vec!["/usr/bin/env".into()]), ..Default::default() }, None).await.expect("boot");
    k.set_file_store(Arc::new(MemFiles::default()));
    // Drive's announcements reach DAM's sink when the outbox is dispatched, as the server's workers do.
    let drain = || {
        let k = k.clone();
        async move {
            // Drive's jobs make the pictures and words, its events say they are ready: until neither has anything left.
            loop {
                let jobs = k.run_jobs_once(8).await.unwrap();
                let events = k.dispatch_outbox_once().await.unwrap();
                if jobs == 0 && events == 0 {
                    break;
                }
            }
        }
    };
    ferrum_domain::maintenance(&k).await.expect("partitions");
    let tenant = k
        .create_tenant(NewTenant {
            slug: "brand".into(),
            name: "Brand Co".into(),
            admin_email: "admin@brand.test".into(),
            admin_password: "Correct-Horse-9".into(),
            admin_name: None,
            packages: vec!["dam".into()],
            settings: Some(json!({"timezone": "UTC"})),
        })
        .await
        .expect("tenant");
    let session = k.login("brand", "admin@brand.test", "Correct-Horse-9").await.expect("login");
    let admin = k.load_ctx(tenant, session.user, Some(session.token_version), "it".into()).await.expect("ctx");
    let t = T { k: k.clone(), tenant, admin };
    t.insert(&t.admin, "DriveSettings", json!({"max_upload_mb": 2, "user_quota_mb": 100, "team_quota_mb": 1000, "trash_days": 30, "max_versions": 5})).await;
    let brand = t.user("brand@brand.test", &["Brand Manager", "Drive User"]).await;
    let maker = t.user("maker@brand.test", &["Media Contributor", "Drive User"]).await;
    let user = t.user("user@brand.test", &["Media User"]).await;
    let today = Utc::now().date_naive();

    // ───────────── files in Drive ─────────────
    let space = t.insert(&maker, "DriveSpace", json!({})).await;
    let (space_id, root) = (uid(&space["id"]), space["root_folder"].clone());
    let upload = |name: &'static str, data: Vec<u8>| {
        let k = k.clone();
        let maker = maker.clone();
        let root = root.clone();
        async move {
            let b64 = base64::engine::general_purpose::STANDARD.encode(&data);
            let made =
                k.run_action(&maker, "DriveSpace", space_id, "upload", json!({"folder": root, "name": name, "content_base64": b64})).await.expect("uploaded");
            uid(&made["id"])
        }
    };
    let logo_file = upload("logo.png", png(1)).await;
    let photo_file = upload("press.png", png(2)).await;
    let stock_file = upload("stock.png", png(3)).await;

    // ───────────── assets and their rights ─────────────
    let collection = uid(&t.insert(&brand, "AssetCollection", json!({"collection_name": "Launch 2026"})).await["id"]);
    let asset = |title: &str, file: Uuid, license: &str, extra: Value| {
        let mut v = json!({"title": title, "drive_file": file.to_string(), "collection": collection.to_string(), "license": license});
        v.as_object_mut().unwrap().extend(extra.as_object().cloned().unwrap_or_default());
        v
    };
    let logo = t.insert(&maker, "MediaAsset", asset("Logo", logo_file, "Owned", json!({}))).await;
    assert_eq!(
        (logo["kind"].as_str(), logo["content_type"].as_str(), logo["size"].as_i64()),
        (Some("Image"), Some("image/png"), Some(600)),
        "read from the file"
    );
    assert!(logo["sha256"].as_str().is_some_and(|s| s.len() == 64));
    let logo = uid(&logo["id"]);
    refused(
        t.k.insert(&maker, "MediaAsset", obj(asset("Stock", stock_file, "Licensed", json!({"licensor": "Pics Ltd"})))).await,
        "invalid",
        "names its licensor and the last day",
    );
    refused(t.k.insert(&maker, "MediaAsset", obj(asset("CC", stock_file, "Creative Commons", json!({})))).await, "invalid", "names whom it credits");
    refused(
        t.k.insert(&maker, "MediaAsset", obj(asset("Stock", stock_file, "Licensed", json!({"usage_expires_on": (today + Duration::days(9)).to_string()}))))
            .await,
        "invalid",
        "names its licensor",
    );
    let last_day = today + Duration::days(20);
    let stock = uid(&t
        .insert(&maker, "MediaAsset", asset("Stock", stock_file, "Licensed", json!({"licensor": "Pics Ltd", "usage_expires_on": last_day.to_string()})))
        .await["id"]);
    let press = uid(&t.insert(&maker, "MediaAsset", asset("Press photo", photo_file, "Editorial Only", json!({}))).await["id"]);
    refused(t.k.insert(&maker, "MediaAsset", obj(asset("Ghost", Uuid::now_v7(), "Owned", json!({})))).await, "invalid", "");
    let binned = upload("old.png", png(4)).await;
    k.run_action(&maker, "DriveSpace", space_id, "trash", json!({"item": binned})).await.expect("in the trash");
    refused(t.k.insert(&maker, "MediaAsset", obj(asset("Binned", binned, "Owned", json!({})))).await, "invalid", "in the trash");

    // ───────────── review ─────────────
    for a in [logo, stock, press] {
        t.act(&maker, a, "submit_asset", Value::Null).await.unwrap();
    }
    refused(t.act(&maker, logo, "approve_asset", Value::Null).await, "forbidden", "a Brand Manager decides");
    refused(t.act(&brand, press, "reject_asset", Value::Null).await, "invalid", "says why");
    t.act(&brand, press, "reject_asset", json!({"note": "Crop the caption"})).await.unwrap();
    assert_eq!(
        (t.status(press).await, t.get("MediaAsset", press).await["review_note"].as_str().map(str::to_string)),
        ("Draft".into(), Some("Crop the caption".into()))
    );
    t.act(&maker, press, "submit_asset", Value::Null).await.unwrap();
    for a in [logo, stock, press] {
        t.act(&brand, a, "approve_asset", Value::Null).await.expect("approved");
    }
    assert_eq!(t.get("MediaAsset", logo).await["approved_version"], 1, "the file's version then");
    refused(
        t.k.update(&maker, "MediaAsset", stock, obj(json!({"usage_expires_on": (today + Duration::days(400)).to_string()})), None).await,
        "invalid",
        "keeps its file and rights",
    );
    let logo_tag = uid(&t.insert(&brand, "AssetTag", json!({"tag_name": "Logo", "synonyms": "logotype, wordmark"})).await["id"]);
    let spring_tag = uid(&t.insert(&brand, "AssetTag", json!({"tag_name": "Spring"})).await["id"]);
    t.k.update(
        &maker,
        "MediaAsset",
        logo,
        obj(json!({"tag_list": [{"tag": logo_tag.to_string()}], "description": "The primary mark on a light ground"})),
        None,
    )
    .await
    .expect("its tags are not its rights");

    // ───────────── search reads what an asset says; the same file twice ─────────────
    let found = |ctx: Ctx, q: &'static str| {
        let k = k.clone();
        async move {
            let page = k.list(&ctx, "MediaAsset", &ListQuery { search: Some(q.into()), ..Default::default() }).await.expect("searched");
            page.rows.iter().map(|r| uid(&r["id"])).collect::<Vec<_>>()
        }
    };
    for q in ["wordmark", "primary mark", "light ground"] {
        assert_eq!(found(brand.clone(), q).await, vec![logo], "search {q:?} finds it by tags and description");
    }
    assert_eq!(found(brand.clone(), "Pics Ltd").await, vec![stock], "by licensor");
    let dup_file = upload("dup.png", png(50)).await;
    let dup_asset = |title: &str, extra: Value| asset(title, dup_file, "Owned", extra);
    let dup_a = uid(&t.insert(&maker, "MediaAsset", dup_asset("Dup A", json!({"description": "needleword"}))).await["id"]);
    refused(t.k.insert(&maker, "MediaAsset", obj(dup_asset("Dup B", json!({})))).await, "invalid", "already in the library as “Dup A”");
    t.act(&maker, dup_a, "submit_asset", Value::Null).await.unwrap();
    assert_eq!(found(brand.clone(), "needleword").await, vec![dup_a]);
    assert!(found(user.clone(), "needleword").await.is_empty(), "a Media User finds only approved assets by search");
    assert_eq!(found(user.clone(), "wordmark").await, vec![logo], "and the approved one is found");
    let dup_b = uid(&t.insert(&maker, "MediaAsset", dup_asset("Dup B", json!({"allow_duplicate": true}))).await["id"]);
    t.k.update(&maker, "MediaAsset", dup_a, obj(json!({"description": "needleword again"})), None).await.expect("saved again without changing its file");
    t.act(&brand, dup_b, "archive_asset", Value::Null).await.unwrap();
    t.act(&brand, dup_a, "archive_asset", Value::Null).await.unwrap();
    t.insert(&maker, "MediaAsset", dup_asset("Dup C", json!({}))).await; // both twins are archived: it does not count
    // A refusal tells only of a twin the caller may read: a role that creates assets and reads only its own (a role limited
    // to approved ones cannot create: its own new Draft would be outside its scope).
    let scoped_role: ferrum_meta::PermissionDef =
        serde_json::from_value(json!({"entity": "MediaAsset", "read": true, "create": true, "if_owner": true})).expect("a rule");
    t.k.set_role_permission(&t.admin, "Scoped Contributor", &scoped_role).await.expect("the role");
    let scoped = t.user("scoped@brand.test", &["Scoped Contributor", "Drive User"]).await;
    t.insert(&scoped, "DriveSpace", json!({})).await;
    k.run_action(&maker, "DriveSpace", space_id, "share", json!({"item": dup_file, "email": "scoped@brand.test", "permission": "View"})).await.expect("shared");
    // Dup C (the maker's) is not theirs to read: the file is no news to them, and the save passes.
    let scoped_copy = t.insert(&scoped, "MediaAsset", dup_asset("Scoped copy", json!({}))).await;
    assert_eq!(scoped_copy["title"], "Scoped copy");

    // ───────────── an asset only of a file its maker may open ─────────────
    let other = t.user("other@brand.test", &["Drive User"]).await;
    let other_space = t.insert(&other, "DriveSpace", json!({})).await;
    let (other_space_id, other_root) = (uid(&other_space["id"]), other_space["root_folder"].clone());
    let private_b64 = base64::engine::general_purpose::STANDARD.encode(png(60));
    let private = uid(&k
        .run_action(&other, "DriveSpace", other_space_id, "upload", json!({"folder": other_root, "name": "private.png", "content_base64": private_b64}))
        .await
        .expect("uploaded")["id"]);
    refused(t.k.insert(&maker, "MediaAsset", obj(asset("Private", private, "Owned", json!({})))).await, "invalid", "is not a file you can open in Drive");
    k.run_action(&other, "DriveSpace", other_space_id, "share", json!({"item": private, "email": "maker@brand.test", "permission": "View"}))
        .await
        .expect("shared");
    t.insert(&maker, "MediaAsset", asset("Private", private, "Owned", json!({}))).await;
    // Their own they may read, so that twin is named.
    refused(t.k.insert(&scoped, "MediaAsset", obj(dup_asset("Scoped again", json!({})))).await, "invalid", "already in the library as “Scoped copy”");

    // ───────────── usage ─────────────
    let usage = |a: Uuid, channel: &str, on: chrono::NaiveDate| json!({"asset": a.to_string(), "channel": channel, "used_on": on.to_string(), "placement": "Home page"});
    let used = t.insert(&user, "AssetUsage", usage(logo, "Web", today)).await;
    assert_eq!(used["used_by"], "user@brand.test");
    t.insert(&user, "AssetUsage", usage(logo, "Advertising", today)).await;
    assert_eq!(t.get("MediaAsset", logo).await["usages"], 2);
    t.insert(&user, "AssetUsage", usage(press, "Web", today)).await;
    refused(t.k.insert(&user, "AssetUsage", obj(usage(press, "Advertising", today))).await, "invalid", "not used to sell");
    refused(t.k.insert(&user, "AssetUsage", obj(usage(press, "Social", today))).await, "invalid", "not used to sell");
    refused(t.k.insert(&user, "AssetUsage", obj(usage(stock, "Web", last_day + Duration::days(1)))).await, "invalid", "after the last day");
    t.insert(&user, "AssetUsage", usage(stock, "Print", last_day)).await;

    // ───────────── handed outside, by a link ─────────────
    let share = |recipient: &str, channel: &str, until: chrono::NaiveDate, downloads: Option<i64>| json!({"recipient": recipient, "channel": channel, "expires_on": until.to_string(), "max_downloads": downloads});
    refused(t.act(&maker, logo, "share_asset", share("Daily Times", "Web", today + Duration::days(7), None)).await, "forbidden", "a Brand Manager shares");
    refused(t.act(&brand, press, "share_asset", share("Ad agency", "Advertising", today + Duration::days(7), None)).await, "invalid", "not used to sell");
    refused(t.act(&brand, stock, "share_asset", share("Printer", "Print", last_day + Duration::days(1), None)).await, "invalid", "after the last day");
    refused(t.act(&brand, logo, "share_asset", share("Daily Times", "Web", today - Duration::days(1), None)).await, "invalid", "today or later");
    let usages = t.get("MediaAsset", logo).await["usages"].as_i64().unwrap();
    let shared = t.act(&brand, logo, "share_asset", share("Daily Times", "Web", today + Duration::days(7), Some(2))).await.expect("shared");
    let link = shared["link"].as_str().unwrap().to_string();
    assert!(link.contains("/api/site/brand/dam/s/") && shared["note"].as_str().is_some_and(|n| n.contains("once")), "{shared}");
    assert_eq!(t.get("MediaAsset", logo).await["usages"].as_i64(), Some(usages + 1), "a use like any other");
    let kept = t.k.list(&brand, "AssetShare", &ListQuery::default()).await.unwrap().rows;
    let token = link.rsplit('/').next().unwrap();
    assert!(kept.len() == 1 && kept[0]["recipient"] == "Daily Times" && !kept[0].values().any(|v| v.as_str() == Some(token)), "only its digest is kept");
    // It gives the version approved, as the stored file, for its downloads.
    let v1: Option<Option<String>> = {
        let mut tx = k.db.tenant_tx(tenant).await.unwrap();
        let v = sqlx::query_scalar("select stored_file from e_drive_file_version where tenant_id = $1 and file = $2 and version_no = 1")
            .bind(tenant)
            .bind(logo_file)
            .fetch_optional(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        v
    };
    let v1: Uuid = v1.flatten().unwrap().parse().unwrap();
    assert_eq!(open(&k, tenant, &link).await.unwrap(), v1);
    assert_eq!(open(&k, tenant, &link).await.unwrap(), v1);
    assert!(matches!(open(&k, tenant, &link).await, Err(Error::NotFound(_))), "two downloads, no more");
    assert!(matches!(open(&k, tenant, "/api/site/brand/dam/s/not-a-token").await, Err(Error::NotFound(_))));
    // Stopped, it is gone; another stays until the asset changes.
    let again =
        t.act(&brand, logo, "share_asset", share("Printer", "Print", today + Duration::days(7), None)).await.unwrap()["link"].as_str().unwrap().to_string();
    let second =
        t.k.list(
            &brand,
            "AssetShare",
            &ListQuery { filters: ferrum_kernel::query::parse_filters(&json!({"recipient": "Printer"})).unwrap(), ..Default::default() },
        )
        .await
        .unwrap()
        .rows;
    let printer =
        t.act(&brand, press, "share_asset", share("Printer", "Web", today + Duration::days(3), None)).await.unwrap()["link"].as_str().unwrap().to_string();
    t.k.run_action(&brand, "AssetShare", uid(&second[0]["id"]), "revoke_share", Value::Null).await.expect("stopped");
    assert!(matches!(open(&k, tenant, &again).await, Err(Error::NotFound(_))), "stopped");
    open(&k, tenant, &printer).await.expect("another still works");

    // ───────────── a new version, and expiry ─────────────
    let before =
        t.act(&brand, logo, "share_asset", share("Radio", "Web", today + Duration::days(3), None)).await.unwrap()["link"].as_str().unwrap().to_string();
    assert_eq!(open(&k, tenant, &before).await.unwrap(), v1);
    let b64 = base64::engine::general_purpose::STANDARD.encode(png(9));
    k.run_action(&maker, "DriveSpace", space_id, "upload_version", json!({"file": logo_file, "content_base64": b64})).await.expect("a new logo");
    refused(t.k.insert(&user, "AssetUsage", obj(usage(logo, "Web", today))).await, "invalid", "changed since it was approved");
    assert!(matches!(open(&k, tenant, &before).await, Err(Error::NotFound(_))), "its file changed since it was approved: nothing until it is again");
    // The event has not been heard: the asset still has the old facts, and nothing was decided on them.
    let old = t.get("MediaAsset", logo).await;
    assert_eq!(old["file_version"], 1);
    drain().await;
    let heard = t.get("MediaAsset", logo).await;
    assert_eq!(heard["file_version"], 2, "told of the new version");
    assert_ne!(heard["sha256"], old["sha256"]);
    // An event twice, or one that comes late, changes nothing.
    {
        let mut tx = k.db.tenant_tx(tenant).await.unwrap();
        for v in [1, 2] {
            let payload = json!({"file": logo_file, "version_no": v, "sha256": "f".repeat(64), "size": 1, "content_type": "text/plain", "file_type": "Other"});
            ferrum_kernel::outbox::enqueue(&mut tx, tenant, "drive.file_changed", Some("DriveFile"), Some(logo_file), payload).await.unwrap();
        }
        tx.commit().await.unwrap();
    }
    drain().await;
    let same = t.get("MediaAsset", logo).await;
    assert_eq!((&same["file_version"], &same["sha256"], &same["size"]), (&heard["file_version"], &heard["sha256"], &heard["size"]), "twice or late: no change");
    drain().await;
    ferrum_app_dam::maintenance_on(&k, tenant, Some(today)).await.unwrap();
    let back = t.get("MediaAsset", logo).await;
    assert_eq!(back["status"], "In Review", "back for review once its file changed");
    assert!(back["review_note"].as_str().unwrap().contains("since version 1"));
    t.act(&brand, logo, "approve_asset", Value::Null).await.unwrap();
    assert_eq!(t.get("MediaAsset", logo).await["approved_version"], 2);
    let v2 = open(&k, tenant, &before).await.expect("approved again, the link gives the version approved now");
    assert_ne!(v2, v1);
    t.insert(&user, "AssetUsage", usage(logo, "Web", today)).await;
    drain().await;
    ferrum_app_dam::maintenance_on(&k, tenant, Some(last_day + Duration::days(1))).await.unwrap();
    assert_eq!(t.status(stock).await, "Expired");
    // Its rights ended: a contributor is not served its picture; a Brand Manager still is.
    assert!(matches!(preview(&k, tenant, Some(&maker), stock).await, Err(Error::NotFound(_))), "expired: not served to a contributor");
    preview(&k, tenant, Some(&brand), stock).await.expect("a Brand Manager sees it to renew its rights");
    // A file deleted for good sends its asset back, and its links give nothing.
    let gone_file = upload("gone.png", png(61)).await;
    let gone = uid(&t.insert(&maker, "MediaAsset", asset("Gone", gone_file, "Owned", json!({}))).await["id"]);
    t.act(&maker, gone, "submit_asset", Value::Null).await.unwrap();
    t.act(&brand, gone, "approve_asset", Value::Null).await.unwrap();
    let gone_link =
        t.act(&brand, gone, "share_asset", share("Gone test", "Web", today + Duration::days(3), None)).await.unwrap()["link"].as_str().unwrap().to_string();
    open(&k, tenant, &gone_link).await.expect("while its file is there");
    k.run_action(&maker, "DriveSpace", space_id, "trash", json!({"item": gone_file})).await.expect("trashed");
    // Drive's link guard refuses to delete a file an asset links to, so the announcement of deletion for good is sent here.
    assert!(matches!(k.run_action(&maker, "DriveSpace", space_id, "delete_forever", json!({"item": gone_file})).await, Err(Error::Conflict(_))));
    {
        let mut tx = k.db.tenant_tx(tenant).await.unwrap();
        ferrum_kernel::outbox::enqueue(&mut tx, tenant, "drive.files_removed", None, None, json!({"files": [gone_file.to_string()]})).await.unwrap();
        tx.commit().await.unwrap();
    }
    drain().await;
    let g = t.get("MediaAsset", gone).await;
    assert_eq!(
        (g["status"].as_str(), g["review_note"].as_str(), g["file_version"].as_i64()),
        (Some("In Review"), Some("Its file was deleted from Drive"), Some(0))
    );
    assert!(matches!(open(&k, tenant, &gone_link).await, Err(Error::NotFound(_))), "no file, no link");
    // A workspace from before has no file_version yet: the upkeep catches it up and sends nothing back.
    {
        let mut tx = k.db.tenant_tx(tenant).await.unwrap();
        sqlx::query("update e_media_asset set file_version = null where tenant_id = $1 and id = $2").bind(tenant).bind(press).execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
    }
    ferrum_app_dam::maintenance_on(&k, tenant, Some(today)).await.unwrap();
    let caught = t.get("MediaAsset", press).await;
    assert_eq!((caught["status"].as_str(), caught["file_version"].as_i64()), (Some("Approved"), Some(1)), "caught up, still approved");
    // An asset archived: its links give nothing more.
    let archived_link =
        t.act(&brand, press, "share_asset", share("Archive test", "Web", today + Duration::days(3), None)).await.unwrap()["link"].as_str().unwrap().to_string();
    open(&k, tenant, &archived_link).await.expect("approved, it works");
    assert_eq!(t.status(press).await, "Approved", "no last day, no expiry");

    // ───────────── renditions, and what the file says ─────────────
    let launch_file = upload("launch.jpg", photo(1600, 1200, 90)).await;
    let mut clear = Vec::new();
    image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(500, 500, image::Rgba([200, 30, 30, 0])))
        .write_to(std::io::Cursor::new(&mut clear), image::ImageFormat::Png)
        .unwrap();
    let mark_file = upload("mark.png", clear).await;
    // A PDF whose XMP names its title, creator and keywords.
    let xmp = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title><rdf:Alt><rdf:li xml:lang="x-default">Spring brief</rdf:li></rdf:Alt></dc:title><dc:creator><rdf:Seq><rdf:li>Jo Doe</rdf:li></rdf:Seq></dc:creator><dc:subject><rdf:Bag><rdf:li>spring</rdf:li><rdf:li>brief</rdf:li></rdf:Bag></dc:subject></rdf:Description></rdf:RDF></x:xmpmeta>"#;
    let mut pdf = b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n1 0 obj << /Type /Metadata /Subtype /XML >> stream\n".to_vec();
    pdf.extend_from_slice(xmp.as_bytes());
    pdf.extend_from_slice(b"\nendstream endobj\ntrailer << >>\n%%EOF\n");
    let brief_file = upload("brief.pdf", pdf).await;
    let launch = uid(&t.insert(&maker, "MediaAsset", asset("Launch photo", launch_file, "Owned", json!({}))).await["id"]);
    let mark = uid(&t.insert(&maker, "MediaAsset", asset("Mark", mark_file, "Owned", json!({}))).await["id"]);
    let brief = uid(&t.insert(&maker, "MediaAsset", asset("Brief", brief_file, "Owned", json!({}))).await["id"]);
    drain().await;
    ferrum_app_dam::maintenance_on(&k, tenant, Some(today)).await.unwrap();
    drain().await;
    let p = t.get("MediaAsset", launch).await;
    assert_eq!((p["width"].as_i64(), p["height"].as_i64()), (Some(1200), Some(1600)), "turned as the camera was held");
    assert_eq!(
        (p["taken"].as_str(), p["camera"].as_str(), p["file_credit"].as_str(), p["file_copyright"].as_str(), p["has_location"].as_bool()),
        (Some("2026-05-01 10:30:00"), Some("Canon EOS R6"), Some("Jo Doe"), Some("Brand Co"), Some(true)),
        "what its file says, the place itself not kept"
    );
    let thumbnail = file_id(&p["thumbnail"]);
    let (_, ctype, bytes) = t.k.read_file(&t.admin, thumbnail).await.unwrap();
    assert_eq!((ctype.as_str(), pixels(&bytes)), ("image/jpeg", (240, 320)));
    let (_, _, bytes) = t.k.read_file(&t.admin, file_id(&p["preview"])).await.unwrap();
    assert_eq!(pixels(&bytes), (1200, 1600), "a preview is 1600 on its longest side at most, never made larger: this one is turned from 1600 by 1200");
    let m = t.get("MediaAsset", mark).await;
    let (_, ctype, bytes) = t.k.read_file(&t.admin, file_id(&m["thumbnail"])).await.unwrap();
    assert_eq!((ctype.as_str(), pixels(&bytes), m["has_location"].as_bool()), ("image/png", (320, 320), Some(false)), "transparency kept");
    let b = t.get("MediaAsset", brief).await;
    // A PDF with no pages to draw (only its XMP) says so.
    assert!(b["thumbnail"].is_null() && b["rendition_note"].as_str().is_some_and(|n| n.starts_with("Its ") && n.contains("was not made")), "{b:?}");
    assert_eq!(
        (b["file_title"].as_str(), b["file_credit"].as_str(), b["file_keywords"].as_str(), b["tags"].as_str()),
        (Some("Spring brief"), Some("Jo Doe"), Some("spring, brief"), Some("Spring")),
        "what its XMP says; only the keyword that is a known tag becomes a tag: {b:?}"
    );
    let rows = b["tag_list"].as_array().cloned().unwrap_or_default();
    assert!(rows.len() == 1 && uid(&rows[0]["tag"]) == spring_tag, "one row, Spring: {b:?}");
    let l = t.get("MediaAsset", logo).await;
    assert!(l["rendition_note"].as_str().is_some_and(|n| n.starts_with("Its ") && n.contains("was not made")), "{l:?}");
    // Renditions are seen by whoever sees the asset.
    refused(t.k.read_file(&user, thumbnail).await, "not found", "");
    t.act(&maker, launch, "submit_asset", Value::Null).await.unwrap();
    t.act(&brand, launch, "approve_asset", Value::Null).await.unwrap();
    t.k.read_file(&user, thumbnail).await.expect("an approved asset's thumbnail");
    // With a watermark: the picture goes out marked, never as it is, its size kept.
    let marked = t
        .act(
            &brand,
            launch,
            "share_asset",
            json!({"recipient": "Agency", "channel": "Web", "expires_on": (today + Duration::days(3)).to_string(), "watermark": "PREVIEW"}),
        )
        .await
        .unwrap()["link"]
        .as_str()
        .unwrap()
        .to_string();
    let r = open_whole(&k, tenant, &marked).await.expect("a marked picture");
    assert!(r.headers.iter().all(|(name, _)| name != ferrum_kernel::hooks::STREAM_FILE_HEADER), "not the stored file");
    assert_eq!((r.content_type.as_str(), pixels(&r.body)), ("image/jpeg", (1200, 1600)), "turned as the camera held it, then marked");
    assert!(r.headers.iter().any(|(name, v)| name == "content-disposition" && v.ends_with(".jpg\"")), "{:?}", r.headers);
    refused(
        t.act(&brand, launch, "share_asset", json!({"recipient": "Agency", "channel": "Web", "expires_on": today.to_string(), "watermark": "x".repeat(61)}))
            .await,
        "invalid",
        "60 letters at most",
    );
    // A new version is looked at again, and the renditions of the one before go.
    let b64 = base64::engine::general_purpose::STANDARD.encode(photo(800, 600, 200));
    k.run_action(&maker, "DriveSpace", space_id, "upload_version", json!({"file": launch_file, "content_base64": b64})).await.expect("a new photo");
    drain().await;
    ferrum_app_dam::maintenance_on(&k, tenant, Some(today)).await.unwrap();
    drain().await;
    let again = t.get("MediaAsset", launch).await;
    assert_eq!((again["status"].as_str(), again["width"].as_i64(), again["height"].as_i64()), (Some("In Review"), Some(600), Some(800)));
    assert_ne!(again["thumbnail"], p["thumbnail"]);
    refused(t.k.read_file(&t.admin, thumbnail).await, "not found", "");
    // An office document's picture of its first page makes its renditions; its size is not the picture's.
    let mut page = Vec::new();
    image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(400, 640, image::Rgb([240, 240, 240])))
        .write_to(std::io::Cursor::new(&mut page), image::ImageFormat::Png)
        .unwrap();
    let mut odt = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (name, content) in [("mimetype", &b"application/vnd.oasis.opendocument.text"[..]), ("Thumbnails/thumbnail.png", &page[..])] {
        odt.start_file(name, stored).unwrap();
        std::io::Write::write_all(&mut odt, content).unwrap();
    }
    let spec_file = upload("spec.odt", odt.finish().unwrap().into_inner()).await;
    let spec = uid(&t.insert(&maker, "MediaAsset", asset("Spec", spec_file, "Owned", json!({}))).await["id"]);
    // A video, as its file begins.
    let mut mp4 = b"\0\0\0\x18ftypmp42\0\0\0\0mp42isom".to_vec();
    mp4.resize(4096, 0);
    let clip_file = upload("clip.mp4", mp4).await;
    let clip = uid(&t.insert(&maker, "MediaAsset", asset("Clip", clip_file, "Owned", json!({}))).await["id"]);
    // A PDF of one page, 300 by 600 points: its first page drawn makes its renditions.
    let flyer_file = upload("flyer.pdf", one_page_pdf(300, 600)).await;
    let flyer = uid(&t.insert(&maker, "MediaAsset", asset("Flyer", flyer_file, "Owned", json!({}))).await["id"]);
    drain().await;
    ferrum_app_dam::maintenance_on(&k, tenant, Some(today)).await.unwrap();
    drain().await;
    let d = t.get("MediaAsset", spec).await;
    let (_, ctype, bytes) = t.k.read_file(&t.admin, file_id(&d["thumbnail"])).await.unwrap();
    assert_eq!((ctype.as_str(), pixels(&bytes)), ("image/jpeg", (200, 320)), "{d:?}");
    assert!(d["preview"].is_string() && d["width"].is_null() && d["height"].is_null() && d["rendition_note"].is_null(), "{d:?}");
    let c = t.get("MediaAsset", clip).await;
    assert!(c["thumbnail"].is_null() && c["rendition_note"].as_str().is_some_and(|n| n.contains("was not made")), "{c:?}");
    let fl = t.get("MediaAsset", flyer).await;
    let (_, _, bytes) = t.k.read_file(&t.admin, file_id(&fl["thumbnail"])).await.unwrap();
    assert_eq!(pixels(&bytes), (160, 320), "{fl:?}");
    let (_, _, bytes) = t.k.read_file(&t.admin, file_id(&fl["preview"])).await.unwrap();
    assert_eq!(pixels(&bytes), (800, 1600), "a page is drawn to the preview's side: 300 by 600 points");
    assert!(fl["width"].is_null() && fl["rendition_note"].is_null(), "a page's picture says nothing of the file's size: {fl:?}");

    // ───────────── pictures and words come from Drive ─────────────
    // asset_renditions_come_from_drive: two requests tied to the asset, both done, a thumbnail tied to it, and no third after another round.
    let requests = |asset: Uuid| {
        let k = k.clone();
        async move {
            let mut tx = k.db.tenant_tx(tenant).await.unwrap();
            let r: (i64, i64) = sqlx::query_as(
                "select count(*)::bigint, count(*) filter (where state = 'Done')::bigint from e_drive_derivative_request where tenant_id = $1 and for_record = $2",
            )
            .bind(tenant)
            .bind(asset.to_string())
            .fetch_one(&mut *tx)
            .await
            .unwrap();
            r
        }
    };
    assert_eq!(requests(mark).await, (2, 2), "a thumbnail and a preview asked of Drive, both made");
    let mark_doc = t.get("MediaAsset", mark).await;
    {
        let mut tx = k.db.tenant_tx(tenant).await.unwrap();
        let tied: (Option<String>, Option<Uuid>) = sqlx::query_as("select entity, record_id from file_object where tenant_id = $1 and id = $2")
            .bind(tenant)
            .bind(file_id(&mark_doc["thumbnail"]))
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(tied, (Some("MediaAsset".to_string()), Some(mark)), "the copy is the asset's own");
    }
    ferrum_app_dam::maintenance_on(&k, tenant, Some(today)).await.unwrap();
    drain().await;
    assert_eq!(requests(mark).await, (2, 2), "another round asks nothing more: the same asking is the same request");
    // old_renditions_are_removed_when_replaced: the version before is another source, and its pictures are gone.
    assert_ne!(again["rendition_source"], p["rendition_source"], "the pictures were asked of the new version's file");
    {
        let mut tx = k.db.tenant_tx(tenant).await.unwrap();
        let left: i64 = sqlx::query_scalar("select count(*)::bigint from file_object where tenant_id = $1 and id = $2")
            .bind(tenant)
            .bind(thumbnail)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(left, 0, "the thumbnail of the version before has no file left");
    }
    // a_late_result_for_an_old_version_is_dropped: a result for the file the asset had is nobody's, and its copy goes.
    let launch_now = t.get("MediaAsset", launch).await;
    let late = file_id(&t.k.store_file(&t.admin, Some(("MediaAsset", launch)), "late.jpg", "image/jpeg", &photo(64, 48, 3)).await.unwrap()["url"]);
    let ready = |request: Uuid, kind: &str, source: &Value, record: Uuid, file: Option<Uuid>| ferrum_kernel::outbox::Event {
        tenant_id: tenant,
        topic: "drive.derivative_ready".into(),
        payload: json!({"request": request, "kind": kind, "state": "Done", "source": source, "for_entity": "MediaAsset", "for_record": record, "result_file": file}),
        ..Default::default()
    };
    ferrum_app_dam::Results.on_event(&k, &ready(Uuid::now_v7(), "thumbnail", &p["rendition_source"], launch, Some(late))).await.unwrap();
    assert_eq!(t.get("MediaAsset", launch).await["thumbnail"], launch_now["thumbnail"], "a result for an old version changes nothing");
    refused(t.k.read_file(&t.admin, late).await, "not found", "");
    // the_same_result_twice_changes_nothing: the thumbnail Drive made, told again.
    let (made_request, made_file): (String, Option<String>) = {
        let mut tx = k.db.tenant_tx(tenant).await.unwrap();
        sqlx::query_as("select id::text, result_file from e_drive_derivative_request where tenant_id = $1 and for_record = $2 and kind = 'thumbnail'")
            .bind(tenant)
            .bind(mark.to_string())
            .fetch_one(&mut *tx)
            .await
            .unwrap()
    };
    let told = ready(made_request.parse().unwrap(), "thumbnail", &mark_doc["rendition_source"], mark, made_file.map(|f| f.parse().unwrap()));
    ferrum_app_dam::Results.on_event(&k, &told).await.unwrap();
    ferrum_app_dam::Results.on_event(&k, &told).await.unwrap();
    assert_eq!(t.get("MediaAsset", mark).await["updated_at"], mark_doc["updated_at"], "told twice, written once");
    // asset_found_by_words_in_its_pdf: the words inside a PDF are searched, and only by someone who may see the asset.
    let minutes_file = upload("minutes.pdf", text_pdf("harvest quarterly review")).await;
    let minutes = uid(&t.insert(&maker, "MediaAsset", asset("Minutes", minutes_file, "Owned", json!({}))).await["id"]);
    ferrum_app_dam::maintenance_on(&k, tenant, Some(today)).await.unwrap();
    drain().await;
    assert!(t.get("MediaAsset", minutes).await["file_text"].as_str().is_some_and(|w| w.contains("harvest")), "the words of its pages are kept");
    assert!(found(user.clone(), "harvest").await.is_empty(), "a Media User may not see it before it is approved");
    t.act(&maker, minutes, "submit_asset", Value::Null).await.unwrap();
    t.act(&brand, minutes, "approve_asset", Value::Null).await.unwrap();
    assert_eq!(found(user.clone(), "harvest").await, vec![minutes], "approved, it is found by a word inside it");
    // drive_busy_leaves_the_asset_for_the_next_round: 10,000 requests waiting in Drive: nothing is written, the asset waits.
    let jam_file = upload("jam.jpg", photo(64, 48, 5)).await;
    let jam = uid(&t.insert(&maker, "MediaAsset", asset("Jam", jam_file, "Owned", json!({}))).await["id"]);
    {
        let mut tx = k.db.tenant_tx(tenant).await.unwrap();
        sqlx::query(
            "insert into drive_derivative (tenant_id, id, source, kind, spec_digest, tool, state) \
             select $1, gen_random_uuid(), (select id from file_object where tenant_id = $1 limit 1), 'text', lpad(i::text, 64, '0'), 1, 'running' from generate_series(1, 10000) i",
        )
        .bind(tenant)
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }
    ferrum_app_dam::maintenance_on(&k, tenant, Some(today)).await.unwrap();
    let waiting = t.get("MediaAsset", jam).await;
    assert!(waiting["renditions_of"].is_null() && waiting["thumbnail"].is_null() && waiting["width"].is_null(), "busy Drive: nothing written, {waiting:?}");
    assert_eq!(requests(jam).await, (0, 0), "and nothing asked");
    {
        let mut tx = k.db.tenant_tx(tenant).await.unwrap();
        sqlx::query("delete from drive_derivative where tenant_id = $1 and spec_digest like '0000000000%'").bind(tenant).execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
    }
    ferrum_app_dam::maintenance_on(&k, tenant, Some(today)).await.unwrap();
    drain().await;
    assert!(!t.get("MediaAsset", jam).await["thumbnail"].is_null(), "the next round asks, and Drive makes it");

    // The people and the place a file shows, and its licence's terms: approved only once releases are held.
    let said = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:Iptc4xmpExt="http://iptc.org/std/Iptc4xmpExt/2008-02-29/" xmlns:xmpRights="http://ns.adobe.com/xap/1.0/rights/"><Iptc4xmpExt:PersonInImage><rdf:Bag><rdf:li>Ana Rao</rdf:li><rdf:li>Pat Lee</rdf:li></rdf:Bag></Iptc4xmpExt:PersonInImage><Iptc4xmpExt:LocationShown><rdf:Bag><rdf:li rdf:parseType="Resource"><Iptc4xmpExt:City>Sydney</Iptc4xmpExt:City></rdf:li></rdf:Bag></Iptc4xmpExt:LocationShown><xmpRights:UsageTerms><rdf:Alt><rdf:li xml:lang="x-default">Web only</rdf:li></rdf:Alt></xmpRights:UsageTerms></rdf:Description></rdf:RDF></x:xmpmeta>"#;
    let mut team = b"%PDF-1.4\n1 0 obj << /Type /Metadata /Subtype /XML >> stream\n".to_vec();
    team.extend_from_slice(said.as_bytes());
    team.extend_from_slice(b"\nendstream endobj\ntrailer << >>\n%%EOF\n");
    let team_file = upload("team.pdf", team).await;
    let team = uid(&t.insert(&maker, "MediaAsset", asset("Team", team_file, "Owned", json!({}))).await["id"]);
    drain().await;
    ferrum_app_dam::maintenance_on(&k, tenant, Some(today)).await.unwrap();
    drain().await;
    let tm = t.get("MediaAsset", team).await;
    assert_eq!(
        (tm["file_people"].as_str(), tm["file_place"].as_str(), tm["file_usage_terms"].as_str()),
        (Some("Ana Rao, Pat Lee"), Some("Sydney"), Some("Web only")),
        "{tm:?}"
    );
    // Someone shown in a file comes up by their name in a personal-data request, as possibly theirs,
    // for a person to judge: a name alone never erases anything (FEO-016).
    let person = ferrum_kernel::privacy::Person { email: "pat.lee@example.test".into(), name: Some("pat  lee".into()), ..Default::default() };
    let asked = t.k.personal_data_of(&t.admin, &person).await.unwrap();
    assert!(asked["possibly"].as_array().unwrap().iter().any(|p| p["entity"] == json!("MediaAsset") && p["id"] == json!(team)), "{asked}");
    t.act(&maker, team, "submit_asset", Value::Null).await.unwrap();
    refused(t.act(&brand, team, "approve_asset", Value::Null).await, "invalid", "hold their releases");
    t.act(&brand, team, "reject_asset", json!({"note": "Releases first"})).await.unwrap();
    t.k.update(&maker, "MediaAsset", team, obj(json!({"people_released": true})), None).await.expect("releases held");
    t.act(&maker, team, "submit_asset", Value::Null).await.unwrap();
    t.act(&brand, team, "approve_asset", Value::Null).await.expect("approved once releases are held");
    t.act(&brand, team, "archive_asset", Value::Null).await.unwrap();

    // ───────────── previews ─────────────
    // Whoever sees an asset sees its file in the page, for the kinds a page shows by itself.
    let (file, ctype, headers) = preview(&k, tenant, Some(&maker), brief).await.expect("a PDF's preview");
    let (_, _, bytes) = t.k.read_file(&t.admin, file).await.unwrap();
    assert!(ctype == "application/pdf" && bytes.starts_with(b"%PDF"), "{ctype}");
    let header = |name: &str| headers.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str());
    assert_eq!(
        (header("content-disposition"), header("x-content-type-options"), header("cache-control")),
        (Some("inline; filename=\"brief.pdf\""), Some("nosniff"), Some("private, no-store"))
    );
    assert_eq!(preview(&k, tenant, Some(&maker), clip).await.expect("a video's preview").1, "video/mp4");
    refused(preview(&k, tenant, Some(&maker), spec).await, "not found", "a preview of a file of type application/vnd.oasis.opendocument.text");
    // Not to someone who does not see the asset, nor to nobody.
    refused(preview(&k, tenant, Some(&user), brief).await, "not found", "");
    assert!(matches!(preview(&k, tenant, None, brief).await, Err(Error::Unauthorized(_))));

    // ───────────── who sees and does what ─────────────
    let seen = t.k.list(&user, "MediaAsset", &ListQuery::default()).await.unwrap().rows;
    let mut titles: Vec<&str> = seen.iter().map(|a| a["title"].as_str().unwrap()).collect();
    titles.sort();
    assert_eq!(titles, ["Logo", "Press photo"], "an asset user sees approved assets only");
    refused(t.k.insert(&user, "MediaAsset", obj(asset("Mine", logo_file, "Owned", json!({})))).await, "forbidden", "");
    t.act(&brand, press, "archive_asset", Value::Null).await.unwrap();
    refused(t.k.insert(&user, "AssetUsage", obj(usage(press, "Web", today))).await, "invalid", "not approved for use");
    assert!(matches!(open(&k, tenant, &archived_link).await, Err(Error::NotFound(_))), "archived, its links give nothing");

    // ───────────── collections inside collections, and a vocabulary of tags ─────────────
    let campaigns = uid(&t.insert(&brand, "AssetCollection", json!({"collection_name": "Campaigns"})).await["id"]);
    t.k.update(&brand, "AssetCollection", collection, obj(json!({"parent": campaigns.to_string()})), None).await.expect("Launch 2026 sits in Campaigns");
    let print = uid(&t.insert(&brand, "AssetCollection", json!({"collection_name": "Print", "parent": collection.to_string()})).await["id"]);
    assert_eq!(t.get("AssetCollection", print).await["path"], format!("/{campaigns}/{collection}/{print}/"), "the ids from the top down");
    // A cycle and a ninth level are refused.
    refused(t.k.update(&brand, "AssetCollection", campaigns, obj(json!({"parent": print.to_string()})), None).await, "invalid", "make a cycle");
    let mut below = print;
    for level in 4..=8 {
        below = uid(&t.insert(&brand, "AssetCollection", json!({"collection_name": format!("Level {level}"), "parent": below.to_string()})).await["id"]);
    }
    refused(
        t.k.insert(&brand, "AssetCollection", obj(json!({"collection_name": "Level 9", "parent": below.to_string()}))).await,
        "invalid",
        "nest at most 8 deep",
    );
    // Everything below a collection is one filter.
    let print_file = upload("print.png", png(62)).await;
    let in_print = uid(&t.insert(&maker, "MediaAsset", asset("In print", print_file, "Owned", json!({"collection": print.to_string()}))).await["id"]);
    let tree = |ctx: Ctx, top: Uuid| {
        let k = k.clone();
        async move {
            let q = ListQuery {
                filters: ferrum_kernel::query::parse_filters(&json!([["collection_path", "like", format!("%/{top}/%")]])).unwrap(),
                ..Default::default()
            };
            k.list(&ctx, "MediaAsset", &q).await.unwrap().rows.iter().map(|r| uid(&r["id"])).collect::<Vec<_>>()
        }
    };
    let all = tree(brand.clone(), campaigns).await;
    assert!(all.contains(&logo) && all.contains(&in_print), "the assets of every level below");
    let theirs = tree(user.clone(), campaigns).await;
    assert!(theirs.contains(&logo) && !theirs.contains(&in_print), "a Media User sees the approved ones only");
    // Moving a collection moves what is below it.
    let archive = uid(&t.insert(&brand, "AssetCollection", json!({"collection_name": "Archive"})).await["id"]);
    t.k.update(&brand, "AssetCollection", collection, obj(json!({"parent": archive.to_string()})), None).await.expect("moved");
    assert_eq!(t.get("AssetCollection", print).await["path"], format!("/{archive}/{collection}/{print}/"));
    assert_eq!(t.get("MediaAsset", in_print).await["collection_path"], format!("/{archive}/{collection}/{print}/"));
    assert!(!tree(brand.clone(), campaigns).await.contains(&in_print) && tree(brand.clone(), archive).await.contains(&in_print));
    // A collection with something in it is not deleted.
    assert!(t.k.delete(&brand, "AssetCollection", print, None).await.is_err(), "it has an asset in it");
    // Tags: picked, found by a synonym, one spelling, renamed everywhere.
    refused(t.k.insert(&brand, "AssetTag", obj(json!({"tag_name": "Mark", "synonyms": "Wordmark"}))).await, "invalid", "is already the tag Logo");
    refused(t.k.insert(&maker, "AssetTag", obj(json!({"tag_name": "Mine"}))).await, "forbidden", "");
    let tagged: Vec<Uuid> =
        t.k.list(
            &brand,
            "MediaAsset",
            &ListQuery { filters: ferrum_kernel::query::parse_filters(&json!([["tag_list.tag", "=", logo_tag.to_string()]])).unwrap(), ..Default::default() },
        )
        .await
        .unwrap()
        .rows
        .iter()
        .map(|r| uid(&r["id"]))
        .collect();
    assert_eq!(tagged, vec![logo], "filtered by tag");
    t.k.update(&brand, "AssetTag", logo_tag, obj(json!({"tag_name": "Logomark", "synonyms": "logotype, wordmark, emblem"})), None).await.expect("renamed");
    assert_eq!(t.get("MediaAsset", logo).await["tags"], "Logomark, logotype, wordmark, emblem", "its text follows the tag");
    // Old free text becomes tags, once.
    let free_file = upload("free.png", png(63)).await;
    let free = uid(&t.insert(&maker, "MediaAsset", asset("Free text", free_file, "Owned", json!({}))).await["id"]);
    {
        let mut tx = k.db.tenant_tx(tenant).await.unwrap();
        sqlx::query("update e_media_asset set tags = 'alpha beta' where tenant_id = $1 and id = $2").bind(tenant).bind(free).execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
    }
    for _ in 0..2 {
        ferrum_app_dam::maintenance_on(&k, tenant, Some(today)).await.unwrap();
    }
    let made = t.get("MediaAsset", free).await;
    assert_eq!(made["tag_list"].as_array().map(Vec::len), Some(2), "two words, two rows, not more after the second run");
    let vocabulary = t.k.list(&brand, "AssetTag", &ListQuery { search: Some("alpha".into()), ..Default::default() }).await.unwrap().rows;
    assert_eq!(vocabulary.len(), 1);

    // ───────────── rights ending ─────────────
    let said = |record: Uuid, template: &'static str| {
        let k = k.clone();
        async move {
            let mut tx = k.db.tenant_tx(tenant).await.unwrap();
            let n: i64 = sqlx::query_scalar("select count(*) from message_send where tenant_id = $1 and record_id = $2 and template = $3")
                .bind(tenant)
                .bind(record)
                .bind(template)
                .fetch_one(&mut *tx)
                .await
                .unwrap();
            tx.commit().await.unwrap();
            n
        }
    };
    let owned = uid(&t.insert(&brand, "AssetCollection", json!({"collection_name": "Owned by brand", "owner": "brand@brand.test"})).await["id"]);
    let settings = uid(&t.insert(&t.admin, "DamSettings", json!({"reminder_days": 30})).await["id"]);
    refused(t.k.update(&maker, "DamSettings", settings, obj(json!({"reminder_days": 1})), None).await, "forbidden", "");
    let licensed_until = |title: &'static str, fill: u8, days: i64| {
        let (t, maker, brand, asset_json, upload) = (&t, &maker, &brand, asset(title, Uuid::nil(), "Licensed", json!({})), &upload);
        let last = (today + Duration::days(days)).to_string();
        let mut v = asset_json;
        async move {
            let file = upload(title_file(title), png(fill)).await;
            v["drive_file"] = json!(file.to_string());
            v["collection"] = json!(owned.to_string());
            v["licensor"] = json!("Pics Ltd");
            v["usage_expires_on"] = json!(last);
            let a = uid(&t.insert(maker, "MediaAsset", v).await["id"]);
            t.act(maker, a, "submit_asset", Value::Null).await.unwrap();
            t.act(brand, a, "approve_asset", Value::Null).await.unwrap();
            a
        }
    };
    let soon = licensed_until("Soon", 64, 20).await;
    assert_eq!(t.get("MediaAsset", soon).await["rights_contact"], "maker@brand.test", "whoever adds it is its contact");
    ferrum_app_dam::maintenance_on(&k, tenant, Some(today)).await.unwrap();
    assert_eq!(said(soon, "dam.rights_ending").await, 2, "its contact and its collection's owner");
    ferrum_app_dam::maintenance_on(&k, tenant, Some(today)).await.unwrap();
    assert_eq!(said(soon, "dam.rights_ending").await, 2, "once");
    // A new last day is reminded again.
    let moved = (today + Duration::days(25)).to_string();
    {
        let mut tx = k.db.tenant_tx(tenant).await.unwrap();
        sqlx::query("update e_media_asset set usage_expires_on = $3::date where tenant_id = $1 and id = $2")
            .bind(tenant)
            .bind(soon)
            .bind(&moved)
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    ferrum_app_dam::maintenance_on(&k, tenant, Some(today)).await.unwrap();
    assert_eq!(said(soon, "dam.rights_ending").await, 4, "a new last day, a new reminder");
    // Outside the window nobody is told; a longer window tells.
    let later = licensed_until("Later", 65, 40).await;
    ferrum_app_dam::maintenance_on(&k, tenant, Some(today)).await.unwrap();
    assert_eq!(said(later, "dam.rights_ending").await, 0);
    t.k.update(&t.admin, "DamSettings", settings, obj(json!({"reminder_days": 60})), None).await.unwrap();
    ferrum_app_dam::maintenance_on(&k, tenant, Some(today)).await.unwrap();
    assert_eq!(said(later, "dam.rights_ending").await, 2);
    // Zero switches the reminder off, not the expiry.
    t.k.update(&t.admin, "DamSettings", settings, obj(json!({"reminder_days": 0})), None).await.unwrap();
    let ten = licensed_until("Ten", 66, 10).await;
    ferrum_app_dam::maintenance_on(&k, tenant, Some(today)).await.unwrap();
    assert_eq!(said(ten, "dam.rights_ending").await, 0, "no reminder at 0 days");
    ferrum_app_dam::maintenance_on(&k, tenant, Some(today + Duration::days(11))).await.unwrap();
    assert_eq!(t.status(ten).await, "Expired");
    assert_eq!(said(ten, "dam.rights_expired").await, 2, "told it has expired");
    ferrum_app_dam::maintenance_on(&k, tenant, Some(today + Duration::days(12))).await.unwrap();
    assert_eq!(said(ten, "dam.rights_expired").await, 2, "once");
    // Nobody to tell: marked, and quiet.
    t.k.update(&t.admin, "DamSettings", settings, obj(json!({"reminder_days": 30})), None).await.unwrap();
    let lonely = licensed_until("Lonely", 67, 5).await;
    {
        let mut tx = k.db.tenant_tx(tenant).await.unwrap();
        sqlx::query("update e_media_asset set rights_contact = null, collection = null where tenant_id = $1 and id = $2")
            .bind(tenant)
            .bind(lonely)
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    ferrum_app_dam::maintenance_on(&k, tenant, Some(today)).await.unwrap();
    assert_eq!(said(lonely, "dam.rights_ending").await, 0);
    assert_eq!(t.get("MediaAsset", lonely).await["reminded_for"].as_str(), Some((today + Duration::days(5)).to_string().as_str()), "marked all the same");
    // Erasure reaches the contact: the manifest declares it.
    assert!(include_str!("../packages/dam/package.yaml").contains("match: rights_contact"), "personal data declared");

    // ───────────── a collection or a selection shared by one link ─────────────
    let shelf = uid(&t.insert(&brand, "AssetCollection", json!({"collection_name": "Shelf"})).await["id"]);
    let inner = uid(&t.insert(&brand, "AssetCollection", json!({"collection_name": "Shelf inside", "parent": shelf.to_string()})).await["id"]);
    let mut shelved = Vec::new();
    for (title, fill, coll, license) in [
        ("Shelf A", 71, shelf, "Owned"),
        ("Shelf B", 72, shelf, "Owned"),
        ("Shelf C", 73, inner, "Owned"),
        ("Shelf Editorial", 74, shelf, "Editorial Only"),
        ("Shelf Draft", 75, shelf, "Owned"),
    ] {
        let f = upload(Box::leak(format!("{title}.png").into_boxed_str()), png(fill)).await;
        let a = uid(&t.insert(&maker, "MediaAsset", asset(title, f, license, json!({"collection": coll.to_string()}))).await["id"]);
        if title != "Shelf Draft" {
            t.act(&maker, a, "submit_asset", Value::Null).await.unwrap();
            t.act(&brand, a, "approve_asset", Value::Null).await.unwrap();
        }
        shelved.push(a);
    }
    refused(
        t.k.run_action(&maker, "AssetCollection", shelf, "share_collection", json!({"recipient": "X", "channel": "Web", "expires_on": today.to_string()}))
            .await,
        "forbidden",
        "",
    );
    let shelf_args = |channel: &str, below: bool, downloads: i64| json!({"recipient": "Print shop", "channel": channel, "expires_on": (today + Duration::days(3)).to_string(), "max_downloads": downloads, "with_below": below});
    let made = t.k.run_action(&brand, "AssetCollection", shelf, "share_collection", shelf_args("Advertising", false, 3)).await.expect("shared");
    let shelf_link = made["link"].as_str().unwrap().to_string();
    assert!(shelf_link.contains("/dam/set/"), "{made}");
    let titles = set_titles(&k, tenant, &shelf_link).await;
    assert_eq!(titles, ["Shelf A", "Shelf B"], "approved, in its days, not editorial for advertising; not what is inside without with_below");
    let below =
        t.k.run_action(&brand, "AssetCollection", shelf, "share_collection", shelf_args("Web", true, 5)).await.unwrap()["link"].as_str().unwrap().to_string();
    assert_eq!(set_titles(&k, tenant, &below).await, ["Shelf A", "Shelf B", "Shelf C", "Shelf Editorial"], "with what is below, editorial for the web");
    // A collection that has no path yet gives nothing below it, never everything.
    let bare = uid(&t.insert(&brand, "AssetCollection", json!({"collection_name": "Pathless"})).await["id"]);
    {
        let mut tx = k.db.tenant_tx(tenant).await.unwrap();
        sqlx::query("update e_asset_collection set path = null where tenant_id = $1 and id = $2").bind(tenant).bind(bare).execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
    }
    let bare_link =
        t.k.run_action(&brand, "AssetCollection", bare, "share_collection", shelf_args("Web", true, 5)).await.unwrap()["link"].as_str().unwrap().to_string();
    assert!(set_titles(&k, tenant, &bare_link).await.is_empty(), "no path, nothing below it");
    // A download is counted and recorded once; an asset outside the set is not found.
    let a_id = shelved[0].to_string();
    let c_id = shelved[2].to_string();
    set_get(&k, tenant, &shelf_link, &format!("/{a_id}"), "").await.expect("downloaded");
    set_get(&k, tenant, &shelf_link, &format!("/{a_id}"), "").await.expect("downloaded again");
    let sh =
        t.k.list(
            &brand,
            "AssetShare",
            &ListQuery {
                filters: ferrum_kernel::query::parse_filters(&json!({"collection": shelf.to_string(), "max_downloads": 3})).unwrap(),
                ..Default::default()
            },
        )
        .await
        .unwrap()
        .rows;
    assert_eq!(sh[0]["downloads"], 2);
    let used =
        t.k.list(&brand, "AssetUsage", &ListQuery { filters: ferrum_kernel::query::parse_filters(&json!({"asset": a_id})).unwrap(), ..Default::default() })
            .await
            .unwrap()
            .rows;
    assert_eq!(used.iter().filter(|u| !u["share"].is_null()).count(), 1, "one use for the link, however many downloads");
    assert!(matches!(set_get(&k, tenant, &shelf_link, &format!("/{c_id}"), "").await, Err(Error::NotFound(_))), "another collection's asset");
    set_get(&k, tenant, &shelf_link, &format!("/{}", shelved[1]), "").await.expect("third download");
    assert!(matches!(set_get(&k, tenant, &shelf_link, &format!("/{a_id}"), "").await, Err(Error::NotFound(_))), "it stops at its downloads");
    // Sent back, it leaves the link at once.
    t.act(&brand, shelved[0], "archive_asset", Value::Null).await.unwrap();
    assert!(!set_titles(&k, tenant, &below).await.contains(&"Shelf A".to_string()));
    // A selection is fixed when shared.
    let one = t
        .act(
            &brand,
            shelved[1],
            "share_asset",
            json!({"recipient": "Agency", "channel": "Web", "expires_on": (today + Duration::days(3)).to_string(), "with": [shelved[2].to_string()]}),
        )
        .await
        .expect("a selection");
    let selection = one["link"].as_str().unwrap().to_string();
    assert_eq!(set_titles(&k, tenant, &selection).await, ["Shelf B", "Shelf C"]);
    refused(
        t.act(
            &brand,
            shelved[1],
            "share_asset",
            json!({"recipient": "Agency", "channel": "Web", "expires_on": (today + Duration::days(3)).to_string(), "with": [shelved[4].to_string()]}),
        )
        .await,
        "invalid",
        "is not approved",
    );
    let many: Vec<String> = (0..201).map(|_| Uuid::now_v7().to_string()).collect();
    refused(
        t.act(
            &brand,
            shelved[1],
            "share_asset",
            json!({"recipient": "Agency", "channel": "Web", "expires_on": (today + Duration::days(3)).to_string(), "with": many}),
        )
        .await,
        "invalid",
        "at most 200 items",
    );
    // Stopped, all of it gives nothing.
    let stopped = t
        .k
        .list(&brand, "AssetShare", &ListQuery { filters: ferrum_kernel::query::parse_filters(&json!({"recipient": "Agency"})).unwrap(), ..Default::default() })
        .await
        .unwrap()
        .rows;
    t.k.run_action(&brand, "AssetShare", uid(&stopped[0]["id"]), "revoke_share", Value::Null).await.expect("stopped");
    assert!(matches!(set_get(&k, tenant, &selection, "", "").await, Err(Error::NotFound(_))));
    assert!(matches!(set_get(&k, tenant, &selection, &format!("/{}", shelved[1]), "").await, Err(Error::NotFound(_))));
    // Two downloads at once never pass the limit: both wait on the link's row, held here, and exactly one is counted.
    let last_one =
        t.k.run_action(&brand, "AssetCollection", shelf, "share_collection", shelf_args("Web", true, 1)).await.unwrap()["link"].as_str().unwrap().to_string();
    let hash = {
        use sha2::{Digest, Sha256};
        hex::encode(Sha256::digest(last_one.rsplit('/').next().unwrap().as_bytes()))
    };
    let mut hold = k.db.tenant_tx(tenant).await.unwrap();
    sqlx::query("select id from e_asset_share where tenant_id = $1 and token_hash = $2 for update")
        .bind(tenant)
        .bind(&hash)
        .fetch_one(&mut *hold)
        .await
        .unwrap();
    let racers: Vec<_> = (0..2)
        .map(|_| {
            let (k, link, target) = (k.clone(), last_one.clone(), shelved[1]);
            tokio::spawn(async move { set_get(&k, tenant, &link, &format!("/{target}"), "").await.is_ok() })
        })
        .collect();
    loop {
        let waiting: i64 = sqlx::query_scalar("select count(*) from pg_stat_activity where wait_event_type = 'Lock' and datname = current_database()")
            .fetch_one(&mut *hold)
            .await
            .unwrap();
        if waiting >= 2 {
            break;
        }
        tokio::task::yield_now().await;
    }
    hold.commit().await.unwrap();
    let mut won = 0;
    for r in racers {
        won += usize::from(r.await.unwrap());
    }
    assert_eq!(won, 1, "one download left: exactly one succeeds");

    // ───────────── many assets from Drive files at once ─────────────
    let bulk = uid(&t.insert(&brand, "AssetCollection", json!({"collection_name": "Bulk"})).await["id"]);
    let add = |who: Ctx, params: Value| {
        let k = k.clone();
        async move { k.run_action(&who, "AssetCollection", bulk, "add_assets", params).await }
    };
    let mut bf = Vec::new();
    for (i, name) in ["bulk1.png", "bulk2.png", "bulk3.png", "bulk4.png", "bulk5.png", "bulk6.png", "bulk7.png"].into_iter().enumerate() {
        bf.push(upload(name, png(80 + i as u8)).await.to_string());
    }
    let done = add(maker.clone(), json!({"files": [bf[0], bf[1], bf[2]], "license": "Owned", "tags": ["Spring"]})).await.expect("added");
    assert_eq!((done["made"].as_array().unwrap().len(), done["refused"].as_array().unwrap().len()), (3, 0), "{done}");
    let titles: Vec<&str> = done["made"].as_array().unwrap().iter().map(|m| m["title"].as_str().unwrap()).collect();
    assert_eq!(titles, ["bulk1", "bulk2", "bulk3"], "titles from the file names");
    let first = t.get("MediaAsset", uid(&done["made"][0]["asset"])).await;
    assert_eq!(
        (first["collection"].as_str(), first["tags"].as_str(), first["license"].as_str()),
        (Some(bulk.to_string().as_str()), Some("Spring"), Some("Owned"))
    );
    // A row says more for its file.
    let special = add(
        maker.clone(),
        json!({"files": [bf[3]], "rows": [{"file": bf[3], "title": "Special", "license": "Licensed", "licensor": "Pics Ltd", "usage_expires_on": (today + Duration::days(90)).to_string()}]}),
    )
    .await
    .unwrap();
    let s4 = t.get("MediaAsset", uid(&special["made"][0]["asset"])).await;
    assert_eq!((s4["title"].as_str(), s4["license"].as_str(), s4["licensor"].as_str()), (Some("Special"), Some("Licensed"), Some("Pics Ltd")));
    // A refused file does not stop the others, and leaves nothing.
    let mixed = add(maker.clone(), json!({"files": [bf[4], bf[5], bf[6]], "rows": [{"file": bf[5], "license": "Licensed"}]})).await.unwrap();
    assert_eq!((mixed["made"].as_array().unwrap().len(), mixed["refused"].as_array().unwrap().len()), (2, 1), "{mixed}");
    assert!(mixed["refused"][0]["why"].as_str().unwrap().contains("licensor"), "the licence rule's words: {mixed}");
    // A repeat makes nothing twice; a row may allow it.
    let again = add(maker.clone(), json!({"files": [bf[0], bf[1], bf[2]]})).await.unwrap();
    assert_eq!((again["made"].as_array().unwrap().len(), again["refused"].as_array().unwrap().len()), (0, 3));
    assert!(again["refused"][0]["why"].as_str().unwrap().contains("already in the library"), "{again}");
    let allowed = add(maker.clone(), json!({"files": [bf[0]], "rows": [{"file": bf[0], "allow_duplicate": true}]})).await.unwrap();
    assert_eq!(allowed["made"].as_array().unwrap().len(), 1, "{allowed}");
    // Who may, and what is checked first.
    refused(add(user.clone(), json!({"files": [bf[0]]})).await, "forbidden", "");
    let hidden = uid(&k
        .run_action(
            &other,
            "DriveSpace",
            other_space_id,
            "upload",
            json!({"folder": other_root, "name": "bulkprivate.png", "content_base64": base64::engine::general_purpose::STANDARD.encode(png(88))}),
        )
        .await
        .unwrap()["id"])
    .to_string();
    let theirs = add(maker.clone(), json!({"files": [hidden]})).await.unwrap();
    assert!(theirs["refused"][0]["why"].as_str().unwrap().contains("you can open in Drive"), "{theirs}");
    let many: Vec<String> = (0..201).map(|_| Uuid::now_v7().to_string()).collect();
    refused(add(maker.clone(), json!({"files": many})).await, "invalid", "at most 200 items");
    refused(add(maker.clone(), json!({"files": [bf[0]], "tags": ["Nonesuch"]})).await, "invalid", "is not a tag");
    // A backlog of renditions drains in one round.
    let mut pictures = Vec::new();
    for i in 0..25u8 {
        let f = upload(Box::leak(format!("backlog{i}.jpg").into_boxed_str()), photo(64, 48, i)).await;
        pictures.push(uid(&t.insert(&maker, "MediaAsset", asset(&format!("Backlog {i}"), f, "Owned", json!({}))).await["id"]));
    }
    drain().await;
    ferrum_app_dam::maintenance_on(&k, tenant, Some(today)).await.unwrap();
    drain().await;
    for a in &pictures {
        assert!(!t.get("MediaAsset", *a).await["thumbnail"].is_null(), "every one of the 25 has its thumbnail after one round");
    }

    // ───────────── look-alikes ─────────────
    let scene = |w: u32, h: u32, quality: u8| {
        let mut out = Vec::new();
        image::DynamicImage::ImageRgb8(image::RgbImage::from_fn(w, h, |x, y| {
            let (nx, ny) = (f64::from(x) / f64::from(w), f64::from(y) / f64::from(h));
            let v = (128.0 + 100.0 * (7.0 * nx + 4.0 * ny).sin() * (3.0 * ny).cos()) as u8;
            image::Rgb([v, v, v])
        }))
        .write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality))
        .unwrap();
        out
    };
    let original_file = upload("scene.jpg", scene(1200, 600, 90)).await;
    let copy_file = upload("scene-small.jpg", scene(640, 320, 60)).await;
    let original = uid(&t.insert(&maker, "MediaAsset", asset("Scene", original_file, "Owned", json!({}))).await["id"]);
    let copy = uid(&t.insert(&maker, "MediaAsset", asset("Scene copy", copy_file, "Owned", json!({}))).await["id"]);
    drain().await;
    ferrum_app_dam::maintenance_on(&k, tenant, Some(today)).await.unwrap();
    drain().await;
    assert!(t.get("MediaAsset", original).await["phash"].as_i64().is_some(), "its hash comes with its thumbnail");
    let noted = t.get("MediaAsset", copy).await;
    assert_eq!(noted["similar_to"].as_str(), Some(original.to_string().as_str()), "a re-saved copy is noted as a look-alike: {noted:?}");
    let look_alikes = t.act(&brand, copy, "find_similar", Value::Null).await.unwrap();
    assert_eq!(look_alikes["assets"][0]["id"].as_str(), Some(original.to_string().as_str()), "{look_alikes}");
    assert!(look_alikes["assets"][0]["distance"].as_i64().unwrap() <= 4);
    // Only what the caller may read: a Media User sees approved assets only, and these are drafts.
    assert!(found(user.clone(), "Scene").await.is_empty(), "the pictures are drafts: not for a Media User");
    refused(t.act(&brand, copy, "find_similar", json!({"distance": 17})).await, "invalid", "0 to 16");
    // Assets from before get their hash from the thumbnail they have.
    {
        let mut tx = k.db.tenant_tx(tenant).await.unwrap();
        sqlx::query("update e_media_asset set phash = null where tenant_id = $1 and id = $2").bind(tenant).bind(original).execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
    }
    ferrum_app_dam::maintenance_on(&k, tenant, Some(today)).await.unwrap();
    assert!(t.get("MediaAsset", original).await["phash"].as_i64().is_some(), "caught up");

    // ───────────── an asset embargoed until its first day ─────────────
    let embargo_file = upload("embargo.png", png(90)).await;
    let embargoed = uid(&t
        .insert(&maker, "MediaAsset", asset("Embargoed", embargo_file, "Owned", json!({"usable_from": (today + Duration::days(5)).to_string()})))
        .await["id"]);
    t.act(&maker, embargoed, "submit_asset", Value::Null).await.unwrap();
    t.act(&brand, embargoed, "approve_asset", Value::Null).await.unwrap();
    let set_from = |days: i64| {
        let k = k.clone();
        async move {
            let mut tx = k.db.tenant_tx(tenant).await.unwrap();
            sqlx::query("update e_media_asset set usable_from = $3::date where tenant_id = $1 and id = $2")
                .bind(tenant)
                .bind(embargoed)
                .bind((today + Duration::days(days)).to_string())
                .execute(&mut *tx)
                .await
                .unwrap();
            tx.commit().await.unwrap();
        }
    };
    assert!(found(user.clone(), "Embargoed").await.is_empty(), "a Media User is not shown it before its day");
    assert_eq!(found(brand.clone(), "Embargoed").await, vec![embargoed], "a Brand Manager is");
    assert!(matches!(preview(&k, tenant, Some(&maker), embargoed).await, Err(Error::NotFound(_))), "not served before its day");
    preview(&k, tenant, Some(&brand), embargoed).await.expect("a Brand Manager is served it");
    refused(
        t.act(&brand, embargoed, "share_asset", share("Agency", "Web", today + Duration::days(7), None)).await,
        "invalid",
        "before the day the asset may first be used",
    );
    set_from(-1).await;
    assert_eq!(found(user.clone(), "Embargoed").await, vec![embargoed], "after its day a Media User finds it");
    // A picker lists through the same scope: the same one.
    let picked = t.k.list(&user, "MediaAsset", &ListQuery { search: Some("Embargoed".into()), ..Default::default() }).await.unwrap().rows;
    assert_eq!(picked.len(), 1, "offered in a picker after its day");
    preview(&k, tenant, Some(&maker), embargoed).await.expect("served after its day");
    let embargo_link =
        t.act(&brand, embargoed, "share_asset", share("Agency", "Web", today + Duration::days(7), None)).await.unwrap()["link"].as_str().unwrap().to_string();
    open(&k, tenant, &embargo_link).await.expect("a link works after its day");
    set_from(5).await;
    assert!(matches!(open(&k, tenant, &embargo_link).await, Err(Error::NotFound(_))), "before its day a link answers as an expired one does");
    set_from(-1).await;
    open(&k, tenant, &embargo_link).await.expect("and again once the day has come");
    // The same day decides for a collection's link: what is embargoed in it is listed only from its day.
    let nest = uid(&t.insert(&brand, "AssetCollection", json!({"collection_name": "Embargo shelf"})).await["id"]);
    {
        let mut tx = k.db.tenant_tx(tenant).await.unwrap();
        sqlx::query("update e_media_asset set collection = $3 where tenant_id = $1 and id = $2")
            .bind(tenant)
            .bind(embargoed)
            .bind(nest)
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    let nest_link =
        t.k.run_action(&brand, "AssetCollection", nest, "share_collection", shelf_args("Web", false, 5)).await.unwrap()["link"].as_str().unwrap().to_string();
    assert_eq!(set_titles(&k, tenant, &nest_link).await, ["Embargoed"], "from its day a collection's link lists it");
    set_from(5).await;
    assert!(set_titles(&k, tenant, &nest_link).await.is_empty(), "before its day a collection's link does not");
    set_from(-1).await;
    // An asset stored with no date, as a row from before the release: out of sight until the release's backfill has run.
    let old_file = upload("oldrow.png", png(91)).await;
    let old_row = uid(&t.insert(&maker, "MediaAsset", asset("Old row", old_file, "Owned", json!({}))).await["id"]);
    t.act(&maker, old_row, "submit_asset", Value::Null).await.unwrap();
    t.act(&brand, old_row, "approve_asset", Value::Null).await.unwrap();
    {
        let mut tx = k.db.tenant_tx(tenant).await.unwrap();
        sqlx::query("update e_media_asset set usable_from = null where tenant_id = $1 and id = $2").bind(tenant).bind(old_row).execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
    }
    assert!(found(user.clone(), "Old row").await.is_empty(), "a row with no date is not in the rule's range");
    // The upgrade's backfill, through the kernel's own function: until it completes, older assets are not in the rule's range.
    k.rerun_backfill(&t.admin, "dam", "asset_usable_from").await.ok();
    k.maintenance().await.unwrap();
    k.run_jobs_once(4).await.unwrap();
    assert_eq!(found(user.clone(), "Old row").await, vec![old_row], "visible once the backfill has run");
    assert!(t.get("MediaAsset", old_row).await["usable_from"].as_str().is_some());

    // ───────────── an asset on the web ─────────────
    let web_file = upload("web.png", png(92)).await;
    let web_asset = uid(&t.insert(&maker, "MediaAsset", asset("Web picture", web_file, "Owned", json!({"collection": null}))).await["id"]);
    assert!(t.act(&brand, web_asset, "publish_web", json!({"placement": "Home"})).await.is_err(), "only an approved asset goes on the web");
    t.act(&maker, web_asset, "submit_asset", Value::Null).await.unwrap();
    t.act(&brand, web_asset, "approve_asset", Value::Null).await.unwrap();
    refused(t.act(&user, web_asset, "publish_web", json!({"placement": "Home"})).await, "forbidden", "");
    refused(t.act(&brand, web_asset, "publish_web", json!({"placement": "  "})).await, "invalid", "says where it goes");
    let published = t.act(&brand, web_asset, "publish_web", json!({"placement": "Home page"})).await.expect("published");
    let usage = published["usage"].as_str().unwrap().to_string();
    assert_eq!(published["url"], format!("/api/site/brand/dam/w/{usage}"));
    let rec = t.get("AssetUsage", uid(&published["usage"])).await;
    assert_eq!((rec["channel"].as_str(), rec["web"].as_bool(), rec["url"].as_str()), (Some("Web"), Some(true), published["url"].as_str()));
    let again = t.act(&brand, web_asset, "publish_web", json!({"placement": "Home page"})).await.unwrap();
    assert_eq!(again["usage"], published["usage"], "the same placement gives the usage it has");
    let other = t.act(&brand, web_asset, "publish_web", json!({"placement": "Press page"})).await.unwrap();
    assert_ne!(other["usage"], published["usage"], "another placement is another address");
    // Anyone is served the version approved, for an hour, and each answer is counted for its day.
    let (served, headers) = web_get(&k, tenant, &usage).await.expect("served");
    let header = |name: &str| headers.iter().find(|(n, _)| n == name).map(|(_, v)| v.clone());
    assert_eq!(header("cache-control").as_deref(), Some("public, max-age=3600"));
    assert_eq!(header("x-content-type-options").as_deref(), Some("nosniff"));
    assert_ne!(served, Uuid::nil(), "the stored file");
    web_get(&k, tenant, &usage).await.expect("served again");
    let views = || {
        let k = k.clone();
        let usage: Uuid = usage.parse().unwrap();
        async move {
            let mut tx = k.db.tenant_tx(tenant).await.unwrap();
            let n: i64 = sqlx::query_scalar("select coalesce(sum(views), 0)::bigint from dam_web_view where tenant_id = $1 and usage_id = $2")
                .bind(tenant)
                .bind(usage)
                .fetch_one(&mut *tx)
                .await
                .unwrap();
            n
        }
    };
    assert_eq!(views().await, 2, "each answer is counted");
    // What is not a web usage, or not a usage, is an unknown address; so is a usage whose asset is outside its rights.
    let plain =
        t.insert(&user, "AssetUsage", json!({"asset": web_asset.to_string(), "channel": "Internal", "used_on": today.to_string(), "placement": "Deck"})).await;
    assert!(matches!(web_get(&k, tenant, plain["id"].as_str().unwrap()).await, Err(Error::NotFound(_))), "a usage not on the web");
    assert!(matches!(web_get(&k, tenant, &Uuid::now_v7().to_string()).await, Err(Error::NotFound(_))));
    assert!(matches!(web_get(&k, tenant, "not-an-id").await, Err(Error::NotFound(_))));
    assert_eq!(views().await, 2, "refusals are not views");
    {
        let mut tx = k.db.tenant_tx(tenant).await.unwrap();
        sqlx::query("update e_media_asset set usage_expires_on = $3::date where tenant_id = $1 and id = $2")
            .bind(tenant)
            .bind(web_asset)
            .bind((today - Duration::days(1)).to_string())
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    assert!(matches!(web_get(&k, tenant, &usage).await, Err(Error::NotFound(_))), "past its last day the address stops");
    {
        let mut tx = k.db.tenant_tx(tenant).await.unwrap();
        sqlx::query("update e_media_asset set usage_expires_on = null where tenant_id = $1 and id = $2")
            .bind(tenant)
            .bind(web_asset)
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    web_get(&k, tenant, &usage).await.expect("and again within its rights");
    // A new version of the file is not what was approved: the address serves nothing until it is approved again.
    let web_b64 = base64::engine::general_purpose::STANDARD.encode(png(98));
    k.run_action(&maker, "DriveSpace", space_id, "upload_version", json!({"file": web_file, "content_base64": web_b64})).await.expect("a new version");
    assert!(matches!(web_get(&k, tenant, &usage).await, Err(Error::NotFound(_))), "its file changed since it was approved: no address until it is again");
    t.act(&brand, web_asset, "archive_asset", Value::Null).await.unwrap();
    assert!(matches!(web_get(&k, tenant, &usage).await, Err(Error::NotFound(_))), "an archived asset is not served");
    // A file a page cannot show safely is not served at an address, whatever its asset's rights.
    let text_file = upload("notes.txt", b"plain words".to_vec()).await;
    let text = uid(&t.insert(&maker, "MediaAsset", asset("Notes", text_file, "Owned", json!({}))).await["id"]);
    t.act(&maker, text, "submit_asset", Value::Null).await.unwrap();
    t.act(&brand, text, "approve_asset", Value::Null).await.unwrap();
    let on_text = t.act(&brand, text, "publish_web", json!({"placement": "Notes page"})).await.unwrap();
    assert!(matches!(web_get(&k, tenant, on_text["usage"].as_str().unwrap()).await, Err(Error::NotFound(_))), "only kinds a page shows by itself");
    // Deleting the usage stops its address.
    let second_file = upload("web2.png", png(93)).await;
    let second = uid(&t.insert(&maker, "MediaAsset", asset("Web picture two", second_file, "Owned", json!({}))).await["id"]);
    t.act(&maker, second, "submit_asset", Value::Null).await.unwrap();
    t.act(&brand, second, "approve_asset", Value::Null).await.unwrap();
    let on = t.act(&brand, second, "publish_web", json!({"placement": "Landing"})).await.unwrap();
    web_get(&k, tenant, on["usage"].as_str().unwrap()).await.expect("served");
    t.k.delete(&brand, "AssetUsage", uid(&on["usage"]), None).await.expect("a Brand Manager removes a usage");
    assert!(matches!(web_get(&k, tenant, on["usage"].as_str().unwrap()).await, Err(Error::NotFound(_))), "a deleted usage stops its address");

    // ───────────── agencies and partners see only what names them ─────────────
    let agency = |email: &'static str| {
        let k = k.clone();
        let admin = t.admin.clone();
        async move {
            let id = k.create_user(&admin, email, email, None, &["Brand Partner".to_string()], false).await.expect("user");
            k.set_user_kind(&admin, id, "portal").await.expect("a portal person");
            let version = k.token_version(tenant, id).await.expect("token version");
            k.load_ctx(tenant, id, Some(version), "it".into()).await.expect("ctx")
        }
    };
    let (ann, bea) = (agency("ann@agency.test").await, agency("bea@agency.test").await);
    let mut shelves = Vec::new();
    for (name, partner) in [("Ann's shelf", "ann@agency.test"), ("Bea's shelf", "bea@agency.test")] {
        let c = uid(&t
            .insert(&brand, "AssetCollection", json!({"collection_name": name, "owner": "brand@brand.test", "partners": [{"email": partner}]}))
            .await["id"]);
        let mut made = Vec::new();
        for (state, fill) in [("Approved", 94u8 + shelves.len() as u8 * 2), ("Draft", 95 + shelves.len() as u8 * 2)] {
            let file = upload(Box::leak(format!("{name}-{state}.png").into_boxed_str()), png(fill)).await;
            let a = uid(&t.insert(&maker, "MediaAsset", asset(&format!("{name} {state}"), file, "Owned", json!({"collection": c.to_string()}))).await["id"]);
            if state == "Approved" {
                t.act(&maker, a, "submit_asset", Value::Null).await.unwrap();
                t.act(&brand, a, "approve_asset", Value::Null).await.unwrap();
            }
            made.push(a);
        }
        shelves.push((c, made));
    }
    let titles = |ctx: Ctx, entity: &'static str| {
        let k = k.clone();
        async move {
            let rows = k.list(&ctx, entity, &ListQuery::default()).await.expect("listed").rows;
            rows.into_iter().map(|r| r.get("title").or(r.get("collection_name")).and_then(Value::as_str).unwrap_or("").to_string()).collect::<Vec<_>>()
        }
    };
    assert_eq!(titles(ann.clone(), "MediaAsset").await, ["Ann's shelf Approved"], "approved assets of the collections that name her, and no more");
    assert_eq!(titles(bea.clone(), "MediaAsset").await, ["Bea's shelf Approved"], "two partners are isolated");
    assert_eq!(titles(ann.clone(), "AssetCollection").await, ["Ann's shelf"]);
    assert!(t.k.get(&ann, "MediaAsset", shelves[1].1[0], false).await.is_err(), "not another partner's asset by its id");
    assert!(t.k.get(&ann, "MediaAsset", shelves[0].1[1], false).await.is_err(), "not a draft of her own collection");
    let seen = t.k.get(&ann, "MediaAsset", shelves[0].1[0], false).await.expect("hers");
    for hidden in ["rights_contact", "approved_by", "review_note", "file_people"] {
        assert!(seen.get(hidden).is_none_or(Value::is_null), "a partner is not told {hidden}: {seen:?}");
    }
    let shelf_seen = t.k.get(&ann, "AssetCollection", shelves[0].0, false).await.expect("her collection");
    assert!(
        shelf_seen.get("owner").is_none_or(Value::is_null) && shelf_seen.get("partners").is_none_or(Value::is_null),
        "nor who keeps it or who else is a partner: {shelf_seen:?}"
    );
    assert!(t.k.update(&ann, "MediaAsset", shelves[0].1[0], obj(json!({"title": "Mine"})), None).await.is_err(), "a partner only reads");
    // The people who work with assets still see who approved one.
    assert!(t.k.get(&user, "MediaAsset", shelves[0].1[0], false).await.unwrap()["approved_by"].as_str().is_some(), "a Media User sees who approved it");
    assert!(t.k.get(&maker, "MediaAsset", shelves[0].1[0], false).await.unwrap()["rights_contact"].as_str().is_some());

    // ───────────── the usage dashboard (S8-A-DAM) ─────────────
    // Studio arrives after the app, and the app's cards, charts and dashboard arrive with it, as standard items. A bad item
    // would fail this install with the item named.
    k.install_packages(tenant, &["studio".into()]).await.expect("Studio arrives, and the dashboard with it");
    let studio_brand = t.user("studio-brand@brand.test", &["Brand Manager", "Studio User"]).await;
    let studio_user = t.user("studio-user@brand.test", &["Media User", "Studio User"]).await;
    let studio_none = t.user("studio-none@brand.test", &["Studio User"]).await;
    let listed = ferrum_studio::builder::list(&k, &studio_brand, "Dashboard", None, None, Some("dam")).await.unwrap();
    assert_eq!(listed["rows"].as_array().map(Vec::len), Some(1), "the package's dashboard is found by its package: {listed}");
    let board = uid(&listed["rows"][0]["id"]);
    let read_board = |ctx: Ctx| {
        let k = k.clone();
        async move {
            let r = ferrum_studio::builder::dashboard_read(&k, &ctx, board, &serde_json::Map::new(), true).await?;
            Ok::<_, Error>(
                r["items"].as_array().unwrap().iter().map(|i| (i["i"].as_str().unwrap().to_string(), i["widget"].clone())).collect::<HashMap<String, Value>>(),
            )
        }
    };
    let figure = |sql: &'static str| {
        let k = k.clone();
        async move {
            let mut tx = k.db.tenant_tx(tenant).await.unwrap();
            let n: i64 = sqlx::query_scalar(sql).bind(tenant).fetch_one(&mut *tx).await.unwrap();
            n
        }
    };
    let dec = |v: &Value| -> rust_decimal::Decimal {
        v.as_str().map(|s| s.parse().unwrap()).or_else(|| v.as_i64().map(rust_decimal::Decimal::from)).unwrap_or_else(|| panic!("a figure, not {v}"))
    };
    const DAY: &str = "(now() at time zone 'UTC')::date";
    let seen = read_board(studio_brand.clone()).await.expect("a Brand Manager opens it");
    let expect = [
        ("downloads", "select coalesce(sum(downloads), 0)::bigint from e_asset_share where tenant_id = $1".to_string()),
        (
            "links",
            format!("select count(*) from e_asset_share where tenant_id = $1 and not coalesce(revoked, false) and expires_on between {DAY} and {DAY} + 1826"),
        ),
        ("usages", format!("select count(*) from e_asset_usage where tenant_id = $1 and date_trunc('month', used_on) = date_trunc('month', {DAY})")),
        ("web", "select count(*) from e_asset_usage where tenant_id = $1 and coalesce(web, false)".to_string()),
        (
            "ending",
            format!("select count(*) from e_media_asset where tenant_id = $1 and status = 'Approved' and usage_expires_on between {DAY} and {DAY} + 30"),
        ),
    ];
    for (i, sql) in expect {
        let sql: &'static str = Box::leak(sql.into_boxed_str());
        let want = figure(sql).await;
        assert!(want > 0 || i == "ending", "the scenario made {i} to count");
        assert_eq!(dec(&seen[i]["value"]), rust_decimal::Decimal::from(want), "{i}: the exact figure, {:?}", seen.get(i));
    }
    for chart in ["by_channel", "by_month", "by_recipient", "rights_by_month"] {
        assert!(seen.contains_key(chart), "{chart} is on the dashboard of someone who reads those records");
    }
    // A Media User reads only their own usages and no links at all: those widgets are left out, never shown as zero.
    // (The web picture was archived above, so a fresh approved asset is the one they use.)
    let deck_file = upload("deck.png", png(249)).await;
    let deck_asset = uid(&t.insert(&maker, "MediaAsset", asset("Deck picture", deck_file, "Owned", json!({"collection": null}))).await["id"]);
    t.act(&maker, deck_asset, "submit_asset", Value::Null).await.unwrap();
    t.act(&brand, deck_asset, "approve_asset", Value::Null).await.unwrap();
    t.insert(&studio_user, "AssetUsage", json!({"asset": deck_asset.to_string(), "channel": "Internal", "used_on": today.to_string(), "placement": "Deck"}))
        .await;
    let mine = read_board(studio_user.clone()).await.expect("a Media User opens it");
    for gone in ["downloads", "links", "by_recipient"] {
        assert!(!mine.contains_key(gone), "{gone}: a Media User may not read shared links: {mine:?}");
    }
    assert_eq!(dec(&mine["usages"]["value"]), rust_decimal::Decimal::from(1), "only their own usages");
    assert_eq!(dec(&mine["web"]["value"]), rust_decimal::Decimal::from(0), "and none of theirs is on the web");
    // Not shared with someone who holds none of its roles: its existence is not told.
    let e = ferrum_studio::builder::dashboard_read(&k, &studio_none, board, &serde_json::Map::new(), false).await.expect_err("not shared");
    assert_eq!(e.code(), "not_found");

    // ───────────── the upkeep's day is the workspace's ─────────────
    // No clock is set: the workspace moves to a zone whose day is not UTC's now (Pago Pago before 10:00 UTC, Kiritimati
    // after, as the platform's own suites do). A licence whose last day was yesterday there runs out; one whose last day
    // is today there does not.
    use chrono::Timelike;
    let zone = if Utc::now().hour() < 10 { "Pacific/Pago_Pago" } else { "Pacific/Kiritimati" };
    k.update_tenant_settings(&t.admin, &obj(json!({"timezone": zone}))).await.expect("the workspace's zone");
    let today = k.load_ctx(tenant, t.admin.user, None, "it".into()).await.expect("ctx").today();
    assert_ne!(today, Utc::now().date_naive(), "{zone}'s day is not UTC's");
    let mut licensed = Vec::new();
    for (title, fill) in [("Ran out", 5), ("Last day", 6)] {
        let file = upload(if fill == 5 { "out.png" } else { "last.png" }, png(fill)).await;
        let until = json!({"licensor": "Pics Ltd", "usage_expires_on": (today + Duration::days(5)).to_string()});
        let a = uid(&t.insert(&maker, "MediaAsset", asset(title, file, "Licensed", until)).await["id"]);
        t.act(&maker, a, "submit_asset", Value::Null).await.unwrap();
        t.act(&brand, a, "approve_asset", Value::Null).await.unwrap();
        licensed.push(a);
    }
    let mut tx = k.db.tenant_tx(tenant).await.unwrap();
    for (a, last) in licensed.iter().zip([today - Duration::days(1), today]) {
        sqlx::query("update e_media_asset set usage_expires_on = $3 where tenant_id = $1 and id = $2")
            .bind(tenant)
            .bind(a)
            .bind(last)
            .execute(&mut *tx)
            .await
            .unwrap();
    }
    tx.commit().await.unwrap();
    ferrum_app_dam::maintenance(&k, tenant).await.unwrap();
    assert_eq!((t.status(licensed[0]).await, t.status(licensed[1]).await), ("Expired".into(), "Approved".into()), "on the workspace's day");
}

fn title_file(title: &str) -> &'static str {
    match title {
        "Soon" => "soon.png",
        "Later" => "later.png",
        "Ten" => "ten.png",
        _ => "lonely.png",
    }
}

/// A PDF of one page, `w` by `h` points, filled blue; its cross-reference worked out.
fn one_page_pdf(w: u32, h: u32) -> Vec<u8> {
    let content = format!("0 0 1 rg 0 0 {w} {h} re f");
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

/// What opens the test's vault: the database password of `url`, with Argon2id kept cheap for tests.
fn opener(url: &str) -> ferrum_kernel::vault::Opener {
    ferrum_kernel::vault::Opener {
        database_url: url.to_string(),
        file: "/nonexistent/root.key".into(),
        kdf: ferrum_kernel::vault::Kdf { m_kib: 64, t: 1, p: 1 },
        ..Default::default()
    }
}

/// A PDF of one page with these words on it, set in a standard font; its cross-reference worked out.
fn text_pdf(words: &str) -> Vec<u8> {
    let content = format!("BT /F1 24 Tf 50 700 Td ({words}) Tj ET");
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_string(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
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

/// An installation without the operator's helper sandbox: Drive makes no pictures and says so; what DAM reads itself is still filled.
async fn without_the_helper_sandbox() {
    let url = std::env::var("FERRUM_DAM_TEST_DATABASE_URL").unwrap_or_else(|_| "postgres://ferrum:ferrum@localhost:5432/ferrum_dam_test".into());
    let db = Db::connect(DbConfig { url: url.clone(), max_connections: 8, ..Default::default() }).await.expect("connect");
    sqlx::raw_sql("drop schema if exists vault cascade; drop schema if exists public cascade; create schema public;").execute(&db.pool).await.expect("reset");
    ferrum_kernel::vault::open(&db, opener(&url), false).await.expect("the vault");
    let mut packages = ferrum_domain::packages().expect("platform packages");
    packages.extend(ferrum_app_drive::packages().expect("Drive's packages"));
    packages.extend(ferrum_app_dam::packages().expect("app packages"));
    let catalog = Catalog::from_packages(packages).expect("catalog");
    let mut hooks = HookRegistry::default();
    ferrum_domain::register(&mut hooks);
    let drive_packages: Vec<String> = ferrum_app_drive::packages().unwrap().iter().map(|p| p.name().to_string()).collect();
    hooks.app("drive", &drive_packages, ferrum_app_drive::register);
    hooks.own("drive", &drive_packages);
    let dam_packages: Vec<String> = ferrum_app_dam::packages().unwrap().iter().map(|p| p.name().to_string()).collect();
    hooks.app("dam", &dam_packages, ferrum_app_dam::register);
    hooks.own("dam", &dam_packages);
    // The default settings: no helper sandbox.
    let k = Kernel::boot(db, catalog, hooks, KernelSettings::default(), None).await.expect("boot");
    k.set_file_store(Arc::new(MemFiles::default()));
    ferrum_domain::maintenance(&k).await.expect("partitions");
    let tenant = k
        .create_tenant(NewTenant {
            slug: "brand".into(),
            name: "Brand Co".into(),
            admin_email: "admin@brand.test".into(),
            admin_password: "Correct-Horse-9".into(),
            admin_name: None,
            packages: vec!["dam".into()],
            settings: Some(json!({"timezone": "UTC"})),
        })
        .await
        .expect("tenant");
    let session = k.login("brand", "admin@brand.test", "Correct-Horse-9").await.expect("login");
    let admin = k.load_ctx(tenant, session.user, Some(session.token_version), "it".into()).await.expect("ctx");
    let t = T { k: k.clone(), tenant, admin };
    t.insert(&t.admin, "DriveSettings", json!({"max_upload_mb": 2, "user_quota_mb": 100, "team_quota_mb": 1000, "trash_days": 30, "max_versions": 5})).await;
    let maker = t.user("maker@brand.test", &["Media Contributor", "Drive User"]).await;
    let space = t.insert(&maker, "DriveSpace", json!({})).await;
    let b64 = base64::engine::general_purpose::STANDARD.encode(photo(64, 48, 9));
    let file = uid(&k
        .run_action(&maker, "DriveSpace", uid(&space["id"]), "upload", json!({"folder": space["root_folder"], "name": "plain.jpg", "content_base64": b64}))
        .await
        .expect("uploaded")["id"]);
    let made = uid(&t.insert(&maker, "MediaAsset", json!({"title": "Plain", "drive_file": file.to_string(), "license": "Owned"})).await["id"]);
    ferrum_app_dam::maintenance_on(&k, tenant, Some(Utc::now().date_naive())).await.unwrap();
    loop {
        let jobs = k.run_jobs_once(8).await.unwrap();
        let events = k.dispatch_outbox_once().await.unwrap();
        if jobs == 0 && events == 0 {
            break;
        }
    }
    let a = t.get("MediaAsset", made).await;
    assert!(a["thumbnail"].is_null(), "no helper, no picture: {a:?}");
    assert_eq!(
        a["rendition_note"].as_str(),
        Some("Its thumbnail was not made: file helpers are not configured on this installation"),
        "the asset says why: {a:?}"
    );
    assert_eq!(a["taken"].as_str(), Some("2026-05-01 10:30:00"), "what its file says is still read here");
    assert!(a["width"].as_i64().is_some() && a["height"].as_i64().is_some(), "and its size, from its header: {a:?}");
}
