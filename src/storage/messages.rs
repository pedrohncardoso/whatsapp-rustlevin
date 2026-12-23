use std::collections::{HashMap, HashSet};
use std::path::Path;

use anyhow::Result;
use rusqlite::{OptionalExtension, params};

use crate::models::{
    ChatMediaKind, ChatMessage, ContactCardData, LocationData, MediaDownloadState,
    MessageMediaInfo, MessageReactionSummary, MessageReceiptStatus, PollMessageData,
    classify_message_media, display_name_from_jid, format_phone_number, is_raw_identifier,
    resolve_mentions_in_text, strip_device_suffix,
};

use super::contacts::ContactDirectory;
use super::{AppStorage, media_kind_from_str};

impl AppStorage {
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

}
