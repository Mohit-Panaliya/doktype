//! PO (gettext Portable Object) import/export for `Translation` rows.
//!
//! Frappe ships per-app `.po` files and syncs them into `tabTranslation`;
//! doktype has no app files at runtime, so the analogue is a pair of
//! admin methods (`doktype.translate.import_po` / `.export_po`) carrying
//! the PO text over the API. The format handling mirrors gettext:
//!
//! * `msgctxt` maps to `Translation.context`;
//! * `msgid_plural` maps to `source_text_plural`, and plural forms
//!   `msgstr[0..n]` map to `translated_text` (= [0]) plus the JSON list
//!   in `translated_text_plural` (= [1..]);
//! * multiline strings (`"..."` continuations) and C-style escapes are
//!   joined/unescaped on parse and re-escaped on render;
//! * the header entry (`msgid ""`) is metadata, never a Translation row.

/// One PO entry. `msgstrs[0]` is the singular translation; any further
/// forms are plural translations in index order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PoEntry {
    pub context: Option<String>,
    pub msgid: String,
    pub msgid_plural: Option<String>,
    pub msgstrs: Vec<String>,
}

fn unescape_po_string(token: &str) -> String {
    // token includes the surrounding quotes.
    let inner = token
        .trim()
        .strip_prefix('"')
        .unwrap_or(token.trim())
        .strip_suffix('"')
        .unwrap_or(token.trim());
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('r') => out.push('\r'),
                Some(other) => out.push(other),
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn escape_po_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            _ => out.push(c),
        }
    }
    out
}

/// Parse PO text into entries. Comments and blank lines separate/annotate
/// entries; obsolete (`#~`) entries are skipped. A malformed entry (an
/// `msgid` with no `msgstr`, or an unterminated string) ends the parse
/// with an error naming the line, so a bad import fails loudly instead
/// of half-applying.
pub fn parse_po(content: &str) -> Result<Vec<PoEntry>, String> {
    #[derive(Default)]
    struct Current {
        context: Option<String>,
        msgid: Option<String>,
        msgid_plural: Option<String>,
        msgstrs: Vec<String>,
        target: Option<Target>,
    }
    #[derive(Clone, Copy)]
    enum Target {
        Context,
        Msgid,
        MsgidPlural,
        Msgstr(usize),
    }

    let mut entries = Vec::new();
    let mut cur = Current::default();
    let mut obsolete = false;

    let finish = |cur: &mut Current, entries: &mut Vec<PoEntry>| {
        if let Some(msgid) = cur.msgid.take() {
            entries.push(PoEntry {
                context: cur.context.take(),
                msgid,
                msgid_plural: cur.msgid_plural.take(),
                msgstrs: std::mem::take(&mut cur.msgstrs),
            });
        }
        cur.target = None;
    };

    for (lineno, raw) in content.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() {
            finish(&mut cur, &mut entries);
            obsolete = false;
            continue;
        }
        if line.starts_with("#~") {
            obsolete = true;
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        if obsolete {
            continue;
        }
        let err = |msg: &str| format!("PO parse error at line {}: {msg}", lineno + 1);
        if let Some(rest) = line.strip_prefix("msgctxt") {
            finish(&mut cur, &mut entries);
            cur.context = Some(parse_string_token(rest.trim()).ok_or_else(|| err("bad msgctxt"))?);
            cur.target = Some(Target::Context);
        } else if let Some(rest) = line.strip_prefix("msgid_plural") {
            cur.msgid_plural =
                Some(parse_string_token(rest.trim()).ok_or_else(|| err("bad msgid_plural"))?);
            cur.target = Some(Target::MsgidPlural);
        } else if let Some(rest) = line.strip_prefix("msgid") {
            finish(&mut cur, &mut entries);
            cur.msgid = Some(parse_string_token(rest.trim()).ok_or_else(|| err("bad msgid"))?);
            cur.target = Some(Target::Msgid);
        } else if let Some(rest) = line.strip_prefix("msgstr[") {
            let close = rest.find(']').ok_or_else(|| err("bad msgstr index"))?;
            let idx: usize = rest[..close]
                .parse()
                .map_err(|_| err("bad msgstr index"))?;
            let value = parse_string_token(rest[close + 1..].trim())
                .ok_or_else(|| err("bad msgstr"))?;
            while cur.msgstrs.len() <= idx {
                cur.msgstrs.push(String::new());
            }
            cur.msgstrs[idx] = value;
            cur.target = Some(Target::Msgstr(idx));
        } else if let Some(rest) = line.strip_prefix("msgstr") {
            let value = parse_string_token(rest.trim()).ok_or_else(|| err("bad msgstr"))?;
            if cur.msgstrs.is_empty() {
                cur.msgstrs.push(value);
            } else {
                cur.msgstrs[0] = value;
            }
            cur.target = Some(Target::Msgstr(0));
        } else if line.starts_with('"') {
            let value = parse_string_token(line).ok_or_else(|| err("bad string continuation"))?;
            match cur.target {
                Some(Target::Context) => {
                    cur.context.get_or_insert_default().push_str(&value)
                }
                Some(Target::Msgid) => cur.msgid.get_or_insert_default().push_str(&value),
                Some(Target::MsgidPlural) => {
                    cur.msgid_plural.get_or_insert_default().push_str(&value)
                }
                Some(Target::Msgstr(idx)) => {
                    while cur.msgstrs.len() <= idx {
                        cur.msgstrs.push(String::new());
                    }
                    cur.msgstrs[idx].push_str(&value);
                }
                None => return Err(err("string continuation without a preceding keyword")),
            }
        } else {
            return Err(err(&format!("unrecognised line: {line}")));
        }
    }
    finish(&mut cur, &mut entries);
    Ok(entries
        .into_iter()
        .filter(|e| !(e.msgid.is_empty() && e.msgid_plural.is_none()))
        .collect())
}

