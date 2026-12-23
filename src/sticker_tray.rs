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

use std::collections::HashSet;

#[allow(dead_code)]
pub fn emoji_categories() -> &'static [EmojiCategory] {
    EMOJI_CATEGORIES
}

static EMOJI_KEYWORDS: &[(&[&str], &[&str])] = &[
    (
        &["amor", "love", "coracao", "heart", "paixao", "apaixonado", "romance", "saudade", "te amo"],
        &["❤️", "🥰", "😍", "💕", "💖", "💗", "💓", "💞", "💘", "💝", "❣️", "🫶", "🧡", "💛", "💚", "💙", "💜", "🤍", "🖤", "🤎"],
    ),
    (
        &["beijo", "kiss", "bj", "bjs"],
        &["😘", "😗", "😚", "😙", "❤️", "💕"],
    ),
    (
        &["partido", "coracao partido", "broken heart", "termino"],
        &["💔", "😢", "😭"],
    ),
    (
        &["riso", "rindo", "risada", "kkkk", "haha", "lol", "laugh", "engraçado", "engracado", "zoeira"],
        &["😂", "🤣", "😆", "😅", "😁", "😄"],
    ),
    (
        &["feliz", "alegre", "happy", "sorriso", "smile", "sorrindo", "animado", "bom"],
        &["😊", "😄", "😃", "😀", "😁", "🙂", "😇", "🥰", "🤩", "🥳", "🤗"],
    ),
    (
        &["fogo", "fire", "lit", "quente", "hot", "calor", "top", "show", "brabo"],
        &["🔥", "🥵", "💥", "💯", "🤩", "✨"],
    ),
    (
        &["frio", "cold", "gelo", "congelando"],
        &["🥶"],
    ),
    (
        &["joinha", "like", "thumbs", "ok", "okay", "beleza", "blz", "combinado", "certo", "check", "legal", "massa"],
        &["👍", "👌", "✅", "🤝", "🤙", "✌️", "💯"],
    ),
    (
        &["nao", "dislike", "errado", "erro", "cancelar", "ruim", "nope"],
        &["👎", "❌", "🙅"],
    ),
    (
        &["choro", "chorando", "cry", "lagrima", "triste", "sad", "chateado", "decepcionado", "bad"],
        &["😭", "😢", "🥺", "😞", "😔", "🙁", "😥", "😓", "😩", "😫"],
    ),
    (
        &["palmas", "aplauso", "clap", "bravo", "parabens", "congrats", "congratulations", "viva"],
        &["👏", "🙌", "🎉", "🥳", "🎁", "🎈", "🎂", "✨", "🤩"],
    ),
    (
        &["festa", "party", "aniversario", "birthday", "comemorar", "celebrar", "brinde"],
        &["🎉", "🥳", "🎈", "🎁", "🎂", "🍰", "🥂", "🍻", "✨"],
    ),
    (
        &["musica", "music", "som", "cantar", "cancao", "song", "fone", "show", "rock"],
        &["🎵", "🎶", "🎧", "🎤", "🎸"],
    ),
    (
        &["dinheiro", "money", "grana", "rico", "rich", "pix", "dolar", "cash", "pagamento", "barato", "promo", "promocao"],
        &["🤑", "💯", "🔥", "🎉", "✨", "💎"],
    ),
    (
        &["cafe", "coffee", "manha", "espresso", "cha", "tea"],
        &["☕", "🍵", "🥐"],
    ),
    (
        &["comida", "food", "fome", "almoco", "jantar", "lanche", "delicia", "gostoso"],
        &["🍕", "🍔", "🍟", "🌭", "🍝", "🍜", "🍣", "🥪", "🌮", "😋", "🥗", "🧀", "🍳"],
    ),
    (
        &["pizza", "fatia"],
        &["🍕"],
    ),
    (
        &["hamburguer", "burger", "batata", "fast food"],
        &["🍔", "🍟", "🌭"],
    ),
    (
        &["doce", "bolo", "cake", "chocolate", "sobremesa", "sorvete", "cookie"],
        &["🎂", "🍰", "🍫", "🍦", "🍩", "🍪"],
    ),
    (
        &["cerveja", "beer", "chopp", "bebida", "drink", "vinho", "wine", "refrigerante"],
        &["🍺", "🍻", "🥂", "🍷", "🥤"],
    ),
    (
        &["futebol", "soccer", "football", "bola", "gol", "esporte", "sport"],
        &["⚽", "🏀", "🏈", "⚾", "🎾", "🏐"],
    ),
    (
        &["jogo", "game", "gamer", "jogar", "play", "videogame"],
        &["🎮", "🎲", "🎯"],
    ),
    (
        &["carro", "car", "auto", "dirigir", "viagem", "travel", "aviao", "plane", "foguete", "rocket"],
        &["🚗", "✈️", "🚀"],
    ),
    (
        &["estrela", "star", "brilho", "sparkle", "magia", "vip"],
        &["⭐", "🌟", "✨", "🤩"],
    ),
    (
        &["sol", "sun", "dia", "verao", "sunny"],
        &["🌞", "🌈"],
    ),
    (
        &["lua", "moon", "noite", "night", "boa noite"],
        &["🌙", "⭐", "🌟", "😴"],
    ),
    (
        &["chuva", "rain", "guarda-chuva", "arco-iris", "rainbow"],
        &["☔", "🌈"],
    ),
    (
        &["olhos", "eyes", "olhar", "olhando", "espiar", "vendo", "curioso"],
        &["👀", "🧐", "😳", "🫣"],
    ),
    (
        &["raiva", "angry", "irritado", "odio", "furioso", "bravo", "nervoso", "palavrao"],
        &["😡", "😠", "🤬", "😤", "💢"],
    ),
    (
        &["surpreso", "surpresa", "chocado", "shocked", "uau", "wow", "espanto", "medo", "susto"],
        &["😮", "😯", "😲", "🤯", "😱", "😳", "😨", "😰", "😦"],
    ),
    (
        &["obrigado", "obg", "valeu", "vlw", "agradeco", "thanks", "thank", "reze", "orar", "amem", "pray", "por favor", "pfv"],
        &["🙏", "🤝", "❤️", "✨", "🥰"],
    ),
    (
        &["sono", "dormir", "sleep", "cansado", "tired", "soneca", "bocejo"],
        &["😴", "😪", "🥱", "🌙"],
    ),
    (
        &["pensando", "think", "thinking", "duvida", "pergunta", "question", "ideia", "idea", "lampada", "cerebro"],
        &["🤔", "🧐", "❓", "💡", "🧠"],
    ),
    (
        &["forca", "muscle", "academia", "treino", "gym", "forte", "strong", "bora", "foco"],
        &["💪", "🦾", "🔥", "💯", "👊"],
    ),
    (
        &["oculos", "cool", "estilo", "estilosa", "chefe", "boss", "nerd"],
        &["😎", "🤓", "🧐"],
    ),
    (
        &["doente", "sick", "mascara", "febre", "enjoo", "vomito", "machucado"],
        &["😷", "🤒", "🤕", "🤢", "🤮"],
    ),
    (
        &["mao", "hand", "tchau", "oi", "ola", "wave", "dedo", "escrever", "acordo", "parceria"],
        &["👋", "✋", "🤚", "🖐️", "✌️", "🤞", "🤟", "🤘", "🤙", "👈", "👉", "👆", "👇", "☝️", "✍️", "🤝", "👐", "🤲", "🤌", "🤏", "🖖"],
    ),
    (
        &["alerta", "aviso", "warning", "perigo", "atencao", "exclamacao", "urgente"],
        &["⚠️", "❗", "💥"],
    ),
    (
        &["raio", "energia", "zap", "rapido", "lightning", "power"],
        &["⚡", "💥", "🔥"],
    ),
    (
        &["casa", "home", "trabalho", "work", "pc", "computador", "notebook", "laptop", "celular", "phone", "telefone", "relogio", "hora"],
        &["🏠", "💻", "📱", "⌚", "📅", "📝", "📎", "📌"],
    ),
    (
        &["foto", "camera", "filme", "cinema", "video", "movie"],
        &["📸", "🎬"],
    ),
    (
        &["segredo", "silencio", "shh", "cadeado", "lock", "chave", "key", "seguranca"],
        &["🤫", "🤐", "🔒", "🔑"],
    ),
    (
        &["caveira", "morte", "skull", "dead", "vergonha", "aff", "facepalm", "sei la", "shrug"],
        &["💀", "🤦", "🤷", "🙄", "😬"],
    ),
    (
        &["piscar", "piscada", "wink", "lingua", "doido", "louco", "crazy", "malandro", "safado"],
        &["😉", "😜", "🤪", "😝", "😛", "😏", "🙃"],
    ),
    (
        &["presente", "gift", "balao", "balloon", "mensagem", "chat", "conversa"],
        &["🎁", "🎈", "💬"],
    ),
    (
        &["100", "cem", "perfeito", "perfect"],
        &["💯", "👌", "✨", "🔥"],
    ),
];

