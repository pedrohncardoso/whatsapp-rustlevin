//! Camada de persistência local em SQLite (`zap_messages.db`).
//!
//! Organizada em submódulos de domínio (`contacts`, `chats`, `messages`, `receipts`, `media`,
//! `polls_extras`, `status_channels` e `calls_communities`), com migrações idempotentes,
//! cache em memória [`contacts::ContactDirectory`] e transações reentrantes via `SAVEPOINT`.

mod calls_communities;
mod chats;
mod contacts;
mod media;
mod messages;
mod polls_extras;
mod receipts;
mod status_channels;
#[cfg(test)]
mod tests;

use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};

use crate::models::{
    AppSettings, CallOutcome, ChatMediaKind, StatusMediaKind, strip_device_suffix,
};

use self::contacts::ContactDirectory;
pub use self::media::{StoredMediaCrypto, StoredMediaRecord};
pub use self::status_channels::StoredStatusRecord;

pub(super) fn media_kind_to_str(kind: ChatMediaKind) -> &'static str {
    match kind {
        ChatMediaKind::Image => "image",
        ChatMediaKind::Video => "video",
        ChatMediaKind::Audio => "audio",
        ChatMediaKind::Sticker => "sticker",
        ChatMediaKind::Album => "album",
        ChatMediaKind::Document => "document",
    }
}

pub(super) fn media_kind_from_str(s: &str) -> Option<ChatMediaKind> {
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

pub(super) fn call_outcome_to_str(outcome: CallOutcome) -> &'static str {
    match outcome {
        CallOutcome::Connected => "connected",
        CallOutcome::Missed => "missed",
        CallOutcome::Rejected => "rejected",
        CallOutcome::Cancelled => "cancelled",
        CallOutcome::Unavailable => "unavailable",
    }
}

pub(super) fn call_outcome_from_str(s: &str) -> CallOutcome {
    match s {
        "connected" => CallOutcome::Connected,
        "missed" => CallOutcome::Missed,
        "rejected" => CallOutcome::Rejected,
        "cancelled" => CallOutcome::Cancelled,
        "unavailable" => CallOutcome::Unavailable,
        _ => CallOutcome::Unavailable,
    }
}

pub(super) fn status_media_kind_to_str(kind: StatusMediaKind) -> &'static str {
    match kind {
        StatusMediaKind::Text => "text",
        StatusMediaKind::Image => "image",
        StatusMediaKind::Video => "video",
    }
}

pub(super) fn status_media_kind_from_str(s: &str) -> StatusMediaKind {
    match s {
        "text" => StatusMediaKind::Text,
        "image" => StatusMediaKind::Image,
        "video" => StatusMediaKind::Video,
        _ => StatusMediaKind::Text,
    }
}

pub(super) fn status_kind_to_chat_media_kind(kind: StatusMediaKind) -> ChatMediaKind {
    match kind {
        StatusMediaKind::Video => ChatMediaKind::Video,
        StatusMediaKind::Text | StatusMediaKind::Image => ChatMediaKind::Image,
    }
}

pub(super) fn merge_opt_ts(a: Option<i64>, b: Option<i64>) -> Option<i64> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.min(y)),
        (Some(x), None) => Some(x),
        (None, Some(y)) => Some(y),
        (None, None) => None,
    }
}

#[derive(Debug, Clone)]
pub struct AvatarCacheEntry {
    pub picture_id: Option<String>,
    pub file_path: Option<String>,
    pub checked_at: i64,
    pub not_found: bool,
}

