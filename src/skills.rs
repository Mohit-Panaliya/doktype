//! MCP Skills extension (Frappe `frappe/mcp/skills.py` +
//! `skill_files.py`): publish apps' `skills/` files under
//! `skill://<app>/<path>` without executing them.
//!
//! Doktype has no installed-app filesystem, so app roots come from the
//! skills base directory (`DOKTYPE_SKILLS_DIR`, default `./skills`):
//! each immediate subdirectory `<app>` that contains a `skills/`
//! directory is an app root at `<app>/skills`; a subdirectory without
//! one is its own root. URIs, frontmatter validation, limits
//! (512 files / 16 MiB per skill), symlink refusal, hidden-file
//! skipping, and the base64 cursor pagination format mirror Frappe.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde_json::{json, Map, Value as Json};
use sha2::{Digest, Sha256};

pub const SKILLS_EXTENSION: &str = "io.modelcontextprotocol/skills";
const PAGE_SIZE: usize = 50;
const CACHE_TTL_MS: i64 = 300_000;
const MAX_SKILL_FILES: usize = 512;
const MAX_SKILL_BYTES: usize = 16 * 1024 * 1024;

fn invalid(message: &str) -> String {
    message.to_string()
}

fn invalid_skill(reason: &str) -> String {
    format!("Invalid app skill: {reason}")
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn is_hidden_rel(rel: &Path) -> bool {
    rel.components()
        .any(|c| c.as_os_str().to_string_lossy().starts_with('.'))
}

fn path_mode(path: &Path) -> u32 {
    use std::os::unix::fs::MetadataExt;
    std::fs::symlink_metadata(path)
        .map(|m| m.mode())
        .unwrap_or(0)
}

fn is_symlink(path: &Path) -> bool {
    std::fs::symlink_metadata(path)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
}

fn is_regular(path: &Path) -> bool {
    std::fs::symlink_metadata(path)
        .map(|m| m.file_type().is_file())
        .unwrap_or(false)
}

fn is_dir(path: &Path) -> bool {
    path.is_dir() && !is_symlink(path)
}

/// Percent-encode a path like Python `quote(path, safe="/")`.
fn quote_path(path: &str) -> String {
    let mut out = String::new();
    for byte in path.bytes() {
        let unreserved =
            byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~' | b'/');
        if unreserved {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn percent_decode(text: &str) -> Result<String, String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err(invalid("Invalid skill URI"));
            }
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3])
                .map_err(|_| invalid("Invalid skill URI"))?;
            let value = u8::from_str_radix(hex, 16).map_err(|_| invalid("Invalid skill URI"))?;
            out.push(value);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| invalid("Invalid skill URI"))
}

fn resource_uri(app: &str, rel: &Path) -> String {
    if rel.as_os_str().is_empty() {
        format!("skill://{app}")
    } else {
        format!("skill://{app}/{}", quote_path(&rel.to_string_lossy()))
    }
}

fn mime_type(path: &Path) -> String {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let mime = match ext.as_str() {
        "md" => "text/markdown",
        "json" => "application/json",
        "txt" => "text/plain",
        "html" | "htm" => "text/html",
        "css" => "text/css",
        "js" | "mjs" => "text/javascript",
        "py" => "text/x-python",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        "yaml" | "yml" => "application/yaml",
        _ => "application/octet-stream",
    };
    mime.to_string()
}

fn cache_policy() -> Json {
    json!({"ttlMs": CACHE_TTL_MS, "cacheScope": "private"})
}

/// Cursor pagination identical in shape to Frappe `page()`: items sorted
/// by uri, cursor = base64("<scope>\n<last-uri>").
fn page(
    mut items: Vec<Json>,
    field: &str,
    cursor: Option<&str>,
    scope: &str,
) -> Result<Json, String> {
    items.sort_by(|a, b| {
        a.get("uri")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .cmp(b.get("uri").and_then(|v| v.as_str()).unwrap_or(""))
    });
    let mut start = 0usize;
    if let Some(cursor) = cursor {
        let decoded = STANDARD
            .decode(cursor)
            .map_err(|_| invalid("Invalid pagination cursor"))?;
        let text = String::from_utf8(decoded).map_err(|_| invalid("Invalid pagination cursor"))?;
        let (prefix, after) = text
            .split_once('\n')
            .ok_or_else(|| invalid("Invalid pagination cursor"))?;
        if prefix != scope {
            return Err(invalid("Invalid pagination cursor"));
        }
        let uris: Vec<&str> = items
            .iter()
            .filter_map(|item| item.get("uri").and_then(|v| v.as_str()))
            .collect();
        let pos = uris
            .iter()
            .position(|uri| *uri == after)
            .ok_or_else(|| invalid("Invalid pagination cursor"))?;
        start = pos + 1;
    }
    let end = (start + PAGE_SIZE).min(items.len());
    let slice: Vec<Json> = items[start..end].to_vec();
    let mut out = json!({ field: slice });
    out["ttlMs"] = json!(CACHE_TTL_MS);
    out["cacheScope"] = json!("private");
    if end < items.len() {
        let last = out[field][slice.len() - 1]["uri"]
            .as_str()
            .unwrap_or("")
            .to_string();
        out["nextCursor"] = Json::String(STANDARD.encode(format!("{scope}\n{last}")));
    }
    Ok(out)
}

