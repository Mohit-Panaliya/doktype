//! SCSS subset compiler for Website Theme `custom_scss` (Frappe compiles
//! theme SCSS with a full Sass pipeline; doktype has no Sass dependency).
//!
//! Supported: `$variable` definitions and substitution (sequential,
//! site-wide scope), `#{...}` interpolation of variables, Sass color functions
//! (lighten/darken/mix/transparentize/opacify/rgba/red/green/blue),
//! `@mixin`/`@include` (declaration bodies; block-form `@content`
//! unsupported), nested rules
//! with comma-separated selector lists (cartesian combination, `&`
//! parent references), `//` and `/* */` comments, `@media`/`@supports`
//! blocks (including bubbling out of rules), and `@import` passthrough
//! (external URLs work; local partials are not resolved — the compiled
//! output keeps the statement). Unknown functions pass through verbatim.
//! Undefined variables and unbalanced braces are errors.

use std::collections::HashMap;

type MixinParams = Vec<(String, Option<String>)>;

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
    MixinDef {
        name: String,
        params: MixinParams,
        children: Vec<Node>,
    },
    Include {
        name: String,
        args: Vec<String>,
    },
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
                    if let Some(rest) = stmt.strip_prefix("@mixin") {
                        let (name, params) = parse_mixin_signature(rest.trim())?;
                        nodes.push(Node::MixinDef {
                            name,
                            params,
                            children,
                        });
                    } else if stmt.starts_with("@include") {
                        return Err("block-form @include (with @content) is not supported".into());
                    } else if let Some(at) = stmt.strip_prefix('@') {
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
    if let Some(rest) = stmt.strip_prefix("@include") {
        let (name, args) = parse_include(rest.trim())?;
        return Ok(Node::Include { name, args });
    }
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

fn split_top_commas(text: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut current = String::new();
    let mut quote: Option<char> = None;
    for c in text.chars() {
        match (quote, c) {
            (Some(q), _) => {
                current.push(c);
                if c == q {
                    quote = None;
                }
            }
            (None, '"' | '\'') => {
                quote = Some(c);
                current.push(c);
            }
            (None, '(' | '[') => {
                depth += 1;
                current.push(c);
            }
            (None, ')' | ']') => {
                depth -= 1;
                current.push(c);
            }
            (None, ',') if depth == 0 => {
                parts.push(current.trim().to_string());
                current = String::new();
            }
            _ => current.push(c),
        }
    }
    if !current.trim().is_empty() || !parts.is_empty() {
        parts.push(current.trim().to_string());
    }
    parts
}

fn parse_mixin_signature(rest: &str) -> Result<(String, MixinParams), String> {
    let (name, params_text) = match rest.split_once('(') {
        Some((n, p)) => (n.trim().to_string(), p.trim().trim_end_matches(')')),
        None => (rest.trim().to_string(), ""),
    };
    if name.is_empty() {
        return Err("bad @mixin signature".into());
    }
    let mut params = Vec::new();
    if !params_text.is_empty() {
        for part in split_top_commas(params_text) {
            let (pname, default) = match part.split_once(':') {
                Some((n, d)) => (
                    n.trim().trim_start_matches('$').to_string(),
                    Some(d.trim().to_string()),
                ),
                None => (part.trim().trim_start_matches('$').to_string(), None),
            };
            if pname.is_empty() {
                return Err("bad @mixin parameter".into());
            }
            params.push((pname, default));
        }
    }
    Ok((name, params))
}

fn parse_include(rest: &str) -> Result<(String, Vec<String>), String> {
    let (name, args_text) = match rest.split_once('(') {
        Some((n, p)) => (n.trim().to_string(), p.trim().trim_end_matches(')')),
        None => (rest.trim().to_string(), ""),
    };
    if name.is_empty() {
        return Err("bad @include".into());
    }
    let args = if args_text.is_empty() {
        Vec::new()
    } else {
        split_top_commas(args_text)
    };
    Ok((name, args))
}

#[derive(Debug, Clone, Copy)]
struct Scolor {
    r: f64,
    g: f64,
    b: f64,
    a: f64,
}

fn named_color(name: &str) -> Option<Scolor> {
    let (r, g, b, a) = match name {
        "black" => (0.0, 0.0, 0.0, 1.0),
        "white" => (255.0, 255.0, 255.0, 1.0),
        "red" => (255.0, 0.0, 0.0, 1.0),
        "green" => (0.0, 128.0, 0.0, 1.0),
        "blue" => (0.0, 0.0, 255.0, 1.0),
        "gray" | "grey" => (128.0, 128.0, 128.0, 1.0),
        "silver" => (192.0, 192.0, 192.0, 1.0),
        "maroon" => (128.0, 0.0, 0.0, 1.0),
        "purple" => (128.0, 0.0, 128.0, 1.0),
        "fuchsia" | "magenta" => (255.0, 0.0, 255.0, 1.0),
        "lime" => (0.0, 255.0, 0.0, 1.0),
        "olive" => (128.0, 128.0, 0.0, 1.0),
        "yellow" => (255.0, 255.0, 0.0, 1.0),
        "navy" => (0.0, 0.0, 128.0, 1.0),
        "teal" => (0.0, 128.0, 128.0, 1.0),
        "aqua" | "cyan" => (0.0, 255.0, 255.0, 1.0),
        "orange" => (255.0, 165.0, 0.0, 1.0),
        "pink" => (255.0, 192.0, 203.0, 1.0),
        "brown" => (165.0, 42.0, 42.0, 1.0),
        "transparent" => (0.0, 0.0, 0.0, 0.0),
        _ => return None,
    };
    Some(Scolor { r, g, b, a })
}

fn parse_color(text: &str) -> Result<Scolor, String> {
    let text = text.trim().to_lowercase();
    if let Some(c) = named_color(&text) {
        return Ok(c);
    }
    if let Some(hex) = text.strip_prefix('#') {
        let value = |s: &str| u32::from_str_radix(s, 16);
        return match hex.len() {
            3 => Ok(Scolor {
                r: value(&hex[0..1])
                    .map(|v| (v * 17) as f64)
                    .map_err(|_| format!("bad color {text}"))?,
                g: value(&hex[1..2])
                    .map(|v| (v * 17) as f64)
                    .map_err(|_| format!("bad color {text}"))?,
                b: value(&hex[2..3])
                    .map(|v| (v * 17) as f64)
                    .map_err(|_| format!("bad color {text}"))?,
                a: 1.0,
            }),
            6 => Ok(Scolor {
                r: value(&hex[0..2])
                    .map(|v| v as f64)
                    .map_err(|_| format!("bad color {text}"))?,
                g: value(&hex[2..4])
                    .map(|v| v as f64)
                    .map_err(|_| format!("bad color {text}"))?,
                b: value(&hex[4..6])
                    .map(|v| v as f64)
                    .map_err(|_| format!("bad color {text}"))?,
                a: 1.0,
            }),
            _ => Err(format!("bad color {text}")),
        };
    }
    for prefix in ["rgba(", "rgb("] {
        if let Some(inner) = text.strip_prefix(prefix).and_then(|s| s.strip_suffix(')')) {
            let parts: Vec<&str> = inner.split(',').collect();
            if parts.len() < 3 {
                break;
            }
            let channel = |s: &str| -> Result<f64, String> {
                let s = s.trim();
                if let Some(pct) = s.strip_suffix('%') {
                    pct.parse::<f64>()
                        .map(|v| v * 255.0 / 100.0)
                        .map_err(|_| format!("bad color {text}"))
                } else {
                    s.parse::<f64>().map_err(|_| format!("bad color {text}"))
                }
            };
            let alpha = if parts.len() > 3 {
                let a = parts[3].trim();
                if let Some(pct) = a.strip_suffix('%') {
                    pct.parse::<f64>().map(|v| v / 100.0)
                } else {
                    a.parse::<f64>()
                }
                .map_err(|_| format!("bad color {text}"))?
            } else {
                1.0
            };
            return Ok(Scolor {
                r: channel(parts[0])?,
                g: channel(parts[1])?,
                b: channel(parts[2])?,
                a: alpha,
            });
        }
    }
    Err(format!("bad color {text}"))
}

fn color_css(c: &Scolor) -> String {
    let r = c.r.clamp(0.0, 255.0).round() as i64;
    let g = c.g.clamp(0.0, 255.0).round() as i64;
    let b = c.b.clamp(0.0, 255.0).round() as i64;
    if c.a >= 1.0 {
        format!("#{r:02x}{g:02x}{b:02x}")
    } else {
        let a = c.a.clamp(0.0, 1.0);
        let astr = format!("{a:.3}");
        let astr = astr.trim_end_matches('0').trim_end_matches('.');
        format!("rgba({r}, {g}, {b}, {astr})")
    }
}

fn rgb_to_hsl(c: &Scolor) -> (f64, f64, f64) {
    let (r, g, b) = (c.r / 255.0, c.g / 255.0, c.b / 255.0);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) / 2.0;
    if (max - min).abs() < f64::EPSILON {
        return (0.0, 0.0, l);
    }
    let d = max - min;
    let s = if l > 0.5 {
        d / (2.0 - max - min)
    } else {
        d / (max + min)
    };
    let h = if max == r {
        let mut h = (g - b) / d;
        if h < 0.0 {
            h += 6.0;
        }
        h
    } else if max == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    } * 60.0;
    (h, s, l)
}

