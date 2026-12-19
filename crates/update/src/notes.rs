//! Release notes: the small markdown subset GitHub release bodies use, parsed into blocks the UI
//! can lay out: headings, bullet and numbered lists, paragraphs, code blocks, **bold**, `code`
//! and links (shown as their text; the address is added in parentheses when it differs).

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    pub text: String,
    pub bold: bool,
    pub code: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Block {
    Heading { level: u8, spans: Vec<Span> },
    Bullet { depth: u8, marker: Option<u32>, spans: Vec<Span> },
    Paragraph(Vec<Span>),
    Code(String),
    Rule,
}

fn push(spans: &mut Vec<Span>, text: &mut String, bold: bool, code: bool) {
    if !text.is_empty() {
        spans.push(Span { text: std::mem::take(text), bold, code });
    }
}

/// Inline markup of one line.
pub fn inline(line: &str) -> Vec<Span> {
    let chars: Vec<char> = line.chars().collect();
    let mut spans = Vec::new();
    let mut cur = String::new();
    let (mut bold, mut i) = (false, 0);
    while i < chars.len() {
        let c = chars[i];
        match c {
            '\\' if i + 1 < chars.len() && chars[i + 1].is_ascii_punctuation() => {
                cur.push(chars[i + 1]);
                i += 2;
            }
            '*' | '_' if i + 1 < chars.len() && chars[i + 1] == c && (c == '*' || i == 0 || !chars[i - 1].is_alphanumeric()) => {
                push(&mut spans, &mut cur, bold, false);
                bold = !bold;
                i += 2;
            }
            '`' => {
                if let Some(end) = chars[i + 1..].iter().position(|&x| x == '`') {
                    push(&mut spans, &mut cur, bold, false);
                    let code: String = chars[i + 1..i + 1 + end].iter().collect();
                    spans.push(Span { text: code, bold, code: true });
                    i += end + 2;
                } else {
                    cur.push(c);
                    i += 1;
                }
            }
            '[' => {
                // [text](url)
                let close = chars[i + 1..].iter().position(|&x| x == ']').map(|p| p + i + 1);
                let link = close.filter(|&c| chars.get(c + 1) == Some(&'(')).and_then(|c| chars[c + 2..].iter().position(|&x| x == ')').map(|p| (c, c + 2 + p)));
                if let Some((c, p)) = link {
                    let label: String = chars[i + 1..c].iter().collect();
                    let url: String = chars[c + 2..p].iter().collect();
                    cur.push_str(&label);
                    if !url.is_empty() && url != label {
                        cur.push_str(&format!(" ({url})"));
                    }
                    i = p + 1;
                } else {
                    cur.push(c);
                    i += 1;
                }
            }
            '<' => {
                // HTML tags and comments are dropped; <https://…> autolinks keep the address.
                if let Some(end) = chars[i..].iter().position(|&x| x == '>') {
                    let inner: String = chars[i + 1..i + end].iter().collect();
                    if inner.starts_with("http://") || inner.starts_with("https://") {
                        cur.push_str(&inner);
                    }
                    i += end + 1;
                } else {
                    cur.push(c);
                    i += 1;
                }
            }
            _ => {
                cur.push(c);
                i += 1;
            }
        }
    }
    push(&mut spans, &mut cur, bold, false);
    spans
}