fn parse_string_token(text: &str) -> Option<String> {
    let text = text.trim();
    if !text.starts_with('"') {
        return None;
    }
    // Find the closing quote that is not escaped.
    let mut escaped = false;
    for (i, c) in text.char_indices().skip(1) {
        if escaped {
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if c == '"' {
            return Some(unescape_po_string(&text[..=i]));
        }
    }
    None
}

/// `Plural-Forms` header value for common languages (gettext rules);
/// defaults to the English rule.
pub fn plural_forms(language: &str) -> &'static str {
    match language.split(['-', '_']).next().unwrap_or(language) {
        "ja" | "zh" | "ko" | "vi" | "th" => "nplurals=1; plural=0;",
        "fr" | "pt" | "hi" => "nplurals=2; plural=(n > 1);",
        "ru" | "uk" | "pl" | "cs" | "sk" | "hr" | "sr" | "bs" => {
            "nplurals=3; plural=(n%10==1 && n%100!=11 ? 0 : n%10>=2 && n%10<=4 && (n%100<10 || n%100>=20) ? 1 : 2);"
        }
        "ar" => "nplurals=6; plural=n==0 ? 0 : n==1 ? 1 : n==2 ? 2 : n%100>=3 && n%100<=10 ? 3 : n%100>=11 && n%100<=99 ? 4 : 5;",
        _ => "nplurals=2; plural=(n != 1);",
    }
}

/// Render entries as PO text with a standard header for `language`.
pub fn render_po(entries: &[PoEntry], language: &str) -> String {
    let mut out = String::new();
    out.push_str("msgid \"\"\n");
    let header = format!(
        "Project-Id-Version: doktype\\nLanguage: {language}\\nContent-Type: text/plain; charset=UTF-8\\nPlural-Forms: {}\\n",
        plural_forms(language)
    );
    out.push_str(&format!("msgstr \"{}\"\n", escape_po_string(&header)));
    for entry in entries {
        out.push('\n');
        if let Some(context) = &entry.context {
            out.push_str(&format!("msgctxt \"{}\"\n", escape_po_string(context)));
        }
        out.push_str(&format!("msgid \"{}\"\n", escape_po_string(&entry.msgid)));
        if let Some(plural) = &entry.msgid_plural {
            out.push_str(&format!(
                "msgid_plural \"{}\"\n",
                escape_po_string(plural)
            ));
            let forms: Vec<String> = if entry.msgstrs.is_empty() {
                vec![String::new(), String::new()]
            } else {
                entry.msgstrs.clone()
            };
            for (i, form) in forms.iter().enumerate() {
                out.push_str(&format!("msgstr[{}] \"{}\"\n", i, escape_po_string(form)));
            }
        } else {
            let form = entry.msgstrs.first().cloned().unwrap_or_default();
            out.push_str(&format!("msgstr \"{}\"\n", escape_po_string(&form)));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_header_context_plural_and_multiline() {
        let po = "msgid \"\"\nmsgstr \"Project-Id-Version: x\\n\"\n\n\
            msgctxt \"button\"\nmsgid \"Save\"\nmsgstr \"Speichern\"\n\n\
            msgid \"One task\"\nmsgid_plural \"%d tasks\"\n\
            msgstr[0] \"%d Aufgabe\"\nmsgstr[1] \"%d Aufgaben\"\n\n\
            msgid \"Multi \"\n\"line \"\n\"source\"\nmsgstr \"Mehr\\nzeilig\"\n";
        let entries = parse_po(po).unwrap();
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].context.as_deref(), Some("button"));
        assert_eq!(entries[1].msgid_plural.as_deref(), Some("%d tasks"));
        assert_eq!(entries[1].msgstrs, ["%d Aufgabe", "%d Aufgaben"]);
        assert_eq!(entries[2].msgid, "Multi line source");
        assert_eq!(entries[2].msgstrs, ["Mehr\nzeilig"]);
    }

    #[test]
    fn roundtrip_render_parse() {
        let entries = vec![
            PoEntry {
                context: Some("menu".into()),
                msgid: "File \"Open\"".into(),
                msgid_plural: None,
                msgstrs: vec!["Datei öffnen".into()],
            },
            PoEntry {
                context: None,
                msgid: "%d file".into(),
                msgid_plural: Some("%d files".into()),
                msgstrs: vec!["%d Datei".into(), "%d Dateien".into()],
            },
        ];
        let rendered = render_po(&entries, "de");
        assert!(rendered.contains("Plural-Forms:"));
        assert_eq!(parse_po(&rendered).unwrap(), entries);
    }

    #[test]
    fn rejects_malformed_input() {
        assert!(parse_po("msgid \"unterminated\n").is_err());
        assert!(parse_po("\"orphan\"\n").is_err());
        assert!(parse_po("bogus line\n").is_err());
    }

    #[test]
    fn plural_rules_by_language() {
        assert!(plural_forms("en-US").contains("nplurals=2"));
        assert!(plural_forms("ja").contains("nplurals=1"));
        assert!(plural_forms("ru").contains("nplurals=3"));
    }
}
