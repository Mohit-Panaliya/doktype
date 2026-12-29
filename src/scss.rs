//! SCSS subset compiler for Website Theme `custom_scss` (Frappe compiles
//! theme SCSS with a full Sass pipeline; doktype has no Sass dependency).
//!
//! Supported: `$variable` definitions and substitution (sequential,
//! site-wide scope), `#{...}` interpolation of variables, nested rules
//! with comma-separated selector lists (cartesian combination, `&`
//! parent references), `//` and `/* */` comments, `@media`/`@supports`
//! blocks (including bubbling out of rules), and `@import` passthrough
//! (external URLs work; local partials are not resolved — the compiled
//! output keeps the statement). Unknown functions pass through verbatim.
//! Undefined variables and unbalanced braces are errors.

use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq)]
enum Node {
    VarDef {
        name: String,
        value: String,
    },
    Decl {
        name: String,
        value: String,
    },
    Rule {
        selector: String,
        children: Vec<Node>,
    },
    AtRule {
        name: String,
        prelude: String,
        children: Vec<Node>,
    },
    Raw(String),
}

struct Parser<'a> {
    chars: Vec<char>,
    pos: usize,
    src: &'a str,
}

impl<'a> Parser<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            chars: src.chars().collect(),
            pos: 0,
            src,
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos += 1;
        Some(c)
    }

    fn skip_trivia(&mut self) -> Result<(), String> {
        loop {
            match self.peek() {
                Some(c) if c.is_whitespace() => {
                    self.pos += 1;
                }
                Some('/') if self.chars.get(self.pos + 1) == Some(&'/') => {
                    while let Some(c) = self.bump() {
                        if c == '\n' {
                            break;
                        }
                    }
                }
                Some('/') if self.chars.get(self.pos + 1) == Some(&'*') => {
                    self.pos += 2;
                    let mut closed = false;
                    while let Some(c) = self.bump() {
                        if c == '*' && self.peek() == Some('/') {
                            self.bump();
                            closed = true;
                            break;
                        }
                    }
                    if !closed {
                        return Err("unterminated block comment".into());
                    }
                }
                _ => return Ok(()),
            }
        }
    }

    /// Read one statement up to (and consuming) a top-level `;`, `{` or
    /// `}`. Returns (text, terminator) where terminator is `}` when the
    /// enclosing block ended (text may hold a final declaration without
    /// semicolon).
    fn read_statement(&mut self) -> Result<(String, char), String> {
        let mut text = String::new();
        let mut depth_paren = 0i32;
        let mut quote: Option<char> = None;
        while let Some(c) = self.bump() {
            match (quote, c) {
                (Some(q), _) => {
                    text.push(c);
                    if c == q {
                        quote = None;
                    }
                }
                (None, '"' | '\'') => {
                    quote = Some(c);
                    text.push(c);
                }
                (None, '(') => {
                    depth_paren += 1;
                    text.push(c);
                }
                (None, ')') => {
                    depth_paren -= 1;
                    text.push(c);
                }
                (None, '{') if depth_paren == 0 => return Ok((text, '{')),
                (None, ';') if depth_paren == 0 => return Ok((text, ';')),
                (None, '}') if depth_paren == 0 => return Ok((text, '}')),
                (None, '#') if self.peek() == Some('{') => {
                    // Interpolation: copy verbatim through the matching }.
                    text.push(c);
                    text.push(self.bump().unwrap_or('{'));
                    let mut depth = 1i32;
                    while depth > 0 {
                        match self.bump() {
                            Some('{') => {
                                depth += 1;
                                text.push('{');
                            }
                            Some('}') => {
                                depth -= 1;
                                text.push('}');
                            }
                            Some(other) => text.push(other),
                            None => return Err("unterminated interpolation".into()),
                        }
                    }
                }
                _ => text.push(c),
            }
        }
        if quote.is_some() {
            return Err("unterminated string".into());
        }
        Err(format!(
            "unexpected end of SCSS input near: {}",
            &self.src[self.byte_pos().saturating_sub(40)..self.byte_pos()]
        ))
    }

    fn byte_pos(&self) -> usize {
        self.chars[..self.pos.min(self.chars.len())]
            .iter()
            .map(|c| c.len_utf8())
            .sum()
    }

    fn parse_block(&mut self, top_level: bool) -> Result<Vec<Node>, String> {
        let mut nodes = Vec::new();
        loop {
            self.skip_trivia()?;
            match self.peek() {
                None => {
                    if top_level {
                        return Ok(nodes);
                    }
                    return Err("unbalanced braces: missing closing }".into());
                }
                Some('}') => {
                    if top_level {
                        return Err("unbalanced braces: unexpected }".into());
                    }
                    self.bump();
                    return Ok(nodes);
                }
                _ => {}
            }
            let (raw, term) = self.read_statement()?;
            let stmt = raw.trim();
            match term {
                '{' => {
                    let children = self.parse_block(false)?;
                    if let Some(at) = stmt.strip_prefix('@') {
                        let (name, prelude) = match at.split_once(char::is_whitespace) {
                            Some((n, p)) => (n.trim().to_string(), p.trim().to_string()),
                            None => (at.trim().to_string(), String::new()),
                        };
                        nodes.push(Node::AtRule {
                            name,
                            prelude,
                            children,
                        });
                    } else if stmt.is_empty() {
                        return Err("missing selector before {".into());
                    } else if let Some(rest) = stmt.strip_prefix('@') {
                        nodes.push(Node::AtRule {
                            name: rest.trim().to_string(),
                            prelude: String::new(),
                            children,
                        });
                    } else {
                        nodes.push(Node::Rule {
                            selector: collapse_ws(stmt),
                            children,
                        });
                    }
                }
                ';' | '}' => {
                    if !stmt.is_empty() {
                        nodes.push(classify_statement(stmt)?);
                    }
                    if term == '}' {
                        if top_level {
                            return Err("unbalanced braces: unexpected }".into());
                        }
                        return Ok(nodes);
                    }
                }
                _ => unreachable!(),
            }
        }
    }
}

