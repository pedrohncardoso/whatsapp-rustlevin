use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use anyhow::Result;
use chrono::Utc;
use rusqlite::{OptionalExtension, params};

use crate::avatars;
use crate::models::{
    ChatMediaKind, CommonGroupItem, ContactProfileData, GroupInfoData, GroupParticipantView,
    SharedItem, SharedItemsBundle, SharedLinkItem, classify_message_media, digits_only,
    display_name_from_jid, extract_links_from_text, format_phone_number, is_raw_identifier,
    resolve_mentions_in_text, strip_device_suffix,
};

use super::{AppStorage, AvatarCacheEntry};

/// Gera variantes equivalentes de telefone brasileiro (com e sem o 9º dígito).
pub(super) fn phone_lookup_keys(digits: &str) -> Vec<String> {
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

pub(super) struct ContactDirectory {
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
    pub(super) fn resolve_jid(&self, jid: &str) -> Option<(String, bool)> {
        let indices = self.connected_indices_for_jid(jid);
        if indices.is_empty() {
            return None;
        }
        self.best_name_from_indices(&indices)
    }

    /// Mapa de dígitos (LID e telefone, incluindo variantes BR 12/13) para nome resolvido.
    pub(super) fn digits_map(&self) -> HashMap<String, String> {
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

    pub(super) fn phone_for_jid(&self, jid: &str) -> Option<String> {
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

    pub(super) fn about_for_jid(&self, jid: &str) -> Option<String> {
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

    pub(super) fn canonical_identity_key(&self, jid: &str) -> String {
        if let Some(phone) = self.phone_for_jid(jid) {
            let keys = phone_lookup_keys(&phone);
            return format!("pn:{}", keys.into_iter().min().unwrap_or(phone));
        }
        format!("jid:{}", strip_device_suffix(jid))
    }

    pub(super) fn all_aliases(&self, jid: &str) -> Vec<String> {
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

impl AppStorage {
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

    pub(super) fn contact_directory(&self) -> Arc<ContactDirectory> {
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

    pub(super) fn invalidate_contact_directory(&self) {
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

    pub(super) fn load_chat_names_and_avatars(&self) -> (HashMap<String, String>, HashMap<String, String>) {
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

    pub(super) fn resolve_peer_name_and_avatar(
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

}
