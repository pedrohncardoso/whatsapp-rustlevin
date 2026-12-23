use std::collections::{HashMap, HashSet};

use anyhow::Result;
use rusqlite::{OptionalExtension, params};

use crate::models::{
    ChannelPost, ChannelSummary, ChatMediaKind, StatusContactGroup, StatusItem, StatusMediaKind,
    strip_device_suffix,
};

use super::contacts::phone_lookup_keys;
use super::{
    AppStorage, StoredMediaCrypto, media_kind_from_str, media_kind_to_str,
    status_kind_to_chat_media_kind, status_media_kind_from_str, status_media_kind_to_str,
};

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

impl AppStorage {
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

}