fn hsl_to_rgb(h: f64, s: f64, l: f64, a: f64) -> Scolor {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = l - c / 2.0;
    let (r, g, b) = if h < 60.0 {
        (c, x, 0.0)
    } else if h < 120.0 {
        (x, c, 0.0)
    } else if h < 180.0 {
        (0.0, c, x)
    } else if h < 240.0 {
        (0.0, x, c)
    } else if h < 300.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    Scolor {
        r: (r + m) * 255.0,
        g: (g + m) * 255.0,
        b: (b + m) * 255.0,
        a,
    }
}

fn parse_amount(text: &str) -> Result<f64, String> {
    let text = text.trim();
    if let Some(pct) = text.strip_suffix('%') {
        pct.parse::<f64>()
            .map(|v| v / 100.0)
            .map_err(|_| format!("bad amount {text}"))
    } else {
        text.parse::<f64>()
            .map_err(|_| format!("bad amount {text}"))
    }
}

fn eval_color_function(name: &str, args: &[String]) -> Result<Option<String>, String> {
    let need = |n: usize, min: usize| -> Result<(), String> {
        if args.len() < min || args.len() > n {
            return Err(format!("{name}() expects {min} arguments"));
        }
        Ok(())
    };
    let result = match name {
        "lighten" | "darken" => {
            need(2, 2)?;
            let color = parse_color(&args[0])?;
            let amount = parse_amount(&args[1])?;
            let (h, s, l) = rgb_to_hsl(&color);
            let adjusted = if name == "lighten" {
                (l + amount).clamp(0.0, 1.0)
            } else {
                (l - amount).clamp(0.0, 1.0)
            };
            hsl_to_rgb(h, s, adjusted, color.a)
        }
        "mix" => {
            need(3, 2)?;
            let first = parse_color(&args[0])?;
            let second = parse_color(&args[1])?;
            let weight = if args.len() > 2 {
                parse_amount(&args[2])?
            } else {
                0.5
            };
            let w = weight.clamp(0.0, 1.0);
            Scolor {
                r: first.r * w + second.r * (1.0 - w),
                g: first.g * w + second.g * (1.0 - w),
                b: first.b * w + second.b * (1.0 - w),
                a: first.a * w + second.a * (1.0 - w),
            }
        }
        "transparentize" => {
            need(2, 2)?;
            let mut color = parse_color(&args[0])?;
            color.a = (color.a - parse_amount(&args[1])?).clamp(0.0, 1.0);
            color
        }
        "opacify" => {
            need(2, 2)?;
            let mut color = parse_color(&args[0])?;
            color.a = (color.a + parse_amount(&args[1])?).clamp(0.0, 1.0);
            color
        }
        "rgba" if args.len() == 2 => {
            let mut color = parse_color(&args[0])?;
            color.a = parse_amount(&args[1])?.clamp(0.0, 1.0);
            color
        }
        "red" | "green" | "blue" => {
            need(1, 1)?;
            let color = parse_color(&args[0])?;
            let value = match name {
                "red" => color.r,
                "green" => color.g,
                _ => color.b,
            };
            return Ok(Some(format!("{}", value.round() as i64)));
        }
        _ => return Ok(None),
    };
    Ok(Some(color_css(&result)))
}