fn strip_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(s) = rest.find("<!--") {
        out.push_str(&rest[..s]);
        match rest[s..].find("-->") {
            Some(e) => rest = &rest[s + e + 3..],
            None => {
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

pub fn parse(markdown: &str) -> Vec<Block> {
    let text = strip_comments(&markdown.replace("\r\n", "\n"));
    let mut blocks = Vec::new();
    let mut para: Vec<String> = Vec::new();
    let mut code: Option<String> = None;
    let flush = |para: &mut Vec<String>, blocks: &mut Vec<Block>| {
        if !para.is_empty() {
            blocks.push(Block::Paragraph(inline(&para.join(" "))));
            para.clear();
        }
    };
    for raw in text.lines() {
        if raw.trim_start().starts_with("```") {
            match code.take() {
                Some(c) => blocks.push(Block::Code(c.trim_end_matches('\n').to_string())),
                None => {
                    flush(&mut para, &mut blocks);
                    code = Some(String::new());
                }
            }
            continue;
        }
        if let Some(c) = &mut code {
            c.push_str(raw);
            c.push('\n');
            continue;
        }
        let line = raw.trim_end();
        let t = line.trim_start();
        if t.is_empty() {
            flush(&mut para, &mut blocks);
        } else if t.starts_with('#') {
            flush(&mut para, &mut blocks);
            let level = t.chars().take_while(|&c| c == '#').count().min(6);
            blocks.push(Block::Heading { level: level as u8, spans: inline(t[level..].trim().trim_end_matches('#').trim()) });
        } else if t.len() >= 3 && t.chars().all(|c| c == '-') || t.len() >= 3 && t.chars().all(|c| c == '*') {
            flush(&mut para, &mut blocks);
            blocks.push(Block::Rule);
        } else if let Some(rest) = t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")).or_else(|| t.strip_prefix("+ ")) {
            flush(&mut para, &mut blocks);
            let depth = ((line.len() - t.len()) / 2).min(3) as u8;
            blocks.push(Block::Bullet { depth, marker: None, spans: inline(rest.trim()) });
        } else if let Some((n, rest)) = t.split_once(". ").filter(|(n, _)| !n.is_empty() && n.len() < 4 && n.bytes().all(|b| b.is_ascii_digit())) {
            flush(&mut para, &mut blocks);
            let depth = ((line.len() - t.len()) / 2).min(3) as u8;
            blocks.push(Block::Bullet { depth, marker: n.parse().ok(), spans: inline(rest.trim()) });
        } else if let (Some(Block::Bullet { spans, .. }), true) = (blocks.last_mut(), para.is_empty() && raw.starts_with("  ")) {
            // A wrapped list item.
            spans.push(Span { text: format!(" {}", t), bold: false, code: false });
        } else {
            para.push(t.to_string());
        }
    }
    if let Some(c) = code {
        blocks.push(Block::Code(c.trim_end_matches('\n').to_string()));
    }
    flush(&mut para, &mut blocks);
    blocks
}

/// The plain text of spans (for tests and copying).
pub fn plain(spans: &[Span]) -> String {
    spans.iter().map(|s| s.text.as_str()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headings_bullets_bold_code_links() {
        let md = "## What’s new\n\n- Faster **search** with `fd`\n- See [the docs](https://example.com/docs) and [x](x)\n  continued line\n\n1. first\n2. second\n\nPlain paragraph\nsecond line.\n\n---\n```\nlet x = 1;\n```\n";
        let b = parse(md);
        assert_eq!(b[0], Block::Heading { level: 2, spans: vec![Span { text: "What’s new".into(), bold: false, code: false }] });
        let Block::Bullet { spans, depth: 0, marker: None } = &b[1] else { panic!("{b:?}") };
        assert_eq!(plain(spans), "Faster search with fd");
        assert!(spans.iter().any(|s| s.bold && s.text == "search"));
        assert!(spans.iter().any(|s| s.code && s.text == "fd"));
        let Block::Bullet { spans, .. } = &b[2] else { panic!() };
        assert_eq!(plain(spans), "See the docs (https://example.com/docs) and x continued line");
        assert!(matches!(&b[3], Block::Bullet { marker: Some(1), .. }));
        assert!(matches!(&b[4], Block::Bullet { marker: Some(2), .. }));
        let Block::Paragraph(p) = &b[5] else { panic!() };
        assert_eq!(plain(p), "Plain paragraph second line.");
        assert_eq!(b[6], Block::Rule);
        assert_eq!(b[7], Block::Code("let x = 1;".into()));
    }

    #[test]
    fn html_comments_and_tags_are_dropped() {
        let b = parse("<!-- hidden -->\nHello <b>there</b> <https://example.com>\n");
        let Block::Paragraph(p) = &b[0] else { panic!("{b:?}") };
        assert_eq!(plain(p), "Hello there https://example.com");
    }

    #[test]
    fn odd_input_never_panics() {
        for s in ["", "#", "####### x", "**", "`", "[", "[a](", "[a]( b", "<", "<!--", "\\", "```", "- ", "1. ", "é**é**é", "* * *"] {
            let _ = parse(s);
        }
    }
}