pub struct AppStorage {
    pub(super) conn: Connection,
    cached_dir: Mutex<Option<Arc<ContactDirectory>>>,
    tx_depth: AtomicUsize,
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
            tx_depth: AtomicUsize::new(0),
        };
        storage.init_schema()?;
        if let Some(parent) = path.as_ref().parent().filter(|p| !p.as_os_str().is_empty()) {
            let _ = storage.migrate_relative_cache_paths(parent);
        }
        let _ = storage.backfill_status_updates_from_messages();
        let _ = storage.backfill_channel_posts_from_messages();
        Ok(storage)
    }

    /// Converte caminhos relativos legados (`avatars_cache/...`, `media_cache/...`)
    /// para caminhos absolutos dentro de `data_dir` quando o arquivo existir no destino.
    pub fn migrate_relative_cache_paths(&self, data_dir: &Path) -> Result<usize> {
        let targets = [
            ("avatars", "jid", "file_path"),
            ("chats", "jid", "avatar_path"),
            ("message_media", "message_id", "thumb_path"),
            ("message_media", "message_id", "local_path"),
            ("status_updates", "id", "thumb_path"),
            ("status_updates", "id", "local_path"),
            ("channel_posts", "id", "thumb_path"),
            ("channel_posts", "id", "local_path"),
        ];
        let mut updated = 0usize;
        self.run_in_transaction(|s| {
            for (table, pk_col, path_col) in targets {
                let select_sql = format!(
                    "SELECT {pk_col}, {path_col} FROM {table} WHERE {path_col} IS NOT NULL AND ({path_col} LIKE 'avatars_cache%' OR {path_col} LIKE 'media_cache%')"
                );
                let mut rows: Vec<(String, String)> = Vec::new();
                if let Ok(mut stmt) = s.conn.prepare(&select_sql)
                    && let Ok(iter) = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
                {
                    rows.extend(iter.filter_map(Result::ok));
                }
                let update_sql = format!("UPDATE {table} SET {path_col} = ?1 WHERE {pk_col} = ?2 AND {path_col} = ?3");
                for (pk, raw_path) in rows {
                    let resolved = crate::paths::resolve_stored_path_in(data_dir, &raw_path);
                    if resolved != Path::new(&raw_path) && resolved.exists() {
                        let abs = resolved.to_string_lossy().into_owned();
                        if s.conn.execute(&update_sql, params![abs, pk, raw_path]).is_ok() {
                            updated += 1;
                        }
                    }
                }
            }
            Ok(())
        })?;
        if updated > 0 {
            tracing::info!("Migrados {updated} caminhos relativos de cache para {}", data_dir.display());
        }
        Ok(updated)
    }

    #[cfg(test)]
    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory().context("falha ao abrir SQLite em memória")?;
        let storage = Self {
            conn,
            cached_dir: Mutex::new(None),
            tx_depth: AtomicUsize::new(0),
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

            CREATE TABLE IF NOT EXISTS chat_drafts (
                chat_jid TEXT PRIMARY KEY,
                body TEXT NOT NULL,
                updated_at INTEGER NOT NULL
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
        self.ensure_column("chats", "ephemeral_expiration", "INTEGER NOT NULL DEFAULT 0")?;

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

    /// Executa `f` dentro de uma transação SQLite `BEGIN IMMEDIATE` (ou `SAVEPOINT`
    /// quando chamada de forma reentrante) para evitar múltiplos fsyncs e reduzir
    /// contenção de lock com a thread da UI.
    pub fn run_in_transaction<T>(&self, f: impl FnOnce(&Self) -> Result<T>) -> Result<T> {
        struct TxDepthGuard<'a>(&'a AtomicUsize);
        impl Drop for TxDepthGuard<'_> {
            fn drop(&mut self) {
                self.0.fetch_sub(1, Ordering::SeqCst);
            }
        }

        let depth = self.tx_depth.fetch_add(1, Ordering::SeqCst);
        let _guard = TxDepthGuard(&self.tx_depth);

        if depth == 0 {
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
        } else {
            let sp = format!("sp_{depth}");
            self.conn.execute_batch(&format!("SAVEPOINT {sp}"))?;
            match f(self) {
                Ok(val) => {
                    self.conn
                        .execute_batch(&format!("RELEASE SAVEPOINT {sp}"))?;
                    Ok(val)
                }
                Err(err) => {
                    let _ = self.conn.execute_batch(&format!(
                        "ROLLBACK TO SAVEPOINT {sp}; RELEASE SAVEPOINT {sp};"
                    ));
                    Err(err)
                }
            }
        }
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

    pub fn clear_all(&self) -> Result<()> {
        self.conn.execute_batch(
            "
            DELETE FROM community_subgroups;
            DELETE FROM communities;
            DELETE FROM chat_drafts;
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
