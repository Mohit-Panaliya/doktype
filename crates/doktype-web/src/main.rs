//! doktype-web: a tiny, dependency-light static host for sites built with the
//! doktype stack — landing pages and client-rendered experiences (including
//! WebGL/Three.js scenes) that must paint fast and cost almost no RAM.
//! Ships as a single binary under 1 MB (see the `tiny` profile in the
//! workspace manifest). No async runtime, no database, no config files:
//! point it at a built site directory and run it.
//!
//! ```text
//! doktype-web [ROOT] [--port=N] [--host=ADDR] [--spa] [--coop-coep]
//! ```
//!
//! Every option also works as an env var (`DOKTYPE_WEB_ROOT`, `PORT`,
//! `BINDING`, `DOKTYPE_WEB_SPA`, `DOKTYPE_WEB_COOP_COEP`); CLI wins.
//!
//! Serving features aimed at fast first paint:
//! - bodies are streamed from disk (never loaded whole into memory), with
//!   `Range` support for large media/3D assets (`Accept-Ranges`, 206);
//! - precompressed sidecars: if `app.js.gz` / `app.js.br` sit next to
//!   `app.js` (as Vite/esbuild pipelines with compression plugins emit),
//!   the best variant the client accepts is served with `Content-Encoding`;
//! - hashed assets (`app.Bd1Emp9h.js`, `index-DLMekTo5.js`) get
//!   `Cache-Control: public, max-age=31536000, immutable`, HTML gets
//!   `no-cache`, everything else one hour;
//! - ETag/`If-None-Match` 304 handling, SPA fallback, correct MIME types
//!   for JS/WASM/fonts/GLTF/HDR/KTX2 assets, and optional COOP/COEP
//!   headers (`--coop-coep`) for multithreaded WASM / SharedArrayBuffer.

use std::{
    env, fs,
    io::{self, Read, Seek, SeekFrom},
    path::{Component, Path, PathBuf},
    process,
    sync::Arc,
    time::UNIX_EPOCH,
};

use tiny_http::{Header, Method, Response, Server, StatusCode};

const INDEX: &str = "index.html";
const NOT_FOUND: &str = "404.html";

#[derive(Debug, Clone)]
struct Config {
    host: String,
    port: u16,
    root: PathBuf,
    spa: bool,
    coop_coep: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            host: "0.0.0.0".to_string(),
            port: 8080,
            root: PathBuf::from("sites"),
            spa: false,
            coop_coep: false,
        }
    }
}

const USAGE: &str = "\
usage: doktype-web [ROOT] [--port=N] [--host=ADDR] [--spa] [--coop-coep]

Static site host. ROOT is the built site directory (env DOKTYPE_WEB_ROOT,
default: sites). Options also available as env vars (PORT, BINDING,
DOKTYPE_WEB_SPA, DOKTYPE_WEB_COOP_COEP); CLI flags win over env.";

/// Apply CLI arguments (excluding argv[0]) on top of `cfg`.
fn apply_args(cfg: &mut Config, args: &[String]) {
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if let Some(value) = arg.strip_prefix("--port=") {
            if let Ok(port) = value.trim().parse() {
                cfg.port = port;
            }
        } else if arg == "--port" {
            if let Some(value) = args.get(i + 1) {
                if let Ok(port) = value.trim().parse() {
                    cfg.port = port;
                }
                i += 1;
            }
        } else if let Some(value) = arg.strip_prefix("--host=") {
            cfg.host = value.to_string();
        } else if let Some(value) = arg.strip_prefix("--bind=") {
            cfg.host = value.to_string();
        } else if arg == "--host" || arg == "--bind" {
            if let Some(value) = args.get(i + 1) {
                cfg.host = value.clone();
                i += 1;
            }
        } else if arg == "--spa" {
            cfg.spa = true;
        } else if arg == "--coop-coep" {
            cfg.coop_coep = true;
        } else if !arg.starts_with('-') {
            cfg.root = PathBuf::from(arg);
        }
        i += 1;
    }
}