const COLOR_FUNCTIONS: &[&str] = &[
    "lighten",
    "darken",
    "mix",
    "transparentize",
    "opacify",
    "rgba",
    "red",
    "green",
    "blue",
];

/// Evaluate supported Sass color functions in a value (after variable
/// substitution). Nested calls are resolved innermost-first by iteration.
fn eval_functions(text: &str) -> Result<String, String> {
    let mut current = text.to_string();
    for _ in 0..32 {
        let mut replaced = false;
        let chars: Vec<char> = current.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            let mut matched: Option<(&str, usize)> = None;
            for name in COLOR_FUNCTIONS {
                let name_chars: Vec<char> = name.chars().collect();
                if chars[i..].starts_with(&name_chars) {
                    let before_ok = i == 0
                        || !(chars[i - 1].is_ascii_alphanumeric()
                            || chars[i - 1] == '-'
                            || chars[i - 1] == '_');
                    let after = i + name_chars.len();
                    if before_ok && chars.get(after) == Some(&'(') {
                        matched = Some((name, after));
                        break;
                    }
                }
            }
            let Some((name, open)) = matched else {
                i += 1;
                continue;
            };
            if name == "rgba" {
                // 4-arg CSS rgba() passes through untouched.
                let mut depth = 0i32;
                let mut j = open;
                let mut commas = 0;
                while j < chars.len() {
                    match chars[j] {
                        '(' => depth += 1,
                        ')' => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        ',' if depth == 1 => commas += 1,
                        _ => {}
                    }
                    j += 1;
                }
                if j >= chars.len() {
                    return Err("unbalanced parentheses in value".into());
                }
                if commas == 3 {
                    i = j + 1;
                    continue;
                }
            }
            // Parse balanced args from open.
            let mut depth = 0i32;
            let mut j = open;
            let mut args_text = String::new();
            while j < chars.len() {
                let c = chars[j];
                if c == '(' {
                    depth += 1;
                    if depth > 1 {
                        args_text.push(c);
                    }
                } else if c == ')' {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                    args_text.push(c);
                } else {
                    args_text.push(c);
                }
                j += 1;
            }
            if j >= chars.len() {
                return Err("unbalanced parentheses in value".into());
            }
            let args = split_top_commas(&args_text);
            let evaluated = eval_color_function(name, &args)?;
            let replacement = evaluated.unwrap_or_else(|| chars[i..=j].iter().collect::<String>());
            let mut next: String = chars[..i].iter().collect();
            next.push_str(&replacement);
            next.extend(&chars[j + 1..]);
            current = next;
            replaced = true;
            break;
        }
        if !replaced {
            return Ok(current);
        }
    }
    Ok(current)
}

