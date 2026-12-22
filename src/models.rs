#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chat {
    pub jid: String,
    pub name: String,
    pub last_message: String,
    pub last_timestamp: i64,
    pub unread_count: u32,
    pub is_group: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatMessage {
    pub id: String,
    pub chat_jid: String,
    pub sender: String,
    pub sender_name: String,
    pub body: String,
    pub timestamp: i64,
    pub from_me: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionStatus {
    Connecting,
    AwaitingQr,
    Connected,
    Disconnected(String),
    LoggedOut,
}

#[derive(Debug, Clone)]
pub enum WaCommand {
    SendText { chat_jid: String, text: String },
    StartNewChat { phone: String },
    Reconnect,
    Logout,
}

#[derive(Debug, Clone)]
pub enum WaEvent {
    StatusChanged(ConnectionStatus),
    QrCode(String),
    IncomingMessage {
        message: ChatMessage,
        chat_name: Option<String>,
        is_group: bool,
    },
    HistorySynced {
        chats: Vec<Chat>,
        messages: Vec<ChatMessage>,
    },
    ChatOpened(Chat),
    MessageSent(ChatMessage),
    Error(String),
}

/// Normaliza um número de telefone digitado pelo usuário para um JID do WhatsApp.
/// Remove caracteres não numéricos e exige ao menos 8 dígitos.
pub fn normalize_phone_to_jid(input: &str) -> Option<String> {
    let trimmed = input.trim();
    if trimmed.contains('@') {
        let mut parts = trimmed.splitn(2, '@');
        let user = parts.next()?.trim();
        let server = parts.next()?.trim();
        if !user.is_empty() && !server.is_empty() {
            return Some(format!("{user}@{server}"));
        }
        return None;
    }

    let digits: String = trimmed.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.len() < 8 {
        return None;
    }

    Some(format!("{digits}@s.whatsapp.net"))
}

/// Extrai um nome amigável a partir de um JID quando não há nome salvo.
pub fn display_name_from_jid(jid: &str) -> String {
    jid.split('@').next().unwrap_or(jid).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_formatted_phone() {
        assert_eq!(
            normalize_phone_to_jid("+55 (11) 99999-8888"),
            Some("5511999998888@s.whatsapp.net".to_string())
        );
    }

    #[test]
    fn normalizes_plain_digits() {
        assert_eq!(
            normalize_phone_to_jid("5511999998888"),
            Some("5511999998888@s.whatsapp.net".to_string())
        );
    }

    #[test]
    fn preserves_explicit_jid() {
        assert_eq!(
            normalize_phone_to_jid("120363012345678901@g.us"),
            Some("120363012345678901@g.us".to_string())
        );
    }

    #[test]
    fn rejects_short_or_empty_input() {
        assert_eq!(normalize_phone_to_jid(""), None);
        assert_eq!(normalize_phone_to_jid("1234567"), None);
        assert_eq!(normalize_phone_to_jid("abc"), None);
        assert_eq!(normalize_phone_to_jid("@s.whatsapp.net"), None);
    }

    #[test]
    fn extracts_display_name_from_jid() {
        assert_eq!(
            display_name_from_jid("5511999998888@s.whatsapp.net"),
            "5511999998888"
        );
    }
}
