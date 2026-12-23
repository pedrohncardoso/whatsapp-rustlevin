#[allow(dead_code)]
pub struct EmojiCategory {
    pub id: &'static str,
    pub label: &'static str,
    pub icon: &'static str,
    pub emojis: &'static [&'static str],
}

#[allow(dead_code)]
pub fn emoji_categories() -> &'static [EmojiCategory] {
    &[]
}