type Mixins = HashMap<String, (MixinParams, Vec<Node>)>;

fn expand_include(
    name: &str,
    args: &[String],
    mixins: &mut Mixins,
    vars: &HashMap<String, String>,
    decls: &mut Vec<String>,
    deferred: &mut String,
    parents: &[String],
) -> Result<(), String> {
    let (params, body) = {
        let found = mixins
            .get(name)
            .ok_or_else(|| format!("undefined mixin {name}"))?;
        (found.0.clone(), found.1.clone())
    };
    if args.len() > params.len() {
        return Err(format!(
            "mixin {name} takes at most {} arguments",
            params.len()
        ));
    }
    let mut scoped = vars.clone();
    for (index, (pname, default)) in params.iter().enumerate() {
        if let Some(arg) = args.get(index) {
            scoped.insert(pname.clone(), eval_functions(&substitute(arg, vars)?)?);
        } else if let Some(default) = default {
            scoped.insert(
                pname.clone(),
                eval_functions(&substitute(default, &scoped)?)?,
            );
        } else {
            return Err(format!("mixin {name} argument ${pname} is required"));
        }
    }
    // Include bodies contribute declarations to the current rule and
    // nested rules to the deferred output (emitted right after it).
    emit_body(&body, parents, &mut scoped, mixins, decls, deferred)
}

