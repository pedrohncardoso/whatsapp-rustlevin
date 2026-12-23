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
    vec![TextSegment::Plain(input.to_string())]
}

#[allow(dead_code)]
pub fn extract_first_url(input: &str) -> Option<String> {
    crate::models::extract_links_from_text(input)
        .into_iter()
        .next()
}
