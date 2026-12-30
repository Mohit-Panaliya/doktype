use loco_rs::prelude::*;
use typst_as_lib::TypstEngine;

/// Escapes arbitrary text into a Typst string literal. JSON string escaping is
/// a subset of Typst's, so data can never break out into markup.
fn literal(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_string())
}

/// Builds a deterministic A4 document for a record. Values are injected as
/// escaped string literals, keeping template evaluation side-effect free.
pub fn document_template(title: &str, subtitle: &str, fields: &[(String, String)]) -> String {
    let mut out = String::new();
    out.push_str(
        "#set page(paper: \"a4\", margin: 2cm)\n\
         #set text(size: 10pt)\n\
         #set par(justify: false)\n",
    );
    out.push_str(&format!("= #({})\n", literal(title)));
    if !subtitle.is_empty() {
        out.push_str(&format!(
            "#text(size: 9pt, fill: rgb(\"#666666\"))[#({})]\n",
            literal(subtitle)
        ));
    }
    out.push_str(
        "#v(0.8em)\n\
         #table(\n  columns: (32%, 68%),\n  stroke: 0.35pt + rgb(\"#c9c9c9\"),\n  inset: 6pt,\n\
         \x20 [*Field*], [*Value*],\n",
    );
    for (label, value) in fields {
        out.push_str(&format!(
            "  [#({})], [#({})],\n",
            literal(label),
            literal(value)
        ));
    }
    out.push_str(")\n");
    out
}

/// Builds a user Print Format document: a prelude binding `doctype`, `name`,
/// a `fields` dictionary and `field_<name>` variables, followed by the user's
/// Typst markup. All values are escaped string literals, so documents cannot
/// inject markup through their data.
pub fn format_template(
    doc_type: &str,
    name: &str,
    fields: &[(String, String)],
    template: &str,
) -> String {
    let mut out = String::new();
    out.push_str(&format!("#let doctype = {}\n", literal(doc_type)));
    out.push_str(&format!("#let name = {}\n", literal(name)));
    out.push_str(&format!("= #{}\n", literal(doc_type)));
    out.push_str("#let fields = (\n");
    for (field, value) in fields {
        out.push_str(&format!("  {}: {},\n", literal(field), literal(value)));
    }
    out.push_str(")\n");
    for (field, value) in fields {
        out.push_str(&format!("#let {} = {}\n", ident(field), literal(value)));
    }
    out.push('\n');
    out.push_str(template);
    if !template.ends_with('\n') {
        out.push('\n');
    }
    out
}

fn ident(field: &str) -> String {
    let mut out = String::from("field_");
    for ch in field.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push('_');
        }
    }
    out
}

/// Compiles Typst markup to PDF in-process: no headless browser, no external
/// `wkhtmltopdf`. Fonts come from Typst's embedded asset set (plus system fonts).
/// Convert simple HTML (Frappe Letter Head `content`) to Typst text
/// paragraphs: tags stripped, common entities unescaped, each non-empty
/// line emitted as an escaped literal. Lossy by design (v1) — doktype
/// letterheads written directly in Typst markup avoid the conversion.
pub fn html_to_typst_text(html: &str) -> String {
    let mut text = String::with_capacity(html.len());
    let mut chars = html.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '<' {
            for skipped in chars.by_ref() {
                if skipped == '>' {
                    break;
                }
            }
            text.push('\n');
        } else {
            text.push(c);
        }
    }
    let unescaped = text
        .replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&");
    unescaped
        .lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .map(|l| format!("#({})", literal(l)))
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Render a Letter Head's header/footer markup for Typst injection.
/// HTML sources are converted to text paragraphs; other sources are
/// treated as Typst markup verbatim (doktype convention).
pub fn letterhead_markup(content: &str, source_type: &str, align: &str) -> String {
    let inner = if source_type.eq_ignore_ascii_case("HTML") {
        html_to_typst_text(content)
    } else {
        content.to_string()
    };
    match align {
        "Center" => format!("#align(center)[{inner}]"),
        "Right" => format!("#align(right)[{inner}]"),
        _ => inner,
    }
}