fn contains_content(nodes: &[Node]) -> bool {
    nodes.iter().any(|node| match node {
        Node::Raw(text) => text.trim_start_matches('@').starts_with("content"),
        Node::Rule { children, .. } | Node::AtRule { children, .. } => contains_content(children),
        Node::MixinDef { children, .. } => contains_content(children),
        _ => false,
    })
}

fn emit_body(
    nodes: &[Node],
    parents: &[String],
    vars: &mut HashMap<String, String>,
    mixins: &mut Mixins,
    decls: &mut Vec<String>,
    deferred: &mut String,
) -> Result<(), String> {
    for node in nodes {
        match node {
            Node::VarDef { name, value } => {
                let resolved = eval_functions(&substitute(value, vars)?)?;
                vars.insert(name.clone(), resolved);
            }
            Node::Decl { name, value } => {
                if parents.is_empty() {
                    return Err(format!("declaration outside a rule: {name}"));
                }
                decls.push(format!(
                    "{name}: {};",
                    eval_functions(&substitute(value, vars)?)?
                ));
            }
            Node::Include { name, args } => {
                expand_include(name, args, mixins, vars, decls, deferred, parents)?;
            }
            Node::Rule { selector, children } => {
                let resolved = substitute(selector, vars)?;
                let child_selectors = combine_selectors(parents, &split_selectors(&resolved));
                emit(children, &child_selectors, vars, mixins, deferred)?;
            }
            Node::AtRule {
                name,
                prelude,
                children,
            } => {
                let resolved = substitute(prelude, vars)?;
                let mut inner = String::new();
                emit(children, parents, vars, mixins, &mut inner)?;
                let header = if resolved.is_empty() {
                    format!("@{name}")
                } else {
                    format!("@{name} {resolved}")
                };
                deferred.push_str(&format!("{header} {{ {inner}}}\n"));
            }
            Node::Raw(text) => {
                if text.trim_start_matches('@').starts_with("content") {
                    return Err("block-form @include (with @content) is not supported".into());
                }
                deferred.push_str(text);
                deferred.push('\n');
            }
            Node::MixinDef { .. } => {
                return Err("@mixin definitions are only allowed at the top level".into())
            }
        }
    }
    Ok(())
}

