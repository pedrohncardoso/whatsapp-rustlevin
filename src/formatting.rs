#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TextSegment {
    Plain(String),
    Bold(String),
    Italic(String),
    Strikethrough(String),
    Code(String),
    CodeBlock(String),
    Quote(String),
    Link(String),
    Mention(String),
}

#[allow(dead_code)]
pub fn parse_whatsapp_formatting(input: &str) -> Vec<TextSegment> {
    if input.is_empty() {
        return Vec::new();
    }

    let mut out = Vec::new();
    let mut rest = input;

    while !rest.is_empty() {
        if let Some(start) = rest.find("```") {
            let after_open = &rest[start + 3..];
            if let Some(rel_end) = after_open.find("```") {
                if start > 0 {
                    parse_lines_and_inline(&rest[..start], &mut out);
                }

                let raw_code = &after_open[..rel_end];
                let code = strip_single_edge_newlines(raw_code);
                if !code.is_empty() {
                    out.push(TextSegment::CodeBlock(code.to_string()));
                } else {
                    push_plain(&mut out, &rest[start..start + 3 + rel_end + 3]);
                }

                rest = &after_open[rel_end + 3..];
                continue;
            }
        }

        parse_lines_and_inline(rest, &mut out);
        break;
    }

    out
}

#[allow(dead_code)]
pub fn extract_first_url(input: &str) -> Option<String> {
    parse_whatsapp_formatting(input)
        .into_iter()
        .find_map(|seg| match seg {
            TextSegment::Link(url) => Some(url),
            _ => None,
        })
}

#[allow(dead_code)]
pub fn strip_media_tag_prefix(body: &str) -> String {
    const TAGS: [&str; 5] = [
        "[Imagem]",
        "[Vídeo]",
        "[Figurinha]",
        "[Áudio]",
        "[Documento]",
    ];
    for tag in TAGS {
        if let Some(rest) = body.strip_prefix(tag) {
            return rest.strip_prefix(' ').unwrap_or(rest).to_string();
        }
    }
    body.to_string()
}

fn strip_single_edge_newlines(s: &str) -> &str {
    let s = s
        .strip_prefix("\r\n")
        .or_else(|| s.strip_prefix('\n'))
        .unwrap_or(s);
    s.strip_suffix("\r\n")
        .or_else(|| s.strip_suffix('\n'))
        .unwrap_or(s)
}

fn push_plain(out: &mut Vec<TextSegment>, text: &str) {
    if text.is_empty() {
        return;
    }
    if let Some(TextSegment::Plain(existing)) = out.last_mut() {
        existing.push_str(text);
    } else {
        out.push(TextSegment::Plain(text.to_string()));
    }
}

fn parse_lines_and_inline(text: &str, out: &mut Vec<TextSegment>) {
    for line in text.split_inclusive('\n') {
        let (body, newline) = if let Some(stripped) = line.strip_suffix('\n') {
            (stripped, "\n")
        } else {
            (line, "")
        };
        let body_no_cr = body.strip_suffix('\r').unwrap_or(body);

        if let Some(quoted) = body_no_cr.strip_prefix("> ") {
            if !quoted.is_empty() {
                push_quoted_with_links(quoted, out);
            } else {
                push_plain(out, body);
            }
            if !newline.is_empty() {
                push_plain(out, newline);
            }
            continue;
        }

        parse_inline(line, out);
    }
}

fn parse_inline(s: &str, out: &mut Vec<TextSegment>) {
    let mut i = 0;
    while i < s.len() {
        let prev = s[..i].chars().next_back();
        let tail = &s[i..];

        // 1. URLs (parsed before inline markers so `_`, `*`, `~`, `@` inside URLs stay intact)
        if is_url_boundary(prev)
            && let Some(url) = match_url(tail)
        {
            out.push(TextSegment::Link(url.to_string()));
            i += url.len();
            continue;
        }

        // 2. Inline code `...`
        if tail.starts_with('`')
            && let Some((inner, consumed)) = match_inline_code(tail)
        {
            out.push(TextSegment::Code(inner.to_string()));
            i += consumed;
            continue;
        }

        // 3. *bold*, _italic_, ~strikethrough~
        let first = tail.chars().next().unwrap();
        if matches!(first, '*' | '_' | '~')
            && let Some((inner, consumed)) = match_delimited(tail, prev, first)
        {
            push_styled_with_links(inner, first, out);
            i += consumed;
            continue;
        }

        // 4. @Mention (skipping email addresses such as user@domain.com)
        if first == '@'
            && is_mention_prefix_boundary(prev)
            && let Some(mention) = match_mention(tail)
        {
            out.push(TextSegment::Mention(mention.to_string()));
            i += mention.len();
            continue;
        }

        push_plain(out, &tail[..first.len_utf8()]);
        i += first.len_utf8();
    }
}

