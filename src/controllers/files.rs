use std::path::{Path as FsPath, PathBuf};

use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Multipart, Path, State};
use axum::http::{header, StatusCode};
use axum::routing::{get, post};
use loco_rs::prelude::*;
use sea_orm::{ConnectionTrait, DbBackend, Statement, Value};
use serde_json::json;
use uuid::Uuid;

use sha2::{Digest, Sha256};

use crate::{
    authz,
    doctype::{DocTypeRegistry, Document},
    document_service,
    permissions::UserContext,
    shared,
    turso_db::TursoDb,
};

use super::resource::engine_error;

const MAX_UPLOAD: usize = 64 * 1024 * 1024;

fn bad(message: impl Into<String>) -> Error {
    Error::BadRequest(message.into())
}

fn forbidden(reason: impl Into<String>) -> Error {
    Error::CustomError(
        StatusCode::FORBIDDEN,
        loco_rs::controller::ErrorDetail::with_reason(reason.into()),
    )
}

fn not_found(reason: impl Into<String>) -> Error {
    Error::CustomError(
        StatusCode::NOT_FOUND,
        loco_rs::controller::ErrorDetail::with_reason(reason.into()),
    )
}

/// Blob root derived from DOKTYPE_DB so `data/doktype.db` maps to `data/files` and
/// `data/private/files`, matching Frappe's sites/<site>/public/files layout.
fn data_root(ctx: &AppContext) -> PathBuf {
    let db = shared::turso_db(ctx)
        .map(|db| db.path())
        .unwrap_or_default();
    if db == ":memory:" || db.is_empty() {
        return PathBuf::from("data");
    }
    match FsPath::new(&db).parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => PathBuf::from("data"),
    }
}

fn public_dir(ctx: &AppContext) -> PathBuf {
    data_root(ctx).join("files")
}

fn private_dir(ctx: &AppContext) -> PathBuf {
    data_root(ctx).join("private").join("files")
}

/// Only a short alphanumeric extension is trusted; everything else is "bin".
fn extension(name: &str) -> String {
    match name.rsplit_once('.') {
        Some((_, ext))
            if !ext.is_empty()
                && ext.len() <= 10
                && ext.chars().all(|c| c.is_ascii_alphanumeric()) =>
        {
            ext.to_ascii_lowercase()
        }
        _ => "bin".to_string(),
    }
}

fn sanitize_download_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| match c {
            '"' | '\\' | '\r' | '\n' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        "download".to_string()
    } else {
        cleaned.chars().take(180).collect()
    }
}

/// Resolves a stored blob name from a public/private URL, rejecting traversal.
fn blob_path_from_url(ctx: &AppContext, url: &str) -> Option<PathBuf> {
    let (base, rest) = if let Some(rest) = url.strip_prefix("/private/files/") {
        (private_dir(ctx), rest)
    } else {
        let rest = url.strip_prefix("/files/")?;
        (public_dir(ctx), rest)
    };
    if rest.is_empty() || rest.contains('/') || rest.contains('\\') || rest.contains("..") {
        return None;
    }
    Some(base.join(rest))
}

struct StoredFile {
    file_name: String,
    file_url: String,
    is_private: bool,
    owner: String,
    attached_to_doctype: String,
    attached_to_name: String,
}

async fn lookup(db: &TursoDb, url: &str) -> Result<Option<StoredFile>> {
    let row = db
        .connection()
        .query_one_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "SELECT \"file_name\", \"file_url\", \"owner\", \"is_private\", \"attached_to_doctype\", \"attached_to_name\" \
             FROM \"tabFile\" WHERE \"file_url\" = ? LIMIT 1",
            [Value::String(Some(url.to_string()))],
        ))
        .await
        .map_err(|err| Error::Message(format!("file lookup: {err}")))?;
    let Some(row) = row else { return Ok(None) };
    let text = |col: &str| {
        row.try_get::<Option<String>>("", col)
            .ok()
            .flatten()
            .unwrap_or_default()
    };
    let private = match row.try_get::<Option<i64>>("", "is_private") {
        Ok(Some(v)) => v != 0,
        _ => false,
    };
    Ok(Some(StoredFile {
        file_name: text("file_name"),
        file_url: text("file_url"),
        is_private: private,
        owner: text("owner"),
        attached_to_doctype: text("attached_to_doctype"),
        attached_to_name: text("attached_to_name"),
    }))
}

