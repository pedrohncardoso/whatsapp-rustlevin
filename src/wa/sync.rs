use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::Utc;
use tokio::sync::{Notify, Semaphore, mpsc};
use tokio::task::JoinSet;
use whatsapp_rust::http::HttpRequest;
use whatsapp_rust::prelude::*;
use whatsapp_rust::wacore_binary::JidExt;
use whatsapp_rust::{
    AppStateResyncMode, GroupOverviewResult, ProfilePictureLookup, ProfilePictureRequest,
    ProfilePictureTarget, ProfilePictureType, WAPatchName,
};

use crate::avatars;
use crate::models::{WaEvent, digits_only, is_raw_identifier, strip_device_suffix};
use crate::storage::AppStorage;

use super::write_batching::{StorageWriteOp, WriteBatcher};
use super::{
    AVATAR_CONCURRENCY, AVATAR_FOUND_TTL_SECS, AVATAR_NOT_FOUND_TTL_SECS,
    GROUP_AVATAR_CONCURRENCY, GROUP_OVERVIEW_BATCH_SIZE, NEWSLETTER_TIMEOUT_SECS,
    PIC_LOOKUP_TIMEOUT_SECS, REFRESH_DEBOUNCE_MS, REFRESH_MAX_WAIT_MS, WA_MEDIA_HOST,
};

pub(super) fn spawn_refresh_debouncer(
    storage: Arc<Mutex<AppStorage>>,
    evt_tx: mpsc::UnboundedSender<WaEvent>,
    refresh_notify: Arc<Notify>,
    contact_update_count: Arc<AtomicUsize>,
) {
    tokio::spawn(async move {
        let mut last_logged_contacts = 0usize;
        loop {
            refresh_notify.notified().await;
            let first = Instant::now();
            let max_deadline = first + Duration::from_millis(REFRESH_MAX_WAIT_MS);
            loop {
                let remaining = max_deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    break;
                }
                let wait = remaining.min(Duration::from_millis(REFRESH_DEBOUNCE_MS));
                match tokio::time::timeout(wait, refresh_notify.notified()).await {
                    Ok(()) => continue,
                    Err(_) => break,
                }
            }

            let mut renamed = 0usize;
            let mut previews = 0usize;
            if let Ok(store) = storage.lock() {
                renamed = store.resolve_and_refresh_all_chat_names().unwrap_or(0);
                previews = store.backfill_missing_previews().unwrap_or(0);
            }
            let total_contacts = contact_update_count.load(Ordering::Relaxed);
            if total_contacts != last_logged_contacts {
                tracing::info!(
                    "Contatos atualizados via AppState (total recebido: {total_contacts}, nomes atualizados: {renamed})"
                );
                last_logged_contacts = total_contacts;
            } else if renamed > 0 || previews > 0 {
                tracing::info!(
                    "Metadados atualizados: {renamed} nomes resolvidos, {previews} previews preenchidos"
                );
            }
            let _ = evt_tx.send(WaEvent::ChatsRefreshed);
        }
    });
}