fn push_styled_with_links(inner: &str, delim: char, out: &mut Vec<TextSegment>) {
    let wrap = |s: String| match delim {
        '*' => TextSegment::Bold(s),
        '_' => TextSegment::Italic(s),
        _ => TextSegment::Strikethrough(s),
    };
    let mut start = 0usize;
    let mut i = 0usize;
    let mut emitted_link = false;
    while i < inner.len() {
        let prev = inner[..i].chars().next_back();
        let tail = &inner[i..];
        if is_url_boundary(prev)
            && let Some(url) = match_url(tail)
        {
            if i > start {
                out.push(wrap(inner[start..i].to_string()));
            }
            out.push(TextSegment::Link(url.to_string()));
            emitted_link = true;
            i += url.len();
            start = i;
            continue;
        }
        i += tail.chars().next().unwrap().len_utf8();
    }
    if !emitted_link {
        out.push(wrap(inner.to_string()));
    } else if start < inner.len() {
        out.push(wrap(inner[start..].to_string()));
    }
}

fn push_quoted_with_links(quoted: &str, out: &mut Vec<TextSegment>) {
    let mut start = 0usize;
    let mut i = 0usize;
    let mut emitted_link = false;
    while i < quoted.len() {
        let prev = quoted[..i].chars().next_back();
        let tail = &quoted[i..];
        if is_url_boundary(prev)
            && let Some(url) = match_url(tail)
        {
            if i > start {
                out.push(TextSegment::Quote(quoted[start..i].to_string()));
            }
            out.push(TextSegment::Link(url.to_string()));
            emitted_link = true;
            i += url.len();
            start = i;
            continue;
        }
        i += tail.chars().next().unwrap().len_utf8();
    }
    if !emitted_link {
        out.push(TextSegment::Quote(quoted.to_string()));
    } else if start < quoted.len() {
        out.push(TextSegment::Quote(quoted[start..].to_string()));
    }
}

fn is_zero_width_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{200b}' | '\u{200c}' | '\u{200d}' | '\u{2060}' | '\u{feff}'
    )
}

fn is_url_boundary(prev: Option<char>) -> bool {
    match prev {
        None => true,
        Some(c) => {
            c.is_whitespace()
                || is_zero_width_char(c)
                || matches!(
                    c,
                    '(' | '[' | '{' | '"' | '\'' | '<' | '>' | '*' | '_' | '~' | ':' | '|' | ';'
                        | ',' | '!' | '?'
                )
                || (!c.is_ascii() && !c.is_alphanumeric())
        }
    }
}

fn match_url(s: &str) -> Option<&str> {
    let bytes = s.as_bytes();
    let scheme_len = if bytes.len() >= 8 && bytes[..8].eq_ignore_ascii_case(b"https://") {
        8
    } else if bytes.len() >= 7 && bytes[..7].eq_ignore_ascii_case(b"http://") {
        7
    } else {
        return None;
    };

    let mut end = s.len();
    for (idx, ch) in s.char_indices() {
        if ch.is_whitespace()
            || is_zero_width_char(ch)
            || matches!(ch, '<' | '>' | '"' | '\'' | '`')
            || (!ch.is_ascii() && !ch.is_alphanumeric())
        {
            end = idx;
            break;
        }
    }

    let mut candidate = &s[..end];
    loop {
        let Some(last) = candidate.chars().next_back() else {
            break;
        };
        let strip = match last {
            '.' | ',' | ';' | '!' | '?' | ':' | '}' => true,
            ')' => {
                let open = candidate.chars().filter(|&c| c == '(').count();
                let close = candidate.chars().filter(|&c| c == ')').count();
                close > open
            }
            ']' => {
                let open = candidate.chars().filter(|&c| c == '[').count();
                let close = candidate.chars().filter(|&c| c == ']').count();
                close > open
            }
            _ => false,
        };
        if strip {
            candidate = &candidate[..candidate.len() - last.len_utf8()];
        } else {
            break;
        }
    }

    if candidate.len() <= scheme_len {
        return None;
    }

    Some(candidate)
}

