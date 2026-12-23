use std::collections::HashSet;
use std::path::Path;

use anyhow::Result;
use rusqlite::{OptionalExtension, params};

use crate::models::{
    ChatMediaKind, MediaDownloadState, MessageMediaInfo, RecentStickerItem,
};

use super::{AppStorage, media_kind_from_str, media_kind_to_str};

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

impl AppStorage {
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

}
