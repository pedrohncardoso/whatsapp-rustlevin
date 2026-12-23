use std::collections::{HashMap, HashSet};

use anyhow::Result;
use rusqlite::{OptionalExtension, params};

use crate::models::{
    ContactCardData, LocationData, PollMessageData, PollOptionView, strip_device_suffix,
};

use super::AppStorage;

impl AppStorage {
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

}