fn match_inline_code(s: &str) -> Option<(&str, usize)> {
    let after = s.strip_prefix('`')?;
    for (idx, ch) in after.char_indices() {
        if ch == '\n' {
            return None;
        }
        if ch == '`' {
            let inner = &after[..idx];
            if inner.is_empty() {
                return None;
            }
            return Some((inner, 1 + idx + 1));
        }
    }
    None
}

fn match_delimited(s: &str, prev: Option<char>, delim: char) -> Option<(&str, usize)> {
    if let Some(p) = prev
        && (p.is_alphanumeric() || p == delim)
    {
        return None;
    }

    let after = s.strip_prefix(delim)?;
    let first_inner = after.chars().next()?;
    if first_inner.is_whitespace() || first_inner == delim || first_inner == '\n' {
        return None;
    }

    for (idx, ch) in after.char_indices() {
        if ch == '\n' {
            return None;
        }
        if ch == delim {
            let inner = &after[..idx];
            if inner.is_empty() {
                return None;
            }
            let last_inner = inner.chars().next_back()?;
            if last_inner.is_whitespace() {
                return None;
            }
            let consumed = delim.len_utf8() + idx + delim.len_utf8();
            let next = s[consumed..].chars().next();
            if let Some(n) = next
                && (n.is_alphanumeric() || n == delim)
            {
                return None;
            }
            return Some((inner, consumed));
        }
    }

    None
}

fn is_mention_prefix_boundary(prev: Option<char>) -> bool {
    match prev {
        None => true,
        Some(c) => !c.is_alphanumeric() && !matches!(c, '.' | '_' | '+' | '-' | '@'),
    }
}

