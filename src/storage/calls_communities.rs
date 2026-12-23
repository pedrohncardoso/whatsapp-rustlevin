use std::collections::HashMap;

use anyhow::Result;
use chrono::{Local, TimeZone};
use rusqlite::params;

use crate::models::{
    CallLogEntry, CallOutcome, CommunitySubgroup, CommunitySummary, strip_device_suffix,
};

use super::{AppStorage, call_outcome_from_str, call_outcome_to_str};

impl AppStorage {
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

}
