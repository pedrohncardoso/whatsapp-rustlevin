use std::path::Path;

use anyhow::{Context, Result};
use rusqlite::{Connection, params};

use crate::models::{Chat, ChatMessage};

pub struct AppStorage {
    conn: Connection,
}

impl AppStorage {
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Self> {
        let conn = Connection::open(path.as_ref())
            .with_context(|| format!("falha ao abrir banco {}", path.as_ref().display()))?;
        let storage = Self { conn };
        storage.init_schema()?;
        Ok(storage)
    }

    #[cfg(test)]
    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory().context("falha ao abrir SQLite em memória")?;
        let storage = Self { conn };
        storage.init_schema()?;
        Ok(storage)
    }

    fn init_schema(&self) -> Result<()> {
        self.conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            CREATE TABLE IF NOT EXISTS chats (
                jid TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                last_message TEXT NOT NULL,
                last_timestamp INTEGER NOT NULL,
                unread_count INTEGER NOT NULL DEFAULT 0,
                is_group INTEGER NOT NULL DEFAULT 0
            );
            CREATE TABLE IF NOT EXISTS messages (
                id TEXT PRIMARY KEY,
                chat_jid TEXT NOT NULL,
                sender TEXT NOT NULL,
                sender_name TEXT NOT NULL,
                body TEXT NOT NULL,
                timestamp INTEGER NOT NULL,
                from_me INTEGER NOT NULL DEFAULT 0
            );
            CREATE INDEX IF NOT EXISTS idx_messages_chat_timestamp
                ON messages (chat_jid, timestamp);
            ",
        )?;
        Ok(())
    }

    pub fn upsert_chat(&self, chat: &Chat) -> Result<()> {
        self.conn.execute(
            "
            INSERT INTO chats (jid, name, last_message, last_timestamp, unread_count, is_group)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6)
            ON CONFLICT(jid) DO UPDATE SET
                name = CASE
                    WHEN excluded.name != '' AND excluded.name != excluded.jid THEN excluded.name
                    ELSE chats.name
                END,
                last_message = CASE
                    WHEN excluded.last_timestamp >= chats.last_timestamp AND excluded.last_message != ''
                        THEN excluded.last_message
                    ELSE chats.last_message
                END,
                last_timestamp = MAX(chats.last_timestamp, excluded.last_timestamp),
                unread_count = excluded.unread_count,
                is_group = MAX(chats.is_group, excluded.is_group)
            ",
            params![
                chat.jid,
                chat.name,
                chat.last_message,
                chat.last_timestamp,
                chat.unread_count,
                chat.is_group as i32,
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
        let fallback_name = name
            .filter(|n| !n.trim().is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| crate::models::display_name_from_jid(jid));
        let unread_delta: u32 = if increment_unread { 1 } else { 0 };

        self.conn.execute(
            "
            INSERT INTO chats (jid, name, last_message, last_timestamp, unread_count, is_group)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6)
            ON CONFLICT(jid) DO UPDATE SET
                name = CASE
                    WHEN ?7 IS NOT NULL AND ?7 != '' THEN ?7
                    ELSE chats.name
                END,
                last_message = CASE
                    WHEN excluded.last_timestamp >= chats.last_timestamp THEN excluded.last_message
                    ELSE chats.last_message
                END,
                last_timestamp = MAX(chats.last_timestamp, excluded.last_timestamp),
                unread_count = chats.unread_count + ?5,
                is_group = MAX(chats.is_group, excluded.is_group)
            ",
            params![
                jid,
                fallback_name,
                last_message,
                timestamp,
                unread_delta,
                is_group as i32,
                name.filter(|n| !n.trim().is_empty()),
            ],
        )?;
        Ok(())
    }

    pub fn insert_message(&self, msg: &ChatMessage) -> Result<()> {
        self.conn.execute(
            "
            INSERT OR IGNORE INTO messages (id, chat_jid, sender, sender_name, body, timestamp, from_me)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
            ",
            params![
                msg.id,
                msg.chat_jid,
                msg.sender,
                msg.sender_name,
                msg.body,
                msg.timestamp,
                msg.from_me as i32,
            ],
        )?;
        Ok(())
    }

    pub fn load_chats(&self) -> Result<Vec<Chat>> {
        let mut stmt = self.conn.prepare(
            "
            SELECT jid, name, last_message, last_timestamp, unread_count, is_group
            FROM chats
            ORDER BY last_timestamp DESC, name ASC
            ",
        )?;

        let rows = stmt.query_map([], |row| {
            Ok(Chat {
                jid: row.get(0)?,
                name: row.get(1)?,
                last_message: row.get(2)?,
                last_timestamp: row.get(3)?,
                unread_count: row.get(4)?,
                is_group: row.get::<_, i32>(5)? != 0,
            })
        })?;

        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    pub fn load_messages(&self, chat_jid: &str, limit: usize) -> Result<Vec<ChatMessage>> {
        let mut stmt = self.conn.prepare(
            "
            SELECT id, chat_jid, sender, sender_name, body, timestamp, from_me
            FROM (
                SELECT id, chat_jid, sender, sender_name, body, timestamp, from_me
                FROM messages
                WHERE chat_jid = ?1
                ORDER BY timestamp DESC, id DESC
                LIMIT ?2
            )
            ORDER BY timestamp ASC, id ASC
            ",
        )?;

        let rows = stmt.query_map(params![chat_jid, limit as i64], |row| {
            Ok(ChatMessage {
                id: row.get(0)?,
                chat_jid: row.get(1)?,
                sender: row.get(2)?,
                sender_name: row.get(3)?,
                body: row.get(4)?,
                timestamp: row.get(5)?,
                from_me: row.get::<_, i32>(6)? != 0,
            })
        })?;

        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    pub fn mark_chat_read(&self, chat_jid: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE chats SET unread_count = 0 WHERE jid = ?1",
            params![chat_jid],
        )?;
        Ok(())
    }

    pub fn clear_all(&self) -> Result<()> {
        self.conn
            .execute_batch("DELETE FROM messages; DELETE FROM chats;")?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upserts_and_orders_chats_by_timestamp_desc() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;

        storage.upsert_chat(&Chat {
            jid: "1@s.whatsapp.net".into(),
            name: "Alice".into(),
            last_message: "Oi".into(),
            last_timestamp: 100,
            unread_count: 1,
            is_group: false,
        })?;
        storage.upsert_chat(&Chat {
            jid: "2@s.whatsapp.net".into(),
            name: "Bob".into(),
            last_message: "Tudo bem?".into(),
            last_timestamp: 200,
            unread_count: 2,
            is_group: false,
        })?;

        let chats = storage.load_chats()?;
        assert_eq!(chats.len(), 2);
        assert_eq!(chats[0].jid, "2@s.whatsapp.net");
        assert_eq!(chats[1].jid, "1@s.whatsapp.net");
        Ok(())
    }

    #[test]
    fn inserts_and_loads_messages_in_chronological_order() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;

        let m2 = ChatMessage {
            id: "m2".into(),
            chat_jid: "1@s.whatsapp.net".into(),
            sender: "1@s.whatsapp.net".into(),
            sender_name: "Alice".into(),
            body: "Segunda".into(),
            timestamp: 20,
            from_me: false,
        };
        let m1 = ChatMessage {
            id: "m1".into(),
            chat_jid: "1@s.whatsapp.net".into(),
            sender: "me".into(),
            sender_name: "Você".into(),
            body: "Primeira".into(),
            timestamp: 10,
            from_me: true,
        };

        storage.insert_message(&m2)?;
        storage.insert_message(&m1)?;
        // Inserção duplicada deve ser ignorada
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
}
