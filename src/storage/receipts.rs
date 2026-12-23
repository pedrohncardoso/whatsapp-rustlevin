use std::collections::HashMap;

use anyhow::Result;
use chrono::Utc;
use rusqlite::{OptionalExtension, params};

use crate::models::{
    MessageReceiptEntry, MessageReceiptStatus, format_phone_number, strip_device_suffix,
};

use super::{AppStorage, merge_opt_ts};

impl AppStorage {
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

}