fn normalize_search_term(s: &str) -> String {
    s.trim()
        .to_lowercase()
        .chars()
        .map(|c| match c {
            'á' | 'à' | 'â' | 'ã' | 'ä' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'õ' | 'ö' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            'ñ' => 'n',
            other => other,
        })
        .collect()
}

fn keyword_matches(keyword: &str, query: &str) -> bool {
    let kw = normalize_search_term(keyword);
    if query.chars().count() <= 2 {
        kw == query || kw.starts_with(query)
    } else {
        kw.contains(query) || query.contains(&kw)
    }
}

#[allow(dead_code)]
pub fn search_emojis(query: &str) -> Vec<&'static str> {
    let norm = normalize_search_term(query);
    if norm.is_empty() {
        return EMOJI_CATEGORIES
            .first()
            .map(|c| c.emojis.to_vec())
            .unwrap_or_default();
    }

    let mut seen: HashSet<&'static str> = HashSet::new();
    let mut results: Vec<&'static str> = Vec::new();
    let mut push_unique = |e: &'static str| {
        if seen.insert(e) {
            results.push(e);
        }
    };

    for (keywords, emojis) in EMOJI_KEYWORDS {
        if keywords.iter().any(|kw| keyword_matches(kw, &norm)) {
            for &e in *emojis {
                push_unique(e);
            }
        }
    }

    for cat in EMOJI_CATEGORIES {
        let id_match = keyword_matches(cat.id, &norm);
        let label_match = keyword_matches(cat.label, &norm);
        if id_match || label_match {
            for &e in cat.emojis {
                push_unique(e);
            }
        } else {
            for &e in cat.emojis {
                if e == query.trim() {
                    push_unique(e);
                }
            }
        }
    }

    results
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

    #[test]
    fn search_emojis_matches_pt_en_accents_categories_and_deduplicates() {
        let empty = search_emojis("   ");
        assert!(!empty.is_empty());
        assert_eq!(empty, emoji_categories()[0].emojis.to_vec());

        for (q, expected) in [
            ("amor", "❤️"),
            ("coração", "❤️"),
            ("coracao", "❤️"),
            ("heart", "❤️"),
            ("rindo", "😂"),
            ("riso", "😂"),
            ("fogo", "🔥"),
            ("fire", "🔥"),
            ("joinha", "👍"),
            ("ok", "👍"),
            ("choro", "😭"),
            ("triste", "😢"),
            ("palmas", "👏"),
            ("festa", "🎉"),
            ("música", "🎵"),
            ("musica", "🎵"),
            ("cafe", "☕"),
            ("café", "☕"),
            ("pizza", "🍕"),
            ("futebol", "⚽"),
            ("carro", "🚗"),
            ("estrela", "⭐"),
            ("sol", "🌞"),
            ("lua", "🌙"),
            ("olhos", "👀"),
            ("raiva", "😡"),
            ("surpreso", "😲"),
            ("beijo", "😘"),
            ("saudade", "❤️"),
            ("feliz", "😊"),
            ("parabéns", "👏"),
            ("comida", "🍕"),
            ("gestos", "👍"),
        ] {
            let res = search_emojis(q);
            assert!(
                res.contains(&expected),
                "query '{q}' expected '{expected}' in {res:?}"
            );
            let unique: HashSet<_> = res.iter().copied().collect();
            assert_eq!(unique.len(), res.len(), "duplicates for query '{q}': {res:?}");
        }

        assert!(search_emojis("xyzzyinexistente123").is_empty());
    }
}