pub(super) async fn sync_metadata_and_avatars(
    client: Arc<Client>,
    storage: Arc<Mutex<AppStorage>>,
    batcher: WriteBatcher,
    evt_tx: mpsc::UnboundedSender<WaEvent>,
    refresh_notify: Arc<Notify>,
) {
    // Fase A: backfill local imediato usando mensagens já salvas
    if let Ok(store) = storage.lock() {
        let _ = store.backfill_push_names_from_messages();
        let _ = store.backfill_missing_previews();
        let _ = store.resolve_and_refresh_all_chat_names();
        let _ = store.repair_and_backfill_receipt_statuses();
    }
    let _ = evt_tx.send(WaEvent::ChatsRefreshed);

    // Fase B: nomes reais dos grupos participantes (+ fallback fetch_overviews/fetch_metadata)
    match client.groups().list_participating().await {
        Ok(groups) => {
            let mut updated = 0usize;
            if let Ok(store) = storage.lock() {
                let _ = store.run_in_transaction(|s| {
                    for g in &groups {
                        let gid = g.id.to_string();
                        if let Some(count) = g.participant_count
                            && count > 0
                        {
                            let _ = s.upsert_group_participant_count(&gid, count as usize);
                        }
                        if let Some(subject) = g
                            .subject
                            .as_deref()
                            .map(str::trim)
                            .filter(|name| !name.is_empty())
                        {
                            let _ =
                                s.upsert_contact(&gid, Some(subject), None, None, None, None);
                            if s.update_chat_name_if_better(&gid, subject, true)
                                .unwrap_or(false)
                            {
                                updated += 1;
                            }
                        }
                    }
                    Ok(())
                });
                let reconciled = store.reconcile_group_message_statuses().unwrap_or(0);
                if reconciled > 0 {
                    tracing::info!("Status de {reconciled} mensagens de grupo reconciliados");
                }
            }
            tracing::info!(
                "Grupos sincronizados: {} encontrados, {} nomes atualizados",
                groups.len(),
                updated
            );
            refresh_notify.notify_one();
        }
        Err(e) => {
            tracing::warn!("Falha ao listar grupos participantes: {e}");
        }
    }

    // Fallback para grupos ainda sem nome real no banco local
    let unnamed_groups: Vec<Jid> = storage
        .lock()
        .ok()
        .and_then(|s| s.load_chats().ok())
        .unwrap_or_default()
        .into_iter()
        .filter(|c| c.is_group && is_raw_identifier(&c.name, &c.jid))
        .filter_map(|c| c.jid.parse::<Jid>().ok())
        .collect();

    if !unnamed_groups.is_empty() {
        let mut fallback_updated = 0usize;
        for chunk in unnamed_groups.chunks(GROUP_OVERVIEW_BATCH_SIZE) {
            match client.groups().fetch_overviews(chunk).await {
                Ok(results) => {
                    let mut truncated = Vec::new();
                    if let Ok(store) = storage.lock() {
                        let _ = store.run_in_transaction(|s| {
                            for res in results {
                                match res {
                                    GroupOverviewResult::Found(overview) => {
                                        let gid = overview.id.to_string();
                                        if let Some(count) = overview.participant_count
                                            && count > 0
                                        {
                                            let _ = s.upsert_group_participant_count(
                                                &gid,
                                                count as usize,
                                            );
                                        }
                                        if let Some(subject) = overview
                                            .subject
                                            .as_deref()
                                            .map(str::trim)
                                            .filter(|name| !name.is_empty())
                                        {
                                            let _ = s.upsert_contact(
                                                &gid,
                                                Some(subject),
                                                None,
                                                None,
                                                None,
                                                None,
                                            );
                                            if s.update_chat_name_if_better(&gid, subject, true)
                                                .unwrap_or(false)
                                            {
                                                fallback_updated += 1;
                                            }
                                        }
                                    }
                                    GroupOverviewResult::Truncated { id, .. } => {
                                        truncated.push(id);
                                    }
                                    _ => {}
                                }
                            }
                            Ok(())
                        });
                    }
                    for gid in truncated {
                        if let Ok(meta) = client.groups().fetch_metadata(&gid).await
                            && let Some(subject) = meta
                                .subject
                                .as_deref()
                                .map(str::trim)
                                .filter(|name| !name.is_empty())
                        {
                            let gid_str = gid.to_string();
                            if let Ok(store) = storage.lock() {
                                let _ = store.upsert_contact(
                                    &gid_str,
                                    Some(subject),
                                    None,
                                    None,
                                    None,
                                    None,
                                );
                                if store
                                    .update_chat_name_if_better(&gid_str, subject, true)
                                    .unwrap_or(false)
                                {
                                    fallback_updated += 1;
                                }
                            }
                        }
                    }
                }
                Err(e) => {
                    tracing::warn!("Falha no fallback fetch_overviews de grupos: {e}");
                }
            }
        }
        if fallback_updated > 0 {
            tracing::info!("Fallback de grupos resolveu {fallback_updated} nomes");
            refresh_notify.notify_one();
        }
    }

    // Fase B2: nomes e fotos de canais (@newsletter)
    let newsletter_jids: Vec<Jid> = storage
        .lock()
        .ok()
        .and_then(|s| s.load_chats().ok())
        .unwrap_or_default()
        .into_iter()
        .filter(|c| c.jid.ends_with("@newsletter"))
        .filter_map(|c| c.jid.parse::<Jid>().ok())
        .collect();

    if !newsletter_jids.is_empty() {
        let mut newsletter_resolved = 0usize;
        let mut seen_newsletters = std::collections::HashSet::new();

        if let Ok(Ok(subs)) = tokio::time::timeout(
            Duration::from_secs(NEWSLETTER_TIMEOUT_SECS),
            client.newsletter().list_subscribed(),
        )
        .await
        {
            for meta in subs {
                let jid_str = meta.jid.to_string();
                let name = meta.name.trim();
                seen_newsletters.insert(jid_str.clone());
                if !name.is_empty() {
                    if let Ok(store) = storage.lock() {
                        let _ = store.upsert_contact(&jid_str, Some(name), None, None, None, None);
                        if store
                            .update_chat_name_if_better(&jid_str, name, true)
                            .unwrap_or(false)
                        {
                            newsletter_resolved += 1;
                        }
                    }
                }
                if let Some(url) = meta
                    .preview_url
                    .as_deref()
                    .or(meta.picture_url.as_deref())
                    .filter(|u| !u.is_empty())
                {
                    let needs_pic = storage
                        .lock()
                        .ok()
                        .and_then(|s| s.get_avatar_cache(&jid_str).ok().flatten())
                        .and_then(|e| e.file_path)
                        .map(|p| !Path::new(&p).exists())
                        .unwrap_or(true);
                    if needs_pic {
                        let _ = download_and_save_avatar(
                            &client, &jid_str, "nl", url, &storage, &batcher, &evt_tx,
                        )
                        .await;
                    }
                }
            }
        }

        for jid in newsletter_jids {
            let jid_str = jid.to_string();
            if seen_newsletters.contains(&jid_str) {
                continue;
            }
            match tokio::time::timeout(
                Duration::from_secs(NEWSLETTER_TIMEOUT_SECS),
                client.newsletter().get_metadata(&jid),
            )
            .await
            {
                Ok(Ok(meta)) => {
                    let name = meta.name.trim();
                    if !name.is_empty() {
                        if let Ok(store) = storage.lock() {
                            let _ =
                                store.upsert_contact(&jid_str, Some(name), None, None, None, None);
                            if store
                                .update_chat_name_if_better(&jid_str, name, true)
                                .unwrap_or(false)
                            {
                                newsletter_resolved += 1;
                            }
                        }
                    }
                    if let Some(url) = meta
                        .preview_url
                        .as_deref()
                        .or(meta.picture_url.as_deref())
                        .filter(|u| !u.is_empty())
                    {
                        let _ = download_and_save_avatar(
                            &client, &jid_str, "nl", url, &storage, &batcher, &evt_tx,
                        )
                        .await;
                    }
                }
                Ok(Err(e)) => {
                    tracing::warn!("Falha ao obter metadados do canal {jid_str}: {e}");
                }
                Err(_) => {
                    tracing::warn!("Timeout ao obter metadados do canal {jid_str}");
                }
            }
        }

        if newsletter_resolved > 0 {
            tracing::info!("Canais (@newsletter) resolvidos: {newsletter_resolved}");
            refresh_notify.notify_one();
        }
    }

    // Fase C: resolução LID <-> PN para TODAS conversas, remetentes de grupo e menções @<código>
    let lid_jids: Vec<String> = storage
        .lock()
        .ok()
        .and_then(|s| s.list_unresolved_lid_jids().ok())
        .unwrap_or_default();

    let mut lid_resolved = 0usize;
    let mut resolved_pairs: Vec<(String, String, String)> = Vec::new();
    for lid_str in &lid_jids {
        let Ok(lid_jid) = lid_str.parse::<Jid>() else {
            continue;
        };
        if let Ok(Some(entry)) = client.get_lid_pn_entry(&lid_jid).await {
            resolved_pairs.push((
                lid_str.clone(),
                entry.phone_number.to_string(),
                entry.lid.to_string(),
            ));
        }
    }
    if !resolved_pairs.is_empty()
        && let Ok(store) = storage.lock()
    {
        let _ = store.run_in_transaction(|s| {
            for (lid_str, pn, lid) in &resolved_pairs {
                let _ = s.upsert_contact(lid_str, None, None, None, Some(pn), Some(lid));
                let _ = s.update_chat_phone(lid_str, pn);
                lid_resolved += 1;
            }
            Ok(())
        });
    }
    if lid_resolved > 0 {
        tracing::info!(
            "LID->PN resolvidos localmente: {lid_resolved} (de {} pendentes)",
            lid_jids.len()
        );
        refresh_notify.notify_one();
    }

    // Inicia download paralelo de fotos (chats + participantes recentes de grupos)
    // sem bloquear na ressincronização de AppState.
    let pic_client = client.clone();
    let pic_storage = storage.clone();
    let pic_batcher = batcher.clone();
    let pic_evt = evt_tx.clone();
    let pics_task = tokio::spawn(async move {
        sync_profile_pictures(pic_client, pic_storage, pic_batcher, pic_evt).await;
    });

    // Fase D: ressincronização individual de cada coleção do AppState para que um
    // MAC mismatch em RegularHigh (muito grande) não impeça CriticalUnblockLow / RegularLow.
    let saved_count = storage
        .lock()
        .ok()
        .map(|s| s.saved_contact_count())
        .unwrap_or(0);
    let contacts_done = storage
        .lock()
        .ok()
        .and_then(|s| s.get_meta("contacts_resynced_v2").ok().flatten())
        .as_deref()
        == Some("1")
        && saved_count >= 5;
    let flags_done = storage
        .lock()
        .ok()
        .and_then(|s| s.get_meta("chat_flags_resynced_v2").ok().flatten())
        .as_deref()
        == Some("1");

    if !contacts_done {
        tracing::info!("Sincronizando AppState (contatos): CriticalUnblockLow");
        match client
            .resync_app_state([WAPatchName::CriticalUnblockLow], AppStateResyncMode::Snapshot)
            .await
        {
            Ok(report) if report.all_synced() => {
                if let Ok(store) = storage.lock() {
                    let _ = store.set_meta("contacts_resynced_v2", "1");
                }
                tracing::info!("AppState CriticalUnblockLow sincronizado");
                refresh_notify.notify_one();
            }
            Ok(report) => {
                tracing::warn!(
                    "AppState CriticalUnblockLow incompleto (fatal={:?}, retryable={:?})",
                    report.fatal,
                    report.retryable
                );
            }
            Err(e) => {
                tracing::warn!("Falha ao ressincronizar CriticalUnblockLow: {e}");
            }
        }
    }

    if !flags_done {
        tracing::info!("Sincronizando AppState (flags): RegularLow");
        match client
            .resync_app_state([WAPatchName::RegularLow], AppStateResyncMode::Snapshot)
            .await
        {
            Ok(report) if report.all_synced() => {
                if let Ok(store) = storage.lock() {
                    let _ = store.set_meta("chat_flags_resynced_v2", "1");
                }
                tracing::info!("AppState RegularLow sincronizado");
                refresh_notify.notify_one();
            }
            Ok(report) => {
                tracing::warn!(
                    "AppState RegularLow incompleto (fatal={:?}, retryable={:?})",
                    report.fatal,
                    report.retryable
                );
            }
            Err(e) => {
                tracing::warn!("Falha ao ressincronizar RegularLow: {e}");
            }
        }

        tracing::info!("Sincronizando AppState (incremental): RegularHigh");
        match client
            .resync_app_state([WAPatchName::RegularHigh], AppStateResyncMode::Incremental)
            .await
        {
            Ok(report) if report.all_synced() => {
                tracing::info!("AppState RegularHigh sincronizado (incremental)");
                refresh_notify.notify_one();
            }
            Ok(report) => {
                tracing::warn!(
                    "AppState RegularHigh incompleto (fatal={:?}, retryable={:?})",
                    report.fatal,
                    report.retryable
                );
            }
            Err(e) => {
                tracing::warn!("Falha ao ressincronizar RegularHigh (incremental): {e}");
            }
        }
    }

    // Fase E: fallback de nomes/PN via usync `get_user_info` para contatos e remetentes @lid sem nome
    let mut unresolved_jids: Vec<(String, Jid)> = storage
        .lock()
        .ok()
        .and_then(|s| s.load_chats().ok())
        .unwrap_or_default()
        .into_iter()
        .filter(|c| !c.is_group && is_raw_identifier(&c.name, &c.jid))
        .filter_map(|c| c.jid.parse::<Jid>().ok().map(|j| (c.jid, j)))
        .take(30)
        .collect();

    if let Ok(store) = storage.lock()
        && let Ok(extra_lids) = store.list_unresolved_lid_jids()
    {
        for lid_str in extra_lids.into_iter().take(40) {
            if !unresolved_jids.iter().any(|(s, _)| s == &lid_str)
                && let Ok(j) = lid_str.parse::<Jid>()
            {
                unresolved_jids.push((lid_str, j));
            }
        }
    }

    let unresolved_contacts = unresolved_jids;

    if !unresolved_contacts.is_empty() {
        let jids: Vec<Jid> = unresolved_contacts.iter().map(|(_, j)| j.clone()).collect();
        match client.contacts().get_user_info(&jids).await {
            Ok(infos) => {
                let mut updated = 0usize;
                if let Ok(store) = storage.lock() {
                    let _ = store.run_in_transaction(|s| {
                        for (orig_jid, info) in infos {
                            let orig_str = orig_jid.to_string();
                            let verified = info
                                .verified_name
                                .as_ref()
                                .and_then(|v| v.name.as_deref())
                                .map(str::trim)
                                .filter(|name| !name.is_empty());
                            let pn = info
                                .pn_jid
                                .as_ref()
                                .map(|j| digits_only(&j.to_string()))
                                .filter(|d| !d.is_empty());
                            let lid = info
                                .lid
                                .as_ref()
                                .map(|j| digits_only(&j.to_string()))
                                .filter(|d| !d.is_empty());
                            if verified.is_some() || pn.is_some() || lid.is_some() {
                                let _ = s.upsert_contact(
                                    &orig_str,
                                    verified,
                                    None,
                                    None,
                                    pn.as_deref(),
                                    lid.as_deref(),
                                );
                                if let Some(ref p) = pn {
                                    let _ = s.update_chat_phone(&orig_str, p);
                                }
                                updated += 1;
                            }
                        }
                        Ok(())
                    });
                }
                if updated > 0 {
                    tracing::info!("usync get_user_info atualizou {updated} contatos");
                    refresh_notify.notify_one();
                }
            }
            Err(e) => {
                tracing::warn!("Falha ao consultar get_user_info: {e}");
            }
        }
    }

    let _ = pics_task.await;
}