async fn file_response(path: PathBuf, download_name: &str) -> Result<Response> {
    let bytes = match tokio::fs::read(&path).await {
        Ok(bytes) => bytes,
        Err(err) => {
            tracing::warn!(path = %path.display(), "stored file unreadable: {err}");
            return Err(not_found("File is no longer on disk"));
        }
    };
    let mime = mime_guess::from_path(&path).first_or_octet_stream();
    let disposition = format!(
        "inline; filename=\"{}\"",
        sanitize_download_name(download_name)
    );
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, mime.as_ref())
        .header(header::CONTENT_DISPOSITION, disposition)
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(header::CACHE_CONTROL, "private, max-age=300")
        .body(Body::from(bytes))
        .map_err(|err| Error::Message(err.to_string()))
}

async fn serve_public(State(ctx): State<AppContext>, Path(name): Path<String>) -> Result<Response> {
    let db = shared::turso_db(&ctx)?;
    let url = format!("/files/{name}");
    match lookup(&db, &url).await? {
        Some(row) => {
            if row.is_private {
                return Err(not_found("File not found"));
            }
            let path = blob_path_from_url(&ctx, &row.file_url)
                .ok_or_else(|| not_found("File not found"))?;
            file_response(path, &row.file_name).await
        }
        None => {
            // Static fallback (generated thumbnails have no File row).
            if name.contains('/') || name.contains('\\') || name.contains("..") {
                return Err(not_found("File not found"));
            }
            let path = public_dir(&ctx).join(&name);
            if tokio::fs::metadata(&path).await.is_err() {
                return Err(not_found("File not found"));
            }
            file_response(path, &name).await
        }
    }
}

async fn serve_private(
    State(ctx): State<AppContext>,
    auth: authz::Authenticated,
    Path(name): Path<String>,
) -> Result<Response> {
    let user = authz::user_context(&ctx, &auth).await?;
    let db = shared::turso_db(&ctx)?;
    let registry = shared::registry(&ctx)?;
    let url = format!("/private/files/{name}");
    let row = match lookup(&db, &url).await? {
        Some(row) => row,
        None => {
            // Static fallback for generated thumbnails (authenticated
            // route: any signed-in user may fetch private thumbnails).
            if name.contains('/') || name.contains('\\') || name.contains("..") {
                return Err(not_found("File not found"));
            }
            let path = private_dir(&ctx).join(&name);
            if tokio::fs::metadata(&path).await.is_err() {
                return Err(not_found("File not found"));
            }
            return file_response(path, &name).await;
        }
    };
    if !row.is_private {
        return Err(not_found("File not found"));
    }

    // Owner and admin can always read; otherwise the linked document decides,
    // mirroring Frappe's "attach what you can see" rule.
    let mut allowed = user.is_admin || row.owner.eq_ignore_ascii_case(&user.email);
    if !allowed && !row.attached_to_doctype.is_empty() && !row.attached_to_name.is_empty() {
        allowed = document_service::get(
            db.connection(),
            &registry,
            &row.attached_to_doctype,
            &row.attached_to_name,
            &user,
        )
        .await
        .is_ok();
    }
    if !allowed {
        return Err(forbidden("Not permitted to read this file"));
    }
    let path =
        blob_path_from_url(&ctx, &row.file_url).ok_or_else(|| not_found("File not found"))?;
    file_response(path, &row.file_name).await
}