fn emit(
    nodes: &[Node],
    parents: &[String],
    vars: &mut HashMap<String, String>,
    mixins: &mut Mixins,
    out: &mut String,
) -> Result<(), String> {
    // Top-level pass: variable/mixin definitions in source order, then
    // the current rule's declarations (includes expanded inline). The
    // mixin registry is shared across nested rules (defs are visible
    // after their definition point in the whole stylesheet).
    let mut decls: Vec<String> = Vec::new();
    let mut deferred = String::new();
    for node in nodes {
        match node {
            Node::MixinDef {
                name,
                params,
                children,
            } => {
                if contains_content(children) {
                    return Err("block-form @include (with @content) is not supported".into());
                }
                mixins.insert(name.clone(), (params.clone(), children.clone()));
            }
            Node::VarDef { name, value } => {
                let resolved = eval_functions(&substitute(value, vars)?)?;
                vars.insert(name.clone(), resolved);
            }
            Node::Decl { name, value } => {
                if parents.is_empty() {
                    return Err(format!("declaration outside a rule: {name}"));
                }
                decls.push(format!(
                    "{name}: {};",
                    eval_functions(&substitute(value, vars)?)?
                ));
            }
            Node::Include { name, args } => {
                expand_include(name, args, mixins, vars, &mut decls, &mut deferred, parents)?;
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
    out.push_str(&deferred);
    for node in nodes {
        match node {
            Node::Rule { selector, children } => {
                let resolved = substitute(selector, vars)?;
                let child_selectors = combine_selectors(parents, &split_selectors(&resolved));
                emit(children, &child_selectors, vars, mixins, out)?;
            }
            Node::AtRule {
                name,
                prelude,
                children,
            } => {
                let resolved = substitute(prelude, vars)?;
                let mut inner = String::new();
                emit(children, parents, vars, mixins, &mut inner)?;
                let header = if resolved.is_empty() {
                    format!("@{name}")
                } else {
                    format!("@{name} {resolved}")
                };
                out.push_str(&format!("{header} {{ {inner}}}\n"));
            }
            Node::Raw(text) => {
                if text.trim_start_matches('@').starts_with("content") {
                    return Err("block-form @include (with @content) is not supported".into());
                }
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
    let mut mixins: Mixins = HashMap::new();
    let mut out = String::new();
    emit(&nodes, &[], &mut vars, &mut mixins, &mut out)?;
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
    fn color_functions() {
        let css = compile(
            "a { x: lighten(#000000, 50%); y: darken(#ffffff, 50%); z: mix(#000000, #ffffff); }",
        )
        .unwrap();
        assert!(css.contains("x: #808080;"), "{css}");
        assert!(css.contains("y: #808080;"), "{css}");
        assert!(css.contains("z: #808080;"), "{css}");
        let css = compile(
            "a { x: transparentize(#ff0000, 0.25); y: rgba(#00ff00, 0.5); z: rgba(1, 2, 3, 0.4); }",
        )
        .unwrap();
        assert!(css.contains("x: rgba(255, 0, 0, 0.75);"), "{css}");
        assert!(css.contains("y: rgba(0, 255, 0, 0.5);"), "{css}");
        // 4-arg CSS rgba passes through untouched.
        assert!(css.contains("z: rgba(1, 2, 3, 0.4);"), "{css}");
        let css = compile("$c: lighten(red, 10%); a { x: $c; }").unwrap();
        assert!(css.contains("x: #ff3333;"), "{css}");
    }

    #[test]
    fn mixins_with_params_and_nesting() {
        let css = compile(
            "@mixin button($bg, $pad: 4px) { background: $bg; padding: $pad; &:hover { background: darken($bg, 10%); } }\n.btn { @include button(#336699); }\n.lnk { @include button(#000000, 8px); }",
        )
        .unwrap();
        assert!(
            css.contains(".btn { background: #336699; padding: 4px; }"),
            "{css}"
        );
        assert!(css.contains(".btn:hover { background:"), "{css}");
        assert!(
            css.contains(".lnk { background: #000000; padding: 8px; }"),
            "{css}"
        );
        assert!(compile(".x { @include notdefined; }").is_err());
        assert!(compile("@mixin m($a) { x: $a; } .x { @include m; }").is_err());
    }

    #[test]
    fn errors_are_loud() {
        assert!(compile("a { color: $missing; }").is_err());
        assert!(compile("a { color: red;").is_err());
        assert!(compile("color: red;").is_err());
        assert!(compile("a { color: red; }}").is_err());
    }
}