pub(super) struct AvatarTargetItem {
    jid: String,
    phone_number: Option<String>,
    is_group: bool,
    common_gid: Option<String>,
}

pub(super) async fn sync_profile_pictures(
    client: Arc<Client>,
    storage: Arc<Mutex<AppStorage>>,
    batcher: WriteBatcher,
    evt_tx: mpsc::UnboundedSender<WaEvent>,
) {
    let (chats, group_senders) = storage
        .lock()
        .ok()
        .map(|s| {
            (
                s.load_chats().unwrap_or_default(),
                s.list_recent_group_senders(15, 25).unwrap_or_default(),
            )
        })
        .unwrap_or_default();
    let now = Utc::now().timestamp();

    let mut seen: HashSet<String> = HashSet::new();
    let mut queue: Vec<AvatarTargetItem> = Vec::new();

    // Prioridade 1: conversas (já ordenadas por fixadas + mais recentes)
    for chat in chats {
        if chat.jid.ends_with("@newsletter")
            || chat.jid.ends_with("@broadcast")
            || chat.jid == "status@broadcast"
        {
            continue;
        }
        if !seen.insert(chat.jid.clone()) {
            continue;
        }
        if is_avatar_cache_fresh(&storage, &chat.jid, now) {
            continue;
        }
        queue.push(AvatarTargetItem {
            jid: chat.jid,
            phone_number: chat.phone_number,
            is_group: chat.is_group,
            common_gid: None,
        });
    }

    // Prioridade 2: participantes recentes de grupos (mesmo quem não está na agenda!)
    for (group_jid, sender_jid) in group_senders {
        if sender_jid == "me"
            || sender_jid.ends_with("@g.us")
            || sender_jid.ends_with("@newsletter")
            || sender_jid.ends_with("@broadcast")
        {
            continue;
        }
        if !seen.insert(sender_jid.clone()) {
            continue;
        }
        if is_avatar_cache_fresh(&storage, &sender_jid, now) {
            continue;
        }
        queue.push(AvatarTargetItem {
            jid: sender_jid,
            phone_number: None,
            is_group: false,
            common_gid: Some(group_jid),
        });
    }

    let total_queue = queue.len();
    tracing::info!(
        "Iniciando sincronização paralela de avatares ({AVATAR_CONCURRENCY}x) para {total_queue} alvos"
    );

    let sem = Arc::new(Semaphore::new(AVATAR_CONCURRENCY));
    let rate_limited = Arc::new(AtomicBool::new(false));
    let downloaded = Arc::new(AtomicUsize::new(0));
    let unchanged = Arc::new(AtomicUsize::new(0));
    let not_found = Arc::new(AtomicUsize::new(0));
    let failed = Arc::new(AtomicUsize::new(0));

    let mut set = JoinSet::new();
    for item in queue {
        let client = client.clone();
        let storage = storage.clone();
        let evt_tx = evt_tx.clone();
        let sem = sem.clone();
        let rate_limited = rate_limited.clone();
        let downloaded = downloaded.clone();
        let unchanged = unchanged.clone();
        let not_found = not_found.clone();
        let failed = failed.clone();

        let batcher_c = batcher.clone();
        set.spawn(async move {
            let Ok(_permit) = sem.acquire_owned().await else {
                return;
            };
            if rate_limited.load(Ordering::Relaxed) {
                return;
            }
            match lookup_and_download_avatar(&client, &storage, &batcher_c, &evt_tx, item).await {
                AvatarFetchOutcome::Downloaded => {
                    downloaded.fetch_add(1, Ordering::Relaxed);
                }
                AvatarFetchOutcome::Unchanged => {
                    unchanged.fetch_add(1, Ordering::Relaxed);
                }
                AvatarFetchOutcome::NotFound => {
                    not_found.fetch_add(1, Ordering::Relaxed);
                }
                AvatarFetchOutcome::RateLimited => {
                    rate_limited.store(true, Ordering::Relaxed);
                    failed.fetch_add(1, Ordering::Relaxed);
                }
                AvatarFetchOutcome::Failed => {
                    failed.fetch_add(1, Ordering::Relaxed);
                }
            }
        });
    }

    while set.join_next().await.is_some() {}
    batcher.flush().await;

    tracing::info!(
        "Avatares sincronizados: {} baixados, {} sem mudança, {} sem foto/privado, {} falhas",
        downloaded.load(Ordering::Relaxed),
        unchanged.load(Ordering::Relaxed),
        not_found.load(Ordering::Relaxed),
        failed.load(Ordering::Relaxed),
    );
}

