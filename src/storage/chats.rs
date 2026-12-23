use std::collections::HashMap;
use std::path::Path;

use anyhow::Result;
use chrono::Utc;
use rusqlite::{OptionalExtension, params};

use crate::models::{
    Chat, MessageReceiptStatus, digits_only, display_name_from_jid, is_raw_identifier,
    resolve_mentions_in_text, strip_device_suffix,
};

use super::AppStorage;
use super::contacts::phone_lookup_keys;

impl AppStorage {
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
                .execute("DELETE FROM chat_drafts WHERE chat_jid = ?1", params![chat_jid])?;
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

    pub fn mark_chat_read(&self, chat_jid: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE chats SET unread_count = 0 WHERE jid = ?1",
            params![chat_jid],
        )?;
        Ok(())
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

    pub(super) fn recompute_chat_preview(&self, chat_jid: &str) -> Result<()> {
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

    pub fn upsert_chat_draft(&self, chat_jid: &str, body: &str) -> Result<()> {
        if body.trim().is_empty() {
            self.conn.execute(
                "DELETE FROM chat_drafts WHERE chat_jid = ?1",
                params![chat_jid],
            )?;
        } else {
            let now = Utc::now().timestamp();
            self.conn.execute(
                "INSERT INTO chat_drafts (chat_jid, body, updated_at)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(chat_jid) DO UPDATE SET body = excluded.body, updated_at = excluded.updated_at",
                params![chat_jid, body, now],
            )?;
        }
        Ok(())
    }

    pub fn load_all_chat_drafts(&self) -> Result<HashMap<String, String>> {
        let mut map = HashMap::new();
        let mut stmt = self
            .conn
            .prepare("SELECT chat_jid, body FROM chat_drafts WHERE TRIM(body) != ''")?;
        let rows = stmt.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?;
        for row in rows.flatten() {
            map.insert(row.0, row.1);
        }
        Ok(map)
    }

    pub fn set_chat_ephemeral_expiration(&self, chat_jid: &str, duration_secs: u32) -> Result<()> {
        self.conn.execute(
            "UPDATE chats SET ephemeral_expiration = ?2 WHERE jid = ?1",
            params![chat_jid, duration_secs],
        )?;
        Ok(())
    }

    pub fn get_chat_ephemeral_expiration(&self, chat_jid: &str) -> u32 {
        self.conn
            .query_row(
                "SELECT ephemeral_expiration FROM chats WHERE jid = ?1",
                params![chat_jid],
                |row| row.get::<_, u32>(0),
            )
            .optional()
            .ok()
            .flatten()
            .unwrap_or(0)
    }

    pub(super) fn load_chats_raw(&self) -> Result<Vec<Chat>> {
        let mut stmt = self.conn.prepare(
            "
            SELECT c.jid, c.name, c.phone_number, c.avatar_path, c.last_message, c.last_timestamp,
                   c.unread_count, c.is_group, c.is_pinned, c.is_muted, c.is_favorite,
                   c.is_archived, c.pinned_message_id, c.is_blocked, c.ephemeral_expiration,
                   d.body
            FROM chats c
            LEFT JOIN chat_drafts d ON d.chat_jid = c.jid
            WHERE c.jid NOT LIKE '%@newsletter' AND c.jid != 'status@broadcast'
            ORDER BY c.is_pinned DESC, c.last_timestamp DESC, c.name ASC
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
                ephemeral_expiration: row.get::<_, u32>(14).unwrap_or(0),
                draft: row.get::<_, Option<String>>(15)?.filter(|s| !s.trim().is_empty()),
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

}