fn config_from_env_and_args(args: &[String]) -> Config {
    let mut cfg = Config::default();
    if let Some(port) = env::var("PORT").ok().and_then(|p| p.trim().parse().ok()) {
        cfg.port = port;
    }
    if let Ok(host) = env::var("BINDING") {
        cfg.host = host;
    }
    if let Ok(root) = env::var("DOKTYPE_WEB_ROOT") {
        cfg.root = PathBuf::from(root);
    }
    cfg.spa = truthy(env::var("DOKTYPE_WEB_SPA").ok().as_deref());
    cfg.coop_coep = truthy(env::var("DOKTYPE_WEB_COOP_COEP").ok().as_deref());
    apply_args(&mut cfg, args);
    cfg
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!("{USAGE}");
        return;
    }
    let cfg = config_from_env_and_args(&args);
    let Config {
        host,
        port,
        root,
        spa,
        coop_coep,
    } = cfg;

    let root = root.canonicalize().unwrap_or_else(|_| {
        eprintln!(
            "doktype-web: site root '{}' not found; serving the built-in placeholder. \
             Set DOKTYPE_WEB_ROOT or pass a ROOT argument to your built site directory.",
            root.display()
        );
        root
    });
    if !root.exists() {
        eprintln!(
            "doktype-web: warning: '{}' does not exist yet",
            root.display()
        );
    }

    let addr = format!("{host}:{port}");
    let server = match Server::http(&addr) {
        Ok(server) => Arc::new(server),
        Err(err) => {
            eprintln!("doktype-web: cannot listen on {addr}: {err}");
            process::exit(1);
        }
    };
    eprintln!(
        "doktype-web listening on http://{addr}/ (root: {})",
        root.display()
    );

    let workers: Vec<_> = (0..4)
        .map(|_| {
            let server = Arc::clone(&server);
            let root = root.clone();
            std::thread::spawn(move || loop {
                match server.recv() {
                    Ok(request) => handle(request, &root, spa, coop_coep),
                    Err(_) => break,
                }
            })
        })
        .collect();
    for worker in workers {
        let _ = worker.join();
    }
}

fn handle(request: tiny_http::Request, root: &Path, spa: bool, coop_coep: bool) {
    let method = request.method().clone();
    if method != Method::Get && method != Method::Head {
        let _ = respond(
            request,
            405,
            "text/plain; charset=utf-8",
            b"Method Not Allowed".to_vec(),
            None,
        );
        return;
    }

    let raw_path = request.url().split(['?', '#']).next().unwrap_or("/");
    let Some(decoded) = percent_decode(raw_path) else {
        let _ = respond(
            request,
            400,
            "text/plain; charset=utf-8",
            b"Bad Request".to_vec(),
            None,
        );
        return;
    };

    // Liveness probe for deployment platforms — unless the site ships its
    // own /healthz file, which wins.
    if decoded == "/healthz" && !root.join("healthz").is_file() {
        let _ = respond(
            request,
            200,
            "text/plain; charset=utf-8",
            b"ok".to_vec(),
            Some("\"healthz\""),
        );
        return;
    }

    let Some(mut target) = resolve(root, &decoded) else {
        send_not_found(request, root, spa);
        return;
    };

    if target.is_dir() {
        target.push(INDEX);
    }

    let meta = match fs::metadata(&target) {
        Ok(meta) if meta.is_file() => meta,
        _ => {
            send_not_found(request, root, spa);
            return;
        }
    };

    // Confine the resolved file to the configured root.
    if !target.starts_with(root) {
        send_not_found(request, root, spa);
        return;
    }

    let mime = mime_for(&target);
    let cache = cache_for(&target, mime);
    let accept_encoding = request
        .headers()
        .iter()
        .find(|h| h.field.equiv("Accept-Encoding"))
        .map(|h| h.value.as_str().to_string())
        .unwrap_or_default();
    let range_header = request
        .headers()
        .iter()
        .find(|h| h.field.equiv("Range"))
        .map(|h| h.value.as_str().to_string());

    // Range requests always serve the identity representation (a byte range
    // of a gzip member would be meaningless to the client).
    let (variant_path, encoding) = if range_header.is_some() {
        (target.clone(), None)
    } else {
        select_variant(&target, &accept_encoding)
    };
    let variant_meta = match fs::metadata(&variant_path) {
        Ok(m) => m,
        Err(_) => {
            send_not_found(request, root, spa);
            return;
        }
    };
    let len = variant_meta.len();
    let etag = format!(
        "\"{}-{}{}\"",
        len,
        meta.modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|t| t.as_secs())
            .unwrap_or(0),
        encoding.map(|e| format!("-{e}")).unwrap_or_default()
    );

    if let Some(header) = request
        .headers()
        .iter()
        .find(|h| h.field.equiv("If-None-Match"))
    {
        if header.value.as_str().trim() == etag {
            let _ = request.respond(Response::empty(StatusCode(304)));
            return;
        }
    }

    if method == Method::Head {
        let _ = respond_head(request, mime, len, &etag, cache, encoding, coop_coep);
        return;
    }

    // Stream the body from disk — never load a whole asset (a 50 MB GLB, a
    // video, a WASM module) into memory just to send it.
    let mut file = match fs::File::open(&variant_path) {
        Ok(file) => file,
        Err(_) => {
            send_not_found(request, root, spa);
            return;
        }
    };

    let (status, start, take, content_range) = match range_header.as_deref() {
        Some(header) => match parse_range(header, len) {
            RangeSpec::Range(start, end) => (
                StatusCode(206),
                start,
                end - start + 1,
                Some(format!("bytes {start}-{end}/{len}")),
            ),
            RangeSpec::Unsatisfiable => {
                let _ = respond_with_headers(
                    request,
                    StatusCode(416),
                    "text/plain; charset=utf-8",
                    b"Range Not Satisfiable".to_vec(),
                    vec![
                        ("Content-Range".to_string(), format!("bytes */{len}")),
                        ("Accept-Ranges".to_string(), "bytes".to_string()),
                    ],
                    coop_coep,
                );
                return;
            }
            RangeSpec::Ignore => (StatusCode(200), 0, len, None),
        },
        None => (StatusCode(200), 0, len, None),
    };

    if start > 0 && file.seek(SeekFrom::Start(start)).is_err() {
        let _ = respond(
            request,
            500,
            "text/plain; charset=utf-8",
            b"Internal Server Error".to_vec(),
            None,
        );
        return;
    }

    let mut headers: Vec<Header> = vec![
        Header::from_bytes(&b"Content-Type"[..], mime.as_bytes()).unwrap(),
        Header::from_bytes(&b"X-Content-Type-Options"[..], &b"nosniff"[..]).unwrap(),
        Header::from_bytes(&b"ETag"[..], etag.as_bytes()).unwrap(),
        Header::from_bytes(&b"Cache-Control"[..], cache.as_bytes()).unwrap(),
        Header::from_bytes(&b"Accept-Ranges"[..], &b"bytes"[..]).unwrap(),
    ];
    if let Some(cr) = &content_range {
        headers.push(Header::from_bytes(&b"Content-Range"[..], cr.as_bytes()).unwrap());
    }
    if let Some(enc) = encoding {
        headers.push(Header::from_bytes(&b"Content-Encoding"[..], enc.as_bytes()).unwrap());
        headers.push(Header::from_bytes(&b"Vary"[..], &b"Accept-Encoding"[..]).unwrap());
    }
    push_coop_coep(&mut headers, coop_coep);

    let reader = (&file).take(take);
    let response = Response::new(status, headers, reader, Some(take as usize), None);
    let _ = request.respond(response);
}

