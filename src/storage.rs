use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use chrono::{Local, TimeZone, Utc};
use rusqlite::{Connection, OptionalExtension, params};

use crate::avatars;
use crate::models::{
    AppSettings, CallLogEntry, CallOutcome, ChannelPost, ChannelSummary, Chat, ChatMediaKind,
    ChatMessage, CommonGroupItem, CommunitySubgroup, CommunitySummary, ContactCardData,
    ContactProfileData, GroupInfoData, GroupParticipantView, LocationData, MediaDownloadState,
    MessageMediaInfo, MessageReactionSummary, MessageReceiptEntry, MessageReceiptStatus,
    PollMessageData, PollOptionView, RecentStickerItem, SharedItem, SharedItemsBundle,
    SharedLinkItem, StatusContactGroup, StatusItem, StatusMediaKind, classify_message_media,
    digits_only, display_name_from_jid, extract_links_from_text, format_phone_number,
    is_raw_identifier, resolve_mentions_in_text, strip_device_suffix,
};

/// Gera variantes equivalentes de telefone brasileiro (com e sem o 9º dígito).
fn phone_lookup_keys(digits: &str) -> Vec<String> {
    let mut keys = Vec::with_capacity(2);
    if digits.is_empty() {
        return keys;
    }
    keys.push(digits.to_string());
    if digits.starts_with("55") && digits.len() == 13 && digits.as_bytes()[4] == b'9' {
        // 55 DD 9XXXXXXXX -> 55 DD XXXXXXXX
        keys.push(format!("{}{}", &digits[..4], &digits[5..]));
    } else if digits.starts_with("55") && digits.len() == 12 {
        // 55 DD XXXXXXXX -> 55 DD 9XXXXXXXX
        keys.push(format!("{}9{}", &digits[..4], &digits[4..]));
    }
    keys
}

struct ContactDirectory {
    rows: Vec<ContactRow>,
    by_jid: HashMap<String, Vec<usize>>,
    by_phone: HashMap<String, Vec<usize>>,
    by_lid: HashMap<String, Vec<usize>>,
}

impl ContactDirectory {
    fn from_rows(rows: Vec<ContactRow>) -> Self {
        let mut by_jid: HashMap<String, Vec<usize>> = HashMap::new();
        let mut by_phone: HashMap<String, Vec<usize>> = HashMap::new();
        let mut by_lid: HashMap<String, Vec<usize>> = HashMap::new();

        for (idx, c) in rows.iter().enumerate() {
            by_jid.entry(c.jid.clone()).or_default().push(idx);

            if let Some(p) = c
                .phone_number
                .as_deref()
                .map(digits_only)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    c.jid
                        .strip_suffix("@s.whatsapp.net")
                        .map(digits_only)
                        .filter(|s| !s.is_empty())
                })
            {
                for key in phone_lookup_keys(&p) {
                    by_phone.entry(key).or_default().push(idx);
                }
            }

            if let Some(l) = c
                .lid
                .as_deref()
                .map(digits_only)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    c.jid
                        .strip_suffix("@lid")
                        .map(digits_only)
                        .filter(|s| !s.is_empty())
                })
            {
                by_lid.entry(l).or_default().push(idx);
            }
        }

        Self {
            rows,
            by_jid,
            by_phone,
            by_lid,
        }
    }

    fn connected_indices_for_jid(&self, jid: &str) -> Vec<usize> {
        let mut visited: Vec<usize> = Vec::new();
        let mut stack: Vec<usize> = Vec::new();

        let push = |idx: usize, visited: &mut Vec<usize>, stack: &mut Vec<usize>| {
            if !visited.contains(&idx) {
                visited.push(idx);
                stack.push(idx);
            }
        };

        if let Some(idxs) = self.by_jid.get(jid) {
            for &i in idxs {
                push(i, &mut visited, &mut stack);
            }
        }
        if let Some(lid) = jid
            .strip_suffix("@lid")
            .map(digits_only)
            .filter(|s| !s.is_empty())
            && let Some(idxs) = self.by_lid.get(&lid)
        {
            for &i in idxs {
                push(i, &mut visited, &mut stack);
            }
        }
        if let Some(phone) = jid
            .strip_suffix("@s.whatsapp.net")
            .map(digits_only)
            .filter(|s| !s.is_empty())
        {
            for key in phone_lookup_keys(&phone) {
                if let Some(idxs) = self.by_phone.get(&key) {
                    for &i in idxs {
                        push(i, &mut visited, &mut stack);
                    }
                }
            }
        }

        while let Some(idx) = stack.pop() {
            let row = &self.rows[idx];
            if let Some(p) = row
                .phone_number
                .as_deref()
                .map(digits_only)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    row.jid
                        .strip_suffix("@s.whatsapp.net")
                        .map(digits_only)
                        .filter(|s| !s.is_empty())
                })
            {
                for key in phone_lookup_keys(&p) {
                    if let Some(idxs) = self.by_phone.get(&key) {
                        for &i in idxs {
                            push(i, &mut visited, &mut stack);
                        }
                    }
                }
            }
            if let Some(l) = row
                .lid
                .as_deref()
                .map(digits_only)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    row.jid
                        .strip_suffix("@lid")
                        .map(digits_only)
                        .filter(|s| !s.is_empty())
                })
                && let Some(idxs) = self.by_lid.get(&l)
            {
                for &i in idxs {
                    push(i, &mut visited, &mut stack);
                }
            }
        }

        visited
    }

    fn best_name_from_indices(&self, indices: &[usize]) -> Option<(String, bool)> {
        let full = indices.iter().find_map(|&i| {
            self.rows[i]
                .full_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        });
        if let Some(n) = full {
            return Some((n.to_string(), true));
        }
        let first = indices.iter().find_map(|&i| {
            self.rows[i]
                .first_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        });
        if let Some(n) = first {
            return Some((n.to_string(), true));
        }
        let push = indices.iter().find_map(|&i| {
            self.rows[i]
                .push_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        });
        push.map(|n| (n.to_string(), false))
    }

    /// Retorna `(nome_resolvido, veio_da_agenda_salva)`.
    fn resolve_jid(&self, jid: &str) -> Option<(String, bool)> {
        let indices = self.connected_indices_for_jid(jid);
        if indices.is_empty() {
            return None;
        }
        self.best_name_from_indices(&indices)
    }

    /// Mapa de dígitos (LID e telefone, incluindo variantes BR 12/13) para nome resolvido.
    fn digits_map(&self) -> HashMap<String, String> {
        let mut map = HashMap::new();
        for (lid, idxs) in &self.by_lid {
            if let Some(first) = idxs.first() {
                let connected = self.connected_indices_for_jid(&self.rows[*first].jid);
                if let Some((name, _)) = self.best_name_from_indices(&connected) {
                    map.insert(lid.clone(), name);
                }
            }
        }
        for (phone, idxs) in &self.by_phone {
            if let Some(first) = idxs.first() {
                let connected = self.connected_indices_for_jid(&self.rows[*first].jid);
                if let Some((name, _)) = self.best_name_from_indices(&connected) {
                    map.entry(phone.clone()).or_insert(name);
                }
            }
        }
        map
    }

    fn phone_for_jid(&self, jid: &str) -> Option<String> {
        if let Some(p) = jid
            .strip_suffix("@s.whatsapp.net")
            .map(digits_only)
            .filter(|s| !s.is_empty())
        {
            return Some(p);
        }
        let indices = self.connected_indices_for_jid(jid);
        for i in indices {
            if let Some(p) = self.rows[i]
                .phone_number
                .as_deref()
                .map(digits_only)
                .filter(|s| !s.is_empty())
            {
                return Some(p);
            }
            if let Some(p) = self.rows[i]
                .jid
                .strip_suffix("@s.whatsapp.net")
                .map(digits_only)
                .filter(|s| !s.is_empty())
            {
                return Some(p);
            }
        }
        None
    }

    fn about_for_jid(&self, jid: &str) -> Option<String> {
        let indices = self.connected_indices_for_jid(jid);
        indices.into_iter().find_map(|i| {
            self.rows[i]
                .about
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
        })
    }

    fn canonical_identity_key(&self, jid: &str) -> String {
        if let Some(phone) = self.phone_for_jid(jid) {
            let keys = phone_lookup_keys(&phone);
            return format!("pn:{}", keys.into_iter().min().unwrap_or(phone));
        }
        format!("jid:{}", strip_device_suffix(jid))
    }

    fn all_aliases(&self, jid: &str) -> Vec<String> {
        let mut aliases: Vec<String> = vec![jid.to_string()];
        let mut push_unique = |s: String| {
            if !s.is_empty() && !aliases.contains(&s) {
                aliases.push(s);
            }
        };

        for idx in self.connected_indices_for_jid(jid) {
            let row = &self.rows[idx];
            push_unique(row.jid.clone());
            if let Some(p) = row
                .phone_number
                .as_deref()
                .map(digits_only)
                .filter(|s| !s.is_empty())
            {
                for key in phone_lookup_keys(&p) {
                    push_unique(format!("{key}@s.whatsapp.net"));
                }
            }
            if let Some(l) = row
                .lid
                .as_deref()
                .map(digits_only)
                .filter(|s| !s.is_empty())
            {
                push_unique(format!("{l}@lid"));
            }
        }

        aliases
    }
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct StoredMediaRecord {
    pub chat_jid: String,
    pub message_id: String,
    pub kind: ChatMediaKind,
    pub mimetype: String,
    pub direct_path: Option<String>,
    pub media_key: Option<Vec<u8>>,
    pub file_sha256: Option<Vec<u8>>,
    pub file_enc_sha256: Option<Vec<u8>>,
    pub file_length: Option<u64>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub duration_secs: Option<u32>,
    pub is_animated: bool,
    pub is_gif: bool,
    pub caption: Option<String>,
    pub thumb_path: Option<String>,
    pub local_path: Option<String>,
    pub download_error: Option<String>,
    #[allow(dead_code)]
    pub file_name: Option<String>,
    #[allow(dead_code)]
    pub waveform: Option<Vec<u8>>,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct StoredMediaCrypto {
    pub kind: ChatMediaKind,
    pub mimetype: String,
    pub direct_path: Option<String>,
    pub media_key: Option<Vec<u8>>,
    pub file_sha256: Option<Vec<u8>>,
    pub file_enc_sha256: Option<Vec<u8>>,
    pub file_length: Option<u64>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub duration_secs: Option<u32>,
    pub is_animated: bool,
    pub is_gif: bool,
    pub caption: Option<String>,
    pub thumb_path: Option<String>,
    pub local_path: Option<String>,
    pub file_name: Option<String>,
    pub waveform: Option<Vec<u8>>,
}

#[allow(dead_code)]
impl StoredMediaCrypto {
    pub fn to_media_info(&self, download_state: MediaDownloadState) -> MessageMediaInfo {
        MessageMediaInfo {
            kind: self.kind,
            mimetype: self.mimetype.clone(),
            width: self.width,
            height: self.height,
            duration_secs: self.duration_secs,
            file_length: self.file_length,
            is_animated: self.is_animated,
            is_gif: self.is_gif,
            thumb_path: self.thumb_path.clone(),
            local_path: self.local_path.clone(),
            download_state,
            caption: self.caption.clone(),
            file_name: self.file_name.clone(),
            waveform: self.waveform.clone(),
        }
    }
}

fn media_kind_to_str(kind: ChatMediaKind) -> &'static str {
    match kind {
        ChatMediaKind::Image => "image",
        ChatMediaKind::Video => "video",
        ChatMediaKind::Audio => "audio",
        ChatMediaKind::Sticker => "sticker",
        ChatMediaKind::Album => "album",
        ChatMediaKind::Document => "document",
    }
}

fn media_kind_from_str(s: &str) -> Option<ChatMediaKind> {
    match s {
        "image" => Some(ChatMediaKind::Image),
        "video" => Some(ChatMediaKind::Video),
        "audio" => Some(ChatMediaKind::Audio),
        "sticker" => Some(ChatMediaKind::Sticker),
        "album" => Some(ChatMediaKind::Album),
        "document" => Some(ChatMediaKind::Document),
        _ => None,
    }
}

fn call_outcome_to_str(outcome: CallOutcome) -> &'static str {
    match outcome {
        CallOutcome::Connected => "connected",
        CallOutcome::Missed => "missed",
        CallOutcome::Rejected => "rejected",
        CallOutcome::Cancelled => "cancelled",
        CallOutcome::Unavailable => "unavailable",
    }
}

fn call_outcome_from_str(s: &str) -> CallOutcome {
    match s {
        "connected" => CallOutcome::Connected,
        "missed" => CallOutcome::Missed,
        "rejected" => CallOutcome::Rejected,
        "cancelled" => CallOutcome::Cancelled,
        "unavailable" => CallOutcome::Unavailable,
        _ => CallOutcome::Unavailable,
    }
}

fn status_media_kind_to_str(kind: StatusMediaKind) -> &'static str {
    match kind {
        StatusMediaKind::Text => "text",
        StatusMediaKind::Image => "image",
        StatusMediaKind::Video => "video",
    }
}

fn status_media_kind_from_str(s: &str) -> StatusMediaKind {
    match s {
        "text" => StatusMediaKind::Text,
        "image" => StatusMediaKind::Image,
        "video" => StatusMediaKind::Video,
        _ => StatusMediaKind::Text,
    }
}