fn match_mention(s: &str) -> Option<&str> {
    let after = s.strip_prefix('@')?;
    let mut end = 0;
    for (idx, ch) in after.char_indices() {
        if ch.is_alphanumeric() || matches!(ch, '_' | '.' | '-') {
            end = idx + ch.len_utf8();
        } else {
            break;
        }
    }
    let mut body = &after[..end];
    while let Some(last) = body.chars().next_back() {
        if matches!(last, '.' | '-') {
            body = &body[..body.len() - last.len_utf8()];
        } else {
            break;
        }
    }
    if body.is_empty() || !body.chars().any(|c| c.is_alphanumeric()) {
        return None;
    }
    Some(&s[..1 + body.len()])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_and_plain_text() {
        assert!(parse_whatsapp_formatting("").is_empty());
        assert_eq!(
            parse_whatsapp_formatting("Olá mundo sem formatação!"),
            vec![TextSegment::Plain("Olá mundo sem formatação!".into())]
        );
    }

    #[test]
    fn inline_bold_italic_strike_and_code() {
        assert_eq!(
            parse_whatsapp_formatting("Oi *negrito*, _itálico_, ~riscado~ e `código`."),
            vec![
                TextSegment::Plain("Oi ".into()),
                TextSegment::Bold("negrito".into()),
                TextSegment::Plain(", ".into()),
                TextSegment::Italic("itálico".into()),
                TextSegment::Plain(", ".into()),
                TextSegment::Strikethrough("riscado".into()),
                TextSegment::Plain(" e ".into()),
                TextSegment::Code("código".into()),
                TextSegment::Plain(".".into()),
            ]
        );
    }

    #[test]
    fn fenced_code_block_multiline() {
        let input = "Antes\n```\nlet x = *1*;\nlet y = _2_;\n```\nDepois";
        assert_eq!(
            parse_whatsapp_formatting(input),
            vec![
                TextSegment::Plain("Antes\n".into()),
                TextSegment::CodeBlock("let x = *1*;\nlet y = _2_;".into()),
                TextSegment::Plain("\nDepois".into()),
            ]
        );
    }

    #[test]
    fn quotes_preserve_newlines() {
        let input = "> primeira linha\n> segunda linha\nnormal";
        assert_eq!(
            parse_whatsapp_formatting(input),
            vec![
                TextSegment::Quote("primeira linha".into()),
                TextSegment::Plain("\n".into()),
                TextSegment::Quote("segunda linha".into()),
                TextSegment::Plain("\nnormal".into()),
            ]
        );
    }

    #[test]
    fn url_with_underscores_and_trailing_punctuation() {
        let input = "Veja (https://example.com/foo_bar_baz?a=1_2), legal!";
        assert_eq!(
            parse_whatsapp_formatting(input),
            vec![
                TextSegment::Plain("Veja (".into()),
                TextSegment::Link("https://example.com/foo_bar_baz?a=1_2".into()),
                TextSegment::Plain("), legal!".into()),
            ]
        );
        assert_eq!(
            extract_first_url(input),
            Some("https://example.com/foo_bar_baz?a=1_2".into())
        );
    }

    #[test]
    fn url_preserves_balanced_parentheses() {
        let input = "Doc: https://en.wikipedia.org/wiki/Rust_(language).";
        assert_eq!(
            extract_first_url(input),
            Some("https://en.wikipedia.org/wiki/Rust_(language)".into())
        );
    }

    #[test]
    fn email_is_not_treated_as_mention() {
        let input = "Mande para user@domain.com ou first.last@sub.example.org e avise @joao_silva!";
        assert_eq!(
            parse_whatsapp_formatting(input),
            vec![
                TextSegment::Plain(
                    "Mande para user@domain.com ou first.last@sub.example.org e avise ".into()
                ),
                TextSegment::Mention("@joao_silva".into()),
                TextSegment::Plain("!".into()),
            ]
        );
    }

    #[test]
    fn invalid_boundaries_stay_plain() {
        assert_eq!(
            parse_whatsapp_formatting("snake_case_name * espaço* **"),
            vec![TextSegment::Plain("snake_case_name * espaço* **".into())]
        );
    }

    #[test]
    fn extract_first_url_ignores_code_blocks() {
        let input = "`https://ignored.example`\nhttps://real.example/path_ok!";
        assert_eq!(
            extract_first_url(input),
            Some("https://real.example/path_ok".into())
        );
    }

    #[test]
    fn parses_urls_after_emojis_newlines_and_bold_markup() {
        let spaced = "🔗 https://meli.la/2oRhQK3\n🏪 Loja: Ralph Lauren";
        let segs = parse_whatsapp_formatting(spaced);
        assert!(
            segs.contains(&TextSegment::Link("https://meli.la/2oRhQK3".into())),
            "expected link in {segs:?}"
        );

        let glued = "🔗https://meli.la/2oRhQK3🔥\n🏪 Loja: Ralph Lauren";
        let segs_glued = parse_whatsapp_formatting(glued);
        assert!(
            segs_glued.contains(&TextSegment::Link("https://meli.la/2oRhQK3".into())),
            "expected glued link in {segs_glued:?}"
        );

        let bold_wrapped = "*🔗 https://meli.la/2oRhQK3*\n🏪 Loja: Ralph Lauren";
        let segs_bold = parse_whatsapp_formatting(bold_wrapped);
        assert!(
            segs_bold.contains(&TextSegment::Link("https://meli.la/2oRhQK3".into())),
            "expected bold-wrapped link in {segs_bold:?}"
        );

        let zwsp = "🔗\u{fe0f}\u{200b}https://meli.la/2oRhQK3\u{200b}";
        assert_eq!(
            extract_first_url(zwsp),
            Some("https://meli.la/2oRhQK3".into())
        );

        let quoted = "> 🔗 https://meli.la/2oRhQK3";
        let segs_quoted = parse_whatsapp_formatting(quoted);
        assert!(
            segs_quoted.contains(&TextSegment::Link("https://meli.la/2oRhQK3".into())),
            "expected quoted link in {segs_quoted:?}"
        );
    }

    #[test]
    fn strips_leading_media_tag_prefix_cleanly() {
        assert_eq!(strip_media_tag_prefix("[Imagem] Foto da praia"), "Foto da praia");
        assert_eq!(strip_media_tag_prefix("[Vídeo] Clipe"), "Clipe");
        assert_eq!(strip_media_tag_prefix("[Figurinha]"), "");
        assert_eq!(strip_media_tag_prefix("[Áudio] Mensagem"), "Mensagem");
        assert_eq!(strip_media_tag_prefix("[Documento] contrato.pdf"), "contrato.pdf");
        assert_eq!(strip_media_tag_prefix("[Imagem]  dois espacos"), " dois espacos");
        assert_eq!(strip_media_tag_prefix("Texto [Imagem] normal"), "Texto [Imagem] normal");
        assert_eq!(strip_media_tag_prefix(""), "");
    }
}