/// Content dedup hash (Frappe uses MD5; SHA-256 here — the hash only
/// needs to be stable within one doktype database).
fn content_hash(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn is_image_bytes(bytes: &[u8]) -> bool {
    (bytes.len() >= 8 && &bytes[..8] == b"\x89PNG\r\n\x1a\n")
        || (bytes.len() >= 3 && &bytes[..3] == b"\xff\xd8\xff")
        || (bytes.len() >= 6 && (&bytes[..6] == b"GIF87a" || &bytes[..6] == b"GIF89a"))
        || (bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP")
}

fn make_thumbnail_png(bytes: &[u8]) -> Option<Vec<u8>> {
    let img = image::load_from_memory(bytes).ok()?;
    let thumb = img.thumbnail(300, 300);
    let mut buf = Vec::new();
    let mut cursor = std::io::Cursor::new(&mut buf);
    thumb.write_to(&mut cursor, image::ImageFormat::Png).ok()?;
    Some(buf)
}

async fn generate_thumbnail(
    dir: &FsPath,
    stored: &str,
    bytes: &[u8],
    is_private: bool,
) -> Option<String> {
    if !is_image_bytes(bytes) {
        return None;
    }
    let owned = bytes.to_vec();
    let png = tokio::task::spawn_blocking(move || make_thumbnail_png(&owned))
        .await
        .ok()
        .flatten()?;
    let stem = stored.rsplit_once('.').map(|(s, _)| s).unwrap_or(stored);
    let tname = format!("{stem}_small.png");
    tokio::fs::write(dir.join(&tname), png).await.ok()?;
    Some(if is_private {
        format!("/private/files/{tname}")
    } else {
        format!("/files/{tname}")
    })
}

/// Frappe `validate_duplicate_entry`: reuse an existing blob with the
/// same content hash (same privacy class; scoped to the same attachment
/// target when attached) instead of storing a second copy.
async fn find_duplicate(
    ctx: &AppContext,
    db: &TursoDb,
    registry: &DocTypeRegistry,
    hash: &str,
    is_private: bool,
    attached_doctype: &str,
    attached_name: &str,
) -> Option<(String, Option<String>)> {
    if !registry.contains("File") {
        return None;
    }
    let admin = UserContext {
        email: "Administrator".to_string(),
        roles: Vec::new(),
        is_admin: true,
    };
    let mut filters = vec![
        json!(["content_hash", "=", hash]),
        json!(["is_private", "=", if is_private { 1 } else { 0 }]),
    ];
    if !attached_doctype.is_empty() && !attached_name.is_empty() {
        filters.push(json!(["attached_to_doctype", "=", attached_doctype]));
        filters.push(json!(["attached_to_name", "=", attached_name]));
    }
    let options = document_service::ListOptions {
        fields: vec!["file_url".to_string(), "thumbnail_url".to_string()],
        filters: serde_json::Value::Array(filters),
        limit: 5,
        ..Default::default()
    };
    let (rows, _) = document_service::list(db.connection(), registry, "File", &admin, &options)
        .await
        .ok()?;
    for row in &rows {
        let Some(url) = row.get("file_url").and_then(serde_json::Value::as_str) else {
            continue;
        };
        let Some(path) = blob_path_from_url(ctx, url) else {
            continue;
        };
        if tokio::fs::metadata(&path).await.is_ok() {
            let thumb = row
                .get("thumbnail_url")
                .and_then(serde_json::Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            return Some((url.to_string(), thumb));
        }
    }
    None
}

struct ParsedUpload {
    display_name: String,
    bytes: Vec<u8>,
    is_private: bool,
    attached_to_doctype: String,
    attached_to_name: String,
    folder: String,
}

/// Folder paths are '/'-joined names ('Home/Attachments'); empty segments
/// and dot segments are dropped, anything unusable falls back to Home.
fn sanitize_folder(raw: &str) -> String {
    let segments: Vec<&str> = raw
        .split('/')
        .map(|s| s.trim())
        .filter(|s| !s.is_empty() && *s != "." && *s != "..")
        .collect();
    if segments.is_empty() {
        "Home".to_string()
    } else {
        segments.join("/")
    }
}

fn parse_flag(raw: &str) -> bool {
    matches!(raw.trim(), "1" | "true" | "True" | "yes" | "on")
}

async fn upload(
    State(ctx): State<AppContext>,
    auth: authz::Authenticated,
    multipart: Multipart,
) -> Result<Response> {
    let user = authz::user_context(&ctx, &auth).await?;
    let db = shared::turso_db(&ctx)?;
    let registry = shared::registry(&ctx)?;

    let parsed = read_multipart(multipart).await?;
    if parsed.bytes.len() > MAX_UPLOAD {
        return Err(bad(format!(
            "File is too large (limit {} MB)",
            MAX_UPLOAD / (1024 * 1024)
        )));
    }

    // Attaching to a document requires read access to that document.
    if !parsed.attached_to_doctype.is_empty() && !parsed.attached_to_name.is_empty() {
        document_service::get(
            db.connection(),
            &registry,
            &parsed.attached_to_doctype,
            &parsed.attached_to_name,
            &user,
        )
        .await
        .map_err(|_| forbidden("Not permitted to attach files to this document"))?;
    }

    let hash = content_hash(&parsed.bytes);
    let duplicate = find_duplicate(
        &ctx,
        &db,
        &registry,
        &hash,
        parsed.is_private,
        &parsed.attached_to_doctype,
        &parsed.attached_to_name,
    )
    .await;
    let mut wrote_path: Option<PathBuf> = None;
    let (file_url, thumbnail_url) = if let Some((url, thumb)) = duplicate {
        (url, thumb)
    } else {
        let ext = extension(&parsed.display_name);
        let stored = format!("{}.{}", Uuid::new_v4().simple(), ext);
        let dir = if parsed.is_private {
            private_dir(&ctx)
        } else {
            public_dir(&ctx)
        };
        tokio::fs::create_dir_all(&dir)
            .await
            .map_err(|err| Error::Message(format!("create files dir: {err}")))?;
        let path = dir.join(&stored);
        tokio::fs::write(&path, &parsed.bytes)
            .await
            .map_err(|err| Error::Message(format!("write uploaded file: {err}")))?;
        wrote_path = Some(path.clone());
        let thumb = generate_thumbnail(&dir, &stored, &parsed.bytes, parsed.is_private).await;
        let url = if parsed.is_private {
            format!("/private/files/{stored}")
        } else {
            format!("/files/{stored}")
        };
        (url, thumb)
    };

    let mut doc = Document::new();
    doc.set("file_name", json!(parsed.display_name));
    doc.set("file_url", json!(file_url.clone()));
    doc.set("file_size", json!(parsed.bytes.len() as i64));
    doc.set("is_private", json!(if parsed.is_private { 1 } else { 0 }));
    doc.set("folder", json!(sanitize_folder(&parsed.folder)));
    doc.set("content_hash", json!(hash));
    if let Some(thumb) = &thumbnail_url {
        doc.set("thumbnail_url", json!(thumb));
    }
    doc.set(
        "file_type",
        json!(mime_guess::from_path(&parsed.display_name)
            .first_or_octet_stream()
            .to_string()),
    );
    if !parsed.attached_to_doctype.is_empty() {
        doc.set("attached_to_doctype", json!(parsed.attached_to_doctype));
    }
    if !parsed.attached_to_name.is_empty() {
        doc.set("attached_to_name", json!(parsed.attached_to_name));
    }

    let created = match document_service::create(
        &ctx,
        db.connection(),
        &registry,
        "File",
        doc,
        &user,
    )
    .await
    {
        Ok(created) => created,
        Err(err) => {
            if let Some(written) = &wrote_path {
                let _ = tokio::fs::remove_file(written).await;
            }
            return Err(engine_error(err));
        }
    };

    format::json(json!({ "message": created.as_json() }))
}

/// Stores generated content (CSV exports and the like) as a private File and
/// returns its URL, the way Frappe's export writes a downloadable file.
pub async fn store_private_file(
    ctx: &AppContext,
    user: &UserContext,
    display_name: &str,
    bytes: &[u8],
) -> Result<String> {
    let db = shared::turso_db(ctx)?;
    let registry = shared::registry(ctx)?;
    let hash = content_hash(bytes);
    if let Some((url, _)) = find_duplicate(ctx, &db, &registry, &hash, true, "", "").await {
        return Ok(url);
    }
    let stored = format!("{}.{}", Uuid::new_v4().simple(), extension(display_name));
    let dir = private_dir(ctx);
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|err| Error::Message(format!("create files dir: {err}")))?;
    let path = dir.join(&stored);
    tokio::fs::write(&path, bytes)
        .await
        .map_err(|err| Error::Message(format!("write generated file: {err}")))?;

    let file_url = format!("/private/files/{stored}");
    let mut doc = Document::new();
    doc.set("file_name", json!(display_name));
    doc.set("file_url", json!(file_url));
    doc.set("file_size", json!(bytes.len() as i64));
    doc.set("is_private", json!(1));
    doc.set("content_hash", json!(hash));
    if let Some(thumb) = generate_thumbnail(&dir, &stored, bytes, true).await {
        doc.set("thumbnail_url", json!(thumb));
    }
    doc.set(
        "file_type",
        json!(mime_guess::from_path(display_name)
            .first_or_octet_stream()
            .to_string()),
    );
    if let Err(err) =
        document_service::create(ctx, db.connection(), &registry, "File", doc, user).await
    {
        let _ = tokio::fs::remove_file(&path).await;
        return Err(engine_error(err));
    }
    Ok(file_url)
}

async fn read_multipart(mut multipart: Multipart) -> Result<ParsedUpload> {
    let mut display_name = String::new();
    let mut bytes: Option<Vec<u8>> = None;
    let mut is_private = false;
    let mut attached_to_doctype = String::new();
    let mut attached_to_name = String::new();
    let mut folder = String::new();

    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|err| bad(format!("Invalid multipart body: {err}")))?
    {
        let name = field.name().unwrap_or_default().to_string();
        match name.as_str() {
            "file" => {
                if !display_name.is_empty() {
                    // a `file_name` part already won; keep it
                } else if let Some(filename) = field.file_name() {
                    display_name = filename.to_string();
                }
                let data = field
                    .bytes()
                    .await
                    .map_err(|err| bad(format!("Could not read uploaded file: {err}")))?;
                bytes = Some(data.to_vec());
            }
            "file_name" => {
                let text = field
                    .text()
                    .await
                    .map_err(|err| bad(format!("Invalid form field: {err}")))?;
                if !text.trim().is_empty() {
                    display_name = text.trim().to_string();
                }
            }
            "is_private" | "private" => {
                let text = field
                    .text()
                    .await
                    .map_err(|err| bad(format!("Invalid form field: {err}")))?;
                is_private = parse_flag(&text);
            }
            "doctype" => {
                attached_to_doctype = field
                    .text()
                    .await
                    .map_err(|err| bad(format!("Invalid form field: {err}")))?;
            }
            "docname" => {
                attached_to_name = field
                    .text()
                    .await
                    .map_err(|err| bad(format!("Invalid form field: {err}")))?;
            }
            "folder" => {
                folder = field
                    .text()
                    .await
                    .map_err(|err| bad(format!("Invalid form field: {err}")))?;
            }
            _ => {
                let _ = field.bytes().await;
            }
        }
    }

    let bytes = bytes.ok_or_else(|| bad("Missing uploaded file (form field 'file')"))?;
    if bytes.is_empty() {
        return Err(bad("Uploaded file is empty"));
    }
    if display_name.trim().is_empty() {
        display_name = "upload.bin".to_string();
    }
    Ok(ParsedUpload {
        display_name,
        bytes,
        is_private,
        attached_to_doctype,
        attached_to_name,
        folder,
    })
}

pub struct LoadedFile {
    pub file_name: String,
    pub bytes: Vec<u8>,
    pub content_type: String,
}

/// Internal attachment loader used by the mail engine. It resolves a File
/// document name or stored URL to its on-disk blob without going through
/// the HTTP file routes (and therefore without weakening their checks:
/// callers here are system code acting on already-authorized queue rows).
pub async fn load_file_by_name(ctx: &AppContext, name: &str) -> Result<Option<LoadedFile>, String> {
    let url = blob_url(ctx, "File", name).await;
    match url {
        Some(url) => load_file_by_url(ctx, &url).await,
        None => Ok(None),
    }
}

pub async fn load_file_by_url(ctx: &AppContext, url: &str) -> Result<Option<LoadedFile>, String> {
    let db = shared::turso_db(ctx).map_err(|err| err.to_string())?;
    let row = lookup(&db, url).await.map_err(|err| err.to_string())?;
    let Some(row) = row else {
        return Ok(None);
    };
    let path = blob_path_from_url(ctx, &row.file_url)
        .ok_or_else(|| "invalid stored file URL".to_string())?;
    let bytes = tokio::fs::read(&path)
        .await
        .map_err(|err| format!("read stored file: {err}"))?;
    let content_type = mime_guess::from_path(&row.file_name)
        .first_or_octet_stream()
        .to_string();
    Ok(Some(LoadedFile {
        file_name: row.file_name,
        bytes,
        content_type,
    }))
}

/// Reads a File doc's URL before it is deleted so the blob can be purged.
pub async fn blob_url(ctx: &AppContext, doctype: &str, name: &str) -> Option<String> {
    if !doctype.eq_ignore_ascii_case("File") {
        return None;
    }
    let db = shared::turso_db(ctx).ok()?;
    let row = db
        .connection()
        .query_one_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "SELECT \"file_url\" FROM \"tabFile\" WHERE \"name\" = ? LIMIT 1",
            [Value::String(Some(name.to_string()))],
        ))
        .await
        .ok()??;
    row.try_get::<String>("", "file_url").ok()
}

pub async fn remove_url(ctx: &AppContext, url: &str) {
    if let Some(path) = blob_path_from_url(ctx, url) {
        if let Err(err) = tokio::fs::remove_file(&path).await {
            tracing::warn!(path = %path.display(), "could not delete blob: {err}");
        }
    }
}

pub fn routes() -> Routes {
    Routes::new()
        .add("/files/{name}", get(serve_public))
        .add("/private/files/{name}", get(serve_private))
}

pub fn upload_routes() -> Routes {
    Routes::new().prefix("/api/method").add(
        "/upload_file",
        post(upload).layer(DefaultBodyLimit::max(MAX_UPLOAD)),
    )
}

pub fn admin_upload_routes() -> Routes {
    Routes::new().prefix("/admin/api/method").add(
        "/upload_file",
        post(upload).layer(DefaultBodyLimit::max(MAX_UPLOAD)),
    )
}