/// Parse and validate SKILL.md frontmatter (YAML subset: flat
/// `key: value` pairs plus one nested string map, e.g. `metadata:`).
/// Mirrors Frappe `validate_frontmatter` rules and messages.
fn parse_frontmatter(content: &str) -> Result<Map<String, Json>, String> {
    let text = content.strip_prefix('\u{feff}').unwrap_or(content);
    let mut lines = text.lines();
    let first = lines.next().unwrap_or("");
    if first.trim() != "---" {
        return Err(invalid_skill("SKILL.md requires YAML frontmatter"));
    }
    let mut meta: Map<String, Json> = Map::new();
    let mut nested_key: Option<String> = None;
    let mut closed = false;
    for line in lines {
        if line.trim() == "---" {
            closed = true;
            break;
        }
        if line.trim().is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("  ").or_else(|| line.strip_prefix('\t')) {
            // Nested entry under the current key (a string map).
            let Some(parent) = &nested_key else {
                return Err(invalid_skill("unexpected indented frontmatter entry"));
            };
            let Some((key, value)) = rest.split_once(':') else {
                return Err(invalid_skill("bad frontmatter line"));
            };
            let entry = meta
                .entry(parent.clone())
                .or_insert_with(|| Json::Object(Map::new()));
            if let Json::Object(map) = entry {
                map.insert(
                    key.trim().to_string(),
                    Json::String(unquote_scalar(value.trim())),
                );
            }
            continue;
        }
        nested_key = None;
        let Some((key, value)) = line.split_once(':') else {
            return Err(invalid_skill("bad frontmatter line"));
        };
        let key = key.trim().to_string();
        let value = value.trim();
        if value.is_empty() {
            meta.insert(key.clone(), Json::Object(Map::new()));
            nested_key = Some(key);
        } else {
            meta.insert(key, Json::String(unquote_scalar(value)));
        }
    }
    if !closed {
        return Err(invalid_skill("SKILL.md requires YAML frontmatter"));
    }
    validate_frontmatter(&meta)?;
    Ok(meta)
}

fn unquote_scalar(value: &str) -> String {
    let value = value.trim();
    if value.len() >= 2 && value.starts_with('"') && value.ends_with('"') {
        value[1..value.len() - 1]
            .replace("\\\"", "\"")
            .replace("\\\\", "\\")
    } else if value.len() >= 2 && value.starts_with('\'') && value.ends_with('\'') {
        value[1..value.len() - 1].replace("''", "'")
    } else {
        value.to_string()
    }
}