pub(super) async fn fetch_group_participant_avatars(
    client: Arc<Client>,
    storage: Arc<Mutex<AppStorage>>,
    batcher: WriteBatcher,
    evt_tx: mpsc::UnboundedSender<WaEvent>,
    group_jid_str: String,
) {
    let senders: Vec<String> = storage
        .lock()
        .ok()
        .and_then(|s| s.list_senders_for_group(&group_jid_str, 30).ok())
        .unwrap_or_default();

    if senders.is_empty() {
        return;
    }

    // Primeiro resolve LID->PN dos remetentes do grupo (instantâneo via cache local)
    let mut resolved = Vec::new();
    for sender in &senders {
        if sender.ends_with("@lid")
            && let Ok(lid_jid) = sender.parse::<Jid>()
            && let Ok(Some(entry)) = client.get_lid_pn_entry(&lid_jid).await
        {
            resolved.push((
                sender.clone(),
                entry.phone_number.to_string(),
                entry.lid.to_string(),
            ));
        }
    }
    if !resolved.is_empty()
        && let Ok(store) = storage.lock()
    {
        let _ = store.run_in_transaction(|s| {
            for (lid_str, pn, lid) in &resolved {
                let _ = s.upsert_contact(lid_str, None, None, None, Some(pn), Some(lid));
            }
            Ok(())
        });
        let _ = evt_tx.send(WaEvent::ChatsRefreshed);
    }

    let now = Utc::now().timestamp();
    let mut pending = Vec::new();
    for sender in senders {
        if is_avatar_cache_fresh(&storage, &sender, now) {
            continue;
        }
        pending.push(AvatarTargetItem {
            jid: sender,
            phone_number: None,
            is_group: false,
            common_gid: Some(group_jid_str.clone()),
        });
    }

    if pending.is_empty() {
        return;
    }

    let sem = Arc::new(Semaphore::new(GROUP_AVATAR_CONCURRENCY));
    let rate_limited = Arc::new(AtomicBool::new(false));
    let mut set = JoinSet::new();

    for item in pending {
        let client = client.clone();
        let storage = storage.clone();
        let evt_tx = evt_tx.clone();
        let sem = sem.clone();
        let rate_limited = rate_limited.clone();

        let batcher_c = batcher.clone();
        set.spawn(async move {
            let Ok(_permit) = sem.acquire_owned().await else {
                return;
            };
            if rate_limited.load(Ordering::Relaxed) {
                return;
            }
            if matches!(
                lookup_and_download_avatar(&client, &storage, &batcher_c, &evt_tx, item).await,
                AvatarFetchOutcome::RateLimited
            ) {
                rate_limited.store(true, Ordering::Relaxed);
            }
        });
    }

    while set.join_next().await.is_some() {}
    batcher.flush().await;
}