fn push_coop_coep(headers: &mut Vec<Header>, enabled: bool) {
    if !enabled {
        return;
    }
    headers
        .push(Header::from_bytes(&b"Cross-Origin-Opener-Policy"[..], &b"same-origin"[..]).unwrap());
    headers.push(
        Header::from_bytes(&b"Cross-Origin-Embedder-Policy"[..], &b"require-corp"[..]).unwrap(),
    );
}

/// Cache policy by path: HTML revalidates, fingerprinted assets are
/// immutable for a year, everything else gets a short public cache.
fn cache_for(path: &Path, mime: &str) -> &'static str {
    if mime.starts_with("text/html") {
        "no-cache"
    } else if is_hashed_asset(path) {
        "public, max-age=31536000, immutable"
    } else {
        "public, max-age=3600"
    }
}

/// Does the file name carry a build fingerprint (`app.Bd1Emp9h.js`,
/// `index-DLMekTo5.js`, `[contenthash].js`)? Such files are never edited in
/// place under the same name, so they can be cached forever.
fn is_hashed_asset(path: &Path) -> bool {
    let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let stem = match file_name.rsplit_once('.') {
        Some((stem, _ext)) => stem,
        None => file_name,
    };
    stem.split(['.', '-']).any(|token| {
        token.len() >= 8
            && token.chars().all(|c| c.is_ascii_alphanumeric())
            && (token.chars().any(|c| c.is_ascii_digit())
                || token.chars().all(|c| c.is_ascii_hexdigit()))
    })
}

enum RangeSpec {
    Range(u64, u64),
    Unsatisfiable,
    Ignore,
}