fn validate_frontmatter(meta: &Map<String, Json>) -> Result<(), String> {
    let name = meta
        .get("name")
        .and_then(|v| v.as_str())
        .ok_or_else(|| invalid_skill("invalid skill name"))?;
    let valid_name = !name.is_empty()
        && name.len() <= 64
        && name.split('-').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        });
    if !valid_name {
        return Err(invalid_skill("invalid skill name"));
    }
    for (field, maximum, required) in [
        ("description", 1024usize, true),
        ("compatibility", 500usize, false),
    ] {
        let present = meta.contains_key(field);
        if required || present {
            let value = meta.get(field).and_then(|v| v.as_str()).ok_or_else(|| {
                invalid_skill(&format!("{field} must contain 1 to {maximum} characters"))
            })?;
            if value.trim().is_empty() || value.chars().count() > maximum {
                return Err(invalid_skill(&format!(
                    "{field} must contain 1 to {maximum} characters"
                )));
            }
        }
    }
    for field in ["license", "allowed-tools"] {
        if let Some(value) = meta.get(field) {
            if !value.is_string() {
                return Err(invalid_skill(&format!("{field} must be a string")));
            }
        }
    }
    if let Some(values) = meta.get("metadata") {
        let all_strings = values
            .as_object()
            .map(|map| map.values().all(|v| v.is_string()))
            .unwrap_or(false);
        if !all_strings {
            return Err(invalid_skill("metadata must map strings to strings"));
        }
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct SkillCatalog {
    /// app name -> skills root directory
    apps: BTreeMap<String, PathBuf>,
}

impl SkillCatalog {
    /// Discover app roots under the skills base directory
    /// (`DOKTYPE_SKILLS_DIR`, default `./skills`).
    pub fn discover() -> Self {
        let base = std::env::var("DOKTYPE_SKILLS_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("skills"));
        let mut apps = BTreeMap::new();
        if let Ok(entries) = std::fs::read_dir(&base) {
            for entry in entries.flatten() {
                let path = entry.path();
                if !is_dir(&path) {
                    continue;
                }
                let name = entry.file_name().to_string_lossy().to_string();
                if name.starts_with('.') {
                    continue;
                }
                let nested = path.join("skills");
                if is_dir(&nested) {
                    apps.insert(name, nested);
                } else {
                    apps.insert(name, path);
                }
            }
        }
        Self { apps }
    }

    fn root(&self, app: &str) -> Result<&Path, String> {
        self.apps
            .get(app)
            .map(|p| p.as_path())
            .ok_or_else(|| invalid("Unknown skill resource"))
    }

    /// All regular files under `rel` (hidden and symlinked entries skipped).
    fn paths(&self, app: &str, rel: &Path) -> Result<Vec<PathBuf>, String> {
        let root = self.root(app)?;
        let start = root.join(rel);
        let mut out = Vec::new();
        if !start.exists() {
            return Ok(out);
        }
        if is_symlink(&start) {
            return Ok(out);
        }
        fn walk(dir: &Path, root: &Path, out: &mut Vec<PathBuf>) {
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            let mut items: Vec<_> = entries.flatten().collect();
            items.sort_by_key(|e| e.file_name());
            for entry in items {
                let name = entry.file_name();
                if name.to_string_lossy().starts_with('.') {
                    continue;
                }
                let path = entry.path();
                if is_symlink(&path) {
                    continue;
                }
                if path.is_dir() {
                    walk(&path, root, out);
                } else if path.is_file() {
                    if let Ok(rel) = path.strip_prefix(root) {
                        out.push(rel.to_path_buf());
                    }
                }
            }
        }
        walk(&start, root, &mut out);
        Ok(out)
    }

    fn read(&self, app: &str, rel: &Path) -> Result<Vec<u8>, String> {
        let root = self.root(app)?;
        // Refuse symlink components anywhere below the root.
        let mut current = root.to_path_buf();
        for part in rel.components() {
            current.push(part.as_os_str());
            if is_symlink(&current) {
                return Err(invalid("Unknown skill resource"));
            }
        }
        if !is_regular(&current) {
            return Err(invalid("Unknown skill resource"));
        }
        let content = std::fs::read(&current).map_err(|_| invalid("Unknown skill resource"))?;
        if content.len() > MAX_SKILL_BYTES {
            return Err(invalid_skill("skill exceeds the 16 MiB size limit"));
        }
        Ok(content)
    }

    fn frontmatter(&self, app: &str, rel: &Path) -> Result<Map<String, Json>, String> {
        let bytes = self.read(app, rel)?;
        let text = String::from_utf8(bytes).map_err(|_| invalid_skill("SKILL.md is not UTF-8"))?;
        let meta = parse_frontmatter(&text)?;
        let dir_name = rel
            .parent()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        let name = meta
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        if name != dir_name {
            return Err(invalid_skill("skill name must match its directory"));
        }
        Ok(meta)
    }

    fn file_record(&self, app: &str, rel: &Path) -> Result<Json, String> {
        let content = self.read(app, rel)?;
        Ok(json!({
            "uri": resource_uri(app, rel),
            "digest": format!("sha256:{}", sha256_hex(&content)),
            "size": content.len(),
        }))
    }

    fn manifest_entry(&self, app: &str, rel: &Path) -> Result<Json, String> {
        let frontmatter = self.frontmatter(app, rel)?;
        let parent = rel.parent().map(|p| p.to_path_buf()).unwrap_or_default();
        let mut paths = self.paths(app, &parent)?;
        if !paths.contains(&rel.to_path_buf()) {
            paths.push(rel.to_path_buf());
        }
        paths.sort();
        paths.dedup();
        if paths.len() > MAX_SKILL_FILES {
            return Err(invalid_skill("skill exceeds the 512 file limit"));
        }
        let mut resources = Vec::new();
        let mut total = 0usize;
        for path in &paths {
            let record = self.file_record(app, path)?;
            total += record["size"].as_u64().unwrap_or(0) as usize;
            if total > MAX_SKILL_BYTES {
                return Err(invalid_skill("skill exceeds the 16 MiB size limit"));
            }
            resources.push(record);
        }
        Ok(json!({
            "uri": resource_uri(app, rel),
            "frontmatter": Json::Object(frontmatter),
            "resources": resources,
        }))
    }

    fn skill_paths(&self) -> Vec<(String, PathBuf)> {
        let mut out = Vec::new();
        for app in self.apps.keys() {
            if let Ok(paths) = self.paths(app, Path::new("")) {
                for path in paths {
                    if path.file_name().map(|n| n == "SKILL.md").unwrap_or(false)
                        && path.components().count() >= 2
                    {
                        out.push((app.clone(), path));
                    }
                }
            }
        }
        out
    }

    fn metadata(&self, app: &str, rel: &Path, is_directory: bool) -> Json {
        let mut resource = json!({
            "uri": resource_uri(app, rel),
            "name": rel.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
        });
        if is_directory {
            resource["mimeType"] = json!("inode/directory");
            return resource;
        }
        resource["mimeType"] = json!(mime_type(rel));
        if rel.file_name().map(|n| n == "SKILL.md").unwrap_or(false) {
            if let Ok(meta) = self.frontmatter(app, rel) {
                if let Some(name) = meta.get("name").and_then(|v| v.as_str()) {
                    resource["name"] = json!(name);
                }
                if let Some(description) = meta.get("description").and_then(|v| v.as_str()) {
                    resource["description"] = json!(description);
                }
            }
        }
        resource
    }

    fn owner(&self, app: &str, dir: &Path) -> Option<PathBuf> {
        let root = self.root(app).ok()?;
        let parts: Vec<_> = dir.components().collect();
        for len in 1..=parts.len() {
            let prefix: PathBuf = parts[..len].iter().map(|c| c.as_os_str()).collect();
            let candidate = root.join(&prefix).join("SKILL.md");
            if is_regular(&candidate) {
                return Some(prefix);
            }
        }
        None
    }

    fn location(&self, uri: &str) -> Result<(String, PathBuf), String> {
        let Some(rest) = uri.strip_prefix("skill://") else {
            return Err(invalid("Invalid skill URI"));
        };
        if rest.contains('?') || rest.contains('#') {
            return Err(invalid("Invalid skill URI"));
        }
        let (app, encoded_path) = match rest.split_once('/') {
            Some((app, path)) => (app, path),
            None => (rest, ""),
        };
        if !self.apps.contains_key(app) {
            return Err(invalid("Invalid skill URI"));
        }
        let decoded = percent_decode(encoded_path)?;
        let parts: Vec<&str> = if decoded.is_empty() {
            Vec::new()
        } else {
            decoded.split('/').collect()
        };
        if parts
            .iter()
            .any(|part| part.is_empty() || *part == "." || *part == ".." || part.contains('\0'))
        {
            return Err(invalid("Invalid skill URI"));
        }
        let rel = PathBuf::from(parts.join("/"));
        if is_hidden_rel(&rel) {
            return Err(invalid("Unknown skill resource"));
        }
        if resource_uri(app, &rel) != uri {
            return Err(invalid("Skill URI must use its canonical encoding"));
        }
        let root = self.root(app)?;
        if is_symlink(root) {
            return Err(invalid("Unknown skill resource"));
        }
        let mut current = root.to_path_buf();
        for part in &parts {
            current.push(part);
            if is_symlink(&current) {
                return Err(invalid("Unknown skill resource"));
            }
        }
        Ok((app.to_string(), rel))
    }

    pub fn list_skills(&self, cursor: Option<&str>) -> Result<Json, String> {
        let paths: Vec<(String, PathBuf)> = self.skill_paths();
        let indexed: Vec<Json> = paths
            .iter()
            .map(|(app, path)| json!({"uri": resource_uri(app, path)}))
            .collect();
        let mut result = page(indexed, "skills", cursor, "skills/list")?;
        let by_uri: BTreeMap<String, (String, PathBuf)> = paths
            .into_iter()
            .map(|(app, path)| (resource_uri(&app, &path), (app, path)))
            .collect();
        let page_uris: Vec<String> = result["skills"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item["uri"].as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        let mut skills = Vec::new();
        for uri in page_uris {
            if let Some((app, path)) = by_uri.get(&uri) {
                // Invalid skills are skipped in listings (Frappe behaviour).
                if let Ok(entry) = self.manifest_entry(app, path) {
                    skills.push(entry);
                }
            }
        }
        result["skills"] = Json::Array(skills);
        Ok(result)
    }

    pub fn get_skill(&self, uri: &str) -> Result<Json, String> {
        let (app, rel) = self.location(uri)?;
        let is_skill_md = rel.file_name().map(|n| n == "SKILL.md").unwrap_or(false);
        if !is_skill_md || rel.components().count() < 2 {
            return Err(invalid("Expected a skill's SKILL.md URI"));
        }
        let mut out = json!({"skill": self.manifest_entry(&app, &rel)?});
        out["ttlMs"] = cache_policy()["ttlMs"].clone();
        out["cacheScope"] = cache_policy()["cacheScope"].clone();
        Ok(out)
    }

    pub fn read_resource(&self, uri: &str) -> Result<Json, String> {
        let (app, rel) = self.location(uri)?;
        let parent = rel.parent().map(|p| p.to_path_buf()).unwrap_or_default();
        if self.owner(&app, &parent).is_none() {
            return Err(invalid("Unknown skill resource"));
        }
        let content = self.read(&app, &rel)?;
        let mut resource = json!({"uri": uri, "mimeType": mime_type(&rel)});
        match String::from_utf8(content.clone()) {
            Ok(text) => resource["text"] = Json::String(text),
            Err(_) => {
                resource["blob"] = Json::String(STANDARD.encode(&content));
            }
        }
        Ok(json!({"contents": [resource], "ttlMs": CACHE_TTL_MS, "cacheScope": "private"}))
    }

    pub fn read_directory(&self, uri: &str, cursor: Option<&str>) -> Result<Json, String> {
        let (app, rel) = self.location(uri)?;
        let root = self.root(&app)?.to_path_buf();
        let folder = root.join(&rel);
        if !is_dir(&folder) {
            // Synthetic directory: intermediate path towards nested skills.
            let mut children_set: Vec<PathBuf> = Vec::new();
            for (skill_app, skill_path) in self.skill_paths() {
                if skill_app != app {
                    continue;
                }
                if skill_path.starts_with(&rel)
                    && skill_path.components().count() > rel.components().count() + 1
                {
                    let child: PathBuf = skill_path
                        .components()
                        .take(rel.components().count() + 1)
                        .map(|c| c.as_os_str())
                        .collect();
                    if !children_set.contains(&child) {
                        children_set.push(child);
                    }
                }
            }
            if children_set.is_empty() {
                return Err(invalid("Unknown skill directory"));
            }
            let resources: Vec<Json> = children_set
                .iter()
                .map(|child| self.metadata(&app, child, true))
                .collect();
            return page(resources, "resources", cursor, uri);
        }
        let _ = folder;
        let resources = if self.owner(&app, &rel).is_some() || rel.as_os_str().is_empty() {
            let mut entries = Vec::new();
            if let Ok(rd) = std::fs::read_dir(root.join(&rel)) {
                let mut items: Vec<_> = rd.flatten().collect();
                items.sort_by_key(|e| e.file_name());
                for entry in items {
                    let name = entry.file_name();
                    if name.to_string_lossy().starts_with('.') {
                        continue;
                    }
                    let path = entry.path();
                    if is_symlink(&path) {
                        continue;
                    }
                    let child_rel = rel.join(&name);
                    if path.is_dir() {
                        entries.push(self.metadata(&app, &child_rel, true));
                    } else if path.is_file() {
                        entries.push(self.metadata(&app, &child_rel, false));
                    }
                }
            }
            entries
        } else {
            // Not a skill-owned directory: expose only the intermediate
            // directories that lead to nested SKILL.md files.
            let mut children_set: Vec<PathBuf> = Vec::new();
            for (skill_app, skill_path) in self.skill_paths() {
                if skill_app != app {
                    continue;
                }
                if skill_path.starts_with(&rel)
                    && skill_path.components().count() > rel.components().count() + 1
                {
                    let child: PathBuf = skill_path
                        .components()
                        .take(rel.components().count() + 1)
                        .map(|c| c.as_os_str())
                        .collect();
                    if !children_set.contains(&child) {
                        children_set.push(child);
                    }
                }
            }
            if children_set.is_empty() {
                return Err(invalid("Unknown skill directory"));
            }
            children_set
                .iter()
                .map(|child| self.metadata(&app, child, true))
                .collect()
        };
        page(resources, "resources", cursor, uri)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("doktype-skills-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_skill(root: &Path, app: &str, skill: &str) -> PathBuf {
        let dir = root.join(app).join(skill);
        std::fs::create_dir_all(dir.join("references")).unwrap();
        std::fs::write(
            dir.join("SKILL.md"),
            "---\nname: demo-skill\ndescription: Demonstrates skills\n---\n# Demo\n",
        )
        .unwrap();
        std::fs::write(dir.join("references").join("guide.md"), "# Guide\n").unwrap();
        std::fs::write(dir.join("data.json"), "{\"a\": 1}").unwrap();
        dir
    }

    #[test]
    fn frontmatter_validation() {
        let good =
            parse_frontmatter("---\nname: demo-skill\ndescription: Demo\n---\nbody").unwrap();
        assert_eq!(good["name"], json!("demo-skill"));
        assert!(parse_frontmatter("no frontmatter").is_err());
        assert!(parse_frontmatter("---\nname: Bad_Name\ndescription: x\n---\n").is_err());
        assert!(parse_frontmatter("---\nname: demo-skill\n---\n").is_err());
        let nested = parse_frontmatter(
            "---\nname: demo-skill\ndescription: Demo\nmetadata:\n  author: doktype\n---\n",
        )
        .unwrap();
        assert_eq!(nested["metadata"]["author"], json!("doktype"));
    }

    #[test]
    fn catalog_lists_and_reads() {
        let base = temp_root("catalog");
        write_skill(&base, "myapp", "demo-skill");
        std::fs::write(base.join("myapp").join("demo-skill").join(".hidden"), "x").unwrap();
        let catalog = SkillCatalog {
            apps: BTreeMap::from([("myapp".to_string(), base.join("myapp"))]),
        };
        let listed = catalog.list_skills(None).unwrap();
        let skills = listed["skills"].as_array().unwrap();
        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0]["uri"], json!("skill://myapp/demo-skill/SKILL.md"));
        assert_eq!(skills[0]["frontmatter"]["name"], json!("demo-skill"));
        let uris: Vec<&str> = skills[0]["resources"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|r| r["uri"].as_str())
            .collect();
        assert!(
            uris.iter().any(|u| u.contains("references/guide.md")),
            "{uris:?}"
        );
        assert!(!uris.iter().any(|u| u.contains(".hidden")), "{uris:?}");

        let read = catalog
            .read_resource("skill://myapp/demo-skill/references/guide.md")
            .unwrap();
        assert_eq!(read["contents"][0]["text"], json!("# Guide\n"));
        assert_eq!(read["contents"][0]["mimeType"], json!("text/markdown"));

        let dir = catalog
            .read_directory("skill://myapp/demo-skill", None)
            .unwrap();
        let names: Vec<&str> = dir["resources"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|r| r["name"].as_str())
            .collect();
        assert!(names.contains(&"references"), "{names:?}");

        assert!(catalog.read_resource("skill://myapp/../etc").is_err());
        assert!(catalog
            .read_resource("skill://myapp/demo-skill/%2e%2e/secret")
            .is_err());
        std::fs::remove_dir_all(&base).ok();
    }

    #[test]
    fn page_cursor_roundtrip() {
        let items: Vec<Json> = (0..60)
            .map(|i| json!({"uri": format!("skill://a/s{i:02}/SKILL.md")}))
            .collect();
        let first = page(items.clone(), "skills", None, "skills/list").unwrap();
        assert_eq!(first["skills"].as_array().unwrap().len(), 50);
        let cursor = first["nextCursor"].as_str().unwrap().to_string();
        let second = page(items.clone(), "skills", Some(&cursor), "skills/list").unwrap();
        assert_eq!(second["skills"].as_array().unwrap().len(), 10);
        assert!(page(items.clone(), "skills", Some("bogus"), "skills/list").is_err());
    }

    #[test]
    fn uri_canonical_encoding() {
        assert_eq!(quote_path("a b/c.md"), "a%20b/c.md");
        assert_eq!(percent_decode("a%20b").unwrap(), "a b");
        assert!(percent_decode("%zz").is_err());
        let _ = path_mode(Path::new("/nonexistent"));
    }
}