/// Prepend header markup (as first-page content) and append footer
/// markup. Frappe applies letterheads on every page via the PDF page
/// template; doktype v1 applies them as document content.
pub fn apply_letterhead(source: &str, header: &str, footer: &str) -> String {
    let mut out = String::new();
    if !header.trim().is_empty() {
        out.push_str(header);
        if !header.ends_with('\n') {
            out.push('\n');
        }
        out.push_str("#v(1em)\n");
    }
    out.push_str(source);
    if !footer.trim().is_empty() {
        if !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str("#v(1em)\n");
        out.push_str(footer);
        out.push('\n');
    }
    out
}

/// Locate an optional Chrome/Chromium **sidecar** binary for HTML→PDF:
/// `DOKTYPE_CHROME_BIN` first, then a `chrome/` folder beside the doktype
/// executable, then PATH (`chromium`, `google-chrome`, …). The shipped
/// binary never embeds a browser (Chromium alone would dwarf the 80 MB
/// budget); Typst remains the default engine and the sidecar only serves
/// HTML/Jinja print formats on deployments that install one.
pub fn find_chrome() -> Option<std::path::PathBuf> {
    if let Ok(p) = std::env::var("DOKTYPE_CHROME_BIN") {
        let p = std::path::PathBuf::from(p.trim());
        if !p.as_os_str().is_empty() {
            return Some(p);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for cand in ["chrome/chromium", "chrome/chrome", "chromium"] {
                let p = dir.join(cand);
                if p.exists() {
                    return Some(p);
                }
            }
        }
    }
    for cand in [
        "chromium",
        "chromium-browser",
        "google-chrome",
        "google-chrome-stable",
    ] {
        if let Ok(paths) = std::env::var("PATH") {
            for dir in std::env::split_paths(&paths) {
                let p = dir.join(cand);
                if p.exists() {
                    return Some(p);
                }
            }
        }
    }
    None
}

/// Render a full HTML page to PDF via the Chrome sidecar
/// (`--headless --print-to-pdf`, Frappe's wkhtmltopdf role). The HTML is
/// written to a per-process temp file and loaded as `file://`; format
/// templates are admin-authored (same trust as Server Scripts).
pub async fn render_pdf_via_chrome(html: &str) -> Result<Vec<u8>, String> {
    let bin = find_chrome()
        .ok_or_else(|| "no Chrome/Chromium sidecar found (set DOKTYPE_CHROME_BIN)".to_string())?;
    let unique = format!(
        "doktype-chrome-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    );
    let dir = std::env::temp_dir().join(unique);
    std::fs::create_dir_all(&dir).map_err(|e| format!("chrome temp dir: {e}"))?;
    let cleanup = dir.clone();
    let work = async {
        let html_path = dir.join("print.html");
        std::fs::write(&html_path, html).map_err(|e| format!("write print html: {e}"))?;
        let pdf_path = dir.join("print.pdf");
        let url = format!("file://{}", html_path.display());
        let mut cmd = tokio::process::Command::new(&bin);
        cmd.args([
            "--headless=new",
            "--disable-gpu",
            "--no-sandbox",
            "--hide-scrollbars",
            "--no-pdf-header-footer",
            "--virtual-time-budget=10000",
        ])
        .arg(format!("--user-data-dir={}", dir.join("profile").display()))
        .arg(format!("--print-to-pdf={}", pdf_path.display()))
        .arg(url)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
        let status = tokio::time::timeout(std::time::Duration::from_secs(60), cmd.status())
            .await
            .map_err(|_| "chrome print timed out after 60s".to_string())?
            .map_err(|e| format!("chrome spawn failed: {e}"))?;
        let bytes = std::fs::read(&pdf_path).map_err(|e| format!("chrome produced no PDF: {e}"))?;
        if bytes.is_empty() {
            return Err(format!("chrome exited {status} with an empty PDF"));
        }
        Ok(bytes)
    }
    .await;
    let _ = std::fs::remove_dir_all(&cleanup);
    work
}

pub fn render_pdf(source: &str) -> Result<Vec<u8>> {
    let engine = TypstEngine::builder()
        .main_file(source)
        .search_fonts_with(Default::default())
        .build();
    let compiled = engine.compile::<typst::layout::PagedDocument>();
    let document = compiled
        .output
        .map_err(|err| Error::Message(format!("typst compile failed: {err}")))?;
    typst_pdf::pdf(&document, &Default::default())
        .map_err(|err| Error::Message(format!("typst pdf export failed: {err:?}")))
}
