use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::Utc;
use tokio::sync::{Semaphore, mpsc};
use tokio::task::JoinSet;
use whatsapp_rust::prelude::*;
use whatsapp_rust::waproto::whatsapp as wa;

use crate::models::{CallOutcome, CommunitySubgroup, WaEvent, strip_device_suffix};
use crate::storage::AppStorage;

use super::channels::refresh_channels;
use super::{COMMUNITY_SUBGROUP_CONCURRENCY, COMMUNITY_SYNC_TIMEOUT_SECS};

pub(super) fn map_call_result_to_outcome(result: Option<wa::call_log_record::CallResult>) -> CallOutcome {
    use wa::call_log_record::CallResult;
    match result {
        Some(CallResult::CONNECTED | CallResult::ACCEPTEDELSEWHERE | CallResult::ONGOING) => {
            CallOutcome::Connected
        }
        Some(CallResult::REJECTED) => CallOutcome::Rejected,
        Some(CallResult::CANCELLED) => CallOutcome::Cancelled,
        Some(CallResult::MISSED | CallResult::ABANDONED) => CallOutcome::Missed,
        _ => CallOutcome::Unavailable,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ParsedCallLog {
    pub(super) call_id: String,
    pub(super) peer_jid: String,
    pub(super) is_group: bool,
    pub(super) is_video: bool,
    pub(super) from_me: bool,
    pub(super) outcome: CallOutcome,
    pub(super) start_time: i64,
    pub(super) duration_secs: u32,
}

pub(super) fn jid_matches_own(candidate: &str, my_jids: &[String]) -> bool {
    let clean = strip_device_suffix(candidate);
    if clean.is_empty() {
        return false;
    }
    let cand_user = clean.split('@').next().unwrap_or(&clean);
    my_jids.iter().any(|own| {
        let own_clean = strip_device_suffix(own);
        own_clean == clean || (!cand_user.is_empty() && own_clean.split('@').next() == Some(cand_user))
    })
}

pub(super) fn parse_call_log_record(
    record: &wa::CallLogRecord,
    call_id_override: Option<&str>,
    creator_override: Option<&str>,
    from_me_override: Option<bool>,
    my_jids: &[String],
) -> Option<ParsedCallLog> {
    let call_id = call_id_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| record.call_id.as_deref().map(str::trim).filter(|s| !s.is_empty()))?
        .to_string();

    let creator = creator_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            record
                .call_creator_jid
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .map(strip_device_suffix);

    let from_me = from_me_override
        .or_else(|| creator.as_deref().map(|c| jid_matches_own(c, my_jids)))
        .unwrap_or(false);

    let group_jid = record
        .group_jid
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(strip_device_suffix);

    let is_group = group_jid.is_some();

    let first_non_own_participant = record
        .participants
        .iter()
        .filter_map(|p| p.user_jid.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(strip_device_suffix)
        .find(|j| !jid_matches_own(j, my_jids));

    let peer_jid = if let Some(gjid) = group_jid {
        gjid
    } else if !from_me {
        creator
            .filter(|c| !jid_matches_own(c, my_jids))
            .or(first_non_own_participant)?
    } else {
        first_non_own_participant.or(creator)?
    };

    if peer_jid.is_empty() {
        return None;
    }

    let is_video = record.is_video.unwrap_or(false);
    let outcome = map_call_result_to_outcome(record.call_result);
    let start_time = record
        .start_time
        .filter(|&t| t > 0)
        .unwrap_or_else(|| Utc::now().timestamp());
    let duration_secs = record.duration.unwrap_or(0).max(0).min(u32::MAX as i64) as u32;

    Some(ParsedCallLog {
        call_id,
        peer_jid,
        is_group,
        is_video,
        from_me,
        outcome,
        start_time,
        duration_secs,
    })
}

pub(super) fn persist_call_log(store: &AppStorage, parsed: &ParsedCallLog) -> bool {
    store
        .upsert_call_log(
            &parsed.call_id,
            &parsed.peer_jid,
            parsed.is_group,
            parsed.is_video,
            parsed.from_me,
            parsed.outcome,
            parsed.start_time,
            parsed.duration_secs,
        )
        .is_ok()
}

pub(super) async fn refresh_communities(
    client: &Arc<Client>,
    storage: &Arc<Mutex<AppStorage>>,
    evt_tx: &mpsc::UnboundedSender<WaEvent>,
) {
    let list_res = tokio::time::timeout(
        Duration::from_secs(COMMUNITY_SYNC_TIMEOUT_SECS + 4),
        client.community().list_participating(),
    )
    .await;
    let Ok(Ok(communities)) = list_res else {
        let _ = evt_tx.send(WaEvent::CommunitiesUpdated);
        return;
    };

    let joined_group_jids: HashSet<String> = storage
        .lock()
        .ok()
        .map(|s| {
            s.load_chats()
                .unwrap_or_default()
                .into_iter()
                .filter(|c| c.is_group)
                .map(|c| strip_device_suffix(&c.jid))
                .collect()
        })
        .unwrap_or_default();

    let sem = Arc::new(Semaphore::new(COMMUNITY_SUBGROUP_CONCURRENCY));
    let mut join_set = JoinSet::new();
    for ov in communities {
        let c = client.clone();
        let sem_c = sem.clone();
        let joined_ref = joined_group_jids.clone();
        join_set.spawn(async move {
            let _permit = sem_c.acquire().await.ok();
            let jid_str = ov.id.to_string();
            let name = ov
                .subject
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "Comunidade".to_string());
            let subgroups = tokio::time::timeout(
                Duration::from_secs(COMMUNITY_SYNC_TIMEOUT_SECS),
                c.community().get_subgroups(&ov.id),
            )
            .await
            .ok()
            .and_then(Result::ok)
            .map(|list| {
                list.into_iter()
                    .map(|sg| {
                        let sg_jid = strip_device_suffix(&sg.id.to_string());
                        CommunitySubgroup {
                            joined: sg.is_default_sub_group || joined_ref.contains(&sg_jid),
                            jid: sg_jid,
                            name: if sg.subject.trim().is_empty() {
                                "Subgrupo".to_string()
                            } else {
                                sg.subject
                            },
                            avatar_path: None,
                            is_announcement: sg.is_default_sub_group,
                            participant_count: sg.participant_count.unwrap_or(0) as usize,
                        }
                    })
                    .collect::<Vec<_>>()
            });
            (jid_str, name, subgroups)
        });
    }

    let mut results = Vec::new();
    while let Some(Ok(item)) = join_set.join_next().await {
        results.push(item);
    }

    if let Ok(store) = storage.lock() {
        let _ = store.run_in_transaction(|s| {
            for (jid_str, name, subgroups_opt) in &results {
                let _ = s.upsert_community(jid_str, name, None, None);
                if let Some(subgroups) = subgroups_opt {
                    let _ = s.replace_community_subgroups(jid_str, subgroups);
                }
            }
            Ok(())
        });
    }
    let _ = evt_tx.send(WaEvent::CommunitiesUpdated);
}

pub(super) async fn sync_channels_and_communities(
    client: Arc<Client>,
    storage: Arc<Mutex<AppStorage>>,
    evt_tx: mpsc::UnboundedSender<WaEvent>,
) {
    tokio::join!(
        refresh_channels(&client, &storage, &evt_tx),
        refresh_communities(&client, &storage, &evt_tx),
    );
}