/// Parse a single `Range: bytes=...` header against a body of `len` bytes.
/// Malformed headers are ignored (serve the full body); syntactically valid
/// but out-of-bounds ranges are `Unsatisfiable` (416).
fn parse_range(header: &str, len: u64) -> RangeSpec {
    let Some(spec) = header.trim().strip_prefix("bytes=") else {
        return RangeSpec::Ignore;
    };
    // Multi-ranges are not honored; serve the full body instead.
    let first = spec.split(',').next().unwrap_or("").trim();
    if spec.contains(',') {
        return RangeSpec::Ignore;
    }
    let Some((start_s, end_s)) = first.split_once('-') else {
        return RangeSpec::Ignore;
    };
    if len == 0 {
        return RangeSpec::Unsatisfiable;
    }
    if start_s.trim().is_empty() {
        // Suffix range: the last N bytes.
        return match end_s.trim().parse::<u64>() {
            Ok(n) if n > 0 => {
                let start = len.saturating_sub(n);
                RangeSpec::Range(start, len - 1)
            }
            Ok(_) => RangeSpec::Unsatisfiable,
            Err(_) => RangeSpec::Ignore,
        };
    }
    let Ok(start) = start_s.trim().parse::<u64>() else {
        return RangeSpec::Ignore;
    };
    let end = if end_s.trim().is_empty() {
        len - 1
    } else {
        match end_s.trim().parse::<u64>() {
            Ok(end) => end.min(len - 1),
            Err(_) => return RangeSpec::Ignore,
        }
    };
    if start >= len || start > end {
        RangeSpec::Unsatisfiable
    } else {
        RangeSpec::Range(start, end)
    }
}

fn accepts_token(accept_encoding: &str, token: &str) -> bool {
    accept_encoding.split(',').any(|part| {
        part.split(';')
            .next()
            .unwrap_or("")
            .trim()
            .eq_ignore_ascii_case(token)
    })
}

/// Pick the best on-disk representation: precompressed `.br`, then `.gz`
/// sidecars next to the identity file, then the identity file itself.
fn select_variant(target: &Path, accept_encoding: &str) -> (PathBuf, Option<&'static str>) {
    let with_suffix = |suffix: &str| PathBuf::from(format!("{}.{}", target.display(), suffix));
    if accepts_token(accept_encoding, "br") {
        let br = with_suffix("br");
        if br.is_file() {
            return (br, Some("br"));
        }
    }
    if accepts_token(accept_encoding, "gzip") {
        let gz = with_suffix("gz");
        if gz.is_file() {
            return (gz, Some("gzip"));
        }
    }
    (target.to_path_buf(), None)
}

fn respond(
    request: tiny_http::Request,
    status: u16,
    mime: &str,
    body: Vec<u8>,
    etag: Option<&str>,
) -> io::Result<()> {
    let extra: Vec<(String, String)> = match etag {
        Some(etag) => vec![("ETag".to_string(), etag.to_string())],
        None => Vec::new(),
    };
    respond_with_headers(request, StatusCode(status), mime, body, extra, false)
}

fn respond_with_headers(
    request: tiny_http::Request,
    status: StatusCode,
    mime: &str,
    body: Vec<u8>,
    extra: Vec<(String, String)>,
    coop_coep: bool,
) -> io::Result<()> {
    let mut response = Response::from_data(body).with_status_code(status);
    response.add_header(Header::from_bytes(&b"Content-Type"[..], mime.as_bytes()).unwrap());
    response
        .add_header(Header::from_bytes(&b"X-Content-Type-Options"[..], &b"nosniff"[..]).unwrap());
    for (name, value) in &extra {
        response.add_header(Header::from_bytes(name.as_bytes(), value.as_bytes()).unwrap());
    }
    if coop_coep {
        let mut headers = Vec::new();
        push_coop_coep(&mut headers, true);
        for header in headers {
            response.add_header(header);
        }
    }
    request.respond(response)
}