pub(super) enum AvatarFetchOutcome {
    Downloaded,
    Unchanged,
    NotFound,
    RateLimited,
    Failed,
}

pub(super) fn is_avatar_cache_fresh(storage: &Arc<Mutex<AppStorage>>, jid: &str, now: i64) -> bool {
    let cache = storage
        .lock()
        .ok()
        .and_then(|s| s.get_avatar_cache(jid).ok().flatten());
    let Some(entry) = cache else {
        return false;
    };
    let file_exists = entry
        .file_path
        .as_deref()
        .map(|p| Path::new(p).exists())
        .unwrap_or(false);
    if file_exists && (now - entry.checked_at) < AVATAR_FOUND_TTL_SECS {
        return true;
    }
    if entry.not_found && (now - entry.checked_at) < AVATAR_NOT_FOUND_TTL_SECS {
        return true;
    }
    false
}

pub(super) async fn lookup_and_download_avatar(
    client: &Arc<Client>,
    storage: &Arc<Mutex<AppStorage>>,
    batcher: &WriteBatcher,
    evt_tx: &mpsc::UnboundedSender<WaEvent>,
    item: AvatarTargetItem,
) -> AvatarFetchOutcome {
    let Ok(parsed_jid) = item.jid.parse::<Jid>() else {
        return AvatarFetchOutcome::Failed;
    };
    let target_jid = parsed_jid.to_non_ad();

    let existing_id = storage.lock().ok().and_then(|s| {
        let entry = s.get_avatar_cache(&item.jid).ok().flatten()?;
        let exists = entry
            .file_path
            .as_deref()
            .map(|p| Path::new(p).exists())
            .unwrap_or(false);
        if exists { entry.picture_id } else { None }
    });

    let common_gid_parsed = item.common_gid.as_deref().and_then(|g| g.parse::<Jid>().ok());
    let timeout_dur = Duration::from_secs(PIC_LOOKUP_TIMEOUT_SECS);
    let target = if item.is_group {
        ProfilePictureTarget::Group(&target_jid)
    } else {
        ProfilePictureTarget::Contact(&target_jid)
    };
    let req = ProfilePictureRequest::new(target, ProfilePictureType::Preview)
        .existing_id(existing_id.as_deref())
        .common_gid(common_gid_parsed.as_ref())
        .timeout(Some(timeout_dur));

    let mut result = match tokio::time::timeout(
        timeout_dur + Duration::from_secs(1),
        client.pictures().lookup(req),
    )
    .await
    {
        Ok(r) => Some(r),
        Err(_) => {
            tracing::warn!("Timeout ao consultar foto de {}", item.jid);
            None
        }
    };

    if matches!(
        result,
        Some(Ok(
            ProfilePictureLookup::NotFound | ProfilePictureLookup::NotAuthorized
        ))
    ) {
        if item.is_group {
            let comm_req = ProfilePictureRequest::new(
                ProfilePictureTarget::Community(&target_jid),
                ProfilePictureType::Preview,
            )
            .existing_id(existing_id.as_deref())
            .timeout(Some(timeout_dur));
            if let Ok(r) = tokio::time::timeout(
                timeout_dur + Duration::from_secs(1),
                client.pictures().lookup(comm_req),
            )
            .await
            {
                result = Some(r);
            }
        } else if item.jid.ends_with("@lid") {
            let mut pn_opt = item.phone_number.clone();
            if pn_opt.is_none()
                && let Ok(Some(entry)) = client.get_lid_pn_entry(&target_jid).await
            {
                pn_opt = Some(entry.phone_number.to_string());
            }
            if let Some(ref pn) = pn_opt {
                let pn_jid = Jid::pn(pn.as_str());
                let retry_req = ProfilePictureRequest::new(
                    ProfilePictureTarget::Contact(&pn_jid),
                    ProfilePictureType::Preview,
                )
                .existing_id(existing_id.as_deref())
                .common_gid(common_gid_parsed.as_ref())
                .timeout(Some(timeout_dur));
                if let Ok(r) = tokio::time::timeout(
                    timeout_dur + Duration::from_secs(1),
                    client.pictures().lookup(retry_req),
                )
                .await
                {
                    result = Some(r);
                }
            }
        }
    }

    let checked_at = Utc::now().timestamp();
    match result {
        Some(Ok(ProfilePictureLookup::Found(pic))) => {
            if download_and_save_avatar(
                client, &item.jid, &pic.id, &pic.url, storage, batcher, evt_tx,
            )
            .await
            {
                AvatarFetchOutcome::Downloaded
            } else {
                AvatarFetchOutcome::Failed
            }
        }
        Some(Ok(ProfilePictureLookup::Unchanged)) => {
            batcher.enqueue(StorageWriteOp::AvatarTouchChecked {
                jid: item.jid.clone(),
                checked_at,
            });
            AvatarFetchOutcome::Unchanged
        }
        Some(Ok(ProfilePictureLookup::NotFound | ProfilePictureLookup::NotAuthorized)) => {
            batcher.enqueue(StorageWriteOp::AvatarNotFound {
                jid: item.jid.clone(),
                checked_at,
            });
            AvatarFetchOutcome::NotFound
        }
        Some(Ok(_)) => AvatarFetchOutcome::Failed,
        Some(Err(err)) => {
            let err_str = err.to_string();
            tracing::warn!("Falha ao consultar foto de {}: {err_str}", item.jid);
            if err_str.contains("429") || err_str.to_lowercase().contains("rate") {
                AvatarFetchOutcome::RateLimited
            } else {
                AvatarFetchOutcome::Failed
            }
        }
        None => AvatarFetchOutcome::Failed,
    }
}