fn collapse_ws(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn classify_statement(stmt: &str) -> Result<Node, String> {
    if let Some(rest) = stmt.strip_prefix('@') {
        // Block-less at-rules (@import, @charset, ...): preserved verbatim.
        return Ok(Node::Raw(format!("@{rest};")));
    }
    if let Some(rest) = stmt.strip_prefix('$') {
        let (name, value) = rest
            .split_once(':')
            .ok_or_else(|| format!("bad variable definition: {stmt}"))?;
        return Ok(Node::VarDef {
            name: name.trim().to_string(),
            value: collapse_ws(value.trim()),
        });
    }
    let (name, value) = stmt
        .split_once(':')
        .ok_or_else(|| format!("bad declaration: {stmt}"))?;
    Ok(Node::Decl {
        name: name.trim().to_string(),
        value: collapse_ws(value.trim()),
    })
}

fn substitute(text: &str, vars: &HashMap<String, String>) -> Result<String, String> {
    let mut out = String::with_capacity(text.len());
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        // Interpolation #{$var}
        if chars[i] == '#' && chars.get(i + 1) == Some(&'{') {
            let mut j = i + 2;
            let mut name = String::new();
            while j < chars.len() && chars[j] != '}' {
                name.push(chars[j]);
                j += 1;
            }
            if j >= chars.len() {
                return Err("unterminated interpolation".into());
            }
            let key = name.trim().trim_start_matches('$');
            let value = vars
                .get(key)
                .ok_or_else(|| format!("undefined variable ${key}"))?;
            out.push_str(value);
            i = j + 1;
            continue;
        }
        if chars[i] == '$' {
            let mut j = i + 1;
            let mut name = String::new();
            while j < chars.len()
                && (chars[j].is_ascii_alphanumeric() || chars[j] == '-' || chars[j] == '_')
            {
                name.push(chars[j]);
                j += 1;
            }
            if name.is_empty() {
                out.push('$');
                i += 1;
                continue;
            }
            let value = vars
                .get(&name)
                .ok_or_else(|| format!("undefined variable ${name}"))?;
            out.push_str(value);
            i = j;
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    Ok(out)
}

fn split_selectors(selector: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut current = String::new();
    for c in selector.chars() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(current.trim().to_string());
                current = String::new();
                continue;
            }
            _ => {}
        }
        current.push(c);
    }
    if !current.trim().is_empty() {
        parts.push(current.trim().to_string());
    }
    parts
}

fn combine_selectors(parents: &[String], children: &[String]) -> Vec<String> {
    if parents.is_empty() {
        return children.to_vec();
    }
    let mut out = Vec::new();
    for parent in parents {
        for child in children {
            if child.contains('&') {
                out.push(child.replace('&', parent));
            } else {
                out.push(format!("{parent} {child}"));
            }
        }
    }
    out
}