fn respond_head(
    request: tiny_http::Request,
    mime: &str,
    length: u64,
    etag: &str,
    cache: &str,
    encoding: Option<&str>,
    coop_coep: bool,
) -> io::Result<()> {
    let mut response = Response::empty(StatusCode(200));
    response.add_header(Header::from_bytes(&b"Content-Type"[..], mime.as_bytes()).unwrap());
    response
        .add_header(Header::from_bytes(&b"X-Content-Type-Options"[..], &b"nosniff"[..]).unwrap());
    response.add_header(Header::from_bytes(&b"ETag"[..], etag.as_bytes()).unwrap());
    response.add_header(Header::from_bytes(&b"Cache-Control"[..], cache.as_bytes()).unwrap());
    response.add_header(Header::from_bytes(&b"Accept-Ranges"[..], &b"bytes"[..]).unwrap());
    if let Some(enc) = encoding {
        response.add_header(Header::from_bytes(&b"Content-Encoding"[..], enc.as_bytes()).unwrap());
        response.add_header(Header::from_bytes(&b"Vary"[..], &b"Accept-Encoding"[..]).unwrap());
    }
    if coop_coep {
        let mut headers = Vec::new();
        push_coop_coep(&mut headers, true);
        for header in headers {
            response.add_header(header);
        }
    }
    response.add_header(
        Header::from_bytes(&b"Content-Length"[..], length.to_string().as_bytes()).unwrap(),
    );
    request.respond(response)
}

fn send_not_found(request: tiny_http::Request, root: &Path, spa: bool) {
    let is_head = request.method().clone() == Method::Head;
    if spa {
        let index = root.join(INDEX);
        if let Ok(body) = fs::read(&index) {
            let _ = send_page(request, 200, body, "\"spa\"", is_head);
            return;
        }
    }
    let custom = root.join(NOT_FOUND);
    if let Ok(body) = fs::read(&custom) {
        let _ = send_page(request, 404, body, "\"404\"", is_head);
        return;
    }
    let body = format!(
        "<!doctype html><meta charset=\"utf-8\"><title>Not found</title>\
         <body style=\"font:16px/1.5 system-ui;margin:3rem auto;max-width:40rem\">\
         <h1>404</h1><p><code>{}</code> was not found.</p>\
         <p>This site is served by <strong>doktype-web</strong> from <code>{}</code>. \
         Set <code>DOKTYPE_WEB_ROOT</code> to the directory holding your built site.</p>",
        html_escape(request.url()),
        html_escape(&root.display().to_string())
    )
    .into_bytes();
    let _ = send_page(request, 404, body, "\"404\"", is_head);
}

fn send_page(
    request: tiny_http::Request,
    status: u16,
    body: Vec<u8>,
    etag: &str,
    head: bool,
) -> io::Result<()> {
    const MIME: &str = "text/html; charset=utf-8";
    if head {
        respond_head(
            request,
            MIME,
            body.len() as u64,
            etag,
            "no-cache",
            None,
            false,
        )
    } else {
        respond(request, status, MIME, body, Some(etag))
    }
}

/// Map a URL path to a file under `root`, rejecting traversal and special
/// components. Returns `None` when the path is malformed or escapes root.
fn resolve(root: &Path, url_path: &str) -> Option<PathBuf> {
    if url_path.contains('\\') || url_path.contains('\0') {
        return None;
    }
    let mut path = root.to_path_buf();
    for segment in url_path.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        if segment == ".." {
            return None;
        }
        let component = Path::new(segment);
        if component.components().count() != 1
            || !matches!(component.components().next(), Some(Component::Normal(_)))
        {
            return None;
        }
        path.push(segment);
    }
    // Re-canonicalize the closest existing ancestor so symlinks cannot escape.
    let mut probe = path.clone();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    loop {
        if let Ok(canon) = probe.canonicalize() {
            let mut result = canon;
            for part in tail.iter().rev() {
                result.push(part);
            }
            return result.starts_with(root).then_some(result);
        }
        let name = probe.file_name()?.to_os_string();
        tail.push(name);
        if !probe.pop() {
            return None;
        }
    }
}

fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = hex(bytes[i + 1])?;
            let lo = hex(bytes[i + 2])?;
            out.push(hi << 4 | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn mime_for(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "json" | "map" => "application/json",
        "webmanifest" => "application/manifest+json",
        "xml" => "application/xml",
        "txt" => "text/plain; charset=utf-8",
        "md" => "text/markdown; charset=utf-8",
        "csv" => "text/csv; charset=utf-8",
        "glb" => "model/gltf-binary",
        "gltf" => "model/gltf+json",
        "hdr" => "image/vnd.rgbehdr",
        "ktx2" => "image/ktx2",
        "exr" => "image/x-exr",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "wasm" => "application/wasm",
        "pdf" => "application/pdf",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    }
}

fn truthy(value: Option<&str>) -> bool {
    matches!(
        value.map(|v| v.trim().to_ascii_lowercase()).as_deref(),
        Some("1") | Some("true") | Some("yes") | Some("on")
    )
}

