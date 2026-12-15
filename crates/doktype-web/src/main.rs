//! doktype-web: a tiny, dependency-light static host for sites built with the
//! doktype stack. Ships as a single binary under 1 MB (see the `tiny` profile in
//! the workspace manifest). No async runtime, no database, no config files:
//! point `DOKTYPE_WEB_ROOT` at the built site directory and run it.

use std::{
    env, fs, io,
    path::{Component, Path, PathBuf},
    process,
    sync::Arc,
    time::UNIX_EPOCH,
};

use tiny_http::{Header, Method, Response, Server, StatusCode};

const INDEX: &str = "index.html";
const NOT_FOUND: &str = "404.html";

fn main() {
    let port = env::var("PORT")
        .ok()
        .and_then(|p| p.trim().parse::<u16>().ok())
        .unwrap_or(8080);
    let host = env::var("BINDING").unwrap_or_else(|_| "0.0.0.0".to_string());
    let root = env::var("DOKTYPE_WEB_ROOT").unwrap_or_else(|_| "sites".to_string());
    let spa = truthy(env::var("DOKTYPE_WEB_SPA").ok().as_deref());

    let root = PathBuf::from(root);
    let root = root.canonicalize().unwrap_or_else(|_| {
        eprintln!(
            "doktype-web: site root '{}' not found; serving the built-in placeholder. \
             Set DOKTYPE_WEB_ROOT to your built site directory.",
            root.display()
        );
        root
    });
    if !root.exists() {
        eprintln!("doktype-web: warning: '{}' does not exist yet", root.display());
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
                    Ok(request) => handle(request, &root, spa),
                    Err(_) => break,
                }
            })
        })
        .collect();
    for worker in workers {
        let _ = worker.join();
    }
}

fn handle(request: tiny_http::Request, root: &Path, spa: bool) {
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
    let etag = format!(
        "\"{}-{}\"",
        meta.len(),
        meta.modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0)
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

    let body = match fs::read(&target) {
        Ok(body) => body,
        Err(_) => {
            send_not_found(request, root, spa);
            return;
        }
    };

    let cache = if mime.starts_with("text/html") {
        "no-cache"
    } else {
        "public, max-age=3600"
    };
    if method == Method::Head {
        let _ = respond_head(request, 200, mime, body.len(), &etag, cache);
    } else {
        let _ = respond(request, 200, mime, body, Some((&etag, cache)));
    }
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
        respond_head(request, status, MIME, body.len(), etag, "no-cache")
    } else {
        respond(request, status, MIME, body, Some((etag, "no-cache")))
    }
}

fn respond(
    request: tiny_http::Request,
    status: u16,
    mime: &str,
    body: Vec<u8>,
    cache: Option<(&str, &str)>,
) -> io::Result<()> {
    let mut response = Response::from_data(body).with_status_code(StatusCode(status));
    response.add_header(Header::from_bytes(&b"Content-Type"[..], mime.as_bytes()).unwrap());
    response
        .add_header(Header::from_bytes(&b"X-Content-Type-Options"[..], &b"nosniff"[..]).unwrap());
    if let Some((etag, cache_control)) = cache {
        response.add_header(Header::from_bytes(&b"ETag"[..], etag.as_bytes()).unwrap());
        response.add_header(
            Header::from_bytes(&b"Cache-Control"[..], cache_control.as_bytes()).unwrap(),
        );
    }
    request.respond(response)
}

fn respond_head(
    request: tiny_http::Request,
    status: u16,
    mime: &str,
    length: usize,
    etag: &str,
    cache_control: &str,
) -> io::Result<()> {
    let response = Response::empty(StatusCode(status))
        .with_header(Header::from_bytes(&b"Content-Type"[..], mime.as_bytes()).unwrap())
        .with_header(Header::from_bytes(&b"X-Content-Type-Options"[..], &b"nosniff"[..]).unwrap())
        .with_header(Header::from_bytes(&b"ETag"[..], etag.as_bytes()).unwrap())
        .with_header(Header::from_bytes(&b"Cache-Control"[..], cache_control.as_bytes()).unwrap())
        .with_header(
            Header::from_bytes(&b"Content-Length"[..], length.to_string().as_bytes()).unwrap(),
        );
    request.respond(response)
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

fn hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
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
        "json" | "map" => "application/json; charset=utf-8",
        "webmanifest" => "application/manifest+json",
        "txt" => "text/plain; charset=utf-8",
        "xml" => "application/xml; charset=utf-8",
        "csv" => "text/csv; charset=utf-8",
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
    let mut out = String::with_capacity(input.len());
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