pub(super) async fn download_and_save_avatar(
    client: &Client,
    jid: &str,
    pic_id: &str,
    url: &str,
    storage: &Arc<Mutex<AppStorage>>,
    batcher: &WriteBatcher,
    evt_tx: &mpsc::UnboundedSender<WaEvent>,
) -> bool {
    let full_url = if url.starts_with('/') {
        format!("{WA_MEDIA_HOST}{url}")
    } else {
        url.to_string()
    };

    let resp = match client
        .http_client()
        .execute(HttpRequest::get(&full_url))
        .await
    {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!("Falha ao baixar avatar de {jid}: {e}");
            return false;
        }
    };

    if resp.status_code != 200 || resp.body.is_empty() {
        tracing::warn!(
            "Download de avatar de {jid} retornou status={} bytes={} url={full_url}",
            resp.status_code,
            resp.body.len()
        );
        return false;
    }

    let jid_owned = jid.to_string();
    let pic_id_owned = pic_id.to_string();
    let body = resp.body;

    let saved_path = tokio::task::spawn_blocking(move || {
        avatars::save_circular_avatar(&jid_owned, &pic_id_owned, &body)
    })
    .await;

    let Ok(Ok(path)) = saved_path else {
        tracing::warn!("Falha ao processar imagem de avatar de {jid}");
        return false;
    };

    let path_str = path.to_string_lossy().to_string();
    batcher.enqueue(StorageWriteOp::AvatarFound {
        jid: jid.to_string(),
        pic_id: pic_id.to_string(),
        avatar_path: path_str.clone(),
        checked_at: Utc::now().timestamp(),
    });
    let aliases = if let Ok(store) = storage.lock() {
        store.contact_aliases_for_jid(jid)
    } else {
        vec![jid.to_string()]
    };
    let _ = evt_tx.send(WaEvent::AvatarUpdated {
        jid: jid.to_string(),
        path: Some(path_str.clone()),
    });
    let _ = evt_tx.send(WaEvent::SenderAvatarUpdated {
        jids: aliases,
        path: path_str,
    });
    true
}

pub(super) async fn fetch_contact_profile_task(
    client: Arc<Client>,
    storage: Arc<Mutex<AppStorage>>,
    batcher: WriteBatcher,
    evt_tx: mpsc::UnboundedSender<WaEvent>,
    jid_str: String,
    common_gid: Option<String>,
) {
    let clean_jid_str = strip_device_suffix(&jid_str);
    let Ok(parsed_jid) = clean_jid_str.parse::<Jid>() else {
        return;
    };
    let target_jid = parsed_jid.to_non_ad();

    // Resolve LID -> PN localmente primeiro
    if target_jid.is_lid()
        && let Ok(Some(entry)) = client.get_lid_pn_entry(&target_jid).await
        && let Ok(store) = storage.lock()
    {
        let _ = store.upsert_contact(
            &clean_jid_str,
            None,
            None,
            None,
            Some(&entry.phone_number.to_string()),
            Some(&entry.lid.to_string()),
        );
    }

    let mut verified_name: Option<String> = None;
    if !target_jid.is_group()
        && !clean_jid_str.ends_with("@newsletter")
        && let Ok(Ok(infos)) = tokio::time::timeout(
            Duration::from_secs(5),
            client.contacts().get_user_info(std::slice::from_ref(&target_jid)),
        )
        .await
    {
        for (orig, info) in infos {
            let orig_str = orig.to_non_ad().to_string();
            let vname = info
                .verified_name
                .as_ref()
                .and_then(|v| v.name.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            if vname.is_some() {
                verified_name = vname.clone();
            }
            let pn = info
                .pn_jid
                .as_ref()
                .map(|j| digits_only(&j.to_string()))
                .filter(|d| !d.is_empty());
            let lid = info
                .lid
                .as_ref()
                .map(|j| digits_only(&j.to_string()))
                .filter(|d| !d.is_empty());
            let about = info
                .status
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());

            if let Ok(store) = storage.lock() {
                if vname.is_some() || pn.is_some() || lid.is_some() {
                    let _ = store.upsert_contact(
                        &orig_str,
                        vname.as_deref(),
                        None,
                        None,
                        pn.as_deref(),
                        lid.as_deref(),
                    );
                    if orig_str != clean_jid_str {
                        let _ = store.upsert_contact(
                            &clean_jid_str,
                            vname.as_deref(),
                            None,
                            None,
                            pn.as_deref(),
                            lid.as_deref(),
                        );
                    }
                }
                if let Some(ab) = about {
                    let _ = store.update_contact_about(&clean_jid_str, ab);
                    if orig_str != clean_jid_str {
                        let _ = store.update_contact_about(&orig_str, ab);
                    }
                }
            }
        }
    }

    // Garante avatar circular em cache se ainda não houver
    let needs_avatar = storage
        .lock()
        .ok()
        .and_then(|s| s.get_avatar_cache(&clean_jid_str).ok().flatten())
        .and_then(|e| e.file_path)
        .map(|p| !Path::new(&p).exists())
        .unwrap_or(true);
    if needs_avatar && !clean_jid_str.ends_with("@newsletter") {
        let _ = lookup_and_download_avatar(
            &client,
            &storage,
            &batcher,
            &evt_tx,
            AvatarTargetItem {
                jid: clean_jid_str.clone(),
                phone_number: None,
                is_group: false,
                common_gid: common_gid.clone(),
            },
        )
        .await;
    }

    if let Ok(store) = storage.lock()
        && let Ok(mut profile) = store.load_contact_profile(&clean_jid_str, common_gid.as_deref())
    {
        profile.verified_name = verified_name;
        let _ = evt_tx.send(WaEvent::ContactProfileLoaded(profile));
    }
}

