//! Release notes 纯解析层。
//!
//! UI 只负责把这些 span 画出来；清洗、截断、markdown 轻量分类都在这里一次性完成，
//! 避免弹卡滑动动画每帧重复做字符串扫描和分配。

const MAX_LEN: usize = 24 * 1024;
const MAX_INDENT: usize = 8;
const MAX_QUOTES: usize = 2;

/// 一行 release notes 的扁平语义表示。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoteSpan {
    Heading { tier: u8, text: String },
    Bullet { indent: u8, text: String },
    Quote { text: String },
    Code { text: String },
    Paragraph { text: String },
    Blank,
}

/// 把 release notes markdown 清洗并解析成扁平 span。
pub fn parse_notes(raw: &str) -> Vec<NoteSpan> {
    let cleaned = sanitize_release_notes(raw);
    let mut spans = Vec::new();
    let mut in_code = false;

    for line in cleaned.lines() {
        let trimmed = line.trim_start();

        if trimmed.starts_with("```") {
            in_code = !in_code;
            continue;
        }

        if in_code {
            spans.push(NoteSpan::Code {
                text: line.to_string(),
            });
            continue;
        }

        if trimmed.is_empty() {
            spans.push(NoteSpan::Blank);
            continue;
        }

        if let Some(rest) = trimmed.strip_prefix('#') {
            let tier = 1 + rest.chars().take_while(|&c| c == '#').count() as u8;
            let text = trimmed.trim_start_matches('#').trim();
            spans.push(NoteSpan::Heading {
                tier,
                text: strip_inline_marks(text),
            });
            continue;
        }

        if let Some(rest) = trimmed.strip_prefix('>') {
            spans.push(NoteSpan::Quote {
                text: strip_inline_marks(rest.trim_start()),
            });
            continue;
        }

        let indent = line.len() - trimmed.len();
        let is_ul =
            trimmed.starts_with("- ") || trimmed.starts_with("* ") || trimmed.starts_with("+ ");
        let is_ol = {
            let digits = trimmed.chars().take_while(|c| c.is_ascii_digit()).count();
            digits > 0 && trimmed[digits..].starts_with(". ")
        };

        if is_ul || is_ol {
            let body = if is_ul {
                &trimmed[2..]
            } else {
                let digits = trimmed.chars().take_while(|c| c.is_ascii_digit()).count();
                &trimmed[digits + 2..]
            };
            spans.push(NoteSpan::Bullet {
                indent: indent.min(u8::MAX as usize) as u8,
                text: strip_inline_marks(body),
            });
            continue;
        }

        spans.push(NoteSpan::Paragraph {
            text: strip_inline_marks(trimmed),
        });
    }

    spans
}

/// 只解析真实存在的 release notes；空 body 由 UI 层显示占位文案。
pub fn parse_optional_notes(raw: Option<&str>) -> Option<Vec<NoteSpan>> {
    raw.filter(|notes| !notes.trim().is_empty())
        .map(parse_notes)
}

/// 清洗 release notes markdown，防止深嵌套/原始 HTML 进入 UI 渲染层。
fn sanitize_release_notes(raw: &str) -> String {
    let raw = if raw.len() > MAX_LEN {
        let mut end = MAX_LEN;
        while end > 0 && !raw.is_char_boundary(end) {
            end -= 1;
        }
        &raw[..end]
    } else {
        raw
    };

    let mut out = String::with_capacity(raw.len());
    for line in raw.lines() {
        let indent = line.len() - line.trim_start().len();
        let body = &line[indent..];
        let clamped = indent.min(MAX_INDENT);

        let mut rest = body;
        let mut quotes = 0usize;
        while let Some(r) = rest.strip_prefix('>') {
            quotes += 1;
            rest = r.strip_prefix(' ').unwrap_or(r);
        }
        let quotes = quotes.min(MAX_QUOTES);

        for _ in 0..clamped {
            out.push(' ');
        }
        for _ in 0..quotes {
            out.push_str("> ");
        }
        out.push_str(&strip_html_tags(rest));
        out.push('\n');
    }
    out
}

fn strip_html_tags(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut depth = 0usize;
    for ch in line.chars() {
        match ch {
            '<' => depth += 1,
            '>' if depth > 0 => depth -= 1,
            _ if depth == 0 => out.push(ch),
            _ => {}
        }
    }
    out
}

fn strip_inline_marks(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'*' | b'`' | b'_' | b'~' => {
                i += 1;
            }
            b'[' => {
                if let Some(close) = line[i + 1..].find(']') {
                    let text = &line[i + 1..i + 1 + close];
                    out.push_str(text);
                    let after = i + 1 + close + 1;
                    if line[after..].starts_with('(')
                        && let Some(paren) = line[after..].find(')')
                    {
                        i = after + paren + 1;
                        continue;
                    }
                    i = after;
                    continue;
                }
                out.push('[');
                i += 1;
            }
            _ => {
                let ch = line[i..].chars().next().expect("i is in bounds");
                out.push(ch);
                i += ch.len_utf8();
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_headings_lists_quotes_and_paragraphs() {
        let spans = parse_notes(
            "# Title **bold**\n\
             > [quote](https://example.com)\n\
             - item `one`\n\
             12. item_two\n\
             plain *text*",
        );

        assert_eq!(
            spans,
            vec![
                NoteSpan::Heading {
                    tier: 1,
                    text: "Title bold".into()
                },
                NoteSpan::Quote {
                    text: "quote".into()
                },
                NoteSpan::Bullet {
                    indent: 0,
                    text: "item one".into()
                },
                NoteSpan::Bullet {
                    indent: 0,
                    text: "itemtwo".into()
                },
                NoteSpan::Paragraph {
                    text: "plain text".into()
                },
            ]
        );
    }

    #[test]
    fn keeps_code_blocks_raw_and_drops_fences() {
        let spans = parse_notes("```rust\nlet x = `raw`;\n```\nnext");

        assert_eq!(
            spans,
            vec![
                NoteSpan::Code {
                    text: "let x = `raw`;".into()
                },
                NoteSpan::Paragraph {
                    text: "next".into()
                },
            ]
        );
    }

    #[test]
    fn optional_notes_ignore_empty_body() {
        assert!(parse_optional_notes(None).is_none());
        assert!(parse_optional_notes(Some("  \n\t")).is_none());
    }

    #[test]
    fn optional_notes_parse_non_empty_body() {
        let spans = parse_optional_notes(Some("## Fixes\n- item")).expect("notes should exist");

        assert_eq!(
            spans,
            vec![
                NoteSpan::Heading {
                    tier: 2,
                    text: "Fixes".into()
                },
                NoteSpan::Bullet {
                    indent: 0,
                    text: "item".into()
                },
            ]
        );
    }

    #[test]
    fn strips_html_and_clamps_deep_nesting() {
        let spans = parse_notes("            - <b>deep</b>\n> > > nested");

        assert_eq!(
            spans,
            vec![
                NoteSpan::Bullet {
                    indent: 8,
                    text: "deep".into()
                },
                NoteSpan::Quote {
                    text: "> nested".into()
                },
            ]
        );
    }

    #[test]
    fn truncates_on_char_boundary() {
        let raw = format!("{}你好", "a".repeat(MAX_LEN - 1));
        let spans = parse_notes(&raw);
        let NoteSpan::Paragraph { text } = &spans[0] else {
            panic!("expected paragraph");
        };
        assert!(text.len() <= MAX_LEN);
        assert!(text.is_char_boundary(text.len()));
    }
}