fn status_kind_to_chat_media_kind(kind: StatusMediaKind) -> ChatMediaKind {
    match kind {
        StatusMediaKind::Video => ChatMediaKind::Video,
        StatusMediaKind::Text | StatusMediaKind::Image => ChatMediaKind::Image,
    }
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct StoredStatusRecord {
    pub id: String,
    pub sender_jid: String,
    pub kind: StatusMediaKind,
    pub body: String,
    pub bg_argb: Option<u32>,
    pub mimetype: Option<String>,
    pub direct_path: Option<String>,
    pub media_key: Option<Vec<u8>>,
    pub file_sha256: Option<Vec<u8>>,
    pub file_enc_sha256: Option<Vec<u8>>,
    pub file_length: Option<u64>,
    pub thumb_path: Option<String>,
    pub local_path: Option<String>,
    pub timestamp: i64,
    pub viewed_at: Option<i64>,
    pub from_me: bool,
}

#[derive(Debug, Clone)]
pub struct AvatarCacheEntry {
    pub picture_id: Option<String>,
    pub file_path: Option<String>,
    pub checked_at: i64,
    pub not_found: bool,
}

#[derive(Debug, Clone)]
struct ContactRow {
    jid: String,
    full_name: Option<String>,
    first_name: Option<String>,
    push_name: Option<String>,
    phone_number: Option<String>,
    lid: Option<String>,
    about: Option<String>,
}

pub struct AppStorage {
    conn: Connection,
    cached_dir: Mutex<Option<Arc<ContactDirectory>>>,
}

impl AppStorage {
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Self> {
        let conn = Connection::open(path.as_ref())
            .with_context(|| format!("falha ao abrir banco {}", path.as_ref().display()))?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;
            PRAGMA temp_store = MEMORY;
            PRAGMA cache_size = -16000;
            PRAGMA busy_timeout = 5000;
            ",
        )?;
        let storage = Self {
            conn,
            cached_dir: Mutex::new(None),
        };
        storage.init_schema()?;
        let _ = storage.backfill_status_updates_from_messages();
        let _ = storage.backfill_channel_posts_from_messages();
        Ok(storage)
    }

    #[cfg(test)]
    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory().context("falha ao abrir SQLite em memória")?;
        let storage = Self {
            conn,
            cached_dir: Mutex::new(None),
        };
        storage.init_schema()?;
        let _ = storage.backfill_status_updates_from_messages();
        let _ = storage.backfill_channel_posts_from_messages();
        Ok(storage)
    }

    fn init_schema(&self) -> Result<()> {
        self.conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            CREATE TABLE IF NOT EXISTS chats (
                jid TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                phone_number TEXT,
                avatar_path TEXT,
                last_message TEXT NOT NULL,
                last_timestamp INTEGER NOT NULL,
                unread_count INTEGER NOT NULL DEFAULT 0,
                is_group INTEGER NOT NULL DEFAULT 0,
                is_pinned INTEGER NOT NULL DEFAULT 0,
                is_muted INTEGER NOT NULL DEFAULT 0,
                is_favorite INTEGER NOT NULL DEFAULT 0
            );
            CREATE TABLE IF NOT EXISTS messages (
                id TEXT PRIMARY KEY,
                chat_jid TEXT NOT NULL,
                sender TEXT NOT NULL,
                sender_name TEXT NOT NULL,
                body TEXT NOT NULL,
                timestamp INTEGER NOT NULL,
                from_me INTEGER NOT NULL DEFAULT 0,
                is_forwarded INTEGER NOT NULL DEFAULT 0,
                is_deleted INTEGER NOT NULL DEFAULT 0,
                quoted_id TEXT,
                quoted_sender TEXT,
                quoted_body TEXT,
                raw_proto BLOB
            );
            CREATE INDEX IF NOT EXISTS idx_messages_chat_timestamp
                ON messages (chat_jid, timestamp);

            CREATE TABLE IF NOT EXISTS contacts (
                jid TEXT PRIMARY KEY,
                full_name TEXT,
                first_name TEXT,
                push_name TEXT,
                phone_number TEXT,
                lid TEXT,
                updated_at INTEGER NOT NULL DEFAULT 0
            );
            CREATE INDEX IF NOT EXISTS idx_contacts_phone ON contacts (phone_number);
            CREATE INDEX IF NOT EXISTS idx_contacts_lid ON contacts (lid);

            CREATE TABLE IF NOT EXISTS avatars (
                jid TEXT PRIMARY KEY,
                picture_id TEXT,
                file_path TEXT,
                checked_at INTEGER NOT NULL DEFAULT 0,
                not_found INTEGER NOT NULL DEFAULT 0
            );

            CREATE TABLE IF NOT EXISTS app_meta (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS message_receipts (
                message_id TEXT NOT NULL,
                chat_jid TEXT NOT NULL,
                recipient_jid TEXT NOT NULL,
                delivered_at INTEGER,
                read_at INTEGER,
                played_at INTEGER,
                PRIMARY KEY (message_id, chat_jid, recipient_jid)
            );
            CREATE INDEX IF NOT EXISTS idx_message_receipts_msg
                ON message_receipts (message_id);

            CREATE TABLE IF NOT EXISTS group_info (
                jid TEXT PRIMARY KEY,
                description TEXT,
                creation_time INTEGER,
                participant_count INTEGER NOT NULL DEFAULT 0,
                updated_at INTEGER NOT NULL DEFAULT 0
            );

            CREATE TABLE IF NOT EXISTS group_participants (
                group_jid TEXT NOT NULL,
                participant_jid TEXT NOT NULL,
                phone_number TEXT,
                lid TEXT,
                is_admin INTEGER NOT NULL DEFAULT 0,
                is_super_admin INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (group_jid, participant_jid)
            );
            CREATE INDEX IF NOT EXISTS idx_group_participants_group
                ON group_participants (group_jid);

            CREATE TABLE IF NOT EXISTS message_media (
                chat_jid TEXT NOT NULL,
                message_id TEXT NOT NULL,
                kind TEXT NOT NULL,
                mimetype TEXT NOT NULL DEFAULT '',
                direct_path TEXT,
                media_key BLOB,
                file_sha256 BLOB,
                file_enc_sha256 BLOB,
                file_length INTEGER,
                width INTEGER,
                height INTEGER,
                duration_secs INTEGER,
                is_animated INTEGER NOT NULL DEFAULT 0,
                is_gif INTEGER NOT NULL DEFAULT 0,
                caption TEXT,
                thumb_path TEXT,
                local_path TEXT,
                download_error TEXT,
                file_name TEXT,
                waveform BLOB,
                PRIMARY KEY (chat_jid, message_id)
            );

            CREATE TABLE IF NOT EXISTS message_reactions (
                chat_jid TEXT NOT NULL,
                message_id TEXT NOT NULL,
                sender_jid TEXT NOT NULL,
                emoji TEXT NOT NULL,
                timestamp INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (chat_jid, message_id, sender_jid)
            );
            CREATE INDEX IF NOT EXISTS idx_message_reactions_chat_msg
                ON message_reactions (chat_jid, message_id);

            CREATE TABLE IF NOT EXISTS polls (
                chat_jid TEXT NOT NULL,
                message_id TEXT NOT NULL,
                question TEXT NOT NULL,
                selectable_count INTEGER NOT NULL DEFAULT 1,
                options_json TEXT NOT NULL,
                PRIMARY KEY (chat_jid, message_id)
            );

            CREATE TABLE IF NOT EXISTS poll_votes (
                chat_jid TEXT NOT NULL,
                poll_message_id TEXT NOT NULL,
                voter_jid TEXT NOT NULL,
                selected_options_json TEXT NOT NULL,
                timestamp INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (chat_jid, poll_message_id, voter_jid)
            );

            CREATE TABLE IF NOT EXISTS message_extras (
                chat_jid TEXT NOT NULL,
                message_id TEXT NOT NULL,
                kind TEXT NOT NULL,
                data_json TEXT NOT NULL,
                PRIMARY KEY (chat_jid, message_id)
            );

            CREATE TABLE IF NOT EXISTS call_logs (
                call_id TEXT PRIMARY KEY,
                peer_jid TEXT NOT NULL,
                is_group INTEGER NOT NULL DEFAULT 0,
                is_video INTEGER NOT NULL DEFAULT 0,
                from_me INTEGER NOT NULL DEFAULT 0,
                outcome TEXT NOT NULL,
                start_time INTEGER NOT NULL,
                duration_secs INTEGER NOT NULL DEFAULT 0
            );
            CREATE INDEX IF NOT EXISTS idx_call_logs_start_time
                ON call_logs (start_time DESC);

            CREATE TABLE IF NOT EXISTS status_updates (
                id TEXT PRIMARY KEY,
                sender_jid TEXT NOT NULL,
                kind TEXT NOT NULL,
                body TEXT NOT NULL DEFAULT '',
                bg_argb INTEGER,
                mimetype TEXT,
                direct_path TEXT,
                media_key BLOB,
                file_sha256 BLOB,
                file_enc_sha256 BLOB,
                file_length INTEGER,
                thumb_path TEXT,
                local_path TEXT,
                timestamp INTEGER NOT NULL,
                viewed_at INTEGER,
                from_me INTEGER NOT NULL DEFAULT 0
            );
            CREATE INDEX IF NOT EXISTS idx_status_updates_ts
                ON status_updates (timestamp DESC);

            CREATE TABLE IF NOT EXISTS channels (
                jid TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                description TEXT,
                avatar_path TEXT,
                subscriber_count INTEGER NOT NULL DEFAULT 0,
                is_muted INTEGER NOT NULL DEFAULT 0,
                is_verified INTEGER NOT NULL DEFAULT 0,
                last_message TEXT NOT NULL DEFAULT '',
                last_timestamp INTEGER NOT NULL DEFAULT 0,
                unread_count INTEGER NOT NULL DEFAULT 0
            );

            CREATE TABLE IF NOT EXISTS channel_posts (
                channel_jid TEXT NOT NULL,
                id TEXT NOT NULL,
                server_id INTEGER,
                body TEXT NOT NULL DEFAULT '',
                timestamp INTEGER NOT NULL DEFAULT 0,
                media_kind TEXT,
                local_path TEXT,
                thumb_path TEXT,
                views_count INTEGER NOT NULL DEFAULT 0,
                reactions_json TEXT,
                PRIMARY KEY (channel_jid, id)
            );
            CREATE INDEX IF NOT EXISTS idx_channel_posts_ts
                ON channel_posts (channel_jid, timestamp DESC);

            CREATE TABLE IF NOT EXISTS communities (
                jid TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                description TEXT,
                avatar_path TEXT
            );

            CREATE TABLE IF NOT EXISTS community_subgroups (
                community_jid TEXT NOT NULL,
                subgroup_jid TEXT NOT NULL,
                name TEXT NOT NULL,
                is_announcement INTEGER NOT NULL DEFAULT 0,
                participant_count INTEGER NOT NULL DEFAULT 0,
                joined INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (community_jid, subgroup_jid)
            );
            ",
        )?;

        self.ensure_column("chats", "phone_number", "TEXT")?;
        self.ensure_column("chats", "avatar_path", "TEXT")?;
        self.ensure_column("chats", "is_pinned", "INTEGER NOT NULL DEFAULT 0")?;
        self.ensure_column("chats", "is_muted", "INTEGER NOT NULL DEFAULT 0")?;
        self.ensure_column("chats", "is_favorite", "INTEGER NOT NULL DEFAULT 0")?;
        self.ensure_column("chats", "is_archived", "INTEGER NOT NULL DEFAULT 0")?;
        self.ensure_column("chats", "pinned_message_id", "TEXT")?;
        self.ensure_column("chats", "is_blocked", "INTEGER NOT NULL DEFAULT 0")?;

        self.ensure_column("channel_posts", "direct_path", "TEXT")?;
        self.ensure_column("channel_posts", "file_sha256", "BLOB")?;
        self.ensure_column("channel_posts", "file_length", "INTEGER")?;
        self.ensure_column("channel_posts", "mimetype", "TEXT")?;
        self.ensure_column("channel_posts", "my_reaction", "TEXT")?;

        self.ensure_column("messages", "is_forwarded", "INTEGER NOT NULL DEFAULT 0")?;
        self.ensure_column("messages", "is_deleted", "INTEGER NOT NULL DEFAULT 0")?;
        self.ensure_column("messages", "is_edited", "INTEGER NOT NULL DEFAULT 0")?;
        self.ensure_column("messages", "edited_at", "INTEGER")?;
        self.ensure_column("messages", "is_starred", "INTEGER NOT NULL DEFAULT 0")?;
        self.ensure_column("messages", "is_pinned", "INTEGER NOT NULL DEFAULT 0")?;
        self.ensure_column("messages", "is_view_once", "INTEGER NOT NULL DEFAULT 0")?;
        self.ensure_column("messages", "quoted_id", "TEXT")?;
        self.ensure_column("messages", "quoted_sender", "TEXT")?;
        self.ensure_column("messages", "quoted_body", "TEXT")?;
        self.ensure_column("messages", "raw_proto", "BLOB")?;
        self.ensure_column("messages", "status", "INTEGER NOT NULL DEFAULT 1")?;

        self.ensure_column("message_media", "file_name", "TEXT")?;
        self.ensure_column("message_media", "waveform", "BLOB")?;

        self.ensure_column("contacts", "about", "TEXT")?;
        Ok(())
    }

    fn ensure_column(&self, table: &str, column: &str, col_type: &str) -> Result<()> {
        let pragma = format!("PRAGMA table_info({table})");
        let mut stmt = self.conn.prepare(&pragma)?;
        let exists = stmt
            .query_map([], |row| row.get::<_, String>(1))?
            .filter_map(Result::ok)
            .any(|name| name == column);
        if exists {
            return Ok(());
        }
        let sql = format!("ALTER TABLE {table} ADD COLUMN {column} {col_type}");
        self.conn.execute_batch(&sql)?;
        Ok(())
    }

    /// Executa `f` dentro de uma transação SQLite `BEGIN IMMEDIATE` para evitar
    /// múltiplos fsyncs e reduzir contenção de lock com a thread da UI.
    pub fn run_in_transaction<T>(&self, f: impl FnOnce(&Self) -> Result<T>) -> Result<T> {
        self.conn.execute_batch("BEGIN IMMEDIATE")?;
        match f(self) {
            Ok(val) => {
                self.conn.execute_batch("COMMIT")?;
                Ok(val)
            }
            Err(err) => {
                let _ = self.conn.execute_batch("ROLLBACK");
                Err(err)
            }
        }
    }

    pub fn upsert_chat(&self, chat: &Chat) -> Result<()> {
        let existing_name: Option<String> = self
            .conn
            .query_row(
                "SELECT name FROM chats WHERE jid = ?1",
                params![chat.jid],
                |row| row.get(0),
            )
            .optional()?;

        let resolved_name = match existing_name {
            Some(ref cur)
                if !is_raw_identifier(cur, &chat.jid)
                    && is_raw_identifier(&chat.name, &chat.jid) =>
            {
                cur.clone()
            }
            _ => {
                if chat.name.trim().is_empty() {
                    display_name_from_jid(&chat.jid)
                } else {
                    chat.name.clone()
                }
            }
        };

        let normalized_phone = chat
            .phone_number
            .as_deref()
            .map(digits_only)
            .filter(|s| !s.is_empty());

        self.conn.execute(
            "
            INSERT INTO chats (
                jid, name, phone_number, avatar_path, last_message, last_timestamp,
                unread_count, is_group, is_pinned, is_muted, is_favorite,
                is_archived, pinned_message_id, is_blocked
            )
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
            ON CONFLICT(jid) DO UPDATE SET
                name = excluded.name,
                phone_number = COALESCE(NULLIF(excluded.phone_number, ''), chats.phone_number),
                avatar_path = COALESCE(NULLIF(excluded.avatar_path, ''), chats.avatar_path),
                last_message = CASE
                    WHEN excluded.last_message != ''
                        AND (excluded.last_timestamp >= chats.last_timestamp OR chats.last_message = '')
                        THEN excluded.last_message
                    ELSE chats.last_message
                END,
                last_timestamp = MAX(chats.last_timestamp, excluded.last_timestamp),
                unread_count = excluded.unread_count,
                is_group = MAX(chats.is_group, excluded.is_group),
                is_pinned = MAX(chats.is_pinned, excluded.is_pinned),
                is_muted = MAX(chats.is_muted, excluded.is_muted),
                is_favorite = MAX(chats.is_favorite, excluded.is_favorite),
                is_archived = MAX(chats.is_archived, excluded.is_archived),
                pinned_message_id = COALESCE(chats.pinned_message_id, excluded.pinned_message_id),
                is_blocked = MAX(chats.is_blocked, excluded.is_blocked)
            ",
            params![
                chat.jid,
                resolved_name,
                normalized_phone,
                chat.avatar_path,
                chat.last_message,
                chat.last_timestamp,
                chat.unread_count,
                chat.is_group as i32,
                chat.is_pinned as i32,
                chat.is_muted as i32,
                chat.is_favorite as i32,
                chat.is_archived as i32,
                chat.pinned_message_id,
                chat.is_blocked as i32,
            ],
        )?;
        Ok(())
    }

    pub fn upsert_chat_on_message(
        &self,
        jid: &str,
        name: Option<&str>,
        last_message: &str,
        timestamp: i64,
        increment_unread: bool,
        is_group: bool,
    ) -> Result<()> {
        let candidate = name.map(str::trim).filter(|n| !n.is_empty());
        let existing_name: Option<String> = self
            .conn
            .query_row("SELECT name FROM chats WHERE jid = ?1", params![jid], |row| {
                row.get(0)
            })
            .optional()?;

        let final_name = match (&existing_name, candidate) {
            (Some(cur), Some(cand)) => {
                if !is_raw_identifier(cur, jid) && is_raw_identifier(cand, jid) {
                    cur.clone()
                } else if is_raw_identifier(cur, jid) {
                    cand.to_string()
                } else {
                    cur.clone()
                }
            }
            (Some(cur), None) => cur.clone(),
            (None, Some(cand)) => cand.to_string(),
            (None, None) => display_name_from_jid(jid),
        };

        let phone_from_jid = jid
            .strip_suffix("@s.whatsapp.net")
            .map(digits_only)
            .filter(|s| !s.is_empty());
        let unread_delta: u32 = if increment_unread { 1 } else { 0 };

        self.conn.execute(
            "
            INSERT INTO chats (jid, name, phone_number, last_message, last_timestamp, unread_count, is_group)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
            ON CONFLICT(jid) DO UPDATE SET
                name = excluded.name,
                phone_number = COALESCE(NULLIF(chats.phone_number, ''), excluded.phone_number),
                last_message = CASE
                    WHEN excluded.last_message != ''
                        AND (excluded.last_timestamp >= chats.last_timestamp OR chats.last_message = '')
                        THEN excluded.last_message
                    ELSE chats.last_message
                END,
                last_timestamp = MAX(chats.last_timestamp, excluded.last_timestamp),
                unread_count = chats.unread_count + ?6,
                is_group = MAX(chats.is_group, excluded.is_group)
            ",
            params![
                jid,
                final_name,
                phone_from_jid,
                last_message,
                timestamp,
                unread_delta,
                is_group as i32,
            ],
        )?;
        Ok(())
    }

    pub fn set_chat_pinned(&self, chat_jid: &str, pinned: bool) -> Result<()> {
        self.conn.execute(
            "UPDATE chats SET is_pinned = ?2 WHERE jid = ?1",
            params![chat_jid, pinned as i32],
        )?;
        Ok(())
    }

    pub fn set_chat_muted(&self, chat_jid: &str, muted: bool) -> Result<()> {
        self.conn.execute(
            "UPDATE chats SET is_muted = ?2 WHERE jid = ?1",
            params![chat_jid, muted as i32],
        )?;
        Ok(())
    }

    #[allow(dead_code)]
    pub fn set_chat_archived(&self, chat_jid: &str, archived: bool) -> Result<()> {
        self.conn.execute(
            "UPDATE chats SET is_archived = ?2 WHERE jid = ?1",
            params![chat_jid, archived as i32],
        )?;
        Ok(())
    }

    #[allow(dead_code)]
    pub fn set_chat_favorite(&self, chat_jid: &str, favorite: bool) -> Result<()> {
        self.conn.execute(
            "UPDATE chats SET is_favorite = ?2 WHERE jid = ?1",
            params![chat_jid, favorite as i32],
        )?;
        Ok(())
    }

    #[allow(dead_code)]
    pub fn set_chat_unread(&self, chat_jid: &str, unread_count: u32) -> Result<()> {
        self.conn.execute(
            "UPDATE chats SET unread_count = ?2 WHERE jid = ?1",
            params![chat_jid, unread_count],
        )?;
        Ok(())
    }

    #[allow(dead_code)]
    pub fn set_chat_blocked(&self, jid: &str, blocked: bool) -> Result<()> {
        self.conn.execute(
            "UPDATE chats SET is_blocked = ?2 WHERE jid = ?1",
            params![jid, blocked as i32],
        )?;
        Ok(())
    }

    #[allow(dead_code)]
    pub fn clear_chat_messages(&self, chat_jid: &str) -> Result<()> {
        self.run_in_transaction(|s| {
            for table in [
                "messages",
                "message_media",
                "message_receipts",
                "message_reactions",
                "polls",
                "poll_votes",
                "message_extras",
            ] {
                let sql = format!("DELETE FROM {table} WHERE chat_jid = ?1");
                s.conn.execute(&sql, params![chat_jid])?;
            }
            s.conn.execute(
                "UPDATE chats
                 SET last_message = '',
                     unread_count = 0,
                     pinned_message_id = NULL
                 WHERE jid = ?1",
                params![chat_jid],
            )?;
            Ok(())
        })
    }

    #[allow(dead_code)]
    pub fn delete_chat_local(&self, chat_jid: &str) -> Result<()> {
        self.run_in_transaction(|s| {
            for table in [
                "messages",
                "message_media",
                "message_receipts",
                "message_reactions",
                "polls",
                "poll_votes",
                "message_extras",
            ] {
                let sql = format!("DELETE FROM {table} WHERE chat_jid = ?1");
                s.conn.execute(&sql, params![chat_jid])?;
            }
            s.conn
                .execute("DELETE FROM chats WHERE jid = ?1", params![chat_jid])?;
            Ok(())
        })
    }

    pub fn set_favorite_chats(&self, favorite_jids: &[String]) -> Result<()> {
        self.run_in_transaction(|s| {
            s.conn.execute("UPDATE chats SET is_favorite = 0", [])?;
            for jid in favorite_jids {
                s.conn.execute(
                    "UPDATE chats SET is_favorite = 1 WHERE jid = ?1",
                    params![jid],
                )?;
            }
            Ok(())
        })
    }

    pub fn upsert_contact(
        &self,
        jid: &str,
        full_name: Option<&str>,
        first_name: Option<&str>,
        push_name: Option<&str>,
        phone_number: Option<&str>,
        lid: Option<&str>,
    ) -> Result<()> {
        let jid = jid.trim();
        if jid.is_empty() {
            return Ok(());
        }
        let full_clean = full_name.map(str::trim).filter(|s| !s.is_empty());
        let first_clean = first_name.map(str::trim).filter(|s| !s.is_empty());
        let push_clean = push_name.map(str::trim).filter(|s| !s.is_empty());
        let phone_clean = phone_number.map(digits_only).filter(|s| !s.is_empty());
        let lid_clean = lid.map(digits_only).filter(|s| !s.is_empty());
        let now = Utc::now().timestamp();

        self.conn.execute(
            "
            INSERT INTO contacts (jid, full_name, first_name, push_name, phone_number, lid, updated_at)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
            ON CONFLICT(jid) DO UPDATE SET
                full_name = COALESCE(NULLIF(excluded.full_name, ''), contacts.full_name),
                first_name = COALESCE(NULLIF(excluded.first_name, ''), contacts.first_name),
                push_name = COALESCE(NULLIF(excluded.push_name, ''), contacts.push_name),
                phone_number = COALESCE(NULLIF(excluded.phone_number, ''), contacts.phone_number),
                lid = COALESCE(NULLIF(excluded.lid, ''), contacts.lid),
                updated_at = excluded.updated_at
            ",
            params![
                jid,
                full_clean,
                first_clean,
                push_clean,
                phone_clean,
                lid_clean,
                now,
            ],
        )?;
        self.invalidate_contact_directory();
        Ok(())
    }

    pub fn update_chat_phone(&self, chat_jid: &str, phone_number: &str) -> Result<()> {
        let digits = digits_only(phone_number);
        if digits.is_empty() {
            return Ok(());
        }
        self.conn.execute(
            "UPDATE chats SET phone_number = ?2 WHERE jid = ?1",
            params![chat_jid, digits],
        )?;
        Ok(())
    }

    pub fn update_chat_name_if_better(
        &self,
        chat_jid: &str,
        candidate_name: &str,
        force: bool,
    ) -> Result<bool> {
        let trimmed = candidate_name.trim();
        if trimmed.is_empty() {
            return Ok(false);
        }

        let current: Option<String> = self
            .conn
            .query_row(
                "SELECT name FROM chats WHERE jid = ?1",
                params![chat_jid],
                |row| row.get(0),
            )
            .optional()?;
        let Some(cur_name) = current else {
            return Ok(false);
        };

        if cur_name == trimmed {
            return Ok(false);
        }

        let should_update = force || is_raw_identifier(&cur_name, chat_jid);
        if should_update {
            self.conn.execute(
                "UPDATE chats SET name = ?2 WHERE jid = ?1",
                params![chat_jid, trimmed],
            )?;
            return Ok(true);
        }
        Ok(false)
    }

    /// Reaproveita `sender_name` das mensagens já salvas localmente como `push_name`.
    pub fn backfill_push_names_from_messages(&self) -> Result<usize> {
        let mut stmt = self.conn.prepare(
            "
            SELECT DISTINCT chat_jid, sender, sender_name
            FROM messages
            WHERE from_me = 0 AND sender_name != '' AND is_deleted = 0
            ",
        )?;

        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        let mut count = 0usize;
        self.run_in_transaction(|s| {
            for (chat_jid, sender, sender_name) in rows {
                if is_raw_identifier(&sender_name, &sender) {
                    continue;
                }
                let phone = sender
                    .strip_suffix("@s.whatsapp.net")
                    .map(digits_only)
                    .filter(|d| !d.is_empty());
                let lid = sender
                    .strip_suffix("@lid")
                    .map(digits_only)
                    .filter(|d| !d.is_empty());

                s.upsert_contact(
                    &sender,
                    None,
                    None,
                    Some(&sender_name),
                    phone.as_deref(),
                    lid.as_deref(),
                )?;
                count += 1;

                if !chat_jid.ends_with("@g.us") && chat_jid != sender {
                    let chat_phone = chat_jid
                        .strip_suffix("@s.whatsapp.net")
                        .map(digits_only)
                        .filter(|d| !d.is_empty());
                    let chat_lid = chat_jid
                        .strip_suffix("@lid")
                        .map(digits_only)
                        .filter(|d| !d.is_empty());
                    s.upsert_contact(
                        &chat_jid,
                        None,
                        None,
                        Some(&sender_name),
                        chat_phone.as_deref(),
                        chat_lid.as_deref(),
                    )?;
                }
            }
            Ok(())
        })?;
        Ok(count)
    }

    /// Resolve e atualiza os nomes e telefones de todas as conversas cruzando
    /// `contacts` por JID, `@lid` e número de telefone.
    pub fn resolve_and_refresh_all_chat_names(&self) -> Result<usize> {
        let chats = self.load_chats_raw()?;
        let contacts = self.load_contacts()?;

        let mut by_jid: HashMap<String, usize> = HashMap::new();
        let mut by_phone: HashMap<String, Vec<usize>> = HashMap::new();
        let mut by_lid: HashMap<String, Vec<usize>> = HashMap::new();

        for (idx, c) in contacts.iter().enumerate() {
            by_jid.insert(c.jid.clone(), idx);
            if let Some(phone) = c.phone_number.as_deref().filter(|s| !s.is_empty()) {
                by_phone.entry(phone.to_string()).or_default().push(idx);
            } else if let Some(digits) = c
                .jid
                .strip_suffix("@s.whatsapp.net")
                .map(digits_only)
                .filter(|s| !s.is_empty())
            {
                by_phone.entry(digits).or_default().push(idx);
            }
            if let Some(lid) = c.lid.as_deref().filter(|s| !s.is_empty()) {
                by_lid.entry(lid.to_string()).or_default().push(idx);
            } else if let Some(lid) = c
                .jid
                .strip_suffix("@lid")
                .map(digits_only)
                .filter(|s| !s.is_empty())
            {
                by_lid.entry(lid).or_default().push(idx);
            }
        }

        fn push_unique(list: &mut Vec<usize>, idx: usize) {
            if !list.contains(&idx) {
                list.push(idx);
            }
        }

        let mut pending_group_updates: Vec<(&str, &str)> = Vec::new();
        let mut pending_chat_updates: Vec<(&str, String, Option<String>)> = Vec::new();

        for chat in &chats {
            let mut matched_indices: Vec<usize> = Vec::new();

            if let Some(&idx) = by_jid.get(&chat.jid) {
                push_unique(&mut matched_indices, idx);
            }

            if chat.is_group || chat.jid.ends_with("@newsletter") {
                let best_name = matched_indices
                    .iter()
                    .find_map(|&i| contacts[i].full_name.as_deref().filter(|s| !s.trim().is_empty()))
                    .or_else(|| {
                        matched_indices.iter().find_map(|&i| {
                            contacts[i].first_name.as_deref().filter(|s| !s.trim().is_empty())
                        })
                    });

                let desired = if let Some(new_name) = best_name {
                    Some(new_name)
                } else if chat.jid.ends_with("@newsletter")
                    && is_raw_identifier(&chat.name, &chat.jid)
                {
                    Some("Canal")
                } else {
                    None
                };

                if let Some(new_name) = desired
                    && new_name != chat.name
                {
                    pending_group_updates.push((chat.jid.as_str(), new_name));
                }
                continue;
            }

            let mut known_phone = chat
                .phone_number
                .as_deref()
                .map(digits_only)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    chat.jid
                        .strip_suffix("@s.whatsapp.net")
                        .map(digits_only)
                        .filter(|s| !s.is_empty())
                });

            let chat_lid = chat
                .jid
                .strip_suffix("@lid")
                .map(digits_only)
                .filter(|s| !s.is_empty());

            if let Some(lid) = chat_lid.as_deref()
                && let Some(idxs) = by_lid.get(lid)
            {
                for &idx in idxs {
                    push_unique(&mut matched_indices, idx);
                }
            }

            if known_phone.is_none() {
                for &idx in &matched_indices {
                    if let Some(p) = contacts[idx].phone_number.as_deref().filter(|s| !s.is_empty())
                    {
                        known_phone = Some(p.to_string());
                        break;
                    }
                    if let Some(p) = contacts[idx]
                        .jid
                        .strip_suffix("@s.whatsapp.net")
                        .map(digits_only)
                        .filter(|s| !s.is_empty())
                    {
                        known_phone = Some(p);
                        break;
                    }
                }
            }

            if let Some(phone) = known_phone.as_deref()
                && let Some(idxs) = by_phone.get(phone)
            {
                for &idx in idxs {
                    push_unique(&mut matched_indices, idx);
                }
            }

            let mut extra_lids = Vec::new();
            for &idx in &matched_indices {
                if let Some(l) = contacts[idx].lid.as_deref().filter(|s| !s.is_empty()) {
                    extra_lids.push(l.to_string());
                }
            }
            for lid in extra_lids {
                if let Some(idxs) = by_lid.get(&lid) {
                    for &idx in idxs {
                        push_unique(&mut matched_indices, idx);
                    }
                }
            }

            let best_full = matched_indices
                .iter()
                .find_map(|&i| contacts[i].full_name.as_deref().filter(|s| !s.trim().is_empty()));
            let best_first = matched_indices
                .iter()
                .find_map(|&i| contacts[i].first_name.as_deref().filter(|s| !s.trim().is_empty()));
            let best_push = matched_indices
                .iter()
                .find_map(|&i| contacts[i].push_name.as_deref().filter(|s| !s.trim().is_empty()));

            let desired_name = if let Some(n) = best_full {
                n.to_string()
            } else if let Some(n) = best_first {
                n.to_string()
            } else if let Some(n) = best_push {
                n.to_string()
            } else if !is_raw_identifier(&chat.name, &chat.jid) {
                chat.name.clone()
            } else if let Some(phone) = known_phone.as_deref() {
                format_phone_number(phone)
            } else {
                display_name_from_jid(&chat.jid)
            };

            let phone_changed = known_phone != chat.phone_number;
            let name_changed = desired_name != chat.name;
            if phone_changed || name_changed {
                pending_chat_updates.push((chat.jid.as_str(), desired_name, known_phone));
            }
        }

        let updated = pending_group_updates.len() + pending_chat_updates.len();
        if updated > 0 {
            self.run_in_transaction(|s| {
                for (jid, new_name) in pending_group_updates {
                    s.conn.execute(
                        "UPDATE chats SET name = ?2 WHERE jid = ?1",
                        params![jid, new_name],
                    )?;
                }
                for (jid, desired_name, known_phone) in pending_chat_updates {
                    s.conn.execute(
                        "UPDATE chats SET name = ?2, phone_number = COALESCE(NULLIF(?3, ''), phone_number) WHERE jid = ?1",
                        params![jid, desired_name, known_phone],
                    )?;
                }
                Ok(())
            })?;
        }

        Ok(updated)
    }

    #[cfg(test)]
    pub fn insert_message(&self, msg: &ChatMessage) -> Result<()> {
        self.insert_message_with_proto(msg, None)
    }

    pub fn insert_message_with_proto(
        &self,
        msg: &ChatMessage,
        raw_proto: Option<&[u8]>,
    ) -> Result<()> {
        let mut effective_status = msg.status;
        if msg.from_me {
            if msg.chat_jid.ends_with("@g.us") {
                if let Some(group_status) =
                    self.compute_group_message_status(&msg.chat_jid, &msg.id)?
                {
                    effective_status = group_status;
                }
            } else {
                let receipt_max: Option<i32> = self
                    .conn
                    .query_row(
                        "
                        SELECT MAX(
                            CASE
                                WHEN played_at IS NOT NULL THEN 4
                                WHEN read_at IS NOT NULL THEN 3
                                WHEN delivered_at IS NOT NULL THEN 2
                                ELSE 0
                            END
                        )
                        FROM message_receipts
                        WHERE message_id = ?1
                        ",
                        params![msg.id],
                        |row| row.get(0),
                    )
                    .optional()?
                    .flatten();
                if let Some(rm) = receipt_max
                    && rm > 0
                {
                    effective_status = effective_status.max(MessageReceiptStatus::from_i32(rm));
                }
            }
        }

        self.conn.execute(
            "
            INSERT INTO messages (
                id, chat_jid, sender, sender_name, body, timestamp, from_me,
                status, is_forwarded, is_deleted, is_edited, edited_at,
                quoted_id, quoted_sender, quoted_body, raw_proto,
                is_starred, is_pinned, is_view_once
            )
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)
            ON CONFLICT(id) DO UPDATE SET
                status = MAX(messages.status, excluded.status),
                is_starred = MAX(messages.is_starred, excluded.is_starred),
                is_pinned = MAX(messages.is_pinned, excluded.is_pinned),
                is_view_once = MAX(messages.is_view_once, excluded.is_view_once)
            ",
            params![
                msg.id,
                msg.chat_jid,
                msg.sender,
                msg.sender_name,
                msg.body,
                msg.timestamp,
                msg.from_me as i32,
                effective_status.as_i32(),
                msg.is_forwarded as i32,
                msg.is_deleted as i32,
                msg.is_edited as i32,
                msg.edited_at,
                msg.quoted_id,
                msg.quoted_sender,
                msg.quoted_body,
                raw_proto,
                msg.is_starred as i32,
                msg.is_pinned as i32,
                msg.is_view_once as i32,
            ],
        )?;
        Ok(())
    }

    pub fn get_message_with_proto(
        &self,
        chat_jid: &str,
        message_id: &str,
    ) -> Result<Option<(ChatMessage, Option<Vec<u8>>)>> {
        self.conn
            .query_row(
                "
                SELECT id, chat_jid, sender, sender_name, body, timestamp, from_me,
                       status, is_forwarded, is_deleted, is_edited, edited_at,
                       quoted_id, quoted_sender, quoted_body, raw_proto,
                       is_starred, is_pinned, is_view_once
                FROM messages
                WHERE chat_jid = ?1 AND id = ?2
                ",
                params![chat_jid, message_id],
                |row| {
                    Ok((
                        ChatMessage {
                            id: row.get(0)?,
                            chat_jid: row.get(1)?,
                            sender: row.get(2)?,
                            sender_name: row.get(3)?,
                            body: row.get(4)?,
                            timestamp: row.get(5)?,
                            from_me: row.get::<_, i32>(6)? != 0,
                            status: MessageReceiptStatus::from_i32(row.get::<_, i32>(7)?),
                            is_forwarded: row.get::<_, i32>(8)? != 0,
                            is_deleted: row.get::<_, i32>(9)? != 0,
                            is_edited: row.get::<_, i32>(10)? != 0,
                            edited_at: row.get(11)?,
                            quoted_id: row.get(12)?,
                            quoted_sender: row.get(13)?,
                            quoted_body: row.get(14)?,
                            media: None,
                            reactions: Vec::new(),
                            is_starred: row.get::<_, i32>(16)? != 0,
                            is_pinned: row.get::<_, i32>(17)? != 0,
                            is_view_once: row.get::<_, i32>(18)? != 0,
                            poll: None,
                            contact_card: None,
                            location: None,
                        },
                        row.get::<_, Option<Vec<u8>>>(15)?,
                    ))
                },
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn record_message_receipt(
        &self,
        hint_chat_jid: &str,
        message_id: &str,
        recipient_jid: &str,
        status: MessageReceiptStatus,
        ts: i64,
    ) -> Result<Option<(String, MessageReceiptStatus)>> {
        let existing: Option<(String, i32)> = self
            .conn
            .query_row(
                "SELECT chat_jid, status FROM messages WHERE id = ?1",
                params![message_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;

        let canonical_chat = existing
            .as_ref()
            .map(|(c, _)| c.clone())
            .unwrap_or_else(|| hint_chat_jid.to_string());

        let clean_recipient = strip_device_suffix(recipient_jid);
        if status >= MessageReceiptStatus::Delivered
            && ts > 0
            && !clean_recipient.is_empty()
            && clean_recipient != "me"
            && !clean_recipient.ends_with("@g.us")
        {
            let ts_val = Some(ts);
            let (d_ts, r_ts, p_ts) = match status {
                MessageReceiptStatus::Delivered => (ts_val, None, None),
                MessageReceiptStatus::Read => (ts_val, ts_val, None),
                MessageReceiptStatus::Played => (ts_val, ts_val, ts_val),
                _ => (None, None, None),
            };
            self.conn.execute(
                "
                INSERT INTO message_receipts (
                    message_id, chat_jid, recipient_jid, delivered_at, read_at, played_at
                )
                VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                ON CONFLICT(message_id, chat_jid, recipient_jid) DO UPDATE SET
                    delivered_at = CASE
                        WHEN message_receipts.delivered_at IS NULL THEN excluded.delivered_at
                        WHEN excluded.delivered_at IS NULL THEN message_receipts.delivered_at
                        ELSE MIN(message_receipts.delivered_at, excluded.delivered_at)
                    END,
                    read_at = CASE
                        WHEN message_receipts.read_at IS NULL THEN excluded.read_at
                        WHEN excluded.read_at IS NULL THEN message_receipts.read_at
                        ELSE MIN(message_receipts.read_at, excluded.read_at)
                    END,
                    played_at = CASE
                        WHEN message_receipts.played_at IS NULL THEN excluded.played_at
                        WHEN excluded.played_at IS NULL THEN message_receipts.played_at
                        ELSE MIN(message_receipts.played_at, excluded.played_at)
                    END
                ",
                params![message_id, canonical_chat, clean_recipient, d_ts, r_ts, p_ts],
            )?;
        }

        if let Some((chat_jid, old_status)) = existing {
            if status >= MessageReceiptStatus::Delivered && ts <= 0 {
                return Ok(Some((chat_jid, MessageReceiptStatus::from_i32(old_status))));
            }
            let new_status = if chat_jid.ends_with("@g.us") {
                self.compute_group_message_status(&chat_jid, message_id)?
                    .unwrap_or(MessageReceiptStatus::Sent)
            } else {
                MessageReceiptStatus::from_i32(old_status).max(status)
            };
            if new_status.as_i32() != old_status {
                self.conn.execute(
                    "UPDATE messages SET status = ?2 WHERE id = ?1",
                    params![message_id, new_status.as_i32()],
                )?;
            }
            return Ok(Some((chat_jid, new_status)));
        }

        Ok(None)
    }

    pub fn upsert_group_participant_count(
        &self,
        group_jid: &str,
        participant_count: usize,
    ) -> Result<()> {
        if participant_count == 0 {
            return Ok(());
        }
        let now = Utc::now().timestamp();
        self.conn.execute(
            "
            INSERT INTO group_info (jid, participant_count, updated_at)
            VALUES (?1, ?2, ?3)
            ON CONFLICT(jid) DO UPDATE SET
                participant_count = CASE
                    WHEN excluded.participant_count > 0 THEN excluded.participant_count
                    ELSE group_info.participant_count
                END,
                updated_at = excluded.updated_at
            ",
            params![group_jid, participant_count as i64, now],
        )?;
        Ok(())
    }

    /// Calcula o status de uma mensagem enviada em grupo seguindo a regra real do WhatsApp:
    /// - `None` se ainda não foi entregue a ninguém (`Sent` / 1 risco).
    /// - `Delivered` (2 riscos cinza) se foi entregue a pelo menos 1 membro, mesmo que alguns já tenham lido.
    /// - `Read` / `Played` (2 riscos azul) SOMENTE se todos os demais integrantes do grupo visualizaram/reproduziram.
    pub fn compute_group_message_status(
        &self,
        group_jid: &str,
        message_id: &str,
    ) -> Result<Option<MessageReceiptStatus>> {
        let entries = self.load_message_receipts(message_id)?;
        let delivered_count = entries
            .iter()
            .filter(|e| e.delivered_at.is_some() || e.read_at.is_some() || e.played_at.is_some())
            .count();
        if delivered_count == 0 {
            return Ok(None);
        }

        let read_count = entries
            .iter()
            .filter(|e| e.read_at.is_some() || e.played_at.is_some())
            .count();
        let played_count = entries.iter().filter(|e| e.played_at.is_some()).count();
        let total_entries = entries.len();

        let saved_count: i64 = self
            .conn
            .query_row(
                "SELECT participant_count FROM group_info WHERE jid = ?1",
                params![group_jid],
                |row| row.get(0),
            )
            .optional()?
            .unwrap_or(0);
        let part_table_count: i64 = self
            .conn
            .query_row(
                "SELECT COUNT(*) FROM group_participants WHERE group_jid = ?1",
                params![group_jid],
                |row| row.get(0),
            )
            .unwrap_or(0);
        let total_members = (saved_count.max(part_table_count)).max(0) as usize;
        let expected_others = (total_members >= 2).then(|| total_members - 1);

        let status = match expected_others {
            Some(req) if req > 0 && played_count >= req && played_count >= total_entries => {
                MessageReceiptStatus::Played
            }
            Some(req) if req > 0 && read_count >= req && read_count >= total_entries => {
                MessageReceiptStatus::Read
            }
            _ => MessageReceiptStatus::Delivered,
        };
        Ok(Some(status))
    }

    /// Reconcilia o status de todas as mensagens enviadas em grupos que possuem recibos salvos,
    /// garantindo que `Read`/`Played` (azul) só permaneça quando TODOS os integrantes leram.
    /// Constrói `ContactDirectory` uma única vez para ser instantâneo mesmo com milhares de mensagens.
    pub fn reconcile_group_message_statuses(&self) -> Result<usize> {
        let dir = self.contact_directory();

        // Carrega tamanhos conhecidos de cada grupo uma única vez
        let mut group_sizes: HashMap<String, usize> = HashMap::new();
        {
            let mut stmt = self
                .conn
                .prepare("SELECT jid, participant_count FROM group_info")?;
            for row in stmt
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?
                .flatten()
            {
                if row.1 > 0 {
                    group_sizes.insert(row.0, row.1 as usize);
                }
            }
        }
        {
            let mut stmt = self
                .conn
                .prepare("SELECT group_jid, COUNT(*) FROM group_participants GROUP BY group_jid")?;
            for row in stmt
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?
                .flatten()
            {
                let cnt = row.1.max(0) as usize;
                group_sizes
                    .entry(row.0)
                    .and_modify(|v| *v = (*v).max(cnt))
                    .or_insert(cnt);
            }
        }

        // Carrega todas as mensagens enviadas em grupos com recibos ou status >= 3
        let msgs_to_check: Vec<(String, String, i32)> = {
            let mut stmt = self.conn.prepare(
                "
                SELECT id, chat_jid, status
                FROM messages
                WHERE from_me = 1
                  AND chat_jid LIKE '%@g.us'
                  AND (
                      status >= 3
                      OR EXISTS (SELECT 1 FROM message_receipts r WHERE r.message_id = messages.id)
                  )
                ",
            )?;
            let rows = stmt
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i32>(2)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            rows
        };
        if msgs_to_check.is_empty() {
            return Ok(0);
        }

        // Carrega todos os recibos de grupo em uma única query e agrupa por message_id
        // usando chave canônica (LID/PN unificados)
        // HashMap<message_id, HashMap<identity_key, (delivered, read, played)>>
        let mut receipts_by_msg: HashMap<String, HashMap<String, (bool, bool, bool)>> =
            HashMap::new();
        {
            let mut stmt = self.conn.prepare(
                "
                SELECT r.message_id, r.recipient_jid, r.delivered_at, r.read_at, r.played_at
                FROM message_receipts r
                WHERE r.chat_jid LIKE '%@g.us'
                ",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                    row.get::<_, Option<i64>>(3)?,
                    row.get::<_, Option<i64>>(4)?,
                ))
            })?;
            for row in rows.flatten() {
                let (mid, raw_jid, d, r, p) = row;
                let has_d = d.is_some() || r.is_some() || p.is_some();
                let has_r = r.is_some() || p.is_some();
                let has_p = p.is_some();
                if !has_d {
                    continue;
                }
                let key = dir.canonical_identity_key(&strip_device_suffix(&raw_jid));
                let entry = receipts_by_msg
                    .entry(mid)
                    .or_default()
                    .entry(key)
                    .or_insert((false, false, false));
                entry.0 |= has_d;
                entry.1 |= has_r;
                entry.2 |= has_p;
            }
        }

        let mut updates: Vec<(String, i32)> = Vec::new();
        for (mid, cjid, old_status) in msgs_to_check {
            let Some(per_user) = receipts_by_msg.get(&mid) else {
                continue;
            };
            let total_entries = per_user.len();
            if total_entries == 0 {
                continue;
            }
            let read_count = per_user.values().filter(|v| v.1).count();
            let played_count = per_user.values().filter(|v| v.2).count();
            let total_members = group_sizes.get(&cjid).copied().unwrap_or(0);
            let expected_others = (total_members >= 2).then(|| total_members - 1);

            let desired = match expected_others {
                Some(req) if req > 0 && played_count >= req && played_count >= total_entries => {
                    MessageReceiptStatus::Played
                }
                Some(req) if req > 0 && read_count >= req && read_count >= total_entries => {
                    MessageReceiptStatus::Read
                }
                _ => MessageReceiptStatus::Delivered,
            };
            if desired.as_i32() != old_status {
                updates.push((mid, desired.as_i32()));
            }
        }

        if updates.is_empty() {
            return Ok(0);
        }
        let updated = updates.len();
        self.run_in_transaction(|s| {
            for (mid, st) in updates {
                s.conn.execute(
                    "UPDATE messages SET status = ?2 WHERE id = ?1",
                    params![mid, st],
                )?;
            }
            Ok(updated)
        })
    }

    pub fn get_message_timestamp(&self, message_id: &str) -> Result<Option<i64>> {
        self.conn
            .query_row(
                "SELECT timestamp FROM messages WHERE id = ?1",
                params![message_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn upgrade_chat_outgoing_status_up_to(
        &self,
        chat_jid: &str,
        up_to_timestamp: i64,
        min_status: MessageReceiptStatus,
    ) -> Result<usize> {
        let updated = self.conn.execute(
            "
            UPDATE messages
            SET status = ?3
            WHERE chat_jid = ?1 AND from_me = 1 AND timestamp <= ?2 AND status < ?3
            ",
            params![chat_jid, up_to_timestamp, min_status.as_i32()],
        )?;
        Ok(updated)
    }

    /// Corrige recibos vazios (`NULL, NULL, NULL` gerados por timestamps `0` no protobuf),
    /// reconcilia `messages.status` com os recibos reais em `message_receipts` e faz backfill
    /// seguro de mensagens antigas entregues/lidas em DMs e grupos. Executa uma única vez.
    pub fn repair_and_backfill_receipt_statuses(&self) -> Result<usize> {
        if self.get_meta("receipt_status_repaired_v1")?.as_deref() == Some("1") {
            return Ok(0);
        }

        self.run_in_transaction(|s| {
            let mut changed = 0usize;

            changed += s.conn.execute(
                "
                DELETE FROM message_receipts
                WHERE delivered_at IS NULL AND read_at IS NULL AND played_at IS NULL
                ",
                [],
            )?;

            changed += s.conn.execute(
                "
                UPDATE messages
                SET status = (
                    SELECT MAX(
                        CASE
                            WHEN r.played_at IS NOT NULL THEN 4
                            WHEN r.read_at IS NOT NULL THEN 3
                            WHEN r.delivered_at IS NOT NULL THEN 2
                            ELSE 1
                        END
                    )
                    FROM message_receipts r
                    WHERE r.message_id = messages.id
                )
                WHERE from_me = 1
                  AND EXISTS (SELECT 1 FROM message_receipts r WHERE r.message_id = messages.id)
                ",
                [],
            )?;

            // DMs: se uma mensagem enviada posterior tem status >= Read (3), anteriores também foram lidas.
            changed += s.conn.execute(
                "
                UPDATE messages
                SET status = 3
                WHERE from_me = 1 AND status < 3
                  AND chat_jid IN (SELECT jid FROM chats WHERE is_group = 0)
                  AND EXISTS (
                      SELECT 1 FROM messages m2
                      WHERE m2.chat_jid = messages.chat_jid
                        AND m2.from_me = 1
                        AND m2.status >= 3
                        AND m2.timestamp >= messages.timestamp
                  )
                ",
                [],
            )?;

            // DMs: mensagens antigas seguidas de resposta do contato ou de envio posterior entregue foram entregues.
            changed += s.conn.execute(
                "
                UPDATE messages
                SET status = 2
                WHERE from_me = 1 AND status = 1
                  AND chat_jid IN (SELECT jid FROM chats WHERE is_group = 0)
                  AND (
                      EXISTS (
                          SELECT 1 FROM messages r
                          WHERE r.chat_jid = messages.chat_jid
                            AND r.from_me = 0
                            AND r.timestamp >= messages.timestamp
                      )
                      OR EXISTS (
                          SELECT 1 FROM messages m2
                          WHERE m2.chat_jid = messages.chat_jid
                            AND m2.from_me = 1
                            AND m2.status >= 2
                            AND m2.timestamp >= messages.timestamp
                      )
                  )
                ",
                [],
            )?;

            // Grupos: mensagens antigas seguidas de atividade posterior de outros membros ou envio posterior entregue.
            changed += s.conn.execute(
                "
                UPDATE messages
                SET status = 2
                WHERE from_me = 1 AND status = 1
                  AND chat_jid IN (SELECT jid FROM chats WHERE is_group = 1)
                  AND (
                      EXISTS (
                          SELECT 1 FROM messages r
                          WHERE r.chat_jid = messages.chat_jid
                            AND r.from_me = 0
                            AND r.timestamp > messages.timestamp
                      )
                      OR EXISTS (
                          SELECT 1 FROM messages m2
                          WHERE m2.chat_jid = messages.chat_jid
                            AND m2.from_me = 1
                            AND m2.status >= 2
                            AND m2.timestamp >= messages.timestamp
                      )
                  )
                ",
                [],
            )?;

            s.set_meta("receipt_status_repaired_v1", "1")?;
            Ok(changed)
        })?;
        // Reconcilia também mensagens de grupo usando a regra de leitura por TODOS os integrantes.
        let group_fixed = self.reconcile_group_message_statuses().unwrap_or(0);
        Ok(group_fixed)
    }

    pub fn update_message_status_min(
        &self,
        message_id: &str,
        status: MessageReceiptStatus,
    ) -> Result<Option<(String, MessageReceiptStatus)>> {
        let existing: Option<(String, i32)> = self
            .conn
            .query_row(
                "SELECT chat_jid, status FROM messages WHERE id = ?1",
                params![message_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((chat_jid, old_status)) = existing else {
            return Ok(None);
        };
        let new_status = MessageReceiptStatus::from_i32(old_status).max(status);
        if new_status.as_i32() > old_status {
            self.conn.execute(
                "UPDATE messages SET status = ?2 WHERE id = ?1",
                params![message_id, new_status.as_i32()],
            )?;
        }
        Ok(Some((chat_jid, new_status)))
    }

    pub fn load_message_receipts(&self, message_id: &str) -> Result<Vec<MessageReceiptEntry>> {
        let dir = self.contact_directory();
        let mut stmt = self.conn.prepare(
            "
            SELECT recipient_jid, delivered_at, read_at, played_at
            FROM message_receipts
            WHERE message_id = ?1
            ",
        )?;
        let rows = stmt
            .query_map(params![message_id], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<i64>>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                    row.get::<_, Option<i64>>(3)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        let mut merged: HashMap<String, MessageReceiptEntry> = HashMap::new();
        for (raw_jid, d_at, r_at, p_at) in rows {
            let clean_jid = strip_device_suffix(&raw_jid);
            let key = dir.canonical_identity_key(&clean_jid);
            let phone = dir.phone_for_jid(&clean_jid);
            let display_name = dir
                .resolve_jid(&clean_jid)
                .map(|(n, _)| n)
                .or_else(|| phone.as_deref().map(format_phone_number))
                .unwrap_or_else(|| "Participante".to_string());

            let entry = merged.entry(key).or_insert_with(|| MessageReceiptEntry {
                recipient_jid: clean_jid.clone(),
                display_name: display_name.clone(),
                phone_number: phone.clone(),
                delivered_at: None,
                read_at: None,
                played_at: None,
            });
            if entry.display_name == "Participante" && display_name != "Participante" {
                entry.display_name = display_name;
            }
            if entry.phone_number.is_none() && phone.is_some() {
                entry.phone_number = phone;
            }
            entry.delivered_at = merge_opt_ts(entry.delivered_at, d_at);
            entry.read_at = merge_opt_ts(entry.read_at, r_at);
            entry.played_at = merge_opt_ts(entry.played_at, p_at);
        }

        let mut list: Vec<MessageReceiptEntry> = merged.into_values().collect();
        list.sort_by(|a, b| {
            b.played_at
                .cmp(&a.played_at)
                .then_with(|| b.read_at.cmp(&a.read_at))
                .then_with(|| b.delivered_at.cmp(&a.delivered_at))
                .then_with(|| a.display_name.to_lowercase().cmp(&b.display_name.to_lowercase()))
        });
        Ok(list)
    }

    pub fn update_contact_about(&self, jid: &str, about: &str) -> Result<()> {
        let clean_jid = strip_device_suffix(jid);
        let trimmed = about.trim();
        let about_opt = (!trimmed.is_empty()).then_some(trimmed);
        let now = Utc::now().timestamp();
        self.conn.execute(
            "
            INSERT INTO contacts (jid, about, updated_at)
            VALUES (?1, ?2, ?3)
            ON CONFLICT(jid) DO UPDATE SET
                about = COALESCE(excluded.about, contacts.about),
                updated_at = excluded.updated_at
            ",
            params![clean_jid, about_opt, now],
        )?;
        self.invalidate_contact_directory();
        Ok(())
    }

    pub fn save_group_metadata(
        &self,
        group_jid: &str,
        description: Option<&str>,
        creation_time: Option<i64>,
        participants: &[(String, Option<String>, Option<String>, bool, bool)],
    ) -> Result<()> {
        let now = Utc::now().timestamp();
        let desc_clean = description.map(str::trim).filter(|s| !s.is_empty());
        self.run_in_transaction(|s| {
            s.conn.execute(
                "
                INSERT INTO group_info (jid, description, creation_time, participant_count, updated_at)
                VALUES (?1, ?2, ?3, ?4, ?5)
                ON CONFLICT(jid) DO UPDATE SET
                    description = excluded.description,
                    creation_time = COALESCE(excluded.creation_time, group_info.creation_time),
                    participant_count = excluded.participant_count,
                    updated_at = excluded.updated_at
                ",
                params![
                    group_jid,
                    desc_clean,
                    creation_time,
                    participants.len() as i64,
                    now,
                ],
            )?;
            s.conn.execute(
                "DELETE FROM group_participants WHERE group_jid = ?1",
                params![group_jid],
            )?;
            for (pjid, phone, lid, is_admin, is_super_admin) in participants {
                let clean_jid = strip_device_suffix(pjid);
                let phone_clean = phone.as_deref().map(digits_only).filter(|d| !d.is_empty());
                let lid_clean = lid.as_deref().map(digits_only).filter(|d| !d.is_empty());
                s.conn.execute(
                    "
                    INSERT OR REPLACE INTO group_participants (
                        group_jid, participant_jid, phone_number, lid, is_admin, is_super_admin
                    )
                    VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                    ",
                    params![
                        group_jid,
                        clean_jid,
                        phone_clean,
                        lid_clean,
                        *is_admin as i32,
                        *is_super_admin as i32,
                    ],
                )?;
                if phone_clean.is_some() || lid_clean.is_some() {
                    let _ = s.upsert_contact(
                        &clean_jid,
                        None,
                        None,
                        None,
                        phone_clean.as_deref(),
                        lid_clean.as_deref(),
                    );
                }
            }
            Ok(())
        })
    }

    pub fn load_contact_profile(
        &self,
        jid: &str,
        common_gid: Option<&str>,
    ) -> Result<ContactProfileData> {
        let clean_jid = strip_device_suffix(jid);
        let dir = self.contact_directory();
        let mention_map = dir.digits_map();
        let avatar_map = self.load_contact_avatar_map().unwrap_or_default();
        let aliases = dir.all_aliases(&clean_jid);
        let phone = dir.phone_for_jid(&clean_jid);
        let about = dir.about_for_jid(&clean_jid);

        // Procura conversa DM existente para qualquer alias (LID ou PN)
        let dm_chat: Option<(String, String, Option<String>)> = self
            .load_chats_raw()
            .unwrap_or_default()
            .into_iter()
            .find(|c| !c.is_group && aliases.contains(&c.jid))
            .map(|c| (c.jid, c.name, c.avatar_path));

        let display_name = dir
            .resolve_jid(&clean_jid)
            .map(|(n, _)| n)
            .or_else(|| {
                dm_chat
                    .as_ref()
                    .map(|(_, n, _)| n.clone())
                    .filter(|n| !is_raw_identifier(n, &clean_jid))
            })
            .or_else(|| phone.as_deref().map(format_phone_number))
            .unwrap_or_else(|| "Contato".to_string());

        let avatar_path = aliases
            .iter()
            .find_map(|a| avatar_map.get(a).cloned())
            .or_else(|| dm_chat.as_ref().and_then(|(_, _, p)| p.clone()))
            .filter(|p| Path::new(p).exists());

        let full_photo_path = aliases
            .iter()
            .find_map(|a| avatars::find_existing_full_avatar(a));

        let (shared, shared_scope_label) = if let Some((ref dm_jid, _, _)) = dm_chat {
            (
                self.extract_shared_items_for_chat(dm_jid, None, &dir, &mention_map)?,
                "Nesta conversa".to_string(),
            )
        } else if let Some(gid) = common_gid {
            let alias_set: HashSet<String> = aliases.iter().cloned().collect();
            (
                self.extract_shared_items_for_chat(gid, Some(&alias_set), &dir, &mention_map)?,
                "Enviados neste grupo".to_string(),
            )
        } else {
            (SharedItemsBundle::default(), "Nesta conversa".to_string())
        };

        let common_groups = self.load_common_groups_for_aliases(&aliases, &avatar_map)?;

        Ok(ContactProfileData {
            jid: clean_jid,
            display_name,
            phone_number: phone.as_deref().map(format_phone_number),
            about,
            verified_name: None,
            avatar_path,
            full_photo_path,
            dm_chat_jid: dm_chat.map(|(j, _, _)| j),
            shared_scope_label,
            shared,
            common_groups,
        })
    }

    pub fn load_group_info(&self, group_jid: &str) -> Result<GroupInfoData> {
        let dir = self.contact_directory();
        let mention_map = dir.digits_map();
        let avatar_map = self.load_contact_avatar_map().unwrap_or_default();

        let chat_row: Option<(String, Option<String>)> = self
            .conn
            .query_row(
                "SELECT name, avatar_path FROM chats WHERE jid = ?1",
                params![group_jid],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let (name, avatar_opt) = chat_row.unwrap_or_else(|| ("Grupo".to_string(), None));
        let avatar_path = avatar_opt
            .filter(|p| Path::new(p).exists())
            .or_else(|| avatar_map.get(group_jid).cloned());
        let full_photo_path = avatars::find_existing_full_avatar(group_jid);

        let info_row: Option<(Option<String>, Option<i64>, i64)> = self
            .conn
            .query_row(
                "SELECT description, creation_time, participant_count FROM group_info WHERE jid = ?1",
                params![group_jid],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        let (description, creation_time, saved_count) = info_row.unwrap_or((None, None, 0));

        let mut participants: Vec<GroupParticipantView> = Vec::new();
        let mut seen_keys: HashSet<String> = HashSet::new();
        {
            let mut stmt = self.conn.prepare(
                "
                SELECT participant_jid, phone_number, is_admin, is_super_admin
                FROM group_participants
                WHERE group_jid = ?1
                ",
            )?;
            let rows = stmt
                .query_map(params![group_jid], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, i32>(2)? != 0,
                        row.get::<_, i32>(3)? != 0,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;

            for (pjid, row_phone, is_admin, is_super_admin) in rows {
                let clean = strip_device_suffix(&pjid);
                let key = dir.canonical_identity_key(&clean);
                if !seen_keys.insert(key) {
                    continue;
                }
                let phone = row_phone
                    .filter(|s| !s.is_empty())
                    .or_else(|| dir.phone_for_jid(&clean));
                let display_name = dir
                    .resolve_jid(&clean)
                    .map(|(n, _)| n)
                    .or_else(|| phone.as_deref().map(format_phone_number))
                    .unwrap_or_else(|| "Participante".to_string());
                participants.push(GroupParticipantView {
                    jid: clean,
                    display_name,
                    phone_number: phone.as_deref().map(format_phone_number),
                    is_admin,
                    is_super_admin,
                });
            }
        }

        // Fallback local antes da primeira resposta de fetch_metadata
        if participants.is_empty() {
            for sender in self.list_senders_for_group(group_jid, 50)? {
                let clean = strip_device_suffix(&sender);
                let key = dir.canonical_identity_key(&clean);
                if !seen_keys.insert(key) {
                    continue;
                }
                let phone = dir.phone_for_jid(&clean);
                let display_name = dir
                    .resolve_jid(&clean)
                    .map(|(n, _)| n)
                    .or_else(|| phone.as_deref().map(format_phone_number))
                    .unwrap_or_else(|| "Participante".to_string());
                participants.push(GroupParticipantView {
                    jid: clean,
                    display_name,
                    phone_number: phone.as_deref().map(format_phone_number),
                    is_admin: false,
                    is_super_admin: false,
                });
            }
        }

        participants.sort_by(|a, b| {
            b.is_super_admin
                .cmp(&a.is_super_admin)
                .then_with(|| b.is_admin.cmp(&a.is_admin))
                .then_with(|| a.display_name.to_lowercase().cmp(&b.display_name.to_lowercase()))
        });

        let participant_count = (saved_count as usize).max(participants.len());
        let shared = self.extract_shared_items_for_chat(group_jid, None, &dir, &mention_map)?;

        Ok(GroupInfoData {
            jid: group_jid.to_string(),
            name,
            description,
            creation_time,
            avatar_path,
            full_photo_path,
            participants,
            participant_count,
            shared,
        })
    }

    fn extract_shared_items_for_chat(
        &self,
        chat_jid: &str,
        sender_filter: Option<&HashSet<String>>,
        dir: &ContactDirectory,
        mention_map: &HashMap<String, String>,
    ) -> Result<SharedItemsBundle> {
        let mut stmt = self.conn.prepare(
            "
            SELECT m.id, m.sender, m.sender_name, m.body, m.timestamp, m.from_me,
                   mm.thumb_path, mm.local_path, mm.duration_secs, mm.file_name, mm.file_length
            FROM messages m
            LEFT JOIN message_media mm ON mm.chat_jid = m.chat_jid AND mm.message_id = m.id
            WHERE m.chat_jid = ?1 AND m.is_deleted = 0 AND m.body != ''
            ORDER BY m.timestamp DESC, m.id DESC
            LIMIT 500
            ",
        )?;
        let rows = stmt
            .query_map(params![chat_jid], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, i32>(5)? != 0,
                    row.get::<_, Option<String>>(6)?,
                    row.get::<_, Option<String>>(7)?,
                    row.get::<_, Option<u32>>(8)?,
                    row.get::<_, Option<String>>(9)?,
                    row.get::<_, Option<i64>>(10)?.and_then(|v| (v >= 0).then_some(v as u64)),
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        let mut bundle = SharedItemsBundle::default();
        for (
            id,
            sender,
            raw_sender_name,
            raw_body,
            ts,
            from_me,
            thumb_path,
            local_path,
            duration_secs,
            file_name,
            file_length,
        ) in rows
        {
            if let Some(filter) = sender_filter {
                if from_me || !filter.contains(&strip_device_suffix(&sender)) {
                    continue;
                }
            }
            let sender_name = if from_me {
                "Você".to_string()
            } else if let Some((resolved, is_saved)) = dir.resolve_jid(&sender) {
                if is_saved || is_raw_identifier(&raw_sender_name, &sender) {
                    resolved
                } else {
                    raw_sender_name
                }
            } else if !is_raw_identifier(&raw_sender_name, &sender) {
                raw_sender_name
            } else {
                "Participante".to_string()
            };

            let body = resolve_mentions_in_text(&raw_body, mention_map);
            if let Some((kind, caption)) = classify_message_media(&body) {
                let item = SharedItem {
                    message_id: id.clone(),
                    kind,
                    caption: caption.clone(),
                    sender_name: sender_name.clone(),
                    timestamp: ts,
                    from_me,
                    thumb_path: thumb_path.filter(|p| !p.is_empty() && Path::new(p).exists()),
                    local_path: local_path.filter(|p| !p.is_empty() && Path::new(p).exists()),
                    duration_secs,
                    file_name: file_name.filter(|s| !s.trim().is_empty()),
                    file_length,
                };
                match kind {
                    ChatMediaKind::Document => bundle.documents.push(item),
                    ChatMediaKind::Image | ChatMediaKind::Video => bundle.media.push(item),
                    ChatMediaKind::Audio | ChatMediaKind::Sticker | ChatMediaKind::Album => {}
                }
            }

            for url in extract_links_from_text(&body) {
                bundle.links.push(SharedLinkItem {
                    message_id: id.clone(),
                    url,
                    context: body.clone(),
                    sender_name: sender_name.clone(),
                    timestamp: ts,
                });
            }
        }

        Ok(bundle)
    }

    fn load_common_groups_for_aliases(
        &self,
        aliases: &[String],
        avatar_map: &HashMap<String, String>,
    ) -> Result<Vec<CommonGroupItem>> {
        let alias_set: HashSet<&str> = aliases.iter().map(String::as_str).collect();
        let mut group_jids: HashSet<String> = HashSet::new();

        {
            let mut stmt = self.conn.prepare(
                "SELECT group_jid, participant_jid FROM group_participants",
            )?;
            for row in stmt
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
                .flatten()
            {
                if alias_set.contains(row.1.as_str()) {
                    group_jids.insert(row.0);
                }
            }
        }
        {
            let mut stmt = self.conn.prepare(
                "SELECT DISTINCT chat_jid, sender FROM messages WHERE chat_jid LIKE '%@g.us' AND from_me = 0",
            )?;
            for row in stmt
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
                .flatten()
            {
                if alias_set.contains(strip_device_suffix(&row.1).as_str()) {
                    group_jids.insert(row.0);
                }
            }
        }

        if group_jids.is_empty() {
            return Ok(Vec::new());
        }

        let mut items: Vec<CommonGroupItem> = self
            .load_chats_raw()
            .unwrap_or_default()
            .into_iter()
            .filter(|c| c.is_group && group_jids.contains(&c.jid))
            .map(|c| {
                let av = c
                    .avatar_path
                    .filter(|p| Path::new(p).exists())
                    .or_else(|| avatar_map.get(&c.jid).cloned());
                CommonGroupItem {
                    jid: c.jid,
                    name: c.name,
                    avatar_path: av,
                }
            })
            .collect();
        items.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        Ok(items)
    }

    pub fn delete_messages_for_me(&self, chat_jid: &str, message_ids: &[String]) -> Result<usize> {
        let mut deleted = 0usize;
        for id in message_ids {
            deleted += self.conn.execute(
                "DELETE FROM messages WHERE chat_jid = ?1 AND id = ?2",
                params![chat_jid, id],
            )?;
        }
        self.recompute_chat_preview(chat_jid)?;
        Ok(deleted)
    }

    pub fn mark_message_revoked(
        &self,
        chat_jid: &str,
        message_id: &str,
        by_me: bool,
    ) -> Result<bool> {
        let updated = self.conn.execute(
            "
            UPDATE messages
            SET is_deleted = 1,
                body = '',
                raw_proto = NULL,
                quoted_id = NULL,
                quoted_sender = NULL,
                quoted_body = NULL
            WHERE chat_jid = ?1 AND id = ?2
            ",
            params![chat_jid, message_id],
        )?;

        if updated > 0 {
            let latest_id: Option<String> = self
                .conn
                .query_row(
                    "
                    SELECT id FROM messages
                    WHERE chat_jid = ?1
                    ORDER BY timestamp DESC, id DESC
                    LIMIT 1
                    ",
                    params![chat_jid],
                    |row| row.get(0),
                )
                .optional()?;

            if latest_id.as_deref() == Some(message_id) {
                let tombstone = if by_me {
                    "Você apagou esta mensagem"
                } else {
                    "Esta mensagem foi apagada"
                };
                self.conn.execute(
                    "UPDATE chats SET last_message = ?2 WHERE jid = ?1",
                    params![chat_jid, tombstone],
                )?;
            }
            return Ok(true);
        }
        Ok(false)
    }

    /// Preenche `last_message` de qualquer conversa com preview vazio usando a mensagem
    /// mais recente salva localmente em `messages`.
    pub fn backfill_missing_previews(&self) -> Result<usize> {
        let mut stmt = self
            .conn
            .prepare("SELECT jid FROM chats WHERE last_message = ''")?;
        let empty_jids = stmt
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        let mut updated = 0usize;
        if !empty_jids.is_empty() {
            self.run_in_transaction(|s| {
                for jid in empty_jids {
                    let latest: Option<(String, i64, i32, i32)> = s
                        .conn
                        .query_row(
                            "
                            SELECT body, timestamp, is_deleted, from_me
                            FROM messages
                            WHERE chat_jid = ?1 AND (body != '' OR is_deleted != 0)
                            ORDER BY timestamp DESC, id DESC
                            LIMIT 1
                            ",
                            params![jid],
                            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                        )
                        .optional()?;
                    if let Some((body, ts, is_deleted, from_me)) = latest {
                        let preview = if is_deleted != 0 {
                            if from_me != 0 {
                                "Você apagou esta mensagem".to_string()
                            } else {
                                "Esta mensagem foi apagada".to_string()
                            }
                        } else {
                            body
                        };
                        s.conn.execute(
                            "UPDATE chats SET last_message = ?2, last_timestamp = MAX(last_timestamp, ?3) WHERE jid = ?1",
                            params![jid, preview, ts],
                        )?;
                        updated += 1;
                    }
                }
                Ok(())
            })?;
        }
        Ok(updated)
    }

    fn recompute_chat_preview(&self, chat_jid: &str) -> Result<()> {
        let latest: Option<(String, i64, i32, i32)> = self
            .conn
            .query_row(
                "
                SELECT body, timestamp, is_deleted, from_me
                FROM messages
                WHERE chat_jid = ?1
                ORDER BY timestamp DESC, id DESC
                LIMIT 1
                ",
                params![chat_jid],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()?;

        match latest {
            Some((body, ts, is_deleted, from_me)) => {
                let preview = if is_deleted != 0 {
                    if from_me != 0 {
                        "Você apagou esta mensagem".to_string()
                    } else {
                        "Esta mensagem foi apagada".to_string()
                    }
                } else {
                    body
                };
                self.conn.execute(
                    "UPDATE chats SET last_message = ?2, last_timestamp = ?3 WHERE jid = ?1",
                    params![chat_jid, preview, ts],
                )?;
            }
            None => {
                self.conn.execute(
                    "UPDATE chats SET last_message = '' WHERE jid = ?1",
                    params![chat_jid],
                )?;
            }
        }
        Ok(())
    }

    fn load_contacts(&self) -> Result<Vec<ContactRow>> {
        let mut stmt = self.conn.prepare(
            "
            SELECT jid, full_name, first_name, push_name, phone_number, lid, about
            FROM contacts
            ",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(ContactRow {
                jid: row.get(0)?,
                full_name: row.get(1)?,
                first_name: row.get(2)?,
                push_name: row.get(3)?,
                phone_number: row.get(4)?,
                lid: row.get(5)?,
                about: row.get(6)?,
            })
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    fn build_contact_directory(&self) -> ContactDirectory {
        let rows = self.load_contacts().unwrap_or_default();
        ContactDirectory::from_rows(rows)
    }

    fn contact_directory(&self) -> Arc<ContactDirectory> {
        if let Ok(guard) = self.cached_dir.lock()
            && let Some(dir) = guard.as_ref()
        {
            return Arc::clone(dir);
        }
        let dir = Arc::new(self.build_contact_directory());
        if let Ok(mut guard) = self.cached_dir.lock() {
            *guard = Some(Arc::clone(&dir));
        }
        dir
    }

    fn invalidate_contact_directory(&self) {
        if let Ok(mut guard) = self.cached_dir.lock() {
            *guard = None;
        }
    }

    pub fn saved_contact_count(&self) -> usize {
        self.conn
            .query_row(
                "SELECT COUNT(*) FROM contacts WHERE full_name IS NOT NULL AND full_name != '' AND jid NOT LIKE '%@g.us' AND jid NOT LIKE '%@newsletter'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap_or(0) as usize
    }

    pub fn contact_aliases_for_jid(&self, jid: &str) -> Vec<String> {
        self.contact_directory().all_aliases(jid)
    }

    /// Lista todos os JIDs `@lid` sem `phone_number` conhecido em:
    /// conversas, remetentes de mensagens e menções `@<código>` em mensagens recentes.
    pub fn list_unresolved_lid_jids(&self) -> Result<Vec<String>> {
        let mut known_lids: HashSet<String> = HashSet::new();
        {
            let mut stmt = self.conn.prepare(
                "
                SELECT jid, lid FROM contacts
                WHERE phone_number IS NOT NULL AND phone_number != ''
                ",
            )?;
            let rows = stmt
                .query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for (jid, lid) in rows {
                if let Some(d) = jid
                    .strip_suffix("@lid")
                    .map(digits_only)
                    .filter(|s| !s.is_empty())
                {
                    known_lids.insert(d);
                }
                if let Some(l) = lid.as_deref().map(digits_only).filter(|s| !s.is_empty()) {
                    known_lids.insert(l);
                }
            }
        }

        let mut unresolved: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut add_if_new = |digits: String| {
            if digits.len() >= 8 && !known_lids.contains(&digits) && seen.insert(digits.clone()) {
                unresolved.push(format!("{digits}@lid"));
            }
        };

        // 1. Conversas @lid
        {
            let mut stmt = self
                .conn
                .prepare("SELECT jid FROM chats WHERE jid LIKE '%@lid'")?;
            let rows = stmt
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for jid in rows {
                add_if_new(digits_only(&jid));
            }
        }

        // 2. Remetentes @lid em mensagens (grupos e DMs)
        {
            let mut stmt = self.conn.prepare(
                "
                SELECT DISTINCT sender FROM messages
                WHERE sender LIKE '%@lid' AND from_me = 0
                ",
            )?;
            let rows = stmt
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for sender in rows {
                add_if_new(digits_only(&sender));
            }
        }

        // 3. Menções @<dígitos> em mensagens recentes
        {
            let mut stmt = self.conn.prepare(
                "
                SELECT body, quoted_body FROM messages
                WHERE (body LIKE '%@%' OR quoted_body LIKE '%@%')
                ORDER BY timestamp DESC
                LIMIT 1000
                ",
            )?;
            let rows = stmt
                .query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for (body, qbody) in rows {
                for txt in [Some(body.as_str()), qbody.as_deref()]
                    .into_iter()
                    .flatten()
                {
                    let bytes = txt.as_bytes();
                    let mut i = 0;
                    while i < bytes.len() {
                        if bytes[i] == b'@' {
                            let preceded = if i > 0 {
                                let p = bytes[i - 1];
                                p.is_ascii_alphanumeric() || p == b'_' || p == b'.'
                            } else {
                                false
                            };
                            if !preceded {
                                let start = i + 1;
                                let mut end = start;
                                while end < bytes.len() && bytes[end].is_ascii_digit() {
                                    end += 1;
                                }
                                let len = end - start;
                                let domain = end < bytes.len()
                                    && (bytes[end] == b'.' || bytes[end].is_ascii_alphabetic());
                                if (10..=20).contains(&len) && !domain {
                                    add_if_new(txt[start..end].to_string());
                                }
                                i = end;
                                continue;
                            }
                        }
                        i += 1;
                    }
                }
            }
        }

        Ok(unresolved)
    }

    /// Retorna pares `(group_jid, sender_jid)` para os grupos mais recentes.
    pub fn list_recent_group_senders(
        &self,
        limit_groups: usize,
        senders_per_group: usize,
    ) -> Result<Vec<(String, String)>> {
        let mut stmt = self.conn.prepare(
            "
            SELECT jid FROM chats
            WHERE is_group = 1
            ORDER BY is_pinned DESC, last_timestamp DESC
            LIMIT ?1
            ",
        )?;
        let group_jids = stmt
            .query_map(params![limit_groups as i64], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        let mut pairs = Vec::new();
        for gid in group_jids {
            if let Ok(senders) = self.list_senders_for_group(&gid, senders_per_group) {
                for sender in senders {
                    pairs.push((gid.clone(), sender));
                }
            }
        }
        Ok(pairs)
    }

    /// Retorna os remetentes mais recentes de um grupo (distintos, excluindo `from_me`).
    pub fn list_senders_for_group(&self, group_jid: &str, limit: usize) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare(
            "
            SELECT sender FROM messages
            WHERE chat_jid = ?1 AND from_me = 0 AND sender != '' AND sender != 'me'
            GROUP BY sender
            ORDER BY MAX(timestamp) DESC
            LIMIT ?2
            ",
        )?;
        let rows = stmt
            .query_map(params![group_jid, limit as i64], |row| {
                row.get::<_, String>(0)
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn load_contact_avatar_map(&self) -> Result<HashMap<String, String>> {
        let mut raw_avatars: HashMap<String, String> = HashMap::new();
        let mut stmt = self.conn.prepare(
            "SELECT jid, file_path FROM avatars WHERE file_path IS NOT NULL AND file_path != ''",
        )?;
        let rows = stmt
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        for (jid, path) in rows {
            if Path::new(&path).exists() {
                raw_avatars.insert(jid, path);
            }
        }

        let dir = self.contact_directory();
        let mut map = HashMap::new();
        for (jid, path) in &raw_avatars {
            map.insert(jid.clone(), path.clone());
            for alias in dir.all_aliases(jid) {
                map.entry(alias).or_insert_with(|| path.clone());
            }
        }

        Ok(map)
    }

    fn load_chats_raw(&self) -> Result<Vec<Chat>> {
        let mut stmt = self.conn.prepare(
            "
            SELECT jid, name, phone_number, avatar_path, last_message, last_timestamp,
                   unread_count, is_group, is_pinned, is_muted, is_favorite,
                   is_archived, pinned_message_id, is_blocked
            FROM chats
            WHERE jid NOT LIKE '%@newsletter' AND jid != 'status@broadcast'
            ORDER BY is_pinned DESC, last_timestamp DESC, name ASC
            ",
        )?;

        let rows = stmt.query_map([], |row| {
            Ok(Chat {
                jid: row.get(0)?,
                name: row.get(1)?,
                phone_number: row.get(2)?,
                avatar_path: row.get(3)?,
                last_message: row.get(4)?,
                last_sender_name: None,
                last_from_me: false,
                last_message_status: MessageReceiptStatus::Sent,
                last_timestamp: row.get(5)?,
                unread_count: row.get(6)?,
                is_group: row.get::<_, i32>(7)? != 0,
                is_pinned: row.get::<_, i32>(8)? != 0,
                is_muted: row.get::<_, i32>(9)? != 0,
                is_favorite: row.get::<_, i32>(10)? != 0,
                is_archived: row.get::<_, i32>(11)? != 0,
                pinned_message_id: row.get(12)?,
                has_unviewed_status: false,
                is_blocked: row.get::<_, i32>(13)? != 0,
            })
        })?;

        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    fn load_latest_message_senders(&self) -> HashMap<String, (String, String, bool, MessageReceiptStatus)> {
        let mut map = HashMap::new();
        let Ok(mut stmt) = self.conn.prepare(
            "
            SELECT m.chat_jid, m.sender, m.sender_name, m.from_me, m.status
            FROM messages m
            INNER JOIN (
                SELECT chat_jid, MAX(timestamp) AS max_ts
                FROM messages
                WHERE is_deleted = 0 OR body != ''
                GROUP BY chat_jid
            ) latest ON m.chat_jid = latest.chat_jid AND m.timestamp = latest.max_ts
            ORDER BY m.from_me DESC, m.id ASC
            ",
        ) else {
            return map;
        };

        let Ok(rows) = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i32>(3)? != 0,
                MessageReceiptStatus::from_i32(row.get::<_, i32>(4)?),
            ))
        }) else {
            return map;
        };

        for row in rows.flatten() {
            map.insert(row.0, (row.1, row.2, row.3, row.4));
        }
        map
    }

    pub fn load_chats(&self) -> Result<Vec<Chat>> {
        let mut chats = self.load_chats_raw()?;
        let dir = self.contact_directory();
        let mention_map = dir.digits_map();
        let latest_senders = self.load_latest_message_senders();
        let unviewed_status_jids = self.get_unviewed_status_sender_jids(Utc::now().timestamp());

        for chat in &mut chats {
            if let Some(ref p) = chat.avatar_path
                && !Path::new(p).exists()
            {
                chat.avatar_path = None;
            }
            chat.last_message = resolve_mentions_in_text(&chat.last_message, &mention_map);

            if !chat.is_group && !chat.jid.ends_with("@g.us") && !chat.jid.ends_with("@newsletter") {
                let stripped = strip_device_suffix(&chat.jid);
                let mut has_unviewed = unviewed_status_jids.contains(&chat.jid)
                    || unviewed_status_jids.contains(&stripped);
                if !has_unviewed
                    && let Some(phone) = chat
                        .phone_number
                        .as_deref()
                        .map(digits_only)
                        .filter(|d| !d.is_empty())
                {
                    has_unviewed = phone_lookup_keys(&phone)
                        .into_iter()
                        .any(|k| unviewed_status_jids.contains(&format!("{k}@s.whatsapp.net")));
                }
                chat.has_unviewed_status = has_unviewed;
            }

            if let Some((sender, sender_name, from_me, status)) = latest_senders.get(&chat.jid) {
                chat.last_from_me = *from_me;
                chat.last_message_status = *status;
                if chat.is_group {
                    if *from_me {
                        chat.last_sender_name = Some("Você".to_string());
                    } else if let Some((resolved, is_saved)) = dir.resolve_jid(sender) {
                        if is_saved || is_raw_identifier(sender_name, sender) {
                            chat.last_sender_name = Some(resolved);
                        } else {
                            chat.last_sender_name = Some(sender_name.clone());
                        }
                    } else if !is_raw_identifier(sender_name, sender) {
                        chat.last_sender_name = Some(sender_name.clone());
                    }
                }
            }
        }
        Ok(chats)
    }

    #[allow(dead_code)]
    pub fn upsert_message_media(&self, rec: &StoredMediaRecord) -> Result<()> {
        let kind_str = media_kind_to_str(rec.kind);
        self.conn.execute(
            "
            INSERT INTO message_media (
                chat_jid, message_id, kind, mimetype, direct_path, media_key,
                file_sha256, file_enc_sha256, file_length, width, height, duration_secs,
                is_animated, is_gif, caption, thumb_path, local_path, download_error,
                file_name, waveform
            )
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20)
            ON CONFLICT(chat_jid, message_id) DO UPDATE SET
                kind = excluded.kind,
                mimetype = CASE WHEN excluded.mimetype != '' THEN excluded.mimetype ELSE message_media.mimetype END,
                direct_path = COALESCE(NULLIF(excluded.direct_path, ''), message_media.direct_path),
                media_key = COALESCE(excluded.media_key, message_media.media_key),
                file_sha256 = COALESCE(excluded.file_sha256, message_media.file_sha256),
                file_enc_sha256 = COALESCE(excluded.file_enc_sha256, message_media.file_enc_sha256),
                file_length = COALESCE(excluded.file_length, message_media.file_length),
                width = COALESCE(excluded.width, message_media.width),
                height = COALESCE(excluded.height, message_media.height),
                duration_secs = COALESCE(excluded.duration_secs, message_media.duration_secs),
                is_animated = MAX(message_media.is_animated, excluded.is_animated),
                is_gif = MAX(message_media.is_gif, excluded.is_gif),
                caption = COALESCE(excluded.caption, message_media.caption),
                thumb_path = COALESCE(NULLIF(excluded.thumb_path, ''), message_media.thumb_path),
                local_path = COALESCE(NULLIF(excluded.local_path, ''), message_media.local_path),
                download_error = CASE
                    WHEN COALESCE(NULLIF(excluded.local_path, ''), message_media.local_path) IS NOT NULL THEN NULL
                    ELSE excluded.download_error
                END,
                file_name = COALESCE(NULLIF(excluded.file_name, ''), message_media.file_name),
                waveform = COALESCE(excluded.waveform, message_media.waveform)
            ",
            params![
                rec.chat_jid,
                rec.message_id,
                kind_str,
                rec.mimetype,
                rec.direct_path,
                rec.media_key,
                rec.file_sha256,
                rec.file_enc_sha256,
                rec.file_length.map(|v| v as i64),
                rec.width,
                rec.height,
                rec.duration_secs,
                rec.is_animated as i32,
                rec.is_gif as i32,
                rec.caption,
                rec.thumb_path,
                rec.local_path,
                rec.download_error,
                rec.file_name,
                rec.waveform,
            ],
        )?;
        Ok(())
    }

    #[allow(dead_code)]
    pub fn get_message_media_crypto(
        &self,
        chat_jid: &str,
        message_id: &str,
    ) -> Result<Option<StoredMediaCrypto>> {
        let row = self
            .conn
            .query_row(
                "
                SELECT kind, mimetype, direct_path, media_key, file_sha256, file_enc_sha256,
                       file_length, width, height, duration_secs, is_animated, is_gif,
                       caption, thumb_path, local_path, file_name, waveform
                FROM message_media
                WHERE chat_jid = ?1 AND message_id = ?2
                ",
                params![chat_jid, message_id],
                |row| {
                    let kind_str: String = row.get(0)?;
                    let Some(kind) = media_kind_from_str(&kind_str) else {
                        return Ok(None);
                    };
                    Ok(Some(StoredMediaCrypto {
                        kind,
                        mimetype: row.get(1)?,
                        direct_path: row.get(2)?,
                        media_key: row.get(3)?,
                        file_sha256: row.get(4)?,
                        file_enc_sha256: row.get(5)?,
                        file_length: row.get::<_, Option<i64>>(6)?.and_then(|v| (v >= 0).then_some(v as u64)),
                        width: row.get(7)?,
                        height: row.get(8)?,
                        duration_secs: row.get(9)?,
                        is_animated: row.get::<_, i32>(10)? != 0,
                        is_gif: row.get::<_, i32>(11)? != 0,
                        caption: row.get(12)?,
                        thumb_path: row.get(13)?,
                        local_path: row.get(14)?,
                        file_name: row.get(15)?,
                        waveform: row.get(16)?,
                    }))
                },
            )
            .optional()?
            .flatten();
        Ok(row)
    }

    #[allow(dead_code)]
    pub fn update_message_media_local_path(
        &self,
        chat_jid: &str,
        message_id: &str,
        local_path: &str,
        thumb_path: Option<&str>,
    ) -> Result<()> {
        self.conn.execute(
            "
            UPDATE message_media
            SET local_path = ?3,
                thumb_path = COALESCE(NULLIF(?4, ''), thumb_path),
                download_error = NULL
            WHERE chat_jid = ?1 AND message_id = ?2
            ",
            params![chat_jid, message_id, local_path, thumb_path],
        )?;
        Ok(())
    }

    #[allow(dead_code)]
    pub fn update_message_media_error(
        &self,
        chat_jid: &str,
        message_id: &str,
        error: Option<&str>,
    ) -> Result<()> {
        self.conn.execute(
            "UPDATE message_media SET download_error = ?3 WHERE chat_jid = ?1 AND message_id = ?2",
            params![chat_jid, message_id, error],
        )?;
        Ok(())
    }

    #[allow(dead_code)]
    pub fn update_message_media_direct_path(
        &self,
        chat_jid: &str,
        message_id: &str,
        direct_path: &str,
    ) -> Result<()> {
        self.conn.execute(
            "
            UPDATE message_media
            SET direct_path = ?3,
                download_error = NULL
            WHERE chat_jid = ?1 AND message_id = ?2
            ",
            params![chat_jid, message_id, direct_path],
        )?;
        Ok(())
    }

    #[allow(dead_code)]
    pub fn list_raw_protos_missing_media(
        &self,
        limit: usize,
    ) -> Result<Vec<(String, String, Vec<u8>)>> {
        let mut stmt = self.conn.prepare(
            "
            SELECT m.chat_jid, m.id, m.raw_proto
            FROM messages m
            LEFT JOIN message_media mm ON mm.chat_jid = m.chat_jid AND mm.message_id = m.id
            WHERE m.raw_proto IS NOT NULL
              AND mm.message_id IS NULL
              AND m.is_deleted = 0
              AND (
                  m.body LIKE '[Imagem]%'
                  OR m.body LIKE '[Vídeo]%'
                  OR m.body LIKE '[Figurinha]%'
                  OR m.body LIKE '[Áudio]%'
                  OR m.body LIKE '[Documento]%'
              )
            ORDER BY m.timestamp DESC, m.id DESC
            LIMIT ?1
            ",
        )?;
        let rows = stmt
            .query_map(params![limit as i64], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Vec<u8>>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    #[allow(dead_code)]
    pub fn get_oldest_message_key(&self, chat_jid: &str) -> Result<Option<(String, bool, i64)>> {
        self.conn
            .query_row(
                "
                SELECT id, from_me, timestamp
                FROM messages
                WHERE chat_jid = ?1
                ORDER BY timestamp ASC, id ASC
                LIMIT 1
                ",
                params![chat_jid],
                |row| Ok((row.get(0)?, row.get::<_, i32>(1)? != 0, row.get(2)?)),
            )
            .optional()
            .map_err(Into::into)
    }

    #[allow(dead_code)]
    pub fn get_message_for_pdo(
        &self,
        chat_jid: &str,
        message_id: &str,
    ) -> Result<Option<(String, bool, i64)>> {
        self.conn
            .query_row(
                "
                SELECT sender, from_me, timestamp
                FROM messages
                WHERE chat_jid = ?1 AND id = ?2
                ",
                params![chat_jid, message_id],
                |row| Ok((row.get(0)?, row.get::<_, i32>(1)? != 0, row.get(2)?)),
            )
            .optional()
            .map_err(Into::into)
    }

    #[allow(dead_code)]
    pub fn upsert_message_reaction(
        &self,
        chat_jid: &str,
        message_id: &str,
        sender_jid: &str,
        emoji: &str,
        timestamp: i64,
    ) -> Result<()> {
        let sender_clean = strip_device_suffix(sender_jid);
        let emoji_clean = emoji.trim();
        if emoji_clean.is_empty() {
            self.conn.execute(
                "
                DELETE FROM message_reactions
                WHERE chat_jid = ?1 AND message_id = ?2 AND sender_jid = ?3
                ",
                params![chat_jid, message_id, sender_clean],
            )?;
        } else {
            self.conn.execute(
                "
                INSERT INTO message_reactions (chat_jid, message_id, sender_jid, emoji, timestamp)
                VALUES (?1, ?2, ?3, ?4, ?5)
                ON CONFLICT(chat_jid, message_id, sender_jid) DO UPDATE SET
                    emoji = excluded.emoji,
                    timestamp = excluded.timestamp
                ",
                params![chat_jid, message_id, sender_clean, emoji_clean, timestamp],
            )?;
        }
        Ok(())
    }

    fn summarize_reaction_rows(
        rows: Vec<(String, String, i64)>,
        my_jids: &[String],
        dir: &ContactDirectory,
    ) -> Vec<MessageReactionSummary> {
        let my_set: HashSet<String> = my_jids.iter().map(|j| strip_device_suffix(j)).collect();
        let mut by_emoji: HashMap<String, (usize, bool, Vec<String>, i64)> = HashMap::new();

        for (sender_jid, emoji, ts) in rows {
            let stripped = strip_device_suffix(&sender_jid);
            let is_me = stripped == "me" || my_set.contains(&stripped);
            let display = if is_me {
                "Você".to_string()
            } else if let Some((resolved, _)) = dir.resolve_jid(&stripped) {
                resolved
            } else if let Some(phone) = dir.phone_for_jid(&stripped) {
                format_phone_number(&phone)
            } else {
                display_name_from_jid(&stripped)
            };

            let entry = by_emoji
                .entry(emoji)
                .or_insert_with(|| (0, false, Vec::new(), ts));
            entry.0 += 1;
            if is_me {
                entry.1 = true;
            }
            if !entry.2.contains(&display) {
                entry.2.push(display);
            }
            if ts > entry.3 {
                entry.3 = ts;
            }
        }

        let mut summaries: Vec<(i64, MessageReactionSummary)> = by_emoji
            .into_iter()
            .map(|(emoji, (count, reacted_by_me, mut senders, max_ts))| {
                senders.sort_by(|a, b| a.to_lowercase().cmp(&b.to_lowercase()));
                (
                    max_ts,
                    MessageReactionSummary {
                        emoji,
                        count,
                        reacted_by_me,
                        senders,
                    },
                )
            })
            .collect();

        summaries.sort_by(|(ts_a, a), (ts_b, b)| {
            b.count
                .cmp(&a.count)
                .then_with(|| ts_b.cmp(ts_a))
                .then_with(|| a.emoji.cmp(&b.emoji))
        });

        summaries.into_iter().map(|(_, s)| s).collect()
    }

    #[allow(dead_code)]
    pub fn load_reactions_for_message(
        &self,
        chat_jid: &str,
        message_id: &str,
        my_jids: &[String],
    ) -> Result<Vec<MessageReactionSummary>> {
        let dir = self.contact_directory();
        let mut stmt = self.conn.prepare(
            "
            SELECT sender_jid, emoji, timestamp
            FROM message_reactions
            WHERE chat_jid = ?1 AND message_id = ?2
            ORDER BY timestamp ASC, sender_jid ASC
            ",
        )?;
        let rows = stmt
            .query_map(params![chat_jid, message_id], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(Self::summarize_reaction_rows(rows, my_jids, &dir))
    }

    fn load_reactions_for_chat_with_dir(
        &self,
        chat_jid: &str,
        my_jids: &[String],
        dir: &ContactDirectory,
    ) -> Result<HashMap<String, Vec<MessageReactionSummary>>> {
        let mut stmt = self.conn.prepare(
            "
            SELECT message_id, sender_jid, emoji, timestamp
            FROM message_reactions
            WHERE chat_jid = ?1
            ORDER BY message_id ASC, timestamp ASC, sender_jid ASC
            ",
        )?;
        let mut grouped: HashMap<String, Vec<(String, String, i64)>> = HashMap::new();
        let rows = stmt.query_map(params![chat_jid], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
            ))
        })?;
        for row in rows {
            let (msg_id, sender_jid, emoji, ts) = row?;
            grouped.entry(msg_id).or_default().push((sender_jid, emoji, ts));
        }

        let mut out = HashMap::with_capacity(grouped.len());
        for (msg_id, msg_rows) in grouped {
            out.insert(
                msg_id,
                Self::summarize_reaction_rows(msg_rows, my_jids, dir),
            );
        }
        Ok(out)
    }

    #[allow(dead_code)]
    pub fn load_reactions_for_chat(
        &self,
        chat_jid: &str,
        my_jids: &[String],
    ) -> Result<HashMap<String, Vec<MessageReactionSummary>>> {
        let dir = self.contact_directory();
        self.load_reactions_for_chat_with_dir(chat_jid, my_jids, &dir)
    }

    #[allow(dead_code)]
    pub fn update_message_edited(
        &self,
        chat_jid: &str,
        message_id: &str,
        new_body: &str,
        edited_at: i64,
    ) -> Result<bool> {
        let updated = self.conn.execute(
            "
            UPDATE messages
            SET body = ?3,
                is_edited = 1,
                edited_at = ?4
            WHERE chat_jid = ?1 AND id = ?2 AND is_deleted = 0
            ",
            params![chat_jid, message_id, new_body, edited_at],
        )?;
        if updated == 0 {
            return Ok(false);
        }

        let latest_id: Option<String> = self
            .conn
            .query_row(
                "
                SELECT id
                FROM messages
                WHERE chat_jid = ?1
                ORDER BY timestamp DESC, id DESC
                LIMIT 1
                ",
                params![chat_jid],
                |row| row.get(0),
            )
            .optional()?;
        if latest_id.as_deref() == Some(message_id) {
            self.conn.execute(
                "UPDATE chats SET last_message = ?2 WHERE jid = ?1",
                params![chat_jid, new_body],
            )?;
        }
        Ok(true)
    }

    #[allow(dead_code)]
    pub fn get_unread_incoming_message_keys(
        &self,
        chat_jid: &str,
        limit: usize,
    ) -> Result<Vec<(String, String)>> {
        let mut stmt = self.conn.prepare(
            "
            SELECT id, sender
            FROM messages
            WHERE chat_jid = ?1 AND from_me = 0 AND is_deleted = 0
            ORDER BY timestamp DESC, id DESC
            LIMIT ?2
            ",
        )?;
        let rows = stmt
            .query_map(params![chat_jid, limit as i64], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    #[allow(dead_code)]
    pub fn get_raw_proto(&self, chat_jid: &str, message_id: &str) -> Result<Option<Vec<u8>>> {
        self.conn
            .query_row(
                "
                SELECT raw_proto
                FROM messages
                WHERE chat_jid = ?1 AND id = ?2
                ",
                params![chat_jid, message_id],
                |row| row.get::<_, Option<Vec<u8>>>(0),
            )
            .optional()
            .map(Option::flatten)
            .map_err(Into::into)
    }

    #[allow(dead_code)]
    pub fn set_my_jids(&self, jids: &[String]) -> Result<()> {
        let mut cleaned: Vec<String> = Vec::new();
        for jid in jids {
            let s = strip_device_suffix(jid);
            if !s.is_empty() && !cleaned.contains(&s) {
                cleaned.push(s);
            }
        }
        let encoded = cleaned.join(",");
        self.set_meta("my_jids", &encoded)
    }

    pub fn get_my_jids(&self) -> Vec<String> {
        self.get_meta("my_jids")
            .ok()
            .flatten()
            .map(|raw| {
                raw.split(',')
                    .map(strip_device_suffix)
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn resolve_display_name_fast(&self, jid: &str) -> Option<String> {
        let clean_jid = strip_device_suffix(jid);
        if clean_jid.is_empty() {
            return None;
        }
        let dir = self.contact_directory();
        if let Some((name, _)) = dir.resolve_jid(&clean_jid)
            && !name.trim().is_empty()
            && !name.contains("@lid")
        {
            return Some(name);
        }
        let aliases = dir.all_aliases(&clean_jid);
        for alias in &aliases {
            if let Ok(Some(name)) = self
                .conn
                .query_row(
                    "
                    SELECT sender_name
                    FROM messages
                    WHERE (sender = ?1 OR sender LIKE ?2)
                      AND from_me = 0
                      AND sender_name != ''
                      AND sender_name NOT LIKE '%@lid%'
                    ORDER BY timestamp DESC
                    LIMIT 1
                    ",
                    params![alias, format!("{alias}%")],
                    |row| row.get::<_, String>(0),
                )
                .optional()
                && !is_raw_identifier(&name, alias)
            {
                return Some(name);
            }
        }
        if let Some(phone) = dir.phone_for_jid(&clean_jid) {
            let formatted = format_phone_number(&phone);
            if !formatted.is_empty() {
                return Some(formatted);
            }
        }
        None
    }

    pub fn load_messages(&self, chat_jid: &str, limit: usize) -> Result<Vec<ChatMessage>> {
        let dir = self.contact_directory();
        let mention_map = dir.digits_map();
        let my_jids = self.get_my_jids();
        let mut reactions_by_msg = self
            .load_reactions_for_chat_with_dir(chat_jid, &my_jids, &dir)
            .unwrap_or_default();
        let mut polls_by_msg = self
            .load_polls_for_chat(chat_jid, &my_jids)
            .unwrap_or_default();
        let (mut contact_cards_by_msg, mut locations_by_msg) =
            self.load_extras_for_chat(chat_jid).unwrap_or_default();
        let mut stmt = self.conn.prepare(
            "
            SELECT m.id, m.chat_jid, m.sender, m.sender_name, m.body, m.timestamp, m.from_me,
                   m.status, m.is_forwarded, m.is_deleted, m.is_edited, m.edited_at,
                   m.quoted_id, m.quoted_sender, m.quoted_body,
                   mm.kind, mm.mimetype, mm.direct_path, mm.media_key, mm.file_length,
                   mm.width, mm.height, mm.duration_secs, mm.is_animated, mm.is_gif,
                   mm.caption, mm.thumb_path, mm.local_path, mm.download_error,
                   mm.file_name, mm.waveform,
                   m.is_starred, m.is_pinned, m.is_view_once
            FROM (
                SELECT id, chat_jid, sender, sender_name, body, timestamp, from_me,
                       status, is_forwarded, is_deleted, is_edited, edited_at,
                       quoted_id, quoted_sender, quoted_body,
                       is_starred, is_pinned, is_view_once
                FROM messages
                WHERE chat_jid = ?1
                ORDER BY timestamp DESC, id DESC
                LIMIT ?2
            ) m
            LEFT JOIN message_media mm ON mm.chat_jid = m.chat_jid AND mm.message_id = m.id
            ORDER BY m.timestamp ASC, m.id ASC
            ",
        )?;

        let rows = stmt.query_map(params![chat_jid, limit as i64], |row| {
            let body: String = row.get(4)?;
            let is_deleted = row.get::<_, i32>(9)? != 0;
            let mm_kind: Option<String> = row.get(15)?;

            let media = if is_deleted {
                None
            } else if let Some(kind_str) = mm_kind
                && let Some(kind) = media_kind_from_str(&kind_str)
            {
                let mimetype: String = row.get::<_, Option<String>>(16)?.unwrap_or_default();
                let direct_path: Option<String> = row.get(17)?;
                let media_key: Option<Vec<u8>> = row.get(18)?;
                let file_length = row
                    .get::<_, Option<i64>>(19)?
                    .and_then(|v| (v >= 0).then_some(v as u64));
                let width: Option<u32> = row.get(20)?;
                let height: Option<u32> = row.get(21)?;
                let duration_secs: Option<u32> = row.get(22)?;
                let is_animated = row.get::<_, Option<i32>>(23)?.unwrap_or(0) != 0;
                let is_gif = row.get::<_, Option<i32>>(24)?.unwrap_or(0) != 0;
                let caption: Option<String> = row.get(25)?;
                let thumb_path = row
                    .get::<_, Option<String>>(26)?
                    .filter(|p| !p.is_empty() && Path::new(p).exists());
                let local_path = row
                    .get::<_, Option<String>>(27)?
                    .filter(|p| !p.is_empty() && Path::new(p).exists());
                let download_error = row
                    .get::<_, Option<String>>(28)?
                    .filter(|s| !s.is_empty());
                let file_name = row
                    .get::<_, Option<String>>(29)?
                    .filter(|s| !s.trim().is_empty());
                let waveform: Option<Vec<u8>> = row.get(30)?;

                let has_direct_path = direct_path.as_deref().is_some_and(|s| !s.is_empty());
                let has_media_key = media_key.as_deref().is_some_and(|k| !k.is_empty());

                let download_state = if local_path.is_some() {
                    MediaDownloadState::Ready
                } else if let Some(err) = download_error {
                    MediaDownloadState::Failed(err)
                } else if !has_direct_path || !has_media_key {
                    MediaDownloadState::NeedsPhoneSync
                } else {
                    MediaDownloadState::NotDownloaded
                };

                Some(MessageMediaInfo {
                    kind,
                    mimetype,
                    width,
                    height,
                    duration_secs,
                    file_length,
                    is_animated,
                    is_gif,
                    thumb_path,
                    local_path,
                    download_state,
                    caption,
                    file_name,
                    waveform,
                })
            } else if let Some((
                kind @ (ChatMediaKind::Image
                | ChatMediaKind::Video
                | ChatMediaKind::Sticker
                | ChatMediaKind::Audio
                | ChatMediaKind::Document),
                _,
            )) = classify_message_media(&body)
            {
                Some(MessageMediaInfo {
                    kind,
                    mimetype: String::new(),
                    width: None,
                    height: None,
                    duration_secs: None,
                    file_length: None,
                    is_animated: false,
                    is_gif: false,
                    thumb_path: None,
                    local_path: None,
                    download_state: MediaDownloadState::NeedsPhoneSync,
                    caption: None,
                    file_name: None,
                    waveform: None,
                })
            } else {
                None
            };

            Ok(ChatMessage {
                id: row.get(0)?,
                chat_jid: row.get(1)?,
                sender: row.get(2)?,
                sender_name: row.get(3)?,
                body,
                timestamp: row.get(5)?,
                from_me: row.get::<_, i32>(6)? != 0,
                status: MessageReceiptStatus::from_i32(row.get::<_, i32>(7)?),
                is_forwarded: row.get::<_, i32>(8)? != 0,
                is_deleted,
                is_edited: row.get::<_, i32>(10)? != 0,
                edited_at: row.get(11)?,
                quoted_id: row.get(12)?,
                quoted_sender: row.get(13)?,
                quoted_body: row.get(14)?,
                media,
                reactions: Vec::new(),
                is_starred: row.get::<_, i32>(31)? != 0,
                is_pinned: row.get::<_, i32>(32)? != 0,
                is_view_once: row.get::<_, i32>(33)? != 0,
                poll: None,
                contact_card: None,
                location: None,
            })
        })?;

        let mut msgs = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        let mut msg_sender_by_id: HashMap<String, String> = HashMap::new();
        let mut msg_sender_by_jid: HashMap<String, String> = HashMap::new();
        for m in &mut msgs {
            if let Some(rx) = reactions_by_msg.remove(&m.id) {
                m.reactions = rx;
            }
            if let Some(poll) = polls_by_msg.remove(&m.id) {
                m.poll = Some(poll);
            }
            if let Some(card) = contact_cards_by_msg.remove(&m.id) {
                m.contact_card = Some(card);
            }
            if let Some(loc) = locations_by_msg.remove(&m.id) {
                m.location = Some(loc);
            }
            if !m.from_me
                && let Some((resolved, is_saved)) = dir.resolve_jid(&m.sender)
                && (is_saved || is_raw_identifier(&m.sender_name, &m.sender))
            {
                m.sender_name = resolved;
            }
            if !m.from_me
                && !m.sender_name.contains("@lid")
                && !is_raw_identifier(&m.sender_name, &m.sender)
            {
                msg_sender_by_id.insert(m.id.clone(), m.sender_name.clone());
                msg_sender_by_jid.insert(strip_device_suffix(&m.sender), m.sender_name.clone());
            }
        }
        for m in &mut msgs {
            if let Some(ref qs) = m.quoted_sender
                && qs != "Você"
            {
                let stripped = strip_device_suffix(qs);
                let resolved = if let Some((name, is_saved)) = dir.resolve_jid(&stripped)
                    && (is_saved || is_raw_identifier(&stripped, &stripped))
                    && !name.contains("@lid")
                {
                    Some(name)
                } else if is_raw_identifier(&stripped, &stripped) || stripped.contains("@lid") {
                    m.quoted_id
                        .as_deref()
                        .and_then(|qid| msg_sender_by_id.get(qid).cloned())
                        .or_else(|| msg_sender_by_jid.get(&stripped).cloned())
                        .or_else(|| {
                            dir.phone_for_jid(&stripped)
                                .map(|p| format_phone_number(&p))
                                .filter(|s| !s.is_empty())
                        })
                        .or_else(|| {
                            stripped.contains("@lid").then(|| "Contato".to_string())
                        })
                        .or_else(|| {
                            stripped
                                .ends_with("@s.whatsapp.net")
                                .then(|| format_phone_number(&stripped))
                                .filter(|s| !s.is_empty())
                        })
                } else {
                    None
                };
                if let Some(name) = resolved {
                    m.quoted_sender = Some(name);
                }
            }
            if !m.is_deleted {
                m.body = resolve_mentions_in_text(&m.body, &mention_map);
                if let Some(ref mut media) = m.media
                    && let Some(ref cap) = media.caption
                {
                    media.caption = Some(resolve_mentions_in_text(cap, &mention_map));
                }
            }
            if let Some(ref qb) = m.quoted_body {
                m.quoted_body = Some(resolve_mentions_in_text(qb, &mention_map));
            }
        }
        Ok(msgs)
    }

    #[allow(dead_code)]
    pub fn set_message_starred(
        &self,
        chat_jid: &str,
        message_id: &str,
        starred: bool,
    ) -> Result<()> {
        self.conn.execute(
            "UPDATE messages SET is_starred = ?3 WHERE chat_jid = ?1 AND id = ?2",
            params![chat_jid, message_id, starred as i32],
        )?;
        Ok(())
    }

    #[allow(dead_code)]
    pub fn load_starred_messages(&self, limit: usize) -> Result<Vec<ChatMessage>> {
        let dir = self.contact_directory();
        let mention_map = dir.digits_map();
        let my_jids = self.get_my_jids();
        let mut stmt = self.conn.prepare(
            "
            SELECT m.id, m.chat_jid, m.sender, m.sender_name, m.body, m.timestamp, m.from_me,
                   m.status, m.is_forwarded, m.is_deleted, m.is_edited, m.edited_at,
                   m.quoted_id, m.quoted_sender, m.quoted_body,
                   m.is_starred, m.is_pinned, m.is_view_once
            FROM messages m
            WHERE m.is_starred = 1 AND m.is_deleted = 0
            ORDER BY m.timestamp DESC, m.id DESC
            LIMIT ?1
            ",
        )?;
        let rows = stmt.query_map(params![limit as i64], |row| {
            Ok(ChatMessage {
                id: row.get(0)?,
                chat_jid: row.get(1)?,
                sender: row.get(2)?,
                sender_name: row.get(3)?,
                body: row.get(4)?,
                timestamp: row.get(5)?,
                from_me: row.get::<_, i32>(6)? != 0,
                status: MessageReceiptStatus::from_i32(row.get::<_, i32>(7)?),
                is_forwarded: row.get::<_, i32>(8)? != 0,
                is_deleted: row.get::<_, i32>(9)? != 0,
                is_edited: row.get::<_, i32>(10)? != 0,
                edited_at: row.get(11)?,
                quoted_id: row.get(12)?,
                quoted_sender: row.get(13)?,
                quoted_body: row.get(14)?,
                media: None,
                reactions: Vec::new(),
                is_starred: row.get::<_, i32>(15)? != 0,
                is_pinned: row.get::<_, i32>(16)? != 0,
                is_view_once: row.get::<_, i32>(17)? != 0,
                poll: None,
                contact_card: None,
                location: None,
            })
        })?;
        let mut msgs = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        let mut polls_cache: HashMap<String, HashMap<String, PollMessageData>> = HashMap::new();
        let mut extras_cache: HashMap<
            String,
            (HashMap<String, ContactCardData>, HashMap<String, LocationData>),
        > = HashMap::new();
        for m in &mut msgs {
            if !m.from_me
                && let Some((resolved, is_saved)) = dir.resolve_jid(&m.sender)
                && (is_saved || is_raw_identifier(&m.sender_name, &m.sender))
            {
                m.sender_name = resolved;
            }
            m.body = resolve_mentions_in_text(&m.body, &mention_map);
            let polls = polls_cache
                .entry(m.chat_jid.clone())
                .or_insert_with(|| self.load_polls_for_chat(&m.chat_jid, &my_jids).unwrap_or_default());
            if let Some(poll) = polls.get(&m.id) {
                m.poll = Some(poll.clone());
            }
            let (cards, locs) = extras_cache
                .entry(m.chat_jid.clone())
                .or_insert_with(|| self.load_extras_for_chat(&m.chat_jid).unwrap_or_default());
            if let Some(card) = cards.get(&m.id) {
                m.contact_card = Some(card.clone());
            }
            if let Some(loc) = locs.get(&m.id) {
                m.location = Some(loc.clone());
            }
        }
        Ok(msgs)
    }

    #[allow(dead_code)]
    pub fn set_chat_pinned_message(&self, chat_jid: &str, message_id: Option<&str>) -> Result<()> {
        self.run_in_transaction(|s| {
            s.conn.execute(
                "UPDATE messages SET is_pinned = 0 WHERE chat_jid = ?1",
                params![chat_jid],
            )?;
            s.conn.execute(
                "UPDATE chats SET pinned_message_id = ?2 WHERE jid = ?1",
                params![chat_jid, message_id],
            )?;
            if let Some(mid) = message_id {
                s.conn.execute(
                    "UPDATE messages SET is_pinned = 1 WHERE chat_jid = ?1 AND id = ?2",
                    params![chat_jid, mid],
                )?;
            }
            Ok(())
        })
    }

    #[allow(dead_code)]
    pub fn upsert_poll(
        &self,
        chat_jid: &str,
        message_id: &str,
        question: &str,
        selectable_count: u32,
        options: &[String],
    ) -> Result<()> {
        let options_json = serde_json::to_string(options).unwrap_or_else(|_| "[]".to_string());
        self.conn.execute(
            "
            INSERT INTO polls (chat_jid, message_id, question, selectable_count, options_json)
            VALUES (?1, ?2, ?3, ?4, ?5)
            ON CONFLICT(chat_jid, message_id) DO UPDATE SET
                question = excluded.question,
                selectable_count = excluded.selectable_count,
                options_json = excluded.options_json
            ",
            params![chat_jid, message_id, question, selectable_count, options_json],
        )?;
        Ok(())
    }

    #[allow(dead_code)]
    pub fn upsert_poll_vote(
        &self,
        chat_jid: &str,
        poll_message_id: &str,
        voter_jid: &str,
        selected_options: &[String],
        timestamp: i64,
    ) -> Result<()> {
        let clean_voter = strip_device_suffix(voter_jid);
        let selected_json =
            serde_json::to_string(selected_options).unwrap_or_else(|_| "[]".to_string());
        self.conn.execute(
            "
            INSERT INTO poll_votes (chat_jid, poll_message_id, voter_jid, selected_options_json, timestamp)
            VALUES (?1, ?2, ?3, ?4, ?5)
            ON CONFLICT(chat_jid, poll_message_id, voter_jid) DO UPDATE SET
                selected_options_json = excluded.selected_options_json,
                timestamp = excluded.timestamp
            ",
            params![chat_jid, poll_message_id, clean_voter, selected_json, timestamp],
        )?;
        Ok(())
    }

    fn build_poll_data(
        question: String,
        selectable_count: u32,
        options_json: &str,
        votes: &[(String, String)],
        my_set: &HashSet<String>,
    ) -> PollMessageData {
        let option_names: Vec<String> = serde_json::from_str(options_json).unwrap_or_default();
        let mut counts: HashMap<String, usize> = HashMap::new();
        let mut my_votes: HashSet<String> = HashSet::new();

        for (voter_jid, selected_json) in votes {
            let clean_voter = strip_device_suffix(voter_jid);
            let is_me = clean_voter == "me" || my_set.contains(&clean_voter);
            let selected: Vec<String> = serde_json::from_str(selected_json).unwrap_or_default();
            for opt in selected {
                *counts.entry(opt.clone()).or_insert(0) += 1;
                if is_me {
                    my_votes.insert(opt);
                }
            }
        }

        let mut total_votes = 0usize;
        let options = option_names
            .into_iter()
            .map(|name| {
                let votes = counts.get(&name).copied().unwrap_or(0);
                total_votes += votes;
                let voted_by_me = my_votes.contains(&name);
                PollOptionView {
                    name,
                    votes,
                    voted_by_me,
                }
            })
            .collect();

        PollMessageData {
            question,
            selectable_count,
            options,
            total_votes,
        }
    }

    #[allow(dead_code)]
    pub fn load_poll_for_message(
        &self,
        chat_jid: &str,
        message_id: &str,
        my_jids: &[String],
    ) -> Result<Option<PollMessageData>> {
        let poll_row: Option<(String, u32, String)> = self
            .conn
            .query_row(
                "
                SELECT question, selectable_count, options_json
                FROM polls
                WHERE chat_jid = ?1 AND message_id = ?2
                ",
                params![chat_jid, message_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        let Some((question, selectable_count, options_json)) = poll_row else {
            return Ok(None);
        };

        let mut stmt = self.conn.prepare(
            "
            SELECT voter_jid, selected_options_json
            FROM poll_votes
            WHERE chat_jid = ?1 AND poll_message_id = ?2
            ",
        )?;
        let votes = stmt
            .query_map(params![chat_jid, message_id], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        let my_set: HashSet<String> = my_jids.iter().map(|j| strip_device_suffix(j)).collect();
        Ok(Some(Self::build_poll_data(
            question,
            selectable_count,
            &options_json,
            &votes,
            &my_set,
        )))
    }

    #[allow(dead_code)]
    pub fn load_polls_for_chat(
        &self,
        chat_jid: &str,
        my_jids: &[String],
    ) -> Result<HashMap<String, PollMessageData>> {
        let mut stmt = self.conn.prepare(
            "
            SELECT message_id, question, selectable_count, options_json
            FROM polls
            WHERE chat_jid = ?1
            ",
        )?;
        let polls: Vec<(String, String, u32, String)> = stmt
            .query_map(params![chat_jid], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        if polls.is_empty() {
            return Ok(HashMap::new());
        }

        let mut votes_stmt = self.conn.prepare(
            "
            SELECT poll_message_id, voter_jid, selected_options_json
            FROM poll_votes
            WHERE chat_jid = ?1
            ",
        )?;
        let mut votes_by_poll: HashMap<String, Vec<(String, String)>> = HashMap::new();
        for row in votes_stmt.query_map(params![chat_jid], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })? {
            let (poll_id, voter_jid, selected_json) = row?;
            votes_by_poll
                .entry(poll_id)
                .or_default()
                .push((voter_jid, selected_json));
        }

        let my_set: HashSet<String> = my_jids.iter().map(|j| strip_device_suffix(j)).collect();
        let mut out = HashMap::with_capacity(polls.len());
        for (message_id, question, selectable_count, options_json) in polls {
            let votes = votes_by_poll.remove(&message_id).unwrap_or_default();
            out.insert(
                message_id,
                Self::build_poll_data(question, selectable_count, &options_json, &votes, &my_set),
            );
        }
        Ok(out)
    }

    #[allow(dead_code)]
    pub fn upsert_contact_card(
        &self,
        chat_jid: &str,
        message_id: &str,
        card: &ContactCardData,
    ) -> Result<()> {
        let data_json = serde_json::to_string(card)?;
        self.conn.execute(
            "
            INSERT INTO message_extras (chat_jid, message_id, kind, data_json)
            VALUES (?1, ?2, 'contact', ?3)
            ON CONFLICT(chat_jid, message_id) DO UPDATE SET
                kind = excluded.kind,
                data_json = excluded.data_json
            ",
            params![chat_jid, message_id, data_json],
        )?;
        Ok(())
    }

    #[allow(dead_code)]
    pub fn upsert_location(
        &self,
        chat_jid: &str,
        message_id: &str,
        loc: &LocationData,
    ) -> Result<()> {
        let data_json = serde_json::to_string(loc)?;
        self.conn.execute(
            "
            INSERT INTO message_extras (chat_jid, message_id, kind, data_json)
            VALUES (?1, ?2, 'location', ?3)
            ON CONFLICT(chat_jid, message_id) DO UPDATE SET
                kind = excluded.kind,
                data_json = excluded.data_json
            ",
            params![chat_jid, message_id, data_json],
        )?;
        Ok(())
    }

    #[allow(dead_code)]
    pub fn load_extras_for_chat(
        &self,
        chat_jid: &str,
    ) -> Result<(
        HashMap<String, ContactCardData>,
        HashMap<String, LocationData>,
    )> {
        let mut stmt = self.conn.prepare(
            "
            SELECT message_id, kind, data_json
            FROM message_extras
            WHERE chat_jid = ?1
            ",
        )?;
        let mut cards = HashMap::new();
        let mut locs = HashMap::new();
        let rows = stmt.query_map(params![chat_jid], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;
        for row in rows {
            let (msg_id, kind, data_json) = row?;
            match kind.as_str() {
                "contact" => {
                    if let Ok(card) = serde_json::from_str::<ContactCardData>(&data_json) {
                        cards.insert(msg_id, card);
                    }
                }
                "location" => {
                    if let Ok(loc) = serde_json::from_str::<LocationData>(&data_json) {
                        locs.insert(msg_id, loc);
                    }
                }
                _ => {}
            }
        }
        Ok((cards, locs))
    }

    #[allow(dead_code)]
    pub fn set_message_view_once(
        &self,
        chat_jid: &str,
        message_id: &str,
        is_view_once: bool,
    ) -> Result<()> {
        self.conn.execute(
            "UPDATE messages SET is_view_once = ?3 WHERE chat_jid = ?1 AND id = ?2",
            params![chat_jid, message_id, is_view_once as i32],
        )?;
        Ok(())
    }

    #[allow(dead_code)]
    pub fn load_recent_stickers(&self, limit: usize) -> Result<Vec<RecentStickerItem>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let mut stmt = self.conn.prepare(
            "
            SELECT mm.message_id, mm.local_path, mm.is_animated, m.timestamp,
                   COALESCE(hex(mm.file_sha256), mm.local_path) AS dedup_key
            FROM message_media mm
            INNER JOIN messages m ON m.chat_jid = mm.chat_jid AND m.id = mm.message_id
            WHERE mm.kind = 'sticker'
              AND mm.local_path IS NOT NULL
              AND mm.local_path != ''
              AND m.is_deleted = 0
            ORDER BY m.timestamp DESC, mm.message_id DESC
            ",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i32>(2)? != 0,
                row.get::<_, i64>(3)?,
                row.get::<_, String>(4)?,
            ))
        })?;

        let mut seen: HashSet<String> = HashSet::new();
        let mut out = Vec::new();
        for row in rows {
            let (message_id, local_path, is_animated, last_used_at, dedup_key) = row?;
            if !Path::new(&local_path).exists() {
                continue;
            }
            if !seen.insert(dedup_key) {
                continue;
            }
            out.push(RecentStickerItem {
                message_id,
                local_path,
                is_animated,
                last_used_at,
            });
            if out.len() >= limit {
                break;
            }
        }
        Ok(out)
    }

    #[allow(dead_code)]
    pub fn load_app_settings(&self) -> AppSettings {
        self.get_meta("app_settings")
            .ok()
            .flatten()
            .and_then(|raw| serde_json::from_str::<AppSettings>(&raw).ok())
            .unwrap_or_default()
    }

    #[allow(dead_code)]
    pub fn save_app_settings(&self, s: &AppSettings) -> Result<()> {
        let raw = serde_json::to_string(s)?;
        self.set_meta("app_settings", &raw)
    }

    #[allow(dead_code)]
    pub fn list_group_participants_for_mentions(
        &self,
        group_jid: &str,
    ) -> Result<Vec<(String, String)>> {
        let dir = self.contact_directory();
        let mut out: Vec<(String, String)> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();

        let mut push_candidate = |pjid: &str, row_phone: Option<&str>, out: &mut Vec<(String, String)>| {
            let clean = strip_device_suffix(pjid);
            if clean.is_empty() || clean == "me" {
                return;
            }
            let key = dir.canonical_identity_key(&clean);
            if !seen.insert(key) {
                return;
            }
            let phone = row_phone
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .or_else(|| dir.phone_for_jid(&clean));
            let resolved = dir
                .resolve_jid(&clean)
                .map(|(n, _)| n)
                .filter(|n| !n.trim().is_empty() && !n.contains("@lid"))
                .or_else(|| phone.as_deref().map(format_phone_number).filter(|s| !s.is_empty()));
            if let Some(name) = resolved
                && !name.contains("@lid")
            {
                out.push((clean, name));
            }
        };

        {
            let mut stmt = self.conn.prepare(
                "
                SELECT participant_jid, phone_number
                FROM group_participants
                WHERE group_jid = ?1
                ",
            )?;
            let rows = stmt
                .query_map(params![group_jid], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for (pjid, phone) in rows {
                push_candidate(&pjid, phone.as_deref(), &mut out);
            }
        }

        if out.is_empty() {
            for sender in self.list_senders_for_group(group_jid, 50)? {
                push_candidate(&sender, None, &mut out);
            }
        }

        out.sort_by(|a, b| a.1.to_lowercase().cmp(&b.1.to_lowercase()));
        Ok(out)
    }

    pub fn get_avatar_cache(&self, jid: &str) -> Result<Option<AvatarCacheEntry>> {
        self.conn
            .query_row(
                "SELECT picture_id, file_path, checked_at, not_found FROM avatars WHERE jid = ?1",
                params![jid],
                |row| {
                    Ok(AvatarCacheEntry {
                        picture_id: row.get(0)?,
                        file_path: row.get(1)?,
                        checked_at: row.get(2)?,
                        not_found: row.get::<_, i32>(3)? != 0,
                    })
                },
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn set_avatar_found(
        &self,
        jid: &str,
        picture_id: &str,
        file_path: &str,
        checked_at: i64,
    ) -> Result<()> {
        self.conn.execute(
            "
            INSERT INTO avatars (jid, picture_id, file_path, checked_at, not_found)
            VALUES (?1, ?2, ?3, ?4, 0)
            ON CONFLICT(jid) DO UPDATE SET
                picture_id = excluded.picture_id,
                file_path = excluded.file_path,
                checked_at = excluded.checked_at,
                not_found = 0
            ",
            params![jid, picture_id, file_path, checked_at],
        )?;
        self.conn.execute(
            "UPDATE chats SET avatar_path = ?2 WHERE jid = ?1",
            params![jid, file_path],
        )?;
        Ok(())
    }

    pub fn touch_avatar_checked(&self, jid: &str, checked_at: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE avatars SET checked_at = ?2 WHERE jid = ?1",
            params![jid, checked_at],
        )?;
        Ok(())
    }

    pub fn set_avatar_not_found(&self, jid: &str, checked_at: i64) -> Result<()> {
        self.conn.execute(
            "
            INSERT INTO avatars (jid, picture_id, file_path, checked_at, not_found)
            VALUES (?1, NULL, NULL, ?2, 1)
            ON CONFLICT(jid) DO UPDATE SET
                checked_at = excluded.checked_at,
                not_found = 1
            ",
            params![jid, checked_at],
        )?;
        Ok(())
    }

    pub fn clear_avatar(&self, jid: &str) -> Result<()> {
        self.conn
            .execute("DELETE FROM avatars WHERE jid = ?1", params![jid])?;
        self.conn.execute(
            "UPDATE chats SET avatar_path = NULL WHERE jid = ?1",
            params![jid],
        )?;
        Ok(())
    }

    pub fn get_meta(&self, key: &str) -> Result<Option<String>> {
        self.conn
            .query_row(
                "SELECT value FROM app_meta WHERE key = ?1",
                params![key],
                |row| row.get(0),
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn set_meta(&self, key: &str, value: &str) -> Result<()> {
        self.conn.execute(
            "
            INSERT INTO app_meta (key, value)
            VALUES (?1, ?2)
            ON CONFLICT(key) DO UPDATE SET value = excluded.value
            ",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn mark_chat_read(&self, chat_jid: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE chats SET unread_count = 0 WHERE jid = ?1",
            params![chat_jid],
        )?;
        Ok(())
    }

    fn load_chat_names_and_avatars(&self) -> (HashMap<String, String>, HashMap<String, String>) {
        let mut names = HashMap::new();
        let mut avatars = HashMap::new();
        if let Ok(mut stmt) = self
            .conn
            .prepare("SELECT jid, name, avatar_path FROM chats")
            && let Ok(rows) = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                ))
            })
        {
            for (jid, name, avatar_path) in rows.flatten() {
                if !name.trim().is_empty() && !name.contains("@lid") {
                    names.insert(jid.clone(), name);
                }
                if let Some(p) = avatar_path.filter(|s| !s.is_empty())
                    && Path::new(&p).exists()
                {
                    avatars.insert(jid, p);
                }
            }
        }
        (names, avatars)
    }

    fn resolve_peer_name_and_avatar(
        jid: &str,
        dir: &ContactDirectory,
        avatar_map: &HashMap<String, String>,
        chat_names: &HashMap<String, String>,
        chat_avatars: &HashMap<String, String>,
        is_group: bool,
    ) -> (String, Option<String>) {
        let clean_jid = strip_device_suffix(jid);
        let name = if is_group || clean_jid.ends_with("@g.us") {
            chat_names
                .get(&clean_jid)
                .or_else(|| chat_names.get(jid))
                .cloned()
                .filter(|n| !n.trim().is_empty() && !n.contains("@lid"))
                .unwrap_or_else(|| "Grupo".to_string())
        } else if let Some((resolved, _)) = dir.resolve_jid(&clean_jid)
            && !resolved.contains("@lid")
            && !resolved.trim().is_empty()
        {
            resolved
        } else if let Some(chat_name) = chat_names
            .get(&clean_jid)
            .or_else(|| chat_names.get(jid))
            .filter(|n| !n.trim().is_empty() && !n.contains("@lid") && !is_raw_identifier(n, &clean_jid))
        {
            chat_name.clone()
        } else if let Some(phone) = dir.phone_for_jid(&clean_jid) {
            format_phone_number(&phone)
        } else if clean_jid.ends_with("@lid") {
            "Contato".to_string()
        } else if clean_jid.ends_with("@s.whatsapp.net") {
            format_phone_number(&clean_jid)
        } else {
            display_name_from_jid(&clean_jid)
        };

        let avatar = avatar_map
            .get(&clean_jid)
            .or_else(|| avatar_map.get(jid))
            .or_else(|| chat_avatars.get(&clean_jid))
            .or_else(|| chat_avatars.get(jid))
            .cloned()
            .or_else(|| {
                dir.all_aliases(&clean_jid)
                    .into_iter()
                    .find_map(|alias| avatar_map.get(&alias).cloned())
            });

        (name, avatar)
    }

    #[allow(dead_code)]
    #[allow(clippy::too_many_arguments)]
    pub fn upsert_call_log(
        &self,
        call_id: &str,
        peer_jid: &str,
        is_group: bool,
        is_video: bool,
        from_me: bool,
        outcome: CallOutcome,
        start_time: i64,
        duration_secs: u32,
    ) -> Result<()> {
        let clean_peer = strip_device_suffix(peer_jid);
        self.conn.execute(
            "
            INSERT INTO call_logs (
                call_id, peer_jid, is_group, is_video, from_me, outcome, start_time, duration_secs
            )
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
            ON CONFLICT(call_id) DO UPDATE SET
                peer_jid = CASE
                    WHEN excluded.peer_jid != '' THEN excluded.peer_jid
                    ELSE call_logs.peer_jid
                END,
                is_group = MAX(call_logs.is_group, excluded.is_group),
                is_video = MAX(call_logs.is_video, excluded.is_video),
                from_me = excluded.from_me,
                outcome = excluded.outcome,
                start_time = MAX(call_logs.start_time, excluded.start_time),
                duration_secs = MAX(call_logs.duration_secs, excluded.duration_secs)
            ",
            params![
                call_id,
                clean_peer,
                is_group as i32,
                is_video as i32,
                from_me as i32,
                call_outcome_to_str(outcome),
                start_time,
                duration_secs as i64,
            ],
        )?;
        Ok(())
    }

    #[allow(dead_code)]
    pub fn load_call_logs(&self, limit: usize) -> Result<Vec<CallLogEntry>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let dir = self.contact_directory();
        let avatar_map = self.load_contact_avatar_map().unwrap_or_default();
        let (chat_names, chat_avatars) = self.load_chat_names_and_avatars();

        let mut stmt = self.conn.prepare(
            "
            SELECT call_id, peer_jid, is_group, is_video, from_me, outcome, start_time, duration_secs
            FROM call_logs
            ORDER BY start_time DESC, call_id DESC
            ",
        )?;

        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i32>(2)? != 0,
                    row.get::<_, i32>(3)? != 0,
                    row.get::<_, i32>(4)? != 0,
                    call_outcome_from_str(&row.get::<_, String>(5)?),
                    row.get::<_, i64>(6)?,
                    row.get::<_, i64>(7)?.max(0) as u32,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        let mut out: Vec<CallLogEntry> = Vec::new();
        let mut last_key: Option<(String, bool, CallOutcome, Option<chrono::NaiveDate>)> = None;

        for (call_id, peer_jid, is_group, is_video, from_me, outcome, start_time, duration_secs) in
            rows
        {
            let clean_peer = strip_device_suffix(&peer_jid);
            let canonical_peer = if is_group || clean_peer.ends_with("@g.us") {
                format!("grp:{clean_peer}")
            } else {
                dir.canonical_identity_key(&clean_peer)
            };
            let local_day = Local
                .timestamp_opt(start_time, 0)
                .single()
                .map(|dt| dt.date_naive());
            let key = (canonical_peer, from_me, outcome, local_day);

            if last_key.as_ref() == Some(&key)
                && let Some(prev) = out.last_mut()
            {
                prev.group_count += 1;
                continue;
            }

            if out.len() >= limit {
                break;
            }

            let (display_name, avatar_path) = Self::resolve_peer_name_and_avatar(
                &clean_peer,
                &dir,
                &avatar_map,
                &chat_names,
                &chat_avatars,
                is_group,
            );

            out.push(CallLogEntry {
                call_id,
                peer_jid: clean_peer,
                display_name,
                avatar_path,
                is_group,
                is_video,
                from_me,
                outcome,
                start_time,
                duration_secs,
                group_count: 1,
            });
            last_key = Some(key);
        }

        Ok(out)
    }

    #[allow(dead_code)]
    pub fn upsert_status_update(&self, rec: &StoredStatusRecord) -> Result<()> {
        let clean_sender = strip_device_suffix(&rec.sender_jid);
        self.conn.execute(
            "
            INSERT INTO status_updates (
                id, sender_jid, kind, body, bg_argb, mimetype, direct_path, media_key,
                file_sha256, file_enc_sha256, file_length, thumb_path, local_path,
                timestamp, viewed_at, from_me
            )
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)
            ON CONFLICT(id) DO UPDATE SET
                sender_jid = CASE
                    WHEN excluded.sender_jid != '' THEN excluded.sender_jid
                    ELSE status_updates.sender_jid
                END,
                kind = excluded.kind,
                body = CASE
                    WHEN excluded.body != '' THEN excluded.body
                    ELSE status_updates.body
                END,
                bg_argb = COALESCE(excluded.bg_argb, status_updates.bg_argb),
                mimetype = COALESCE(NULLIF(excluded.mimetype, ''), status_updates.mimetype),
                direct_path = COALESCE(NULLIF(excluded.direct_path, ''), status_updates.direct_path),
                media_key = COALESCE(excluded.media_key, status_updates.media_key),
                file_sha256 = COALESCE(excluded.file_sha256, status_updates.file_sha256),
                file_enc_sha256 = COALESCE(excluded.file_enc_sha256, status_updates.file_enc_sha256),
                file_length = COALESCE(excluded.file_length, status_updates.file_length),
                thumb_path = COALESCE(NULLIF(excluded.thumb_path, ''), status_updates.thumb_path),
                local_path = COALESCE(NULLIF(excluded.local_path, ''), status_updates.local_path),
                timestamp = MAX(status_updates.timestamp, excluded.timestamp),
                viewed_at = COALESCE(status_updates.viewed_at, excluded.viewed_at),
                from_me = MAX(status_updates.from_me, excluded.from_me)
            ",
            params![
                rec.id,
                clean_sender,
                status_media_kind_to_str(rec.kind),
                rec.body,
                rec.bg_argb.map(|v| v as i64),
                rec.mimetype,
                rec.direct_path,
                rec.media_key,
                rec.file_sha256,
                rec.file_enc_sha256,
                rec.file_length.map(|v| v as i64),
                rec.thumb_path,
                rec.local_path,
                rec.timestamp,
                rec.viewed_at,
                rec.from_me as i32,
            ],
        )?;
        Ok(())
    }

    #[allow(dead_code)]
    pub fn mark_status_viewed(&self, status_id: &str, viewed_at: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE status_updates SET viewed_at = COALESCE(viewed_at, ?2) WHERE id = ?1",
            params![status_id, viewed_at],
        )?;
        Ok(())
    }

    #[allow(dead_code)]
    pub fn update_status_media_paths(
        &self,
        status_id: &str,
        local_path: Option<&str>,
        thumb_path: Option<&str>,
    ) -> Result<()> {
        self.conn.execute(
            "
            UPDATE status_updates
            SET local_path = COALESCE(NULLIF(?2, ''), local_path),
                thumb_path = COALESCE(NULLIF(?3, ''), thumb_path)
            WHERE id = ?1
            ",
            params![status_id, local_path, thumb_path],
        )?;
        Ok(())
    }

    #[allow(dead_code)]
    pub fn get_status_crypto(&self, status_id: &str) -> Result<Option<StoredMediaCrypto>> {
        let row = self
            .conn
            .query_row(
                "
                SELECT kind, mimetype, direct_path, media_key, file_sha256, file_enc_sha256,
                       file_length, thumb_path, local_path, body
                FROM status_updates
                WHERE id = ?1
                ",
                params![status_id],
                |row| {
                    let kind_str: String = row.get(0)?;
                    let status_kind = status_media_kind_from_str(&kind_str);
                    let body: String = row.get(9)?;
                    Ok(StoredMediaCrypto {
                        kind: status_kind_to_chat_media_kind(status_kind),
                        mimetype: row.get::<_, Option<String>>(1)?.unwrap_or_default(),
                        direct_path: row.get(2)?,
                        media_key: row.get(3)?,
                        file_sha256: row.get(4)?,
                        file_enc_sha256: row.get(5)?,
                        file_length: row
                            .get::<_, Option<i64>>(6)?
                            .and_then(|v| (v >= 0).then_some(v as u64)),
                        width: None,
                        height: None,
                        duration_secs: None,
                        is_animated: false,
                        is_gif: false,
                        caption: (!body.is_empty()).then_some(body),
                        thumb_path: row.get(7)?,
                        local_path: row.get(8)?,
                        file_name: None,
                        waveform: None,
                    })
                },
            )
            .optional()?;
        Ok(row)
    }

    pub fn backfill_status_updates_from_messages(&self) -> Result<usize> {
        let mut stmt = self.conn.prepare(
            "
            SELECT m.id, m.sender, m.body, m.timestamp, m.from_me,
                   mm.kind, mm.mimetype, mm.direct_path, mm.media_key,
                   mm.file_sha256, mm.file_enc_sha256, mm.file_length,
                   mm.thumb_path, mm.local_path
            FROM messages m
            LEFT JOIN message_media mm ON mm.chat_jid = m.chat_jid AND mm.message_id = m.id
            WHERE m.chat_jid = 'status@broadcast'
              AND m.is_deleted = 0
              AND NOT EXISTS (SELECT 1 FROM status_updates s WHERE s.id = m.id)
            ",
        )?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, i32>(4)? != 0,
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, Option<String>>(6)?,
                    row.get::<_, Option<String>>(7)?,
                    row.get::<_, Option<Vec<u8>>>(8)?,
                    row.get::<_, Option<Vec<u8>>>(9)?,
                    row.get::<_, Option<Vec<u8>>>(10)?,
                    row.get::<_, Option<i64>>(11)?
                        .and_then(|v| (v >= 0).then_some(v as u64)),
                    row.get::<_, Option<String>>(12)?,
                    row.get::<_, Option<String>>(13)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        let mut inserted = 0usize;
        for (
            id,
            sender,
            raw_body,
            timestamp,
            from_me,
            media_kind,
            mimetype,
            direct_path,
            media_key,
            file_sha256,
            file_enc_sha256,
            file_length,
            thumb_path,
            local_path,
        ) in rows
        {
            let trimmed = raw_body.trim();
            let (kind, body) = match media_kind.as_deref() {
                Some("video") => (
                    StatusMediaKind::Video,
                    trimmed
                        .strip_prefix("[Vídeo]")
                        .map(str::trim)
                        .unwrap_or(trimmed)
                        .to_string(),
                ),
                Some("image") => (
                    StatusMediaKind::Image,
                    trimmed
                        .strip_prefix("[Imagem]")
                        .map(str::trim)
                        .unwrap_or(trimmed)
                        .to_string(),
                ),
                _ if let Some(rest) = trimmed.strip_prefix("[Vídeo]") => {
                    (StatusMediaKind::Video, rest.trim().to_string())
                }
                _ if let Some(rest) = trimmed.strip_prefix("[Imagem]") => {
                    (StatusMediaKind::Image, rest.trim().to_string())
                }
                _ => (StatusMediaKind::Text, trimmed.to_string()),
            };
            if kind == StatusMediaKind::Text
                && body.is_empty()
                && local_path.is_none()
                && thumb_path.is_none()
                && direct_path.is_none()
            {
                continue;
            }
            let rec = StoredStatusRecord {
                id,
                sender_jid: sender,
                kind,
                body,
                bg_argb: (kind == StatusMediaKind::Text).then_some(0xFF1F2C34),
                mimetype,
                direct_path,
                media_key,
                file_sha256,
                file_enc_sha256,
                file_length,
                thumb_path,
                local_path,
                timestamp,
                viewed_at: None,
                from_me,
            };
            self.upsert_status_update(&rec)?;
            inserted += 1;
        }
        Ok(inserted)
    }

    pub fn get_unviewed_status_sender_jids(&self, now_ts: i64) -> HashSet<String> {
        let cutoff = now_ts - 86_400;
        let mut set = HashSet::new();
        let Ok(mut stmt) = self.conn.prepare(
            "
            SELECT DISTINCT sender_jid
            FROM status_updates
            WHERE from_me = 0 AND viewed_at IS NULL AND timestamp >= ?1
            ",
        ) else {
            return set;
        };
        let Ok(rows) = stmt.query_map(params![cutoff], |row| row.get::<_, String>(0)) else {
            return set;
        };
        let senders: Vec<String> = rows.flatten().collect();
        if senders.is_empty() {
            return set;
        }
        let dir = self.contact_directory();
        for sender in senders {
            let stripped = strip_device_suffix(&sender);
            set.insert(sender);
            set.insert(stripped.clone());
            for alias in dir.all_aliases(&stripped) {
                set.insert(alias);
            }
            if let Some(phone) = dir.phone_for_jid(&stripped) {
                for key in phone_lookup_keys(&phone) {
                    set.insert(format!("{key}@s.whatsapp.net"));
                }
            }
        }
        set
    }

    pub fn list_unviewed_media_status_ids(&self, now_ts: i64, limit: usize) -> Vec<String> {
        if limit == 0 {
            return Vec::new();
        }
        let cutoff = now_ts - 86_400;
        let Ok(mut stmt) = self.conn.prepare(
            "
            SELECT id
            FROM status_updates
            WHERE from_me = 0
              AND viewed_at IS NULL
              AND timestamp >= ?1
              AND kind IN ('image', 'video')
              AND (local_path IS NULL OR local_path = '')
              AND direct_path IS NOT NULL AND direct_path != ''
              AND media_key IS NOT NULL
            ORDER BY timestamp DESC
            LIMIT ?2
            ",
        ) else {
            return Vec::new();
        };
        stmt.query_map(params![cutoff, limit as i64], |row| row.get::<_, String>(0))
            .ok()
            .map(|rows| rows.flatten().collect())
            .unwrap_or_default()
    }

    #[allow(dead_code)]
    pub fn load_active_status_groups(&self, now_ts: i64) -> Result<Vec<StatusContactGroup>> {
        let cutoff = now_ts - 86_400;
        let dir = self.contact_directory();
        let avatar_map = self.load_contact_avatar_map().unwrap_or_default();
        let (chat_names, chat_avatars) = self.load_chat_names_and_avatars();

        let mut stmt = self.conn.prepare(
            "
            SELECT id, sender_jid, kind, body, bg_argb, thumb_path, local_path,
                   timestamp, viewed_at, from_me
            FROM status_updates
            WHERE timestamp >= ?1
            ORDER BY timestamp ASC, id ASC
            ",
        )?;

        let rows = stmt
            .query_map(params![cutoff], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    status_media_kind_from_str(&row.get::<_, String>(2)?),
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<i64>>(4)?.map(|v| v as u32),
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, Option<String>>(6)?,
                    row.get::<_, i64>(7)?,
                    row.get::<_, Option<i64>>(8)?,
                    row.get::<_, i32>(9)? != 0,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        let mut groups_by_key: HashMap<String, StatusContactGroup> = HashMap::new();
        for (id, sender_jid, kind, body, bg_argb, thumb_path, local_path, timestamp, viewed_at, from_me) in rows {
            let clean_sender = strip_device_suffix(&sender_jid);
            let group_key = if from_me {
                "__me__".to_string()
            } else {
                dir.canonical_identity_key(&clean_sender)
            };

            let (sender_name, sender_avatar_path) = if from_me {
                ("Meu status".to_string(), None)
            } else {
                Self::resolve_peer_name_and_avatar(
                    &clean_sender,
                    &dir,
                    &avatar_map,
                    &chat_names,
                    &chat_avatars,
                    false,
                )
            };

            let item = StatusItem {
                id,
                sender_jid: clean_sender.clone(),
                sender_name: sender_name.clone(),
                sender_avatar_path: sender_avatar_path.clone(),
                kind,
                body,
                bg_argb,
                media_path: local_path,
                thumb_path,
                timestamp,
                viewed_at,
                from_me,
            };

            let group = groups_by_key
                .entry(group_key)
                .or_insert_with(|| StatusContactGroup {
                    sender_jid: clean_sender,
                    sender_name,
                    avatar_path: sender_avatar_path,
                    items: Vec::new(),
                    unviewed_count: 0,
                    latest_timestamp: timestamp,
                    is_me: from_me,
                });
            if group.avatar_path.is_none() && item.sender_avatar_path.is_some() {
                group.avatar_path = item.sender_avatar_path.clone();
            }
            if !item.from_me && item.viewed_at.is_none() {
                group.unviewed_count += 1;
            }
            if timestamp > group.latest_timestamp {
                group.latest_timestamp = timestamp;
            }
            group.items.push(item);
        }

        let mut groups: Vec<StatusContactGroup> = groups_by_key.into_values().collect();
        groups.sort_by(|a, b| {
            b.is_me
                .cmp(&a.is_me)
                .then_with(|| (b.unviewed_count > 0).cmp(&(a.unviewed_count > 0)))
                .then_with(|| b.latest_timestamp.cmp(&a.latest_timestamp))
                .then_with(|| a.sender_name.cmp(&b.sender_name))
        });
        Ok(groups)
    }

    #[allow(dead_code)]
    pub fn upsert_channel(&self, ch: &ChannelSummary) -> Result<()> {
        self.conn.execute(
            "
            INSERT INTO channels (
                jid, name, description, avatar_path, subscriber_count, is_muted,
                is_verified, last_message, last_timestamp, unread_count
            )
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
            ON CONFLICT(jid) DO UPDATE SET
                name = CASE
                    WHEN excluded.name != '' AND excluded.name != 'Canal' THEN excluded.name
                    WHEN channels.name != '' AND channels.name != 'Canal' THEN channels.name
                    WHEN excluded.name != '' THEN excluded.name
                    ELSE channels.name
                END,
                description = COALESCE(NULLIF(excluded.description, ''), channels.description),
                avatar_path = COALESCE(NULLIF(excluded.avatar_path, ''), channels.avatar_path),
                subscriber_count = CASE
                    WHEN excluded.subscriber_count > 0 THEN excluded.subscriber_count
                    ELSE channels.subscriber_count
                END,
                is_muted = excluded.is_muted,
                is_verified = MAX(channels.is_verified, excluded.is_verified),
                last_message = CASE
                    WHEN excluded.last_message != ''
                        AND (excluded.last_timestamp >= channels.last_timestamp OR channels.last_message = '')
                        THEN excluded.last_message
                    ELSE channels.last_message
                END,
                last_timestamp = MAX(channels.last_timestamp, excluded.last_timestamp),
                unread_count = excluded.unread_count
            ",
            params![
                ch.jid,
                ch.name,
                ch.description,
                ch.avatar_path,
                ch.subscriber_count as i64,
                ch.is_muted as i32,
                ch.is_verified as i32,
                ch.last_message,
                ch.last_timestamp,
                ch.unread_count as i64,
            ],
        )?;
        Ok(())
    }

    #[allow(dead_code)]
    pub fn set_channel_muted(&self, jid: &str, muted: bool) -> Result<()> {
        self.conn.execute(
            "UPDATE channels SET is_muted = ?2 WHERE jid = ?1",
            params![jid, muted as i32],
        )?;
        Ok(())
    }

    #[allow(dead_code)]
    pub fn delete_channel(&self, jid: &str) -> Result<()> {
        self.conn.execute(
            "DELETE FROM channel_posts WHERE channel_jid = ?1",
            params![jid],
        )?;
        self.conn
            .execute("DELETE FROM channels WHERE jid = ?1", params![jid])?;
        Ok(())
    }

    #[allow(dead_code)]
    pub fn load_channels(&self) -> Result<Vec<ChannelSummary>> {
        let mut stmt = self.conn.prepare(
            "
            SELECT jid, name, description, avatar_path, subscriber_count, is_muted,
                   is_verified, last_message, last_timestamp, unread_count
            FROM channels
            ORDER BY last_timestamp DESC, name ASC
            ",
        )?;
        let rows = stmt
            .query_map([], |row| {
                Ok(ChannelSummary {
                    jid: row.get(0)?,
                    name: row.get(1)?,
                    description: row.get(2)?,
                    avatar_path: row.get(3)?,
                    subscriber_count: row.get::<_, i64>(4)?.max(0) as u64,
                    is_muted: row.get::<_, i32>(5)? != 0,
                    is_verified: row.get::<_, i32>(6)? != 0,
                    last_message: row.get(7)?,
                    last_timestamp: row.get(8)?,
                    unread_count: row.get::<_, i64>(9)?.max(0) as u32,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    #[allow(dead_code)]
    pub fn upsert_channel_post(&self, post: &ChannelPost) -> Result<()> {
        let media_kind = post.media_kind.map(media_kind_to_str);
        let reactions_json =
            serde_json::to_string(&post.reactions).unwrap_or_else(|_| "[]".to_string());
        self.conn.execute(
            "
            INSERT INTO channel_posts (
                channel_jid, id, server_id, body, timestamp, media_kind, local_path,
                thumb_path, views_count, reactions_json, direct_path, file_sha256,
                file_length, mimetype, my_reaction
            )
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
            ON CONFLICT(channel_jid, id) DO UPDATE SET
                server_id = COALESCE(excluded.server_id, channel_posts.server_id),
                body = CASE WHEN excluded.body != '' THEN excluded.body ELSE channel_posts.body END,
                timestamp = MAX(channel_posts.timestamp, excluded.timestamp),
                media_kind = COALESCE(excluded.media_kind, channel_posts.media_kind),
                local_path = COALESCE(NULLIF(excluded.local_path, ''), channel_posts.local_path),
                thumb_path = COALESCE(NULLIF(excluded.thumb_path, ''), channel_posts.thumb_path),
                views_count = MAX(channel_posts.views_count, excluded.views_count),
                reactions_json = excluded.reactions_json,
                direct_path = COALESCE(NULLIF(excluded.direct_path, ''), channel_posts.direct_path),
                file_sha256 = COALESCE(excluded.file_sha256, channel_posts.file_sha256),
                file_length = COALESCE(excluded.file_length, channel_posts.file_length),
                mimetype = COALESCE(NULLIF(excluded.mimetype, ''), channel_posts.mimetype),
                my_reaction = COALESCE(NULLIF(excluded.my_reaction, ''), channel_posts.my_reaction)
            ",
            params![
                post.channel_jid,
                post.id,
                post.server_id,
                post.body,
                post.timestamp,
                media_kind,
                post.local_path,
                post.thumb_path,
                post.views_count as i64,
                reactions_json,
                post.direct_path,
                post.file_sha256,
                post.file_length.map(|v| v as i64),
                post.mimetype,
                post.my_reaction,
            ],
        )?;
        Ok(())
    }

    #[allow(dead_code)]
    pub fn update_channel_post_local_path(
        &self,
        channel_jid: &str,
        post_id: &str,
        local_path: &str,
    ) -> Result<()> {
        self.conn.execute(
            "UPDATE channel_posts SET local_path = ?3 WHERE channel_jid = ?1 AND id = ?2",
            params![channel_jid, post_id, local_path],
        )?;
        Ok(())
    }

    #[allow(dead_code)]
    pub fn update_channel_post_reaction(
        &self,
        channel_jid: &str,
        post_id: &str,
        my_reaction: Option<&str>,
        reactions: &[(String, u64)],
    ) -> Result<()> {
        let reactions_json =
            serde_json::to_string(reactions).unwrap_or_else(|_| "[]".to_string());
        self.conn.execute(
            "UPDATE channel_posts SET my_reaction = ?3, reactions_json = ?4 WHERE channel_jid = ?1 AND id = ?2",
            params![channel_jid, post_id, my_reaction, reactions_json],
        )?;
        Ok(())
    }

    #[allow(dead_code)]
    pub fn get_channel_post(
        &self,
        channel_jid: &str,
        post_id: &str,
    ) -> Result<Option<ChannelPost>> {
        let row = self
            .conn
            .query_row(
                "
                SELECT channel_jid, id, server_id, body, timestamp, media_kind, local_path,
                       thumb_path, views_count, reactions_json, direct_path, file_sha256,
                       file_length, mimetype, my_reaction
                FROM channel_posts
                WHERE channel_jid = ?1 AND id = ?2
                ",
                params![channel_jid, post_id],
                |row| {
                    let media_kind_opt: Option<String> = row.get(5)?;
                    let reactions_json: Option<String> = row.get(9)?;
                    let reactions: Vec<(String, u64)> = reactions_json
                        .as_deref()
                        .and_then(|s| serde_json::from_str(s).ok())
                        .unwrap_or_default();
                    Ok(ChannelPost {
                        channel_jid: row.get(0)?,
                        id: row.get(1)?,
                        server_id: row.get(2)?,
                        body: row.get(3)?,
                        timestamp: row.get(4)?,
                        media_kind: media_kind_opt.as_deref().and_then(media_kind_from_str),
                        local_path: row.get(6)?,
                        thumb_path: row.get(7)?,
                        views_count: row.get::<_, i64>(8)?.max(0) as u64,
                        reactions,
                        direct_path: row.get(10)?,
                        file_sha256: row.get(11)?,
                        file_length: row.get::<_, Option<i64>>(12)?.map(|v| v.max(0) as u64),
                        mimetype: row.get(13)?,
                        my_reaction: row.get(14)?,
                    })
                },
            )
            .optional()?;
        Ok(row)
    }

    #[allow(dead_code)]
    pub fn load_channel_posts(&self, channel_jid: &str, limit: usize) -> Result<Vec<ChannelPost>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let mut stmt = self.conn.prepare(
            "
            SELECT channel_jid, id, server_id, body, timestamp, media_kind, local_path,
                   thumb_path, views_count, reactions_json, direct_path, file_sha256,
                   file_length, mimetype, my_reaction
            FROM channel_posts
            WHERE channel_jid = ?1
            ORDER BY timestamp DESC, id DESC
            LIMIT ?2
            ",
        )?;
        let mut rows = stmt
            .query_map(params![channel_jid, limit as i64], |row| {
                let media_kind_opt: Option<String> = row.get(5)?;
                let reactions_json: Option<String> = row.get(9)?;
                let reactions: Vec<(String, u64)> = reactions_json
                    .as_deref()
                    .and_then(|s| serde_json::from_str(s).ok())
                    .unwrap_or_default();
                Ok(ChannelPost {
                    channel_jid: row.get(0)?,
                    id: row.get(1)?,
                    server_id: row.get(2)?,
                    body: row.get(3)?,
                    timestamp: row.get(4)?,
                    media_kind: media_kind_opt.as_deref().and_then(media_kind_from_str),
                    local_path: row.get(6)?,
                    thumb_path: row.get(7)?,
                    views_count: row.get::<_, i64>(8)?.max(0) as u64,
                    reactions,
                    direct_path: row.get(10)?,
                    file_sha256: row.get(11)?,
                    file_length: row.get::<_, Option<i64>>(12)?.map(|v| v.max(0) as u64),
                    mimetype: row.get(13)?,
                    my_reaction: row.get(14)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows.reverse();
        Ok(rows)
    }

    pub fn update_channel_last_message(
        &self,
        channel_jid: &str,
        last_message: &str,
        last_timestamp: i64,
    ) -> Result<()> {
        self.conn.execute(
            "
            UPDATE channels
            SET last_message = CASE
                    WHEN ?2 != '' AND (?3 > last_timestamp OR (?3 = last_timestamp AND last_message = '') OR last_message = '')
                        THEN ?2
                    ELSE last_message
                END,
                last_timestamp = MAX(last_timestamp, ?3)
            WHERE jid = ?1
            ",
            params![channel_jid, last_message, last_timestamp],
        )?;
        Ok(())
    }

    pub fn backfill_channel_posts_from_messages(&self) -> Result<usize> {
        let mut stmt = self.conn.prepare(
            "
            SELECT m.chat_jid, m.id, m.body, m.timestamp,
                   mm.kind, mm.local_path, mm.thumb_path
            FROM messages m
            LEFT JOIN message_media mm ON mm.chat_jid = m.chat_jid AND mm.message_id = m.id
            WHERE m.chat_jid LIKE '%@newsletter'
              AND m.is_deleted = 0
              AND NOT EXISTS (
                  SELECT 1 FROM channel_posts cp
                  WHERE cp.channel_jid = m.chat_jid AND cp.id = m.id
              )
            ORDER BY m.timestamp ASC, m.id ASC
            ",
        )?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, Option<String>>(6)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        let mut inserted = 0usize;
        let mut newest_by_channel: HashMap<String, (String, i64)> = HashMap::new();

        for (channel_jid, id, raw_body, timestamp, media_kind_opt, local_path, thumb_path) in rows {
            let media_kind = media_kind_opt.as_deref().and_then(media_kind_from_str);
            let body = raw_body.trim().to_string();
            if body.is_empty() && media_kind.is_none() {
                continue;
            }
            let preview = if !body.is_empty() {
                body.clone()
            } else {
                match media_kind {
                    Some(ChatMediaKind::Image) => "[Imagem]".to_string(),
                    Some(ChatMediaKind::Video) => "[Vídeo]".to_string(),
                    Some(ChatMediaKind::Audio) => "[Áudio]".to_string(),
                    Some(ChatMediaKind::Document) => "[Documento]".to_string(),
                    Some(ChatMediaKind::Sticker) => "[Figurinha]".to_string(),
                    Some(ChatMediaKind::Album) => "[Álbum]".to_string(),
                    None => String::new(),
                }
            };
            let post = ChannelPost {
                channel_jid: channel_jid.clone(),
                id,
                server_id: None,
                body,
                timestamp,
                media_kind,
                local_path,
                thumb_path,
                views_count: 0,
                reactions: Vec::new(),
                direct_path: None,
                file_sha256: None,
                file_length: None,
                mimetype: None,
                my_reaction: None,
            };
            self.upsert_channel_post(&post)?;
            inserted += 1;

            let entry = newest_by_channel
                .entry(channel_jid)
                .or_insert_with(|| (preview.clone(), timestamp));
            if timestamp >= entry.1 {
                *entry = (preview, timestamp);
            }
        }

        for (channel_jid, (last_msg, last_ts)) in newest_by_channel {
            let _ = self.update_channel_last_message(&channel_jid, &last_msg, last_ts);
        }

        // Também garante que channels.last_message/last_timestamp reflitam posts já existentes
        let mut latest_stmt = self.conn.prepare(
            "
            SELECT cp.channel_jid, cp.body, cp.timestamp
            FROM channel_posts cp
            INNER JOIN (
                SELECT channel_jid, MAX(timestamp) AS max_ts
                FROM channel_posts
                GROUP BY channel_jid
            ) latest ON latest.channel_jid = cp.channel_jid AND latest.max_ts = cp.timestamp
            ",
        )?;
        let latest_rows = latest_stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (channel_jid, body, ts) in latest_rows {
            let _ = self.update_channel_last_message(&channel_jid, body.trim(), ts);
        }

        Ok(inserted)
    }

    #[allow(dead_code)]
    pub fn upsert_community(
        &self,
        jid: &str,
        name: &str,
        description: Option<&str>,
        avatar_path: Option<&str>,
    ) -> Result<()> {
        self.conn.execute(
            "
            INSERT INTO communities (jid, name, description, avatar_path)
            VALUES (?1, ?2, ?3, ?4)
            ON CONFLICT(jid) DO UPDATE SET
                name = CASE WHEN excluded.name != '' THEN excluded.name ELSE communities.name END,
                description = COALESCE(NULLIF(excluded.description, ''), communities.description),
                avatar_path = COALESCE(NULLIF(excluded.avatar_path, ''), communities.avatar_path)
            ",
            params![jid, name, description, avatar_path],
        )?;
        Ok(())
    }

    #[allow(dead_code)]
    pub fn replace_community_subgroups(
        &self,
        community_jid: &str,
        subgroups: &[CommunitySubgroup],
    ) -> Result<()> {
        self.conn.execute(
            "DELETE FROM community_subgroups WHERE community_jid = ?1",
            params![community_jid],
        )?;
        let mut stmt = self.conn.prepare(
            "
            INSERT INTO community_subgroups (
                community_jid, subgroup_jid, name, is_announcement, participant_count, joined
            )
            VALUES (?1, ?2, ?3, ?4, ?5, ?6)
            ",
        )?;
        for sg in subgroups {
            stmt.execute(params![
                community_jid,
                sg.jid,
                sg.name,
                sg.is_announcement as i32,
                sg.participant_count as i64,
                sg.joined as i32,
            ])?;
        }
        Ok(())
    }

    #[allow(dead_code)]
    pub fn load_communities(&self) -> Result<Vec<CommunitySummary>> {
        let avatar_map = self.load_contact_avatar_map().unwrap_or_default();
        let (_, chat_avatars) = self.load_chat_names_and_avatars();

        let mut stmt = self.conn.prepare(
            "
            SELECT jid, name, description, avatar_path
            FROM communities
            ORDER BY name ASC
            ",
        )?;
        let mut communities = stmt
            .query_map([], |row| {
                let jid: String = row.get(0)?;
                let stored_avatar: Option<String> = row.get(3)?;
                let avatar_path = stored_avatar
                    .filter(|s| !s.is_empty())
                    .or_else(|| avatar_map.get(&jid).cloned())
                    .or_else(|| chat_avatars.get(&jid).cloned());
                Ok(CommunitySummary {
                    jid,
                    name: row.get(1)?,
                    description: row.get(2)?,
                    avatar_path,
                    subgroups: Vec::new(),
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        if communities.is_empty() {
            return Ok(communities);
        }

        let mut sg_stmt = self.conn.prepare(
            "
            SELECT community_jid, subgroup_jid, name, is_announcement, participant_count, joined
            FROM community_subgroups
            ORDER BY is_announcement DESC, name ASC
            ",
        )?;
        let mut by_community: HashMap<String, Vec<CommunitySubgroup>> = HashMap::new();
        let sg_rows = sg_stmt
            .query_map([], |row| {
                let community_jid: String = row.get(0)?;
                let subgroup_jid: String = row.get(1)?;
                let avatar_path = avatar_map
                    .get(&subgroup_jid)
                    .or_else(|| chat_avatars.get(&subgroup_jid))
                    .cloned();
                Ok((
                    community_jid,
                    CommunitySubgroup {
                        jid: subgroup_jid,
                        name: row.get(2)?,
                        avatar_path,
                        is_announcement: row.get::<_, i32>(3)? != 0,
                        participant_count: row.get::<_, i64>(4)?.max(0) as usize,
                        joined: row.get::<_, i32>(5)? != 0,
                    },
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (cid, sg) in sg_rows {
            by_community.entry(cid).or_default().push(sg);
        }

        for comm in &mut communities {
            if let Some(sgs) = by_community.remove(&comm.jid) {
                comm.subgroups = sgs;
            }
        }
        Ok(communities)
    }

    pub fn clear_all(&self) -> Result<()> {
        self.conn.execute_batch(
            "
            DELETE FROM community_subgroups;
            DELETE FROM communities;
            DELETE FROM channel_posts;
            DELETE FROM channels;
            DELETE FROM status_updates;
            DELETE FROM call_logs;
            DELETE FROM message_extras;
            DELETE FROM poll_votes;
            DELETE FROM polls;
            DELETE FROM message_reactions;
            DELETE FROM message_media;
            DELETE FROM message_receipts;
            DELETE FROM group_participants;
            DELETE FROM group_info;
            DELETE FROM messages;
            DELETE FROM chats;
            DELETE FROM contacts;
            DELETE FROM avatars;
            DELETE FROM app_meta;
            ",
        )?;
        self.invalidate_contact_directory();
        Ok(())
    }
}

fn merge_opt_ts(a: Option<i64>, b: Option<i64>) -> Option<i64> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.min(y)),
        (Some(x), None) => Some(x),
        (None, Some(y)) => Some(y),
        (None, None) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_msg(id: &str, chat: &str, body: &str, ts: i64, from_me: bool) -> ChatMessage {
        ChatMessage {
            id: id.into(),
            chat_jid: chat.into(),
            sender: if from_me { "me".into() } else { chat.into() },
            sender_name: if from_me { "Você".into() } else { "Alice".into() },
            body: body.into(),
            timestamp: ts,
            from_me,
            status: MessageReceiptStatus::Sent,
            is_forwarded: false,
            is_deleted: false,
            is_edited: false,
            edited_at: None,
            quoted_id: None,
            quoted_sender: None,
            quoted_body: None,
            media: None,
            reactions: Vec::new(),
            is_starred: false,
            is_pinned: false,
            is_view_once: false,
            poll: None,
            contact_card: None,
            location: None,
        }
    }

    #[test]
    fn upserts_and_orders_chats_by_pinned_then_timestamp_desc() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;

        storage.upsert_chat(&Chat {
            jid: "1@s.whatsapp.net".into(),
            name: "Alice".into(),
            phone_number: None,
            avatar_path: None,
            last_message: "Oi".into(),
            last_sender_name: None,
            last_from_me: false,
            last_message_status: MessageReceiptStatus::Sent,
            last_timestamp: 100,
            unread_count: 1,
            is_group: false,
            is_pinned: true,
            is_muted: false,
            is_favorite: false,
            is_archived: false,
            pinned_message_id: None,
            has_unviewed_status: false,
            is_blocked: false,
        })?;
        storage.upsert_chat(&Chat {
            jid: "2@s.whatsapp.net".into(),
            name: "Bob".into(),
            phone_number: None,
            avatar_path: None,
            last_message: "Tudo bem?".into(),
            last_sender_name: None,
            last_from_me: false,
            last_message_status: MessageReceiptStatus::Sent,
            last_timestamp: 200,
            unread_count: 2,
            is_group: false,
            is_pinned: false,
            is_muted: false,
            is_favorite: false,
            is_archived: false,
            pinned_message_id: None,
            has_unviewed_status: false,
            is_blocked: false,
        })?;

        let chats = storage.load_chats()?;
        assert_eq!(chats.len(), 2);
        // Pinned Alice deve aparecer acima de Bob mesmo com timestamp menor
        assert_eq!(chats[0].jid, "1@s.whatsapp.net");
        assert_eq!(chats[1].jid, "2@s.whatsapp.net");
        Ok(())
    }

    #[test]
    fn inserts_and_loads_messages_in_chronological_order() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;

        let m2 = sample_msg("m2", "1@s.whatsapp.net", "Segunda", 20, false);
        let m1 = sample_msg("m1", "1@s.whatsapp.net", "Primeira", 10, true);

        storage.insert_message(&m2)?;
        storage.insert_message(&m1)?;
        storage.insert_message(&m1)?;

        let msgs = storage.load_messages("1@s.whatsapp.net", 50)?;
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0].body, "Primeira");
        assert_eq!(msgs[1].body, "Segunda");
        Ok(())
    }

    #[test]
    fn marks_chat_as_read_and_clears_all() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;
        storage.upsert_chat_on_message("1@s.whatsapp.net", Some("Alice"), "Oi", 10, true, false)?;
        storage.upsert_chat_on_message("1@s.whatsapp.net", None, "Cadê você?", 20, true, false)?;

        let chats = storage.load_chats()?;
        assert_eq!(chats[0].unread_count, 2);
        assert_eq!(chats[0].name, "Alice");

        storage.mark_chat_read("1@s.whatsapp.net")?;
        let chats = storage.load_chats()?;
        assert_eq!(chats[0].unread_count, 0);

        storage.clear_all()?;
        assert!(storage.load_chats()?.is_empty());
        Ok(())
    }

    #[test]
    fn contact_priority_and_lid_resolution() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;

        storage.upsert_chat_on_message("108203144659156@lid", None, "Oi", 100, false, false)?;
        storage.upsert_contact(
            "108203144659156@lid",
            None,
            None,
            Some("Joaozinho"),
            Some("5511999998888"),
            Some("108203144659156"),
        )?;
        storage.resolve_and_refresh_all_chat_names()?;
        let chats = storage.load_chats()?;
        assert_eq!(chats[0].name, "Joaozinho");
        assert_eq!(chats[0].phone_number.as_deref(), Some("5511999998888"));

        storage.upsert_contact(
            "5511999998888@s.whatsapp.net",
            Some("João da Silva"),
            Some("João"),
            None,
            Some("5511999998888"),
            None,
        )?;
        storage.resolve_and_refresh_all_chat_names()?;
        let chats = storage.load_chats()?;
        assert_eq!(chats[0].name, "João da Silva");

        storage.upsert_chat_on_message(
            "108203144659156@lid",
            Some("108203144659156"),
            "Nova",
            200,
            true,
            false,
        )?;
        let chats = storage.load_chats()?;
        assert_eq!(chats[0].name, "João da Silva");
        Ok(())
    }

    #[test]
    fn backfills_push_names_from_existing_messages() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;
        storage.upsert_chat_on_message("999999@lid", None, "E aí", 50, false, false)?;
        let mut msg = sample_msg("m1", "999999@lid", "E aí", 50, false);
        msg.sender_name = "Carlos".into();
        storage.insert_message(&msg)?;

        let count = storage.backfill_push_names_from_messages()?;
        assert!(count >= 1);
        storage.resolve_and_refresh_all_chat_names()?;

        let chats = storage.load_chats()?;
        assert_eq!(chats[0].name, "Carlos");
        Ok(())
    }

    #[test]
    fn deletes_for_me_and_marks_revoked() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;
        storage.upsert_chat_on_message("1@s.whatsapp.net", Some("Alice"), "M2", 20, false, false)?;
        storage.insert_message(&sample_msg("m1", "1@s.whatsapp.net", "M1", 10, true))?;
        storage.insert_message(&sample_msg("m2", "1@s.whatsapp.net", "M2", 20, true))?;

        storage.delete_messages_for_me("1@s.whatsapp.net", &["m2".into()])?;
        let msgs = storage.load_messages("1@s.whatsapp.net", 50)?;
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].id, "m1");
        assert_eq!(storage.load_chats()?[0].last_message, "M1");

        assert!(storage.mark_message_revoked("1@s.whatsapp.net", "m1", true)?);
        let msgs = storage.load_messages("1@s.whatsapp.net", 50)?;
        assert!(msgs[0].is_deleted);
        assert_eq!(
            storage.load_chats()?[0].last_message,
            "Você apagou esta mensagem"
        );
        Ok(())
    }

    #[test]
    fn fills_empty_preview_without_overwriting_non_empty() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;
        storage.upsert_chat(&Chat {
            jid: "120363@g.us".into(),
            name: "Grupo".into(),
            phone_number: None,
            avatar_path: None,
            last_message: String::new(),
            last_sender_name: None,
            last_from_me: false,
            last_message_status: MessageReceiptStatus::Sent,
            last_timestamp: 200,
            unread_count: 3,
            is_group: true,
            is_pinned: false,
            is_muted: false,
            is_favorite: false,
            is_archived: false,
            pinned_message_id: None,
            has_unviewed_status: false,
            is_blocked: false,
        })?;
        storage.upsert_chat(&Chat {
            jid: "120363@g.us".into(),
            name: "Grupo".into(),
            phone_number: None,
            avatar_path: None,
            last_message: "Mensagem real".into(),
            last_sender_name: None,
            last_from_me: false,
            last_message_status: MessageReceiptStatus::Sent,
            last_timestamp: 150,
            unread_count: 3,
            is_group: true,
            is_pinned: false,
            is_muted: false,
            is_favorite: false,
            is_archived: false,
            pinned_message_id: None,
            has_unviewed_status: false,
            is_blocked: false,
        })?;
        let chats = storage.load_chats()?;
        assert_eq!(chats[0].last_message, "Mensagem real");
        assert_eq!(chats[0].last_timestamp, 200);

        storage.upsert_chat(&Chat {
            jid: "120363@g.us".into(),
            name: "Grupo".into(),
            phone_number: None,
            avatar_path: None,
            last_message: String::new(),
            last_sender_name: None,
            last_from_me: false,
            last_message_status: MessageReceiptStatus::Sent,
            last_timestamp: 250,
            unread_count: 4,
            is_group: true,
            is_pinned: false,
            is_muted: false,
            is_favorite: false,
            is_archived: false,
            pinned_message_id: None,
            has_unviewed_status: false,
            is_blocked: false,
        })?;
        assert_eq!(storage.load_chats()?[0].last_message, "Mensagem real");
        Ok(())
    }

    #[test]
    fn backfills_missing_previews_from_messages() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;
        storage.upsert_chat(&Chat {
            jid: "120363@g.us".into(),
            name: "Kizai".into(),
            phone_number: None,
            avatar_path: None,
            last_message: String::new(),
            last_sender_name: None,
            last_from_me: false,
            last_message_status: MessageReceiptStatus::Sent,
            last_timestamp: 500,
            unread_count: 39,
            is_group: true,
            is_pinned: false,
            is_muted: false,
            is_favorite: false,
            is_archived: false,
            pinned_message_id: None,
            has_unviewed_status: false,
            is_blocked: false,
        })?;
        storage.insert_message(&sample_msg("m1", "120363@g.us", "Novidade!", 400, false))?;
        assert_eq!(storage.backfill_missing_previews()?, 1);
        assert_eq!(storage.load_chats()?[0].last_message, "Novidade!");
        Ok(())
    }

    #[test]
    fn saved_name_overrides_push_name_and_resolves_mentions_and_group_preview() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;
        storage.upsert_chat_on_message(
            "120363000@g.us",
            Some("quilombo do juvas"),
            "mostra @103736580043004",
            100,
            false,
            true,
        )?;
        // Mensagem salva inicialmente com push_name "Brenno"
        storage.insert_message(&ChatMessage {
            id: "m1".into(),
            chat_jid: "120363000@g.us".into(),
            sender: "103736580043004@lid".into(),
            sender_name: "Brenno".into(),
            body: "mostra @103736580043004".into(),
            timestamp: 100,
            from_me: false,
            status: MessageReceiptStatus::Delivered,
            is_forwarded: false,
            is_deleted: false,
            is_edited: false,
            edited_at: None,
            quoted_id: None,
            quoted_sender: Some("103736580043004@lid".into()),
            quoted_body: Some("olha @103736580043004".into()),
            media: None,
            reactions: Vec::new(),
            is_starred: false,
            is_pinned: false,
            is_view_once: false,
            poll: None,
            contact_card: None,
            location: None,
        })?;
        // Mapeamento LID -> telefone (12 dígitos) e agenda salva com 13 dígitos (BR 9º dígito)
        storage.upsert_contact(
            "103736580043004@lid",
            None,
            None,
            Some("Brenno"),
            Some("558199990000"),
            Some("103736580043004"),
        )?;
        storage.upsert_contact(
            "5581999990000@s.whatsapp.net",
            Some("Brenno Salvo"),
            Some("Brenno"),
            None,
            Some("5581999990000"),
            None,
        )?;

        let msgs = storage.load_messages("120363000@g.us", 50)?;
        assert_eq!(msgs[0].sender_name, "Brenno Salvo");
        assert_eq!(msgs[0].quoted_sender.as_deref(), Some("Brenno Salvo"));
        assert_eq!(msgs[0].body, "mostra @Brenno Salvo");
        assert_eq!(msgs[0].quoted_body.as_deref(), Some("olha @Brenno Salvo"));

        let chats = storage.load_chats()?;
        assert_eq!(chats[0].last_sender_name.as_deref(), Some("Brenno Salvo"));
        assert_eq!(chats[0].last_message, "mostra @Brenno Salvo");
        Ok(())
    }

    #[test]
    fn records_and_resolves_message_receipts() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;
        storage.upsert_chat_on_message("120363@g.us", Some("Time"), "Oi", 100, false, true)?;
        storage.upsert_group_participant_count("120363@g.us", 2)?;
        storage.insert_message(&sample_msg("out1", "120363@g.us", "Oi", 100, true))?;
        storage.upsert_contact(
            "103736580043004@lid",
            Some("Mestre Chimpa"),
            None,
            Some("Brenno"),
            Some("5581999990000"),
            Some("103736580043004"),
        )?;

        let r1 = storage.record_message_receipt(
            "120363@g.us",
            "out1",
            "103736580043004:28@lid",
            MessageReceiptStatus::Delivered,
            110,
        )?;
        assert_eq!(r1, Some(("120363@g.us".to_string(), MessageReceiptStatus::Delivered)));

        let r2 = storage.record_message_receipt(
            "120363@g.us",
            "out1",
            "5581999990000@s.whatsapp.net",
            MessageReceiptStatus::Read,
            125,
        )?;
        assert_eq!(r2, Some(("120363@g.us".to_string(), MessageReceiptStatus::Read)));

        // Status não deve regredir ao receber Delivered depois de Read
        let r3 = storage.record_message_receipt(
            "120363@g.us",
            "out1",
            "103736580043004@lid",
            MessageReceiptStatus::Delivered,
            105,
        )?;
        assert_eq!(r3, Some(("120363@g.us".to_string(), MessageReceiptStatus::Read)));

        let msgs = storage.load_messages("120363@g.us", 10)?;
        assert_eq!(msgs[0].status, MessageReceiptStatus::Read);

        let receipts = storage.load_message_receipts("out1")?;
        assert_eq!(receipts.len(), 1);
        assert_eq!(receipts[0].display_name, "Mestre Chimpa");
        assert_eq!(receipts[0].delivered_at, Some(105));
        assert_eq!(receipts[0].read_at, Some(125));
        Ok(())
    }

    #[test]
    fn group_message_turns_blue_only_when_all_other_members_read() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;
        let gid = "120363999@g.us";
        storage.upsert_chat_on_message(gid, Some("Pelada"), "to no legends", 100, false, true)?;
        // Grupo com 4 pessoas (você + Alice, Bob, Carol)
        storage.upsert_group_participant_count(gid, 4)?;
        storage.insert_message(&sample_msg("g1", gid, "to no legends", 100, true))?;

        // 1 pessoa recebeu -> Entregue (2 riscos cinza)
        let r = storage.record_message_receipt(
            gid,
            "g1",
            "5511000000001@s.whatsapp.net",
            MessageReceiptStatus::Delivered,
            101,
        )?;
        assert_eq!(r, Some((gid.to_string(), MessageReceiptStatus::Delivered)));

        // Alice leu (1 de 3) -> continua Entregue (cinza)
        let r = storage.record_message_receipt(
            gid,
            "g1",
            "5511000000001@s.whatsapp.net",
            MessageReceiptStatus::Read,
            105,
        )?;
        assert_eq!(r, Some((gid.to_string(), MessageReceiptStatus::Delivered)));

        // Bob leu (2 de 3) -> continua Entregue (cinza)
        let r = storage.record_message_receipt(
            gid,
            "g1",
            "5511000000002@s.whatsapp.net",
            MessageReceiptStatus::Read,
            108,
        )?;
        assert_eq!(r, Some((gid.to_string(), MessageReceiptStatus::Delivered)));

        // Carol leu (3 de 3) -> TODOS leram -> Visualizada (azul)!
        let r = storage.record_message_receipt(
            gid,
            "g1",
            "5511000000003@s.whatsapp.net",
            MessageReceiptStatus::Read,
            112,
        )?;
        assert_eq!(r, Some((gid.to_string(), MessageReceiptStatus::Read)));

        // Se o grupo ainda não tem tamanho conhecido, não fica azul prematuramente
        let gid_unknown = "120363888@g.us";
        storage.upsert_chat_on_message(gid_unknown, Some("Novo"), "oi", 200, false, true)?;
        storage.insert_message(&sample_msg("g2", gid_unknown, "oi", 200, true))?;
        let r = storage.record_message_receipt(
            gid_unknown,
            "g2",
            "5511000000001@s.whatsapp.net",
            MessageReceiptStatus::Read,
            205,
        )?;
        assert_eq!(r, Some((gid_unknown.to_string(), MessageReceiptStatus::Delivered)));
        Ok(())
    }

    #[test]
    fn loads_contact_profile_and_group_info_with_shared_items() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;
        let gid = "120363000@g.us";
        storage.upsert_chat_on_message(gid, Some("Quilombo"), "doc", 300, false, true)?;
        storage.upsert_contact(
            "103736580043004@lid",
            Some("Mestre Chimpa"),
            None,
            None,
            Some("5581999990000"),
            Some("103736580043004"),
        )?;
        storage.update_contact_about("103736580043004@lid", "Disponível")?;
        storage.save_group_metadata(
            gid,
            Some("Grupo dos amigos"),
            Some(1_700_000_000),
            &[(
                "103736580043004@lid".into(),
                Some("5581999990000".into()),
                Some("103736580043004".into()),
                true,
                false,
            )],
        )?;
        storage.insert_message(&ChatMessage {
            id: "m_img".into(),
            chat_jid: gid.into(),
            sender: "103736580043004@lid".into(),
            sender_name: "Brenno".into(),
            body: "[Imagem] foto legal".into(),
            timestamp: 100,
            from_me: false,
            status: MessageReceiptStatus::Delivered,
            is_forwarded: false,
            is_deleted: false,
            is_edited: false,
            edited_at: None,
            quoted_id: None,
            quoted_sender: None,
            quoted_body: None,
            media: None,
            reactions: Vec::new(),
            is_starred: false,
            is_pinned: false,
            is_view_once: false,
            poll: None,
            contact_card: None,
            location: None,
        })?;
        storage.insert_message(&ChatMessage {
            id: "m_link".into(),
            chat_jid: gid.into(),
            sender: "103736580043004@lid".into(),
            sender_name: "Brenno".into(),
            body: "confere https://example.com/abc".into(),
            timestamp: 200,
            from_me: false,
            status: MessageReceiptStatus::Delivered,
            is_forwarded: false,
            is_deleted: false,
            is_edited: false,
            edited_at: None,
            quoted_id: None,
            quoted_sender: None,
            quoted_body: None,
            media: None,
            reactions: Vec::new(),
            is_starred: false,
            is_pinned: false,
            is_view_once: false,
            poll: None,
            contact_card: None,
            location: None,
        })?;
        storage.insert_message(&ChatMessage {
            id: "m_doc".into(),
            chat_jid: gid.into(),
            sender: "103736580043004@lid".into(),
            sender_name: "Brenno".into(),
            body: "[Documento] relatorio.pdf".into(),
            timestamp: 300,
            from_me: false,
            status: MessageReceiptStatus::Delivered,
            is_forwarded: false,
            is_deleted: false,
            is_edited: false,
            edited_at: None,
            quoted_id: None,
            quoted_sender: None,
            quoted_body: None,
            media: None,
            reactions: Vec::new(),
            is_starred: false,
            is_pinned: false,
            is_view_once: false,
            poll: None,
            contact_card: None,
            location: None,
        })?;

        let group = storage.load_group_info(gid)?;
        assert_eq!(group.name, "Quilombo");
        assert_eq!(group.description.as_deref(), Some("Grupo dos amigos"));
        assert_eq!(group.participants.len(), 1);
        assert_eq!(group.participants[0].display_name, "Mestre Chimpa");
        assert!(group.participants[0].is_admin);
        assert_eq!(group.shared.media.len(), 1);
        assert_eq!(group.shared.links.len(), 1);
        assert_eq!(group.shared.documents.len(), 1);

        let profile = storage.load_contact_profile("103736580043004@lid", Some(gid))?;
        assert_eq!(profile.display_name, "Mestre Chimpa");
        assert_eq!(profile.about.as_deref(), Some("Disponível"));
        assert_eq!(profile.phone_number.as_deref(), Some("+55 81 99999-0000"));
        assert_eq!(profile.shared.media.len(), 1);
        assert_eq!(profile.shared.links.len(), 1);
        assert_eq!(profile.shared.documents.len(), 1);
        assert_eq!(profile.common_groups.len(), 1);
        Ok(())
    }

    #[test]
    fn ignores_zero_ts_receipts_and_repairs_historical_statuses() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;
        let dm = "5511999990001@s.whatsapp.net";
        storage.upsert_chat_on_message(dm, Some("Contato"), "msg", 500, false, false)?;

        // Mensagens antigas no DM (status=1 por padrão da migração)
        storage.insert_message(&sample_msg("m1", dm, "Oi", 100, true))?;
        storage.insert_message(&sample_msg("m2", dm, "Tudo bem?", 200, true))?;
        storage.insert_message(&sample_msg("m3", dm, "Sim e vc?", 250, false))?;
        storage.insert_message(&sample_msg("m4", dm, "Bora jogar", 300, true))?;
        // Timestamp 0 não deve criar recibo vazio nem virar Played
        let res_zero = storage.record_message_receipt(
            dm,
            "m4",
            dm,
            MessageReceiptStatus::Played,
            0,
        )?;
        assert_eq!(res_zero, Some((dm.to_string(), MessageReceiptStatus::Sent)));
        assert!(storage.load_message_receipts("m4")?.is_empty());

        // Simula caso antigo corrompido: recibo vazio + status=4 indevido em m4 e recibo real read em m1
        storage.record_message_receipt(dm, "m1", dm, MessageReceiptStatus::Read, 150)?;
        storage.conn.execute(
            "INSERT INTO message_receipts (message_id, chat_jid, recipient_jid, delivered_at, read_at, played_at) VALUES ('m4', ?1, ?2, 310, NULL, NULL)",
            params![dm, dm],
        )?;
        storage.conn.execute("UPDATE messages SET status = 4 WHERE id = 'm4'", [])?;
        storage.conn.execute("UPDATE messages SET status = 4 WHERE id = 'm1'", [])?;
        // Mensagem mais recente ainda não entregue/lida
        storage.insert_message(&sample_msg("m5", dm, "Ei?", 500, true))?;

        let _ = storage.repair_and_backfill_receipt_statuses()?;
        let msgs = storage.load_messages(dm, 10)?;
        let by_id: HashMap<_, _> = msgs.into_iter().map(|m| (m.id, m.status)).collect();

        // m1 tem recibo real read_at -> Read (3), não Played (4)
        assert_eq!(by_id["m1"], MessageReceiptStatus::Read);
        // m2 foi respondida por m3 -> Delivered (2)
        assert_eq!(by_id["m2"], MessageReceiptStatus::Delivered);
        // m4 só tinha delivered_at -> corrigida de 4 para Delivered (2)
        assert_eq!(by_id["m4"], MessageReceiptStatus::Delivered);
        // m5 não teve entrega nem resposta -> continua Sent (1)
        assert_eq!(by_id["m5"], MessageReceiptStatus::Sent);

        // Idempotente na segunda chamada
        assert_eq!(storage.repair_and_backfill_receipt_statuses()?, 0);
        Ok(())
    }

    #[test]
    fn message_media_crud_hydration_and_recovery_queries() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;
        let chat = "5511999990001@s.whatsapp.net";
        storage.upsert_chat_on_message(chat, Some("Alice"), "[Imagem] foto", 400, false, false)?;

        // Create temporary local media and thumb files for Ready verification
        let tmp_dir = std::env::temp_dir().join(format!(
            "wa_rustlevin_media_test_{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&tmp_dir)?;
        let img_file = tmp_dir.join("m_ready.jpg");
        let thumb_file = tmp_dir.join("m_ready_thumb.jpg");
        std::fs::write(&img_file, b"fake-jpeg")?;
        std::fs::write(&thumb_file, b"fake-thumb")?;
        let img_path = img_file.to_string_lossy().to_string();
        let thumb_path = thumb_file.to_string_lossy().to_string();

        // 1. Message with no media row -> synthesized NeedsPhoneSync
        storage.insert_message_with_proto(
            &sample_msg("m_missing", chat, "[Imagem] antiga", 100, false),
            Some(b"raw-img-1"),
        )?;
        // 2. Non-media message with raw_proto -> must NOT show up in list_raw_protos_missing_media
        storage.insert_message_with_proto(
            &sample_msg("m_text", chat, "oi texto", 150, false),
            Some(b"raw-text"),
        )?;
        // 3. Video with crypto present, not downloaded -> NotDownloaded
        storage.insert_message_with_proto(
            &sample_msg("m_vid", chat, "[Vídeo] clipe", 200, false),
            Some(b"raw-vid"),
        )?;
        storage.upsert_message_media(&StoredMediaRecord {
            chat_jid: chat.into(),
            message_id: "m_vid".into(),
            kind: ChatMediaKind::Video,
            mimetype: "video/mp4".into(),
            direct_path: Some("/v/t62/abc".into()),
            media_key: Some(vec![1, 2, 3, 4]),
            file_sha256: Some(vec![5, 6]),
            file_enc_sha256: Some(vec![7, 8]),
            file_length: Some(1024 * 1024),
            width: Some(1280),
            height: Some(720),
            duration_secs: Some(14),
            is_animated: false,
            is_gif: false,
            caption: Some("clipe".into()),
            thumb_path: Some(thumb_path.clone()),
            local_path: None,
            download_error: None,
            file_name: None,
            waveform: None,
        })?;
        // 4. Sticker missing direct_path/media_key -> NeedsPhoneSync
        storage.insert_message_with_proto(
            &sample_msg("m_stk", chat, "[Figurinha]", 300, true),
            Some(b"raw-stk"),
        )?;
        storage.upsert_message_media(&StoredMediaRecord {
            chat_jid: chat.into(),
            message_id: "m_stk".into(),
            kind: ChatMediaKind::Sticker,
            mimetype: "image/webp".into(),
            direct_path: None,
            media_key: None,
            file_sha256: None,
            file_enc_sha256: None,
            file_length: Some(2048),
            width: Some(512),
            height: Some(512),
            duration_secs: None,
            is_animated: true,
            is_gif: false,
            caption: None,
            thumb_path: None,
            local_path: None,
            download_error: None,
            file_name: None,
            waveform: None,
        })?;
        // 5. Image with existing local file -> Ready
        storage.insert_message(&sample_msg("m_ready", chat, "[Imagem] pronta", 400, false))?;
        storage.upsert_message_media(&StoredMediaRecord {
            chat_jid: chat.into(),
            message_id: "m_ready".into(),
            kind: ChatMediaKind::Image,
            mimetype: "image/jpeg".into(),
            direct_path: Some("/v/t62/ready".into()),
            media_key: Some(vec![9, 9]),
            file_sha256: None,
            file_enc_sha256: None,
            file_length: Some(4096),
            width: Some(800),
            height: Some(600),
            duration_secs: None,
            is_animated: false,
            is_gif: false,
            caption: Some("pronta".into()),
            thumb_path: Some(thumb_path.clone()),
            local_path: Some(img_path.clone()),
            download_error: Some("stale error".into()),
            file_name: None,
            waveform: None,
        })?;

        // Check recovery queries
        let missing = storage.list_raw_protos_missing_media(10)?;
        assert_eq!(missing.len(), 1);
        assert_eq!(missing[0].0, chat);
        assert_eq!(missing[0].1, "m_missing");
        assert_eq!(missing[0].2, b"raw-img-1".to_vec());

        assert_eq!(
            storage.get_oldest_message_key(chat)?,
            Some(("m_missing".into(), false, 100))
        );
        assert_eq!(
            storage.get_message_for_pdo(chat, "m_stk")?,
            Some(("me".into(), true, 300))
        );
        assert_eq!(storage.get_message_for_pdo(chat, "nope")?, None);

        // Check crypto lookup & to_media_info
        let crypto = storage.get_message_media_crypto(chat, "m_vid")?.unwrap();
        assert_eq!(crypto.duration_secs, Some(14));
        assert_eq!(
            crypto.to_media_info(MediaDownloadState::NotDownloaded).download_state,
            MediaDownloadState::NotDownloaded
        );

        // Check load_messages hydration
        let msgs = storage.load_messages(chat, 10)?;
        let by_id: HashMap<_, _> = msgs.into_iter().map(|m| (m.id.clone(), m)).collect();

        let missing_media = by_id["m_missing"].media.as_ref().unwrap();
        assert_eq!(missing_media.kind, ChatMediaKind::Image);
        assert_eq!(missing_media.download_state, MediaDownloadState::NeedsPhoneSync);
        assert!(missing_media.mimetype.is_empty());
        assert!(missing_media.local_path.is_none());

        assert!(by_id["m_text"].media.is_none());

        let vid_media = by_id["m_vid"].media.as_ref().unwrap();
        assert_eq!(vid_media.download_state, MediaDownloadState::NotDownloaded);
        assert_eq!(vid_media.duration_secs, Some(14));
        assert_eq!(vid_media.thumb_path.as_deref(), Some(thumb_path.as_str()));

        let stk_media = by_id["m_stk"].media.as_ref().unwrap();
        assert_eq!(stk_media.download_state, MediaDownloadState::NeedsPhoneSync);
        assert!(stk_media.is_animated);

        let ready_media = by_id["m_ready"].media.as_ref().unwrap();
        assert_eq!(ready_media.download_state, MediaDownloadState::Ready);
        assert_eq!(ready_media.local_path.as_deref(), Some(img_path.as_str()));

        // Test error / direct_path / local_path updates
        storage.update_message_media_error(chat, "m_vid", Some("timeout"))?;
        let msgs_err = storage.load_messages(chat, 10)?;
        let vid_err = msgs_err.iter().find(|m| m.id == "m_vid").unwrap().media.as_ref().unwrap();
        assert_eq!(vid_err.download_state, MediaDownloadState::Failed("timeout".into()));

        storage.update_message_media_direct_path(chat, "m_vid", "/v/t62/new")?;
        let crypto_new = storage.get_message_media_crypto(chat, "m_vid")?.unwrap();
        assert_eq!(crypto_new.direct_path.as_deref(), Some("/v/t62/new"));

        storage.update_message_media_local_path(chat, "m_vid", &img_path, None)?;
        let msgs_ok = storage.load_messages(chat, 10)?;
        let vid_ok = msgs_ok.iter().find(|m| m.id == "m_vid").unwrap().media.as_ref().unwrap();
        assert_eq!(vid_ok.download_state, MediaDownloadState::Ready);

        // Verify shared items carry thumb_path, local_path, duration_secs
        let profile = storage.load_contact_profile(chat, None)?;
        let vid_shared = profile.shared.media.iter().find(|s| s.message_id == "m_vid").unwrap();
        assert_eq!(vid_shared.duration_secs, Some(14));
        assert_eq!(vid_shared.thumb_path.as_deref(), Some(thumb_path.as_str()));
        assert_eq!(vid_shared.local_path.as_deref(), Some(img_path.as_str()));

        // Cleanup temp dir
        let _ = std::fs::remove_dir_all(&tmp_dir);
        Ok(())
    }

    #[test]
    fn reactions_upsert_toggle_remove_and_hydrate() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;
        let chat = "5511999990001@s.whatsapp.net";
        let my_jid = "5511888880000@s.whatsapp.net";
        let my_device_jid = "5511888880000:12@s.whatsapp.net";
        let other = "5511777770000@s.whatsapp.net";
        storage.set_my_jids(&[my_device_jid.into(), "1234567890@lid".into()])?;
        assert_eq!(
            storage.get_my_jids(),
            vec![my_jid.to_string(), "1234567890@lid".to_string()]
        );

        storage.upsert_chat_on_message(chat, Some("Alice"), "oi", 100, false, false)?;
        storage.upsert_contact(other, Some("Carlos"), None, None, None, None)?;
        storage.insert_message(&sample_msg("m1", chat, "oi", 100, false))?;
        storage.insert_message(&sample_msg("m2", chat, "tudo bem", 110, true))?;

        // Multiple users react with same emoji (one with device suffix matching my_jid)
        storage.upsert_message_reaction(chat, "m1", "5511888880000:5@s.whatsapp.net", "👍", 200)?;
        storage.upsert_message_reaction(chat, "m1", other, "👍", 210)?;
        storage.upsert_message_reaction(chat, "m2", other, "❤️", 220)?;

        let r1 = storage.load_reactions_for_message(chat, "m1", &storage.get_my_jids())?;
        assert_eq!(r1.len(), 1);
        assert_eq!(r1[0].emoji, "👍");
        assert_eq!(r1[0].count, 2);
        assert!(r1[0].reacted_by_me);
        assert_eq!(r1[0].senders, vec!["Carlos".to_string(), "Você".to_string()]);

        // Change my reaction emoji (upsert replaces existing row for same sender)
        storage.upsert_message_reaction(chat, "m1", my_jid, "🔥", 230)?;
        let by_msg = storage.load_reactions_for_chat(chat, &storage.get_my_jids())?;
        assert_eq!(by_msg["m1"].len(), 2);
        assert_eq!(by_msg["m2"].len(), 1);

        // Remove my reaction with empty string
        storage.upsert_message_reaction(chat, "m1", my_jid, "   ", 240)?;
        let msgs = storage.load_messages(chat, 10)?;
        let m1 = msgs.iter().find(|m| m.id == "m1").unwrap();
        assert_eq!(m1.reactions.len(), 1);
        assert_eq!(m1.reactions[0].emoji, "👍");
        assert_eq!(m1.reactions[0].count, 1);
        assert!(!m1.reactions[0].reacted_by_me);

        // clear_all removes reactions
        storage.clear_all()?;
        assert!(
            storage
                .load_reactions_for_message(chat, "m1", &[])?
                .is_empty()
        );
        Ok(())
    }

    #[test]
    fn edits_update_message_and_latest_chat_preview() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;
        let chat = "5511999990001@s.whatsapp.net";
        storage.upsert_chat_on_message(chat, Some("Alice"), "segunda", 200, false, false)?;
        storage.insert_message(&sample_msg("m1", chat, "primeira", 100, true))?;
        storage.insert_message(&sample_msg("m2", chat, "segunda", 200, true))?;

        // Editing older message does not overwrite chats.last_message
        assert!(storage.update_message_edited(chat, "m1", "primeira editada", 250)?);
        let chats = storage.load_chats()?;
        assert_eq!(chats[0].last_message, "segunda");

        // Editing latest message updates chats.last_message
        assert!(storage.update_message_edited(chat, "m2", "segunda editada", 300)?);
        let chats = storage.load_chats()?;
        assert_eq!(chats[0].last_message, "segunda editada");

        let msgs = storage.load_messages(chat, 10)?;
        let m1 = msgs.iter().find(|m| m.id == "m1").unwrap();
        let m2 = msgs.iter().find(|m| m.id == "m2").unwrap();
        assert!(m1.is_edited);
        assert_eq!(m1.edited_at, Some(250));
        assert_eq!(m1.body, "primeira editada");
        assert!(m2.is_edited);
        assert_eq!(m2.edited_at, Some(300));
        assert_eq!(m2.body, "segunda editada");

        // Non-existent message returns false
        assert!(!storage.update_message_edited(chat, "nope", "x", 310)?);
        Ok(())
    }

    #[test]
    fn audio_document_metadata_backfill_unread_keys_and_shared_filter() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;
        let chat = "5511999990002@s.whatsapp.net";
        storage.upsert_chat_on_message(chat, Some("Bob"), "[Documento] relatorio.pdf", 500, true, false)?;

        // Audio & Document without message_media row appear in backfill query and synthesize NeedsPhoneSync
        storage.insert_message_with_proto(
            &sample_msg("m_aud_miss", chat, "[Áudio]", 100, false),
            Some(b"raw-aud"),
        )?;
        storage.insert_message_with_proto(
            &sample_msg("m_doc_miss", chat, "[Documento] antigo.pdf", 110, false),
            Some(b"raw-doc"),
        )?;
        let missing = storage.list_raw_protos_missing_media(10)?;
        let missing_ids: Vec<&str> = missing.iter().map(|(_, id, _)| id.as_str()).collect();
        assert!(missing_ids.contains(&"m_aud_miss"));
        assert!(missing_ids.contains(&"m_doc_miss"));
        assert_eq!(
            storage.get_raw_proto(chat, "m_aud_miss")?,
            Some(b"raw-aud".to_vec())
        );
        assert_eq!(storage.get_raw_proto(chat, "nope")?, None);

        // Rich audio, document, sticker, and image
        storage.insert_message(&sample_msg("m_aud", chat, "[Áudio]", 200, false))?;
        let wave = vec![0u8, 25, 50, 75, 100];
        storage.upsert_message_media(&StoredMediaRecord {
            chat_jid: chat.into(),
            message_id: "m_aud".into(),
            kind: ChatMediaKind::Audio,
            mimetype: "audio/ogg; codecs=opus".into(),
            direct_path: Some("/v/t62/aud".into()),
            media_key: Some(vec![1, 2, 3]),
            file_sha256: None,
            file_enc_sha256: None,
            file_length: Some(12345),
            width: None,
            height: None,
            duration_secs: Some(9),
            is_animated: false,
            is_gif: false,
            caption: None,
            thumb_path: None,
            local_path: None,
            download_error: None,
            file_name: None,
            waveform: Some(wave.clone()),
        })?;
        storage.insert_message(&sample_msg("m_doc", chat, "[Documento] contrato.pdf", 300, false))?;
        storage.upsert_message_media(&StoredMediaRecord {
            chat_jid: chat.into(),
            message_id: "m_doc".into(),
            kind: ChatMediaKind::Document,
            mimetype: "application/pdf".into(),
            direct_path: Some("/v/t62/doc".into()),
            media_key: Some(vec![4, 5, 6]),
            file_sha256: None,
            file_enc_sha256: None,
            file_length: Some(98_765),
            width: None,
            height: None,
            duration_secs: None,
            is_animated: false,
            is_gif: false,
            caption: None,
            thumb_path: None,
            local_path: None,
            download_error: None,
            file_name: Some("contrato.pdf".into()),
            waveform: None,
        })?;
        storage.insert_message(&sample_msg("m_stk", chat, "[Figurinha]", 350, false))?;
        storage.insert_message(&sample_msg("m_img", chat, "[Imagem] foto", 400, true))?;

        let msgs = storage.load_messages(chat, 20)?;
        let by_id: HashMap<_, _> = msgs.iter().map(|m| (m.id.as_str(), m)).collect();
        assert_eq!(
            by_id["m_aud_miss"].media.as_ref().unwrap().download_state,
            MediaDownloadState::NeedsPhoneSync
        );
        assert_eq!(
            by_id["m_doc_miss"].media.as_ref().unwrap().download_state,
            MediaDownloadState::NeedsPhoneSync
        );
        assert_eq!(
            by_id["m_aud"].media.as_ref().unwrap().waveform.as_deref(),
            Some(wave.as_slice())
        );
        assert_eq!(
            by_id["m_doc"].media.as_ref().unwrap().file_name.as_deref(),
            Some("contrato.pdf")
        );

        // get_unread_incoming_message_keys returns only !from_me, newest first
        let unread_keys = storage.get_unread_incoming_message_keys(chat, 3)?;
        assert_eq!(
            unread_keys,
            vec![
                ("m_stk".to_string(), chat.to_string()),
                ("m_doc".to_string(), chat.to_string()),
                ("m_aud".to_string(), chat.to_string()),
            ]
        );

        // Shared media excludes Sticker and Audio; documents carry file_name and file_length
        let profile = storage.load_contact_profile(chat, None)?;
        let media_ids: Vec<&str> = profile
            .shared
            .media
            .iter()
            .map(|s| s.message_id.as_str())
            .collect();
        assert_eq!(media_ids, vec!["m_img"]);
        let doc_item = profile
            .shared
            .documents
            .iter()
            .find(|s| s.message_id == "m_doc")
            .unwrap();
        assert_eq!(doc_item.file_name.as_deref(), Some("contrato.pdf"));
        assert_eq!(doc_item.file_length, Some(98_765));
        Ok(())
    }

    #[test]
    fn quoted_sender_never_leaks_lid_and_resolves_fast_display_name() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;
        let gid = "120363999@g.us";
        storage.upsert_chat_on_message(gid, Some("NBATT"), "larp", 200, false, true)?;
        storage.insert_message(&ChatMessage {
            id: "m_orig".into(),
            chat_jid: gid.into(),
            sender: "122857690505217@lid".into(),
            sender_name: "Kairo".into(),
            body: "Larpei".into(),
            timestamp: 100,
            from_me: false,
            status: MessageReceiptStatus::Delivered,
            is_forwarded: false,
            is_deleted: false,
            is_edited: false,
            edited_at: None,
            quoted_id: None,
            quoted_sender: None,
            quoted_body: None,
            media: None,
            reactions: Vec::new(),
            is_starred: false,
            is_pinned: false,
            is_view_once: false,
            poll: None,
            contact_card: None,
            location: None,
        })?;
        storage.insert_message(&ChatMessage {
            id: "m_reply_known".into(),
            chat_jid: gid.into(),
            sender: "5511999990001@s.whatsapp.net".into(),
            sender_name: "Matheus".into(),
            body: "Larpou".into(),
            timestamp: 200,
            from_me: false,
            status: MessageReceiptStatus::Delivered,
            is_forwarded: false,
            is_deleted: false,
            is_edited: false,
            edited_at: None,
            quoted_id: Some("m_orig".into()),
            quoted_sender: Some("122857690505217@lid".into()),
            quoted_body: Some("Larpei".into()),
            media: None,
            reactions: Vec::new(),
            is_starred: false,
            is_pinned: false,
            is_view_once: false,
            poll: None,
            contact_card: None,
            location: None,
        })?;
        storage.insert_message(&ChatMessage {
            id: "m_reply_unknown_lid".into(),
            chat_jid: gid.into(),
            sender: "5511999990001@s.whatsapp.net".into(),
            sender_name: "Matheus".into(),
            body: "oi".into(),
            timestamp: 210,
            from_me: false,
            status: MessageReceiptStatus::Delivered,
            is_forwarded: false,
            is_deleted: false,
            is_edited: false,
            edited_at: None,
            quoted_id: None,
            quoted_sender: Some("999888777666555@lid".into()),
            quoted_body: Some("texto".into()),
            media: None,
            reactions: Vec::new(),
            is_starred: false,
            is_pinned: false,
            is_view_once: false,
            poll: None,
            contact_card: None,
            location: None,
        })?;

        let msgs = storage.load_messages(gid, 10)?;
        let by_id: HashMap<_, _> = msgs.iter().map(|m| (m.id.as_str(), m)).collect();
        assert_eq!(by_id["m_reply_known"].quoted_sender.as_deref(), Some("Kairo"));
        assert_eq!(
            by_id["m_reply_unknown_lid"].quoted_sender.as_deref(),
            Some("Contato")
        );
        assert_eq!(
            storage.resolve_display_name_fast("122857690505217@lid").as_deref(),
            Some("Kairo")
        );
        assert_eq!(
            storage.resolve_display_name_fast("999888777666555@lid"),
            None
        );
        Ok(())
    }

    #[test]
    fn chat_actions_starred_and_pinned_messages_persist() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;
        let chat = "5511999990010@s.whatsapp.net";
        storage.upsert_chat_on_message(chat, Some("Alice"), "oi", 100, false, false)?;
        storage.insert_message(&sample_msg("m1", chat, "Primeira", 100, false))?;
        storage.insert_message(&sample_msg("m2", chat, "Segunda", 200, true))?;

        storage.set_chat_pinned(chat, true)?;
        storage.set_chat_muted(chat, true)?;
        storage.set_chat_archived(chat, true)?;
        storage.set_chat_favorite(chat, true)?;
        storage.set_chat_unread(chat, 5)?;
        storage.set_chat_pinned_message(chat, Some("m1"))?;
        storage.set_message_starred(chat, "m2", true)?;
        storage.set_message_view_once(chat, "m1", true)?;

        let chats = storage.load_chats()?;
        assert!(chats[0].is_pinned);
        assert!(chats[0].is_muted);
        assert!(chats[0].is_archived);
        assert!(chats[0].is_favorite);
        assert_eq!(chats[0].unread_count, 5);
        assert_eq!(chats[0].pinned_message_id.as_deref(), Some("m1"));

        let msgs = storage.load_messages(chat, 10)?;
        let by_id: HashMap<_, _> = msgs.iter().map(|m| (m.id.as_str(), m)).collect();
        assert!(by_id["m1"].is_pinned);
        assert!(by_id["m1"].is_view_once);
        assert!(!by_id["m2"].is_pinned);
        assert!(by_id["m2"].is_starred);

        let starred = storage.load_starred_messages(10)?;
        assert_eq!(starred.len(), 1);
        assert_eq!(starred[0].id, "m2");

        // Unpin clears both chat column and message flag
        storage.set_chat_pinned_message(chat, None)?;
        assert_eq!(storage.load_chats()?[0].pinned_message_id, None);
        assert!(
            storage
                .load_messages(chat, 10)?
                .iter()
                .all(|m| !m.is_pinned)
        );
        Ok(())
    }

    #[test]
    fn polls_votes_and_extras_hydrate_and_clear() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;
        let chat = "120363555@g.us";
        let my_jid = "5511888880000@s.whatsapp.net";
        let other = "5511777770000@s.whatsapp.net";
        storage.set_my_jids(&[my_jid.into()])?;
        storage.upsert_chat_on_message(chat, Some("Time"), "enquete", 100, false, true)?;
        storage.insert_message(&sample_msg("p1", chat, "[Enquete]", 100, true))?;
        storage.insert_message(&sample_msg("c1", chat, "[Contato]", 110, false))?;
        storage.insert_message(&sample_msg("l1", chat, "[Localização]", 120, false))?;

        let opts = vec!["Pizza".to_string(), "Sushi".to_string(), "Churras".to_string()];
        storage.upsert_poll(chat, "p1", "Jantar hoje?", 2, &opts)?;
        storage.upsert_poll_vote(
            chat,
            "p1",
            "5511888880000:4@s.whatsapp.net",
            &["Pizza".to_string(), "Sushi".to_string()],
            105,
        )?;
        storage.upsert_poll_vote(chat, "p1", other, &["Sushi".to_string()], 106)?;

        let card = ContactCardData {
            display_name: "Maria Souza".to_string(),
            phone: Some("+55 11 98888-7777".to_string()),
        };
        let loc = LocationData {
            latitude: -23.55052,
            longitude: -46.633308,
            name: Some("Praça da Sé".to_string()),
            address: Some("São Paulo, SP".to_string()),
        };
        storage.upsert_contact_card(chat, "c1", &card)?;
        storage.upsert_location(chat, "l1", &loc)?;

        let poll = storage
            .load_poll_for_message(chat, "p1", &storage.get_my_jids())?
            .unwrap();
        assert_eq!(poll.question, "Jantar hoje?");
        assert_eq!(poll.selectable_count, 2);
        assert_eq!(poll.total_votes, 3);
        assert_eq!(poll.options[0].votes, 1);
        assert!(poll.options[0].voted_by_me);
        assert_eq!(poll.options[1].votes, 2);
        assert!(poll.options[1].voted_by_me);
        assert_eq!(poll.options[2].votes, 0);
        assert!(!poll.options[2].voted_by_me);

        let msgs = storage.load_messages(chat, 10)?;
        let by_id: HashMap<_, _> = msgs.iter().map(|m| (m.id.as_str(), m)).collect();
        assert_eq!(by_id["p1"].poll.as_ref().unwrap().total_votes, 3);
        assert_eq!(by_id["c1"].contact_card.as_ref(), Some(&card));
        assert_eq!(by_id["l1"].location.as_ref(), Some(&loc));

        storage.clear_all()?;
        assert!(storage.load_poll_for_message(chat, "p1", &[])?.is_none());
        let (cards, locs) = storage.load_extras_for_chat(chat)?;
        assert!(cards.is_empty());
        assert!(locs.is_empty());
        Ok(())
    }

    #[test]
    fn recent_stickers_app_settings_and_mention_participants() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;
        let chat = "120363777@g.us";
        storage.upsert_chat_on_message(chat, Some("Amigos"), "stk", 300, false, true)?;

        let tmp_dir = std::env::temp_dir().join(format!(
            "wa_rustlevin_stk_test_{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&tmp_dir)?;
        let f1 = tmp_dir.join("s1.webp");
        let f2 = tmp_dir.join("s2.webp");
        std::fs::write(&f1, b"stk1")?;
        std::fs::write(&f2, b"stk2")?;
        let p1 = f1.to_string_lossy().to_string();
        let p2 = f2.to_string_lossy().to_string();

        for (id, ts, path, sha, anim) in [
            ("s1", 100, p1.clone(), vec![1u8, 2, 3], false),
            ("s1_dup", 200, p1.clone(), vec![1u8, 2, 3], false),
            ("s2", 300, p2.clone(), vec![4u8, 5, 6], true),
            ("s_missing", 400, tmp_dir.join("gone.webp").to_string_lossy().to_string(), vec![9u8], false),
        ] {
            storage.insert_message(&sample_msg(id, chat, "[Figurinha]", ts, false))?;
            storage.upsert_message_media(&StoredMediaRecord {
                chat_jid: chat.into(),
                message_id: id.into(),
                kind: ChatMediaKind::Sticker,
                mimetype: "image/webp".into(),
                direct_path: None,
                media_key: None,
                file_sha256: Some(sha),
                file_enc_sha256: None,
                file_length: Some(4),
                width: Some(512),
                height: Some(512),
                duration_secs: None,
                is_animated: anim,
                is_gif: false,
                caption: None,
                thumb_path: None,
                local_path: Some(path),
                download_error: None,
                file_name: None,
                waveform: None,
            })?;
        }

        let recent = storage.load_recent_stickers(10)?;
        assert_eq!(recent.len(), 2);
        assert_eq!(recent[0].message_id, "s2");
        assert!(recent[0].is_animated);
        assert_eq!(recent[1].message_id, "s1_dup");
        assert!(!recent[1].is_animated);

        // App settings default + round-trip
        let defaults = storage.load_app_settings();
        assert_eq!(defaults, AppSettings::default());
        let custom = AppSettings {
            theme_light: true,
            font_scale: 1.15,
            wallpaper_enabled: false,
            notifications_enabled: true,
            sound_enabled: false,
        };
        storage.save_app_settings(&custom)?;
        assert_eq!(storage.load_app_settings(), custom);

        // Group participants for mentions never leak @lid
        storage.upsert_contact(
            "111222333444555@lid",
            Some("João Silva"),
            None,
            None,
            Some("5511999990001"),
            Some("111222333444555"),
        )?;
        storage.save_group_metadata(
            chat,
            None,
            None,
            &[
                ("111222333444555@lid".into(), Some("5511999990001".into()), Some("111222333444555".into()), true, false),
                ("999888777666555@lid".into(), None, Some("999888777666555".into()), false, false),
                ("5511999990002@s.whatsapp.net".into(), Some("5511999990002".into()), None, false, false),
            ],
        )?;
        let mentions = storage.list_group_participants_for_mentions(chat)?;
        assert_eq!(mentions.len(), 2);
        assert!(mentions.iter().all(|(_, name)| !name.contains("@lid")));
        assert!(mentions.iter().any(|(_, name)| name == "João Silva"));
        assert!(mentions.iter().any(|(_, name)| name == "+55 11 99999-0002"));

        let _ = std::fs::remove_dir_all(&tmp_dir);
        Ok(())
    }

    #[test]
    fn call_logs_collapse_consecutive_same_day_and_resolve_lid() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;
        storage.upsert_contact(
            "111222333444555@lid",
            Some("Maria Souza"),
            None,
            None,
            Some("5511988887777"),
            Some("111222333444555"),
        )?;

        let day1_t1 = Local
            .with_ymd_and_hms(2026, 12, 22, 10, 0, 0)
            .single()
            .unwrap()
            .timestamp();
        let day1_t2 = Local
            .with_ymd_and_hms(2026, 12, 22, 10, 15, 0)
            .single()
            .unwrap()
            .timestamp();
        let day1_t3 = Local
            .with_ymd_and_hms(2026, 12, 22, 11, 0, 0)
            .single()
            .unwrap()
            .timestamp();
        let day2_t1 = Local
            .with_ymd_and_hms(2026, 12, 21, 9, 0, 0)
            .single()
            .unwrap()
            .timestamp();

        // Consecutive missed calls from same contact (LID & PN) on same local day -> collapse to group_count 2
        storage.upsert_call_log("c1", "111222333444555@lid", false, false, false, CallOutcome::Missed, day1_t1, 0)?;
        storage.upsert_call_log("c2", "5511988887777@s.whatsapp.net", false, true, false, CallOutcome::Missed, day1_t2, 0)?;
        // Different outcome interrupts collapsing
        storage.upsert_call_log("c3", "5511988887777@s.whatsapp.net", false, false, false, CallOutcome::Connected, day1_t3, 125)?;
        // Previous day -> separate entry
        storage.upsert_call_log("c4", "999000111222333@lid", false, false, false, CallOutcome::Missed, day2_t1, 0)?;

        let logs = storage.load_call_logs(20)?;
        assert_eq!(logs.len(), 3);
        assert_eq!(logs[0].call_id, "c3");
        assert_eq!(logs[0].display_name, "Maria Souza");
        assert_eq!(logs[0].group_count, 1);
        assert_eq!(logs[0].duration_secs, 125);

        assert_eq!(logs[1].call_id, "c2");
        assert_eq!(logs[1].display_name, "Maria Souza");
        assert_eq!(logs[1].group_count, 2);
        assert!(logs[1].is_video);

        assert_eq!(logs[2].call_id, "c4");
        assert_eq!(logs[2].display_name, "Contato");
        assert!(!logs[2].display_name.contains("@lid"));

        // limit works after collapsing
        assert_eq!(storage.load_call_logs(2)?.len(), 2);

        storage.clear_all()?;
        assert!(storage.load_call_logs(10)?.is_empty());
        Ok(())
    }

    #[test]
    fn status_groups_24h_ordering_lid_ring_and_newsletter_exclusion() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;
        let now = Utc::now().timestamp();

        // Link LID <-> PN for Alice
        storage.upsert_contact(
            "222333444555666@lid",
            Some("Alice"),
            None,
            None,
            Some("5511977776666"),
            Some("222333444555666"),
        )?;
        storage.upsert_chat_on_message("222333444555666@lid", None, "Oi", now - 100, false, false)?;
        storage.upsert_chat_on_message("5511966665555@s.whatsapp.net", Some("Bob"), "E aí", now - 90, false, false)?;
        storage.upsert_chat_on_message("120363000111222333@g.us", Some("Grupo X"), "Msg", now - 80, false, true)?;
        storage.upsert_chat_on_message("120363398481030915@newsletter", Some("Canal Tech"), "Post", now - 70, false, false)?;

        // Alice posts 2 active statuses via PN (one viewed, one unviewed) + 1 expired (>24h)
        storage.upsert_status_update(&StoredStatusRecord {
            id: "st_old".into(),
            sender_jid: "5511977776666@s.whatsapp.net".into(),
            kind: StatusMediaKind::Text,
            body: "Expirado".into(),
            bg_argb: Some(0xFF1F2C34),
            mimetype: None,
            direct_path: None,
            media_key: None,
            file_sha256: None,
            file_enc_sha256: None,
            file_length: None,
            thumb_path: None,
            local_path: None,
            timestamp: now - 90_000,
            viewed_at: None,
            from_me: false,
        })?;
        storage.upsert_status_update(&StoredStatusRecord {
            id: "st_a1".into(),
            sender_jid: "5511977776666@s.whatsapp.net".into(),
            kind: StatusMediaKind::Text,
            body: "Primeiro".into(),
            bg_argb: Some(0xFF005C4B),
            mimetype: None,
            direct_path: None,
            media_key: None,
            file_sha256: None,
            file_enc_sha256: None,
            file_length: None,
            thumb_path: None,
            local_path: None,
            timestamp: now - 600,
            viewed_at: Some(now - 500),
            from_me: false,
        })?;
        storage.upsert_status_update(&StoredStatusRecord {
            id: "st_a2".into(),
            sender_jid: "5511977776666:1@s.whatsapp.net".into(),
            kind: StatusMediaKind::Image,
            body: "Foto!".into(),
            bg_argb: None,
            mimetype: Some("image/jpeg".into()),
            direct_path: Some("/v/t62/abc".into()),
            media_key: Some(vec![1, 2, 3]),
            file_sha256: None,
            file_enc_sha256: None,
            file_length: Some(4096),
            thumb_path: None,
            local_path: None,
            timestamp: now - 300,
            viewed_at: None,
            from_me: false,
        })?;
        // Own status -> must appear first with is_me = true
        storage.upsert_status_update(&StoredStatusRecord {
            id: "st_me".into(),
            sender_jid: "me@s.whatsapp.net".into(),
            kind: StatusMediaKind::Text,
            body: "Meu post".into(),
            bg_argb: Some(0xFF202C33),
            mimetype: None,
            direct_path: None,
            media_key: None,
            file_sha256: None,
            file_enc_sha256: None,
            file_length: None,
            thumb_path: None,
            local_path: None,
            timestamp: now - 1000,
            viewed_at: None,
            from_me: true,
        })?;
        // Unknown LID sender -> must NOT leak @lid
        storage.upsert_status_update(&StoredStatusRecord {
            id: "st_lid".into(),
            sender_jid: "777888999000111@lid".into(),
            kind: StatusMediaKind::Video,
            body: String::new(),
            bg_argb: None,
            mimetype: Some("video/mp4".into()),
            direct_path: None,
            media_key: None,
            file_sha256: None,
            file_enc_sha256: None,
            file_length: None,
            thumb_path: None,
            local_path: None,
            timestamp: now - 200,
            viewed_at: None,
            from_me: false,
        })?;

        // Check crypto & media path update
        let crypto = storage.get_status_crypto("st_a2")?.expect("crypto present");
        assert_eq!(crypto.kind, ChatMediaKind::Image);
        assert_eq!(crypto.direct_path.as_deref(), Some("/v/t62/abc"));
        assert_eq!(crypto.file_length, Some(4096));
        storage.update_status_media_paths("st_a2", Some("/cache/st_a2.jpg"), Some("/cache/st_a2_t.jpg"))?;
        let crypto2 = storage.get_status_crypto("st_a2")?.unwrap();
        assert_eq!(crypto2.local_path.as_deref(), Some("/cache/st_a2.jpg"));
        assert_eq!(crypto2.thumb_path.as_deref(), Some("/cache/st_a2_t.jpg"));

        // Check active status groups ordering
        let groups = storage.load_active_status_groups(now)?;
        assert_eq!(groups.len(), 3);
        assert!(groups[0].is_me);
        assert_eq!(groups[0].sender_name, "Meu status");
        assert_eq!(groups[0].unviewed_count, 0);

        let alice_group = groups.iter().find(|g| g.sender_name == "Alice").unwrap();
        assert_eq!(alice_group.items.len(), 2);
        // Oldest -> newest inside contact
        assert_eq!(alice_group.items[0].id, "st_a1");
        assert_eq!(alice_group.items[1].id, "st_a2");
        assert_eq!(alice_group.unviewed_count, 1);

        let unknown_group = groups.iter().find(|g| g.sender_jid == "777888999000111@lid").unwrap();
        assert_eq!(unknown_group.sender_name, "Contato");
        assert!(!unknown_group.sender_name.contains("@lid"));

        // Check load_chats: LID chat gets has_unviewed_status = true via PN status, Bob = false, group = false, newsletter excluded
        let chats = storage.load_chats()?;
        assert!(chats.iter().all(|c| !c.jid.ends_with("@newsletter")));
        assert_eq!(chats.len(), 3);
        assert!(chats.iter().find(|c| c.jid == "222333444555666@lid").unwrap().has_unviewed_status);
        assert!(!chats.iter().find(|c| c.jid == "5511966665555@s.whatsapp.net").unwrap().has_unviewed_status);
        assert!(!chats.iter().find(|c| c.jid == "120363000111222333@g.us").unwrap().has_unviewed_status);

        // Marking Alice's status viewed clears ring on load_chats
        storage.mark_status_viewed("st_a2", now)?;
        let chats_after = storage.load_chats()?;
        assert!(!chats_after.iter().find(|c| c.jid == "222333444555666@lid").unwrap().has_unviewed_status);

        storage.clear_all()?;
        assert!(storage.load_active_status_groups(now)?.is_empty());
        Ok(())
    }

    #[test]
    fn channels_posts_and_communities_round_trip() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;

        let ch = ChannelSummary {
            jid: "120363398481030915@newsletter".into(),
            name: "Rust Brasil".into(),
            description: Some("Novidades de Rust".into()),
            avatar_path: None,
            subscriber_count: 1500,
            is_muted: false,
            is_verified: true,
            last_message: "Saiu versão nova!".into(),
            last_timestamp: 500,
            unread_count: 2,
        };
        storage.upsert_channel(&ch)?;
        storage.set_channel_muted(&ch.jid, true)?;
        let channels = storage.load_channels()?;
        assert_eq!(channels.len(), 1);
        assert!(channels[0].is_muted);
        assert!(channels[0].is_verified);
        assert_eq!(channels[0].subscriber_count, 1500);

        storage.upsert_channel_post(&ChannelPost {
            id: "p2".into(),
            channel_jid: ch.jid.clone(),
            server_id: Some(42),
            body: "Post 2".into(),
            timestamp: 200,
            media_kind: Some(ChatMediaKind::Image),
            local_path: Some("/tmp/p2.jpg".into()),
            thumb_path: None,
            views_count: 300,
            reactions: vec![("🔥".into(), 12), ("❤️".into(), 5)],
            direct_path: None,
            file_sha256: None,
            file_length: None,
            mimetype: None,
            my_reaction: None,
        })?;
        storage.upsert_channel_post(&ChannelPost {
            id: "p1".into(),
            channel_jid: ch.jid.clone(),
            server_id: Some(41),
            body: "Post 1".into(),
            timestamp: 100,
            media_kind: None,
            local_path: None,
            thumb_path: None,
            views_count: 500,
            reactions: vec![],
            direct_path: None,
            file_sha256: None,
            file_length: None,
            mimetype: None,
            my_reaction: None,
        })?;
        let posts = storage.load_channel_posts(&ch.jid, 10)?;
        assert_eq!(posts.len(), 2);
        assert_eq!(posts[0].id, "p1");
        assert_eq!(posts[1].id, "p2");
        assert_eq!(posts[1].media_kind, Some(ChatMediaKind::Image));
        assert_eq!(posts[1].reactions, vec![("🔥".into(), 12), ("❤️".into(), 5)]);

        storage.delete_channel(&ch.jid)?;
        assert!(storage.load_channels()?.is_empty());
        assert!(storage.load_channel_posts(&ch.jid, 10)?.is_empty());

        // Communities + subgroups
        storage.upsert_community("120363000999888777@g.us", "Devs SP", Some("Comunidade de devs"), None)?;
        storage.replace_community_subgroups(
            "120363000999888777@g.us",
            &[
                CommunitySubgroup {
                    jid: "120363111@g.us".into(),
                    name: "Geral".into(),
                    avatar_path: None,
                    is_announcement: false,
                    participant_count: 42,
                    joined: true,
                },
                CommunitySubgroup {
                    jid: "120363222@g.us".into(),
                    name: "Avisos".into(),
                    avatar_path: None,
                    is_announcement: true,
                    participant_count: 100,
                    joined: true,
                },
            ],
        )?;
        let comms = storage.load_communities()?;
        assert_eq!(comms.len(), 1);
        assert_eq!(comms[0].name, "Devs SP");
        assert_eq!(comms[0].subgroups.len(), 2);
        // Announcement subgroup ordered first
        assert!(comms[0].subgroups[0].is_announcement);
        assert_eq!(comms[0].subgroups[0].name, "Avisos");

        storage.clear_all()?;
        assert!(storage.load_communities()?.is_empty());
        Ok(())
    }

    #[test]
    fn hides_status_broadcast_from_chats_and_backfills_status_updates() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;
        let now = Utc::now().timestamp();

        storage.upsert_chat_on_message("status@broadcast", Some("status"), "[Vídeo]", now - 60, false, false)?;
        storage.upsert_chat_on_message("5511999990001@s.whatsapp.net", Some("Pai"), "Oi", now - 120, false, false)?;
        storage.insert_message(&ChatMessage {
            id: "st_bf_1".into(),
            chat_jid: "status@broadcast".into(),
            sender: "5511999990001@s.whatsapp.net".into(),
            sender_name: "Pai".into(),
            body: "[Vídeo] Churrasco".into(),
            timestamp: now - 60,
            from_me: false,
            status: MessageReceiptStatus::Sent,
            is_forwarded: false,
            is_deleted: false,
            is_edited: false,
            edited_at: None,
            quoted_id: None,
            quoted_sender: None,
            quoted_body: None,
            media: None,
            reactions: vec![],
            is_starred: false,
            is_pinned: false,
            is_view_once: false,
            poll: None,
            contact_card: None,
            location: None,
        })?;

        assert_eq!(storage.backfill_status_updates_from_messages()?, 1);
        assert_eq!(storage.backfill_status_updates_from_messages()?, 0);

        let chats = storage.load_chats()?;
        assert_eq!(chats.len(), 1);
        assert_eq!(chats[0].jid, "5511999990001@s.whatsapp.net");
        assert!(chats[0].has_unviewed_status);

        let groups = storage.load_active_status_groups(now)?;
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].items[0].kind, StatusMediaKind::Video);
        assert_eq!(groups[0].items[0].body, "Churrasco");
        Ok(())
    }

    #[test]
    fn contact_directory_cache_invalidates_on_mutations_and_is_send() -> Result<()> {
        fn assert_send<T: Send>() {}
        assert_send::<AppStorage>();

        let storage = AppStorage::open_in_memory()?;
        assert!(storage
            .contact_directory()
            .resolve_jid("5511999990009@s.whatsapp.net")
            .is_none());

        storage.upsert_contact(
            "5511999990009@s.whatsapp.net",
            Some("Maria Silva"),
            None,
            None,
            Some("5511999990009"),
            None,
        )?;
        assert!(storage.cached_dir.lock().unwrap().is_none());
        assert_eq!(
            storage
                .resolve_display_name_fast("5511999990009@s.whatsapp.net")
                .as_deref(),
            Some("Maria Silva")
        );

        // Cache hit keeps returning the resolved name
        assert!(storage.cached_dir.lock().unwrap().is_some());
        assert_eq!(
            storage
                .resolve_display_name_fast("5511999990009@s.whatsapp.net")
                .as_deref(),
            Some("Maria Silva")
        );

        storage.update_contact_about("5511999990009@s.whatsapp.net", "Ocupada")?;
        assert!(storage.cached_dir.lock().unwrap().is_none());
        assert_eq!(
            storage
                .contact_directory()
                .about_for_jid("5511999990009@s.whatsapp.net")
                .as_deref(),
            Some("Ocupada")
        );

        storage.clear_all()?;
        assert!(storage.cached_dir.lock().unwrap().is_none());
        assert!(storage
            .contact_directory()
            .resolve_jid("5511999990009@s.whatsapp.net")
            .is_none());
        Ok(())
    }

    #[test]
    fn backfills_channel_posts_from_messages_and_updates_channel_preview() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;
        let nl_jid = "120363000000000123@newsletter";
        storage.upsert_channel(&ChannelSummary {
            jid: nl_jid.into(),
            name: "Canal Teste".into(),
            description: None,
            avatar_path: None,
            subscriber_count: 100,
            is_muted: false,
            is_verified: false,
            last_message: String::new(),
            last_timestamp: 0,
            unread_count: 0,
        })?;
        storage.insert_message(&sample_msg("ch_p1", nl_jid, "Primeiro post", 1000, false))?;
        storage.insert_message(&sample_msg("ch_p2", nl_jid, "Post com mídia", 2000, false))?;
        storage.upsert_message_media(&StoredMediaRecord {
            chat_jid: nl_jid.into(),
            message_id: "ch_p2".into(),
            kind: ChatMediaKind::Image,
            mimetype: "image/jpeg".into(),
            direct_path: Some("/v/t62/test".into()),
            media_key: None,
            file_sha256: None,
            file_enc_sha256: None,
            file_length: Some(1234),
            width: Some(800),
            height: Some(600),
            duration_secs: None,
            is_animated: false,
            is_gif: false,
            caption: None,
            thumb_path: Some("thumb_p2.jpg".into()),
            local_path: Some("local_p2.jpg".into()),
            download_error: None,
            file_name: None,
            waveform: None,
        })?;
        // Mensagem de DM comum não deve ser migrada
        storage.insert_message(&sample_msg("dm_1", "5511999990001@s.whatsapp.net", "Oi", 3000, false))?;

        assert_eq!(storage.backfill_channel_posts_from_messages()?, 2);
        // Idempotente
        assert_eq!(storage.backfill_channel_posts_from_messages()?, 0);

        let posts = storage.load_channel_posts(nl_jid, 10)?;
        assert_eq!(posts.len(), 2);
        assert_eq!(posts[0].id, "ch_p1");
        assert_eq!(posts[1].id, "ch_p2");
        assert_eq!(posts[1].media_kind, Some(ChatMediaKind::Image));
        assert_eq!(posts[1].thumb_path.as_deref(), Some("thumb_p2.jpg"));
        assert_eq!(posts[1].local_path.as_deref(), Some("local_p2.jpg"));

        let channels = storage.load_channels()?;
        assert_eq!(channels[0].last_message, "Post com mídia");
        assert_eq!(channels[0].last_timestamp, 2000);
        Ok(())
    }

    #[test]
    fn lists_unviewed_media_status_ids_for_prefetch() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;
        let now = Utc::now().timestamp();

        let make_rec = |id: &str, kind: StatusMediaKind, ts: i64, viewed: Option<i64>, from_me: bool, local: Option<&str>| {
            StoredStatusRecord {
                id: id.into(),
                sender_jid: "5511999990002@s.whatsapp.net".into(),
                kind,
                body: String::new(),
                bg_argb: None,
                mimetype: Some("image/jpeg".into()),
                direct_path: Some("/v/t62/s".into()),
                media_key: Some(vec![1u8; 32]),
                file_sha256: Some(vec![2u8; 32]),
                file_enc_sha256: Some(vec![3u8; 32]),
                file_length: Some(100),
                thumb_path: None,
                local_path: local.map(ToOwned::to_owned),
                timestamp: ts,
                viewed_at: viewed,
                from_me,
            }
        };

        storage.upsert_status_update(&make_rec("want_new", StatusMediaKind::Video, now - 10, None, false, None))?;
        storage.upsert_status_update(&make_rec("want_old", StatusMediaKind::Image, now - 20, None, false, None))?;
        storage.upsert_status_update(&make_rec("skip_viewed", StatusMediaKind::Image, now - 5, Some(now), false, None))?;
        storage.upsert_status_update(&make_rec("skip_me", StatusMediaKind::Image, now - 5, None, true, None))?;
        storage.upsert_status_update(&make_rec("skip_local", StatusMediaKind::Image, now - 5, None, false, Some("cached.jpg")))?;
        storage.upsert_status_update(&make_rec("skip_text", StatusMediaKind::Text, now - 5, None, false, None))?;
        storage.upsert_status_update(&make_rec("skip_expired", StatusMediaKind::Image, now - 90_000, None, false, None))?;

        let ids = storage.list_unviewed_media_status_ids(now, 6);
        assert_eq!(ids, vec!["want_new", "want_old"]);
        assert_eq!(storage.list_unviewed_media_status_ids(now, 1), vec!["want_new"]);
        Ok(())
    }

    #[test]
    fn blocks_clears_and_deletes_chat_locally() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;
        let jid = "5511999990010@s.whatsapp.net";
        storage.upsert_chat(&Chat {
            jid: jid.into(),
            name: "Contato Teste".into(),
            phone_number: Some("5511999990010".into()),
            avatar_path: None,
            last_message: "Oi".into(),
            last_sender_name: None,
            last_from_me: false,
            last_message_status: MessageReceiptStatus::Sent,
            last_timestamp: 100,
            unread_count: 3,
            is_group: false,
            is_pinned: false,
            is_muted: false,
            is_favorite: false,
            is_archived: false,
            pinned_message_id: Some("m1".into()),
            has_unviewed_status: false,
            is_blocked: false,
        })?;
        storage.insert_message(&sample_msg("m1", jid, "Oi", 100, false))?;
        storage.upsert_message_media(&StoredMediaRecord {
            chat_jid: jid.into(),
            message_id: "m1".into(),
            kind: ChatMediaKind::Image,
            mimetype: "image/jpeg".into(),
            direct_path: None,
            media_key: None,
            file_sha256: None,
            file_enc_sha256: None,
            file_length: Some(10),
            width: None,
            height: None,
            duration_secs: None,
            is_animated: false,
            is_gif: false,
            caption: None,
            thumb_path: None,
            local_path: None,
            download_error: None,
            file_name: None,
            waveform: None,
        })?;
        storage.conn.execute(
            "INSERT INTO message_receipts (message_id, chat_jid, recipient_jid, delivered_at)
             VALUES (?1, ?2, ?3, ?4)",
            params!["m1", jid, jid, 101i64],
        )?;
        storage.upsert_message_reaction(jid, "m1", jid, "👍", 102)?;
        storage.upsert_poll(jid, "m1", "Pergunta?", 1, &["A".into(), "B".into()])?;
        storage.upsert_poll_vote(jid, "m1", jid, &["A".into()], 103)?;
        storage.conn.execute(
            "INSERT INTO message_extras (chat_jid, message_id, kind, data_json)
             VALUES (?1, ?2, ?3, ?4)",
            params![jid, "m1", "location", "{}"],
        )?;

        storage.set_chat_blocked(jid, true)?;
        assert!(storage.load_chats()?[0].is_blocked);
        // Upsert com is_blocked=false não deve desbloquear silenciosamente
        storage.upsert_chat_on_message(jid, None, "Nova", 200, true, false)?;
        assert!(storage.load_chats()?[0].is_blocked);

        storage.set_chat_blocked(jid, false)?;
        assert!(!storage.load_chats()?[0].is_blocked);

        storage.clear_chat_messages(jid)?;
        assert!(storage.load_messages(jid, 50)?.is_empty());
        for table in [
            "messages",
            "message_media",
            "message_receipts",
            "message_reactions",
            "polls",
            "poll_votes",
            "message_extras",
        ] {
            let count: i64 = storage.conn.query_row(
                &format!("SELECT COUNT(*) FROM {table} WHERE chat_jid = ?1"),
                params![jid],
                |row| row.get(0),
            )?;
            assert_eq!(count, 0, "expected {table} cleared for {jid}");
        }
        let chats = storage.load_chats()?;
        assert_eq!(chats.len(), 1);
        assert_eq!(chats[0].last_message, "");
        assert_eq!(chats[0].last_sender_name, None);
        assert!(!chats[0].last_from_me);
        assert_eq!(chats[0].unread_count, 0);
        assert_eq!(chats[0].pinned_message_id, None);

        storage.insert_message(&sample_msg("m2", jid, "Depois", 300, false))?;
        storage.delete_chat_local(jid)?;
        assert!(storage.load_chats()?.is_empty());
        assert!(storage.load_messages(jid, 50)?.is_empty());
        Ok(())
    }

    #[test]
    fn channel_posts_hd_metadata_chronological_order_and_channel_preservation() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;
        let nl_jid = "120363999000111222@newsletter";

        storage.upsert_channel(&ChannelSummary {
            jid: nl_jid.into(),
            name: "Promoções De Perfumes".into(),
            description: Some("Ofertas diárias".into()),
            avatar_path: Some("avatar_nl.png".into()),
            subscriber_count: 54_321,
            is_muted: false,
            is_verified: true,
            last_message: "Oferta top".into(),
            last_timestamp: 300,
            unread_count: 1,
        })?;
        // Upsert parcial/frio não deve apagar nome real, inscritos, descrição ou prévia
        storage.upsert_channel(&ChannelSummary {
            jid: nl_jid.into(),
            name: "Canal".into(),
            description: None,
            avatar_path: None,
            subscriber_count: 0,
            is_muted: false,
            is_verified: false,
            last_message: String::new(),
            last_timestamp: 310,
            unread_count: 0,
        })?;
        let chs = storage.load_channels()?;
        assert_eq!(chs[0].name, "Promoções De Perfumes");
        assert_eq!(chs[0].description.as_deref(), Some("Ofertas diárias"));
        assert_eq!(chs[0].avatar_path.as_deref(), Some("avatar_nl.png"));
        assert_eq!(chs[0].subscriber_count, 54_321);
        assert_eq!(chs[0].last_message, "Oferta top");

        let sha = vec![0xAAu8; 32];
        storage.upsert_channel_post(&ChannelPost {
            id: "old".into(),
            channel_jid: nl_jid.into(),
            server_id: Some(1),
            body: "Antigo".into(),
            timestamp: 100,
            media_kind: None,
            local_path: None,
            thumb_path: None,
            views_count: 10,
            reactions: vec![],
            direct_path: None,
            file_sha256: None,
            file_length: None,
            mimetype: None,
            my_reaction: None,
        })?;
        storage.upsert_channel_post(&ChannelPost {
            id: "mid".into(),
            channel_jid: nl_jid.into(),
            server_id: Some(2),
            body: "Meio".into(),
            timestamp: 200,
            media_kind: Some(ChatMediaKind::Image),
            local_path: Some("hd_mid.jpg".into()),
            thumb_path: Some("thumb_mid.jpg".into()),
            views_count: 50,
            reactions: vec![("🔥".into(), 3)],
            direct_path: Some("/v/t62/mid".into()),
            file_sha256: Some(sha.clone()),
            file_length: Some(98_765),
            mimetype: Some("image/jpeg".into()),
            my_reaction: Some("🔥".into()),
        })?;
        storage.upsert_channel_post(&ChannelPost {
            id: "new".into(),
            channel_jid: nl_jid.into(),
            server_id: Some(3),
            body: "Recente".into(),
            timestamp: 300,
            media_kind: None,
            local_path: None,
            thumb_path: None,
            views_count: 80,
            reactions: vec![],
            direct_path: None,
            file_sha256: None,
            file_length: None,
            mimetype: None,
            my_reaction: None,
        })?;

        // Re-upsert com campos None não pode limpar local_path, my_reaction nem metadados HD
        storage.upsert_channel_post(&ChannelPost {
            id: "mid".into(),
            channel_jid: nl_jid.into(),
            server_id: None,
            body: String::new(),
            timestamp: 200,
            media_kind: None,
            local_path: None,
            thumb_path: None,
            views_count: 60,
            reactions: vec![("🔥".into(), 4)],
            direct_path: None,
            file_sha256: None,
            file_length: None,
            mimetype: None,
            my_reaction: None,
        })?;

        let post = storage.get_channel_post(nl_jid, "mid")?.expect("post mid");
        assert_eq!(post.body, "Meio");
        assert_eq!(post.local_path.as_deref(), Some("hd_mid.jpg"));
        assert_eq!(post.direct_path.as_deref(), Some("/v/t62/mid"));
        assert_eq!(post.file_sha256.as_deref(), Some(sha.as_slice()));
        assert_eq!(post.file_length, Some(98_765));
        assert_eq!(post.mimetype.as_deref(), Some("image/jpeg"));
        assert_eq!(post.my_reaction.as_deref(), Some("🔥"));
        assert_eq!(post.views_count, 60);

        storage.update_channel_post_local_path(nl_jid, "new", "hd_new.jpg")?;
        storage.update_channel_post_reaction(
            nl_jid,
            "new",
            Some("❤️"),
            &[("❤️".into(), 1)],
        )?;
        let post_new = storage.get_channel_post(nl_jid, "new")?.expect("post new");
        assert_eq!(post_new.local_path.as_deref(), Some("hd_new.jpg"));
        assert_eq!(post_new.my_reaction.as_deref(), Some("❤️"));
        assert_eq!(post_new.reactions, vec![("❤️".into(), 1)]);

        // Limite retorna os 2 mais novos em ordem cronológica ASC
        let recent = storage.load_channel_posts(nl_jid, 2)?;
        assert_eq!(recent.len(), 2);
        assert_eq!(recent[0].id, "mid");
        assert_eq!(recent[1].id, "new");
        Ok(())
    }
}
