#[allow(dead_code)]
pub struct EmojiCategory {
    pub id: &'static str,
    pub label: &'static str,
    pub icon: &'static str,
    pub emojis: &'static [&'static str],
}

static EMOJI_CATEGORIES: &[EmojiCategory] = &[
    EmojiCategory {
        id: "populares",
        label: "Populares",
        icon: "🔥",
        emojis: &[
            "😂", "❤️", "🤣", "👍", "😭", "🙏", "😘", "🥰", "😍", "😊",
            "🎉", "😁", "💕", "🔥", "🥺", "😅", "😉", "👏", "🤔", "😎",
            "😢", "🤗", "🤩", "💯", "✨", "🙌", "👌", "😋", "🥳", "😴",
            "🤝", "💪", "👀", "💀", "🤦", "🤷",
        ],
    },
    EmojiCategory {
        id: "rostos",
        label: "Rostos",
        icon: "😀",
        emojis: &[
            "😀", "😃", "😄", "😁", "😆", "😅", "🤣", "😂", "🙂", "🙃",
            "😉", "😊", "😇", "🥰", "😍", "🤩", "😘", "😗", "😚", "😙",
            "🥲", "😋", "😛", "😜", "🤪", "😝", "🤑", "🤗", "🤭", "🤫",
            "🤔", "🤐", "🤨", "😐", "😑", "😶", "😏", "😒", "🙄", "😬",
            "😌", "😔", "😪", "😴", "😷", "🤒", "🤕", "🤢", "🤮", "🥵",
            "🥶", "🥴", "😵", "🤯", "🤠", "🥳", "😎", "🤓", "🧐", "😕",
            "😟", "🙁", "😮", "😯", "😲", "😳", "🥺", "😦", "😨", "😰",
            "😥", "😢", "😭", "😱", "😖", "😣", "😞", "😓", "😩", "😫",
            "🥱", "😤", "😡", "😠", "🤬",
        ],
    },
    EmojiCategory {
        id: "gestos",
        label: "Gestos",
        icon: "👍",
        emojis: &[
            "👍", "👎", "👌", "🤌", "🤏", "✌️", "🤞", "🤟", "🤘", "🤙",
            "👈", "👉", "👆", "👇", "☝️", "✋", "🤚", "🖐️", "🖖", "👋",
            "👏", "🙌", "👐", "🤲", "🤝", "🙏", "✍️", "💪", "🦾", "👀",
            "🧠", "🫶",
        ],
    },
    EmojiCategory {
        id: "coracoes",
        label: "Símbolos",
        icon: "❤️",
        emojis: &[
            "❤️", "🧡", "💛", "💚", "💙", "💜", "🖤", "🤍", "🤎", "💔",
            "❣️", "💕", "💞", "💓", "💗", "💖", "💘", "💝", "💯", "✨",
            "⭐", "🌟", "🔥", "⚡", "💥", "💢", "✅", "❌", "⚠️", "❓",
            "❗", "💬",
        ],
    },
    EmojiCategory {
        id: "comida",
        label: "Comida",
        icon: "🍕",
        emojis: &[
            "🍕", "🍔", "🍟", "🌭", "🍿", "🧂", "🥓", "🥚", "🍳", "🥞",
            "🥐", "🍞", "🥖", "🥨", "🧀", "🥗", "🥪", "🌮", "🌯", "🍝",
            "🍜", "🍣", "🍤", "🍦", "🍩", "🍪", "🎂", "🍰", "🍫", "☕",
            "🍵", "🍺", "🍻", "🥂", "🍷", "🥤",
        ],
    },
    EmojiCategory {
        id: "objetos",
        label: "Extras",
        icon: "⚽",
        emojis: &[
            "⚽", "🏀", "🏈", "⚾", "🎾", "🏐", "🎮", "🎲", "🎯", "🎵",
            "🎶", "🎧", "🎤", "🎸", "🎬", "📸", "💻", "📱", "⌚", "💡",
            "🔒", "🔑", "📌", "📎", "📝", "📅", "🚀", "✈️", "🚗", "🏠",
            "🌞", "🌙", "🌈", "☔", "🎁", "🎈",
        ],
    },
];

#[allow(dead_code)]
pub fn emoji_categories() -> &'static [EmojiCategory] {
    EMOJI_CATEGORIES
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn categories_are_non_empty_and_unique() {
        let cats = emoji_categories();
        assert_eq!(cats.len(), 6);

        let mut ids = HashSet::new();
        let mut total = 0usize;
        for cat in cats {
            assert!(ids.insert(cat.id), "duplicate category id: {}", cat.id);
            assert!(!cat.label.is_empty());
            assert!(!cat.icon.is_empty());
            assert!(!cat.emojis.is_empty(), "empty category: {}", cat.id);
            total += cat.emojis.len();
        }
        assert!(total >= 180, "expected >= 180 emojis, got {total}");
    }
}