fn emit(
    nodes: &[Node],
    parents: &[String],
    vars: &mut HashMap<String, String>,
    out: &mut String,
) -> Result<(), String> {
    // Declarations belonging to the current selector context first,
    // with variable definitions applied in source order.
    let mut decls: Vec<String> = Vec::new();
    for node in nodes {
        match node {
            Node::VarDef { name, value } => {
                let resolved = substitute(value, vars)?;
                vars.insert(name.clone(), resolved);
            }
            Node::Decl { name, value } => {
                if parents.is_empty() {
                    // Top-level declarations are not valid CSS; keep raw
                    // at-rules only. A stray declaration is an error in
                    // Sass too.
                    return Err(format!("declaration outside a rule: {name}"));
                }
                decls.push(format!("{name}: {};", substitute(value, vars)?));
            }
            _ => {}
        }
    }
    if !decls.is_empty() {
        out.push_str(&format!(
            "{} {{ {} }}\n",
            parents.join(", "),
            decls.join(" ")
        ));
    }
    for node in nodes {
        match node {
            Node::Rule { selector, children } => {
                let resolved = substitute(selector, vars)?;
                let child_selectors = combine_selectors(parents, &split_selectors(&resolved));
                emit(children, &child_selectors, vars, out)?;
            }
            Node::AtRule {
                name,
                prelude,
                children,
            } => {
                let resolved = substitute(prelude, vars)?;
                let mut inner = String::new();
                emit(children, parents, vars, &mut inner)?;
                let header = if resolved.is_empty() {
                    format!("@{name}")
                } else {
                    format!("@{name} {resolved}")
                };
                out.push_str(&format!("{header} {{ {inner}}}\n"));
            }
            Node::Raw(text) => {
                out.push_str(text);
                out.push('\n');
            }
            _ => {}
        }
    }
    Ok(())
}

/// Compile SCSS (subset, see module docs) to CSS. `initial_vars` are
/// pre-defined variables (theme colors/fonts), without the `$` prefix.
pub fn compile_scss(source: &str, initial_vars: &[(String, String)]) -> Result<String, String> {
    let mut parser = Parser::new(source);
    let nodes = parser.parse_block(true)?;
    let mut vars: HashMap<String, String> = initial_vars.iter().cloned().collect();
    let mut out = String::new();
    emit(&nodes, &[], &mut vars, &mut out)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compile(src: &str) -> Result<String, String> {
        compile_scss(src, &[])
    }

    #[test]
    fn variables_and_nesting() {
        let css = compile(
            "$brand: rgb(1, 2, 3);\n.hero { color: $brand; .title { font-weight: bold; } &:hover { color: red; } }",
        )
        .unwrap();
        assert!(css.contains(".hero { color: rgb(1, 2, 3); }"), "{css}");
        assert!(css.contains(".hero .title { font-weight: bold; }"), "{css}");
        assert!(css.contains(".hero:hover { color: red; }"), "{css}");
    }

    #[test]
    fn comma_selectors_cartesian() {
        let css = compile(".a, .b { .c, .d { x: 1; } }").unwrap();
        assert!(
            css.contains(".a .c, .a .d, .b .c, .b .d { x: 1; }"),
            "{css}"
        );
    }

    #[test]
    fn media_bubbles_and_nests() {
        let css = compile(
            ".card { color: black; @media (max-width: 600px) { color: white; .inner { x: 1; } } }",
        )
        .unwrap();
        assert!(css.contains(".card { color: black; }"), "{css}");
        assert!(css.contains("@media (max-width: 600px)"), "{css}");
        assert!(css.contains(".card { color: white; }"), "{css}");
        assert!(css.contains(".card .inner { x: 1; }"), "{css}");
    }

    #[test]
    fn comments_and_interpolation() {
        let css = compile(
            "// gone\n$w: 10px;\n/* also gone */ .box { width: #{$w}; margin: calc(#{$w} / 2); }",
        )
        .unwrap();
        assert!(css.contains("width: 10px;"), "{css}");
        assert!(css.contains("margin: calc(10px / 2);"), "{css}");
        assert!(!css.contains("gone"), "{css}");
    }

    #[test]
    fn initial_vars_and_import_passthrough() {
        let css = compile_scss(
            "@import url(\"https://fonts.example/x.css\");\na { color: $primary-color; }",
            &[("primary-color".to_string(), "#123456".to_string())],
        )
        .unwrap();
        assert!(css.contains("@import url("), "{css}");
        assert!(css.contains("color: #123456;"), "{css}");
    }

    #[test]
    fn errors_are_loud() {
        assert!(compile("a { color: $missing; }").is_err());
        assert!(compile("a { color: red;").is_err());
        assert!(compile("color: red;").is_err());
        assert!(compile("a { color: red; }}").is_err());
    }
}