pub(super) async fn fetch_group_info_task(
    client: Arc<Client>,
    storage: Arc<Mutex<AppStorage>>,
    batcher: WriteBatcher,
    evt_tx: mpsc::UnboundedSender<WaEvent>,
    group_jid_str: String,
) {
    let Ok(group_jid) = group_jid_str.parse::<Jid>() else {
        return;
    };

    let meta_res = tokio::time::timeout(
        Duration::from_secs(8),
        client.groups().fetch_metadata(&group_jid),
    )
    .await;

    let mut avatar_targets: Vec<String> = Vec::new();
    match meta_res {
        Ok(Ok(meta)) => {
            if let Some(subject) = meta
                .subject
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                && let Ok(store) = storage.lock()
            {
                let _ = store.upsert_contact(&group_jid_str, Some(subject), None, None, None, None);
                let _ = store.update_chat_name_if_better(&group_jid_str, subject, true);
            }

            let mut participants = Vec::with_capacity(meta.participants.len());
            for p in &meta.participants {
                let pjid = p.jid.to_non_ad().to_string();
                let mut phone = p
                    .phone_number
                    .as_ref()
                    .map(|j| digits_only(&j.to_string()))
                    .filter(|s| !s.is_empty());
                let mut lid = p
                    .lid
                    .as_ref()
                    .map(|j| digits_only(&j.to_string()))
                    .filter(|s| !s.is_empty());
                if phone.is_none()
                    && p.jid.is_lid()
                    && let Ok(Some(entry)) = client.get_lid_pn_entry(&p.jid.to_non_ad()).await
                {
                    phone = Some(digits_only(&entry.phone_number.to_string()));
                    if lid.is_none() {
                        lid = Some(digits_only(&entry.lid.to_string()));
                    }
                }
                avatar_targets.push(pjid.clone());
                participants.push((pjid, phone, lid, p.is_admin(), p.is_super_admin()));
            }

            if let Ok(store) = storage.lock() {
                let _ = store.save_group_metadata(
                    &group_jid_str,
                    meta.description.as_deref(),
                    meta.creation_time.map(|t| t as i64),
                    &participants,
                );
                let _ = store.resolve_and_refresh_all_chat_names();
            }
        }
        Ok(Err(e)) => {
            tracing::warn!("Falha ao obter metadados do grupo {group_jid_str}: {e}");
        }
        Err(_) => {
            tracing::warn!("Timeout ao obter metadados do grupo {group_jid_str}");
        }
    }

    if let Ok(store) = storage.lock() {
        let _ = store.reconcile_group_message_statuses();
        if let Ok(info) = store.load_group_info(&group_jid_str) {
            let _ = evt_tx.send(WaEvent::GroupInfoLoaded(info));
        }
    }
    let _ = evt_tx.send(WaEvent::ChatsRefreshed);

    // Busca avatares faltantes dos primeiros 40 participantes em paralelo
    let now = Utc::now().timestamp();
    let pending: Vec<AvatarTargetItem> = avatar_targets
        .into_iter()
        .filter(|j| !is_avatar_cache_fresh(&storage, j, now))
        .take(40)
        .map(|jid| AvatarTargetItem {
            jid,
            phone_number: None,
            is_group: false,
            common_gid: Some(group_jid_str.clone()),
        })
        .collect();

    if !pending.is_empty() {
        let sem = Arc::new(Semaphore::new(GROUP_AVATAR_CONCURRENCY));
        let rate_limited = Arc::new(AtomicBool::new(false));
        let mut set = JoinSet::new();
        for item in pending {
            let client = client.clone();
            let storage = storage.clone();
            let batcher = batcher.clone();
            let evt_tx = evt_tx.clone();
            let sem = sem.clone();
            let rate_limited = rate_limited.clone();
            set.spawn(async move {
                let Ok(_permit) = sem.acquire_owned().await else {
                    return;
                };
                if rate_limited.load(Ordering::Relaxed) {
                    return;
                }
                if matches!(
                    lookup_and_download_avatar(&client, &storage, &batcher, &evt_tx, item).await,
                    AvatarFetchOutcome::RateLimited
                ) {
                    rate_limited.store(true, Ordering::Relaxed);
                }
            });
        }
        while set.join_next().await.is_some() {}
        batcher.flush().await;
    }
}