fn html_escape(input: &str) -> String {
    let mut out = String::new();
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mime_types_cover_web_and_3d_assets() {
        assert_eq!(mime_for(Path::new("scene.glb")), "model/gltf-binary");
        assert_eq!(mime_for(Path::new("scene.gltf")), "model/gltf+json");
        assert_eq!(mime_for(Path::new("env.hdr")), "image/vnd.rgbehdr");
        assert_eq!(mime_for(Path::new("tex.ktx2")), "image/ktx2");
        assert_eq!(mime_for(Path::new("mod.wasm")), "application/wasm");
        assert_eq!(
            mime_for(Path::new("app.mjs")),
            "text/javascript; charset=utf-8"
        );
        assert_eq!(mime_for(Path::new("font.ttf")), "font/ttf");
        assert_eq!(mime_for(Path::new("photo.avif")), "image/avif");
    }

    #[test]
    fn range_parsing() {
        assert!(matches!(
            parse_range("bytes=0-99", 100),
            RangeSpec::Range(0, 99)
        ));
        assert!(matches!(
            parse_range("bytes=90-", 100),
            RangeSpec::Range(90, 99)
        ));
        assert!(matches!(
            parse_range("bytes=-10", 100),
            RangeSpec::Range(90, 99)
        ));
        assert!(matches!(
            parse_range("bytes=0-9999", 100),
            RangeSpec::Range(0, 99)
        ));
        assert!(matches!(
            parse_range("bytes=100-200", 100),
            RangeSpec::Unsatisfiable
        ));
        assert!(matches!(
            parse_range("bytes=50-40", 100),
            RangeSpec::Unsatisfiable
        ));
        assert!(matches!(parse_range("items=0-1", 100), RangeSpec::Ignore));
        assert!(matches!(
            parse_range("bytes=0-1,5-6", 100),
            RangeSpec::Ignore
        ));
        assert!(matches!(
            parse_range("bytes=abc-def", 100),
            RangeSpec::Ignore
        ));
    }

    #[test]
    fn cache_policy_by_path() {
        assert_eq!(
            cache_for(Path::new("index.html"), "text/html; charset=utf-8"),
            "no-cache"
        );
        assert_eq!(
            cache_for(
                Path::new("assets/app.Bd1Emp9h.js"),
                "text/javascript; charset=utf-8"
            ),
            "public, max-age=31536000, immutable"
        );
        assert_eq!(
            cache_for(
                Path::new("assets/index-DLMekTo5.js"),
                "text/javascript; charset=utf-8"
            ),
            "public, max-age=31536000, immutable"
        );
        assert_eq!(
            cache_for(Path::new("images/hero-photo.png"), "image/png"),
            "public, max-age=3600"
        );
        assert_eq!(
            cache_for(Path::new("models/scene.glb"), "model/gltf-binary"),
            "public, max-age=3600"
        );
    }

    #[test]
    fn variant_selection_prefers_br_then_gzip_then_identity() {
        let dir = std::env::temp_dir().join(format!("doktype-web-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("app.js");
        std::fs::write(&target, b"identity").unwrap();
        std::fs::write(dir.join("app.js.gz"), b"gz").unwrap();
        std::fs::write(dir.join("app.js.br"), b"br").unwrap();

        let (path, enc) = select_variant(&target, "gzip, deflate, br");
        assert_eq!(enc, Some("br"));
        assert!(path.ends_with("app.js.br"));
        let (_, enc) = select_variant(&target, "gzip, deflate");
        assert_eq!(enc, Some("gzip"));
        let (path, enc) = select_variant(&target, "identity");
        assert_eq!(enc, None);
        assert_eq!(path, target);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cli_args_override_root_port_and_flags() {
        let mut cfg = Config::default();
        apply_args(
            &mut cfg,
            &[
                "dist-site".to_string(),
                "--port=9090".to_string(),
                "--spa".to_string(),
                "--coop-coep".to_string(),
            ],
        );
        assert_eq!(cfg.root, PathBuf::from("dist-site"));
        assert_eq!(cfg.port, 9090);
        assert!(cfg.spa);
        assert!(cfg.coop_coep);

        let mut cfg = Config::default();
        apply_args(
            &mut cfg,
            &[
                "--port".to_string(),
                "7070".to_string(),
                "--host".to_string(),
                "127.0.0.1".to_string(),
            ],
        );
        assert_eq!(cfg.port, 7070);
        assert_eq!(cfg.host, "127.0.0.1");
    }
}