pub(super) async fn fetch_full_photo_task(
    client: Arc<Client>,
    evt_tx: mpsc::UnboundedSender<WaEvent>,
    jid_str: String,
    is_group: bool,
    common_gid: Option<String>,
) {
    let clean_jid = strip_device_suffix(&jid_str);
    if let Some(existing) = avatars::find_existing_full_avatar(&clean_jid) {
        let _ = evt_tx.send(WaEvent::FullPhotoLoaded {
            jid: clean_jid.clone(),
            path: Some(existing),
        });
    }

    let Ok(parsed_jid) = clean_jid.parse::<Jid>() else {
        let _ = evt_tx.send(WaEvent::FullPhotoLoaded {
            jid: clean_jid,
            path: None,
        });
        return;
    };
    let target_jid = parsed_jid.to_non_ad();

    if clean_jid.ends_with("@newsletter") {
        if let Ok(Ok(meta)) = tokio::time::timeout(
            Duration::from_secs(NEWSLETTER_TIMEOUT_SECS),
            client.newsletter().get_metadata(&target_jid),
        )
        .await
            && let Some(url) = meta
                .picture_url
                .as_deref()
                .or(meta.preview_url.as_deref())
                .filter(|u| !u.is_empty())
        {
            let full_url = if url.starts_with('/') {
                format!("{WA_MEDIA_HOST}{url}")
            } else {
                url.to_string()
            };
            if let Ok(resp) = client.http_client().execute(HttpRequest::get(&full_url)).await
                && resp.status_code == 200
                && !resp.body.is_empty()
            {
                let jid_owned = clean_jid.clone();
                let bytes = resp.body;
                if let Ok(Ok(path)) = tokio::task::spawn_blocking(move || {
                    avatars::save_full_avatar(&jid_owned, "nl_full", &bytes)
                })
                .await
                {
                    let _ = evt_tx.send(WaEvent::FullPhotoLoaded {
                        jid: clean_jid,
                        path: Some(path.to_string_lossy().to_string()),
                    });
                    return;
                }
            }
        }
        let _ = evt_tx.send(WaEvent::FullPhotoLoaded {
            jid: clean_jid,
            path: None,
        });
        return;
    }

    let common_gid_parsed = common_gid.as_deref().and_then(|g| g.parse::<Jid>().ok());
    let timeout_dur = Duration::from_secs(6);
    let target = if is_group {
        ProfilePictureTarget::Group(&target_jid)
    } else {
        ProfilePictureTarget::Contact(&target_jid)
    };
    let req = ProfilePictureRequest::new(target, ProfilePictureType::Full)
        .common_gid(common_gid_parsed.as_ref())
        .timeout(Some(timeout_dur));

    let mut result = tokio::time::timeout(
        timeout_dur + Duration::from_secs(1),
        client.pictures().lookup(req),
    )
    .await
    .ok();

    if matches!(
        result,
        Some(Ok(
            ProfilePictureLookup::NotFound | ProfilePictureLookup::NotAuthorized
        ))
    ) {
        if is_group {
            let comm_req = ProfilePictureRequest::new(
                ProfilePictureTarget::Community(&target_jid),
                ProfilePictureType::Full,
            )
            .timeout(Some(timeout_dur));
            if let Ok(r) = tokio::time::timeout(
                timeout_dur + Duration::from_secs(1),
                client.pictures().lookup(comm_req),
            )
            .await
            {
                result = Some(r);
            }
        } else if clean_jid.ends_with("@lid")
            && let Ok(Some(entry)) = client.get_lid_pn_entry(&target_jid).await
        {
            let pn_jid = Jid::pn(entry.phone_number.to_string());
            let retry_req = ProfilePictureRequest::new(
                ProfilePictureTarget::Contact(&pn_jid),
                ProfilePictureType::Full,
            )
            .common_gid(common_gid_parsed.as_ref())
            .timeout(Some(timeout_dur));
            if let Ok(r) = tokio::time::timeout(
                timeout_dur + Duration::from_secs(1),
                client.pictures().lookup(retry_req),
            )
            .await
            {
                result = Some(r);
            }
        }
    }

    if let Some(Ok(ProfilePictureLookup::Found(pic))) = result {
        let full_url = if pic.url.starts_with('/') {
            format!("{WA_MEDIA_HOST}{}", pic.url)
        } else {
            pic.url
        };
        if let Ok(resp) = client.http_client().execute(HttpRequest::get(&full_url)).await
            && resp.status_code == 200
            && !resp.body.is_empty()
        {
            let jid_owned = clean_jid.clone();
            let pic_id = pic.id;
            let bytes = resp.body;
            if let Ok(Ok(path)) = tokio::task::spawn_blocking(move || {
                avatars::save_full_avatar(&jid_owned, &pic_id, &bytes)
            })
            .await
            {
                let _ = evt_tx.send(WaEvent::FullPhotoLoaded {
                    jid: clean_jid,
                    path: Some(path.to_string_lossy().to_string()),
                });
                return;
            }
        }
    }

    let fallback = avatars::find_existing_full_avatar(&clean_jid);
    let _ = evt_tx.send(WaEvent::FullPhotoLoaded {
        jid: clean_jid,
        path: fallback,
    });
}

pub(super) async fn sync_blocklist(
    client: Arc<Client>,
    storage: Arc<Mutex<AppStorage>>,
    evt_tx: mpsc::UnboundedSender<WaEvent>,
) {
    let entries = match tokio::time::timeout(
        Duration::from_secs(10),
        client.blocking().get_blocklist(),
    )
    .await
    {
        Ok(Ok(list)) => list,
        Ok(Err(e)) => {
            tracing::warn!("Falha ao sincronizar lista de bloqueados: {e}");
            return;
        }
        Err(_) => {
            tracing::warn!("Timeout ao sincronizar lista de bloqueados");
            return;
        }
    };
    if entries.is_empty() {
        return;
    }
    let mut blocked_jids: Vec<String> = Vec::with_capacity(entries.len() * 2);
    for entry in entries {
        let bare = entry.jid.to_non_ad();
        blocked_jids.push(bare.to_string());
        if let Ok(Some(mapping)) = client.get_lid_pn_entry(&bare).await {
            if bare.is_lid() {
                blocked_jids.push(Jid::pn(&*mapping.phone_number).to_string());
            } else if bare.is_pn() {
                blocked_jids.push(Jid::lid(&*mapping.lid).to_string());
            }
        }
    }
    if let Ok(store) = storage.lock() {
        for jid in &blocked_jids {
            let _ = store.set_chat_blocked(jid, true);
        }
    }
    let _ = evt_tx.send(WaEvent::ChatsRefreshed);
}
