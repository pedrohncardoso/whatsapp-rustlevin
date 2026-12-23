use std::collections::HashSet;
use std::path::Path;

use chrono::Utc;
use iced::widget::image;
use iced::Task;

use crate::media;
use crate::models::{
    ChatMediaKind, MediaDownloadState, MessageMediaInfo, SharedItemsBundle, StatusMediaKind,
    WaCommand, strip_device_suffix,
};

use super::helpers::*;
use super::state::*;
use super::{
    App, EXTRA_AVATAR_RGBA_SIZE, MAX_ANIMATED_STICKER_FRAMES, MAX_AUTO_DOWNLOAD_AUDIO_PER_SYNC,
    MAX_AUTO_DOWNLOAD_PER_SYNC, MAX_CACHED_ANIMATED_STICKERS, MAX_INLINE_IMAGE_DECODE_SIDE,
    MAX_MEDIA_DECODE_BATCH, MAX_MEDIA_HANDLES, MAX_THUMB_DECODE_SIDE, MEDIA_DECODE_CHUNK_SIZE,
    MESSAGE_LOAD_LIMIT,
};

impl App {
    pub(super) fn refresh_avatar_handles(&mut self) {
        self.avatar_handles.retain(|jid, _| {
            self.chats
                .iter()
                .any(|c| &c.jid == jid && c.avatar_path.is_some())
        });

        for chat in &self.chats {
            let Some(path) = &chat.avatar_path else {
                continue;
            };
            let needs_update = self
                .avatar_handles
                .get(&chat.jid)
                .map(|(cached_path, _)| cached_path != path)
                .unwrap_or(true);
            if needs_update {
                self.avatar_handles
                    .insert(chat.jid.clone(), (path.clone(), image::Handle::from_path(path)));
            }
        }

        if let Some(map) = self
            .storage
            .as_ref()
            .and_then(|s| s.lock().ok())
            .and_then(|s| s.load_contact_avatar_map().ok())
        {
            for (jid, path) in map {
                let needs_update = self
                    .sender_avatars
                    .get(&jid)
                    .map(|(cached_path, _)| cached_path != &path)
                    .unwrap_or(true);
                if needs_update {
                    self.sender_avatars
                        .insert(jid, (path.clone(), image::Handle::from_path(path)));
                }
            }
        }
    }

    pub(super) fn sync_extra_avatar_handles(&mut self) {
        let mut wanted: Vec<(String, String)> = Vec::new();
        for c in &self.call_logs {
            if let Some(p) = &c.avatar_path {
                wanted.push((c.peer_jid.clone(), p.clone()));
            }
        }
        for g in &self.status_groups {
            if let Some(p) = &g.avatar_path {
                wanted.push((g.sender_jid.clone(), p.clone()));
            }
        }
        for ch in &self.channels {
            let resolved = ch.avatar_path.clone().or_else(|| {
                let fallback = crate::avatars::avatar_file_path(&ch.jid, "nl");
                fallback
                    .exists()
                    .then(|| fallback.to_string_lossy().to_string())
            });
            if let Some(p) = resolved {
                wanted.push((ch.jid.clone(), p));
            }
        }
        for cm in &self.communities {
            if let Some(p) = &cm.avatar_path {
                wanted.push((cm.jid.clone(), p.clone()));
            }
            for sg in &cm.subgroups {
                if let Some(p) = &sg.avatar_path {
                    wanted.push((sg.jid.clone(), p.clone()));
                }
            }
        }

        let wanted_jids: HashSet<&str> = wanted.iter().map(|(j, _)| j.as_str()).collect();
        self.extra_avatar_handles
            .retain(|jid, (path, _)| wanted_jids.contains(jid.as_str()) && Path::new(path).exists());

        for (jid, path) in wanted {
            let needs_insert = self
                .extra_avatar_handles
                .get(&jid)
                .map(|(old, _)| old != &path)
                .unwrap_or(true);
            if needs_insert && Path::new(&path).exists() {
                if let Ok((w, h, rgba)) =
                    decode_circular_avatar_to_rgba(&path, EXTRA_AVATAR_RGBA_SIZE)
                {
                    self.extra_avatar_handles
                        .insert(jid, (path, image::Handle::from_rgba(w, h, rgba)));
                } else {
                    self.extra_avatar_handles.remove(&jid);
                }
            }
        }
    }

    pub(super) fn load_messages_for(&mut self, jid: &str) {
        let loaded = self
            .storage
            .as_ref()
            .and_then(|s| s.lock().ok())
            .and_then(|store| store.load_messages(jid, MESSAGE_LOAD_LIMIT).ok());
        if let Some(msgs) = loaded {
            for msg in &msgs {
                if let Some(ref media) = msg.media {
                    self.cache_media_info_handles(media);
                }
            }
            self.messages_by_chat.insert(jid.to_string(), msgs);
        }
    }

    pub(super) fn cache_media_info_handles(&mut self, _media: &MessageMediaInfo) {
        // Decodificação agora é feita assincronamente em RGBA (`queue_media_decodes`)
        // para garantir upload síncrono no iced_wgpu e evitar caixas pretas na abertura fria.
    }

    pub(super) fn queue_media_decodes(&mut self, targets: Vec<(String, u32)>) -> Task<Message> {
        let mut batch = Vec::new();
        let mut seen = HashSet::new();
        for (path, max_side) in targets {
            if path.is_empty()
                || self.media_handles.contains_key(&path)
                || self.loading_media_handles.contains(&path)
                || self.failed_media_handles.contains(&path)
                || !seen.insert(path.clone())
            {
                continue;
            }
            self.loading_media_handles.insert(path.clone());
            batch.push((path, max_side));
            if batch.len() >= MAX_MEDIA_DECODE_BATCH {
                break;
            }
        }
        if batch.is_empty() {
            return Task::none();
        }
        // Divide em pequenos chunks paralelos para pintar pôsteres/figurinhas/miniaturas visíveis imediatamente.
        let mut tasks = Vec::new();
        for chunk in batch.chunks(MEDIA_DECODE_CHUNK_SIZE) {
            let chunk_vec = chunk.to_vec();
            let fallback_paths: Vec<String> = chunk_vec.iter().map(|(p, _)| p.clone()).collect();
            tasks.push(Task::perform(
                async move {
                    match tokio::task::spawn_blocking(move || {
                        chunk_vec
                            .into_iter()
                            .map(|(path, max_side)| {
                                let decoded = decode_media_to_rgba(&path, max_side);
                                (path, decoded)
                            })
                            .collect::<Vec<_>>()
                    })
                    .await
                    {
                        Ok(results) => results,
                        Err(err) => {
                            let msg = format!("spawn_blocking falhou: {err}");
                            fallback_paths
                                .into_iter()
                                .map(|p| (p, Err(msg.clone())))
                                .collect()
                        }
                    }
                },
                Message::MediaHandlesDecoded,
            ));
        }
        Task::batch(tasks)
    }

    pub(super) fn queue_media_decodes_for_active_chat(&mut self) -> Task<Message> {
        let Some(jid) = self.selected_chat.as_deref() else {
            return Task::none();
        };
        let Some(msgs) = self.messages_by_chat.get(jid) else {
            return Task::none();
        };
        // Percorre das mais recentes para as mais antigas para priorizar o fundo visível do chat.
        let mut targets = Vec::new();
        for msg in msgs.iter().rev() {
            if !msg.is_deleted
                && let Some(ref media) = msg.media
            {
                collect_media_decode_targets(media, &mut targets);
                if targets.len() >= MAX_MEDIA_DECODE_BATCH * 2 {
                    break;
                }
            }
        }
        self.queue_media_decodes(targets)
    }

    pub(super) fn queue_media_decodes_for_shared(&mut self, shared: &SharedItemsBundle) -> Task<Message> {
        let mut targets = Vec::new();
        for item in &shared.media {
            if let Some(ref tp) = item.thumb_path
                && !tp.is_empty()
            {
                targets.push((tp.clone(), MAX_THUMB_DECODE_SIDE));
            }
            if matches!(item.kind, ChatMediaKind::Image | ChatMediaKind::Sticker)
                && let Some(ref lp) = item.local_path
                && !lp.is_empty()
            {
                targets.push((lp.clone(), MAX_THUMB_DECODE_SIDE));
            }
        }
        self.queue_media_decodes(targets)
    }

    pub(super) fn prune_media_handles_for_active_chat(&mut self) {
        if self.animated_stickers.len() > MAX_CACHED_ANIMATED_STICKERS {
            let active = self.active_chat_sticker_paths();
            self.animated_stickers.retain(|k, _| active.contains(k));
        }
        if self.media_handles.len() <= MAX_MEDIA_HANDLES {
            return;
        }
        let mut keep = HashSet::new();
        if let Some(jid) = self.selected_chat.as_deref()
            && let Some(msgs) = self.messages_by_chat.get(jid)
        {
            for msg in msgs {
                if let Some(ref media) = msg.media {
                    if let Some(ref tp) = media.thumb_path {
                        keep.insert(tp.clone());
                    }
                    if let Some(ref lp) = media.local_path {
                        keep.insert(lp.clone());
                    }
                }
            }
        }
        match &self.right_panel {
            Some(RightPanel::ContactProfile { data, .. }) => {
                for item in &data.shared.media {
                    if let Some(ref tp) = item.thumb_path {
                        keep.insert(tp.clone());
                    }
                    if let Some(ref lp) = item.local_path {
                        keep.insert(lp.clone());
                    }
                }
            }
            Some(RightPanel::GroupInfo { data, .. }) => {
                for item in &data.shared.media {
                    if let Some(ref tp) = item.thumb_path {
                        keep.insert(tp.clone());
                    }
                    if let Some(ref lp) = item.local_path {
                        keep.insert(lp.clone());
                    }
                }
            }
            _ => {}
        }
        self.media_handles.retain(|k, _| keep.contains(k));
    }

    pub(super) fn mark_message_downloading(&mut self, chat_jid: &str, message_id: &str) {
        if let Some(list) = self.messages_by_chat.get_mut(chat_jid)
            && let Some(msg) = list.iter_mut().find(|m| m.id == message_id)
            && let Some(media) = &mut msg.media
        {
            media.download_state = MediaDownloadState::Downloading;
        }
    }

    pub(super) fn maybe_auto_download_active_chat(&mut self) {
        let Some(chat_jid) = self.selected_chat.clone() else {
            return;
        };
        let mut to_request = Vec::new();
        let mut visual_count = 0usize;
        let mut audio_count = 0usize;
        if let Some(msgs) = self.messages_by_chat.get(&chat_jid) {
            for m in msgs.iter().rev() {
                if m.is_deleted {
                    continue;
                }
                let Some(ref media) = m.media else {
                    continue;
                };
                if media.download_state != MediaDownloadState::NotDownloaded {
                    continue;
                }
                let key = format!("{chat_jid}\0{}", m.id);
                if self.auto_requested_media.contains(&key) {
                    continue;
                }
                match media.kind {
                    ChatMediaKind::Image | ChatMediaKind::Sticker
                        if visual_count < MAX_AUTO_DOWNLOAD_PER_SYNC =>
                    {
                        visual_count += 1;
                        to_request.push(m.id.clone());
                    }
                    ChatMediaKind::Audio if audio_count < MAX_AUTO_DOWNLOAD_AUDIO_PER_SYNC => {
                        audio_count += 1;
                        to_request.push(m.id.clone());
                    }
                    _ => {}
                }
                if visual_count >= MAX_AUTO_DOWNLOAD_PER_SYNC
                    && audio_count >= MAX_AUTO_DOWNLOAD_AUDIO_PER_SYNC
                {
                    break;
                }
            }
        }

        for message_id in to_request {
            let key = format!("{chat_jid}\0{message_id}");
            self.auto_requested_media.insert(key);
            let _ = self.cmd_tx.send(WaCommand::DownloadMedia {
                chat_jid: chat_jid.clone(),
                message_id,
            });
        }
    }

    pub(super) fn active_chat_sticker_paths(&self) -> HashSet<String> {
        let Some(jid) = self.selected_chat.as_deref() else {
            return HashSet::new();
        };
        let Some(msgs) = self.messages_by_chat.get(jid) else {
            return HashSet::new();
        };
        select_active_animated_sticker_paths(msgs)
    }

    pub(super) fn active_chat_has_animated_sticker(&self) -> bool {
        let active = self.active_chat_sticker_paths();
        active.iter().any(|p| {
            self.animated_stickers
                .get(p)
                .map(|s| s.frames.len() > 1)
                .unwrap_or(false)
        })
    }

    pub(super) fn queue_animated_stickers_for_active_chat(&mut self) -> Task<Message> {
        let paths = self.active_chat_sticker_paths();
        if self.animated_stickers.len() > MAX_CACHED_ANIMATED_STICKERS {
            self.animated_stickers.retain(|k, _| paths.contains(k));
        }
        let mut tasks = Vec::new();
        for path in paths {
            if self.animated_stickers.contains_key(&path)
                || self.loading_animated_stickers.contains(&path)
                || self.failed_animated_stickers.contains(&path)
            {
                continue;
            }
            self.loading_animated_stickers.insert(path.clone());
            let path_clone = path.clone();
            tasks.push(Task::perform(
                async move {
                    tokio::task::spawn_blocking(move || {
                        media::decode_animated_webp(
                            Path::new(&path_clone),
                            MAX_ANIMATED_STICKER_FRAMES,
                        )
                        .map_err(|e| e.to_string())
                    })
                    .await
                    .unwrap_or_else(|e| Err(e.to_string()))
                },
                move |frames| Message::AnimatedStickerLoaded {
                    path: path.clone(),
                    frames,
                },
            ));
        }
        if tasks.is_empty() {
            Task::none()
        } else {
            Task::batch(tasks)
        }
    }

    pub(super) fn prefetch_unviewed_status_media(&mut self) -> Task<Message> {
        let mut decode_targets: Vec<(String, u32)> = Vec::new();
        for group in &self.status_groups {
            if group.is_me || group.unviewed_count == 0 {
                continue;
            }
            let Some(item) = group
                .items
                .iter()
                .find(|i| !i.from_me && i.viewed_at.is_none())
                .or_else(|| group.items.first())
            else {
                continue;
            };
            if !matches!(item.kind, StatusMediaKind::Image | StatusMediaKind::Video) {
                continue;
            }
            if let Some(ref lp) = item.media_path
                && !lp.is_empty()
                && Path::new(lp).exists()
                && item.kind == StatusMediaKind::Image
            {
                decode_targets.push((lp.clone(), MAX_INLINE_IMAGE_DECODE_SIDE));
            } else if let Some(ref tp) = item.thumb_path
                && !tp.is_empty()
                && Path::new(tp).exists()
            {
                decode_targets.push((tp.clone(), MAX_THUMB_DECODE_SIDE));
            }
            let needs_download = item
                .media_path
                .as_deref()
                .map(|p| p.is_empty() || !Path::new(p).exists())
                .unwrap_or(true);
            if needs_download && self.auto_requested_status_media.insert(item.id.clone()) {
                let _ = self.cmd_tx.send(WaCommand::DownloadStatusMedia {
                    status_id: item.id.clone(),
                });
            }
        }
        if decode_targets.is_empty() {
            Task::none()
        } else {
            self.queue_media_decodes(decode_targets)
        }
    }

    pub(super) fn mark_current_status_viewed_and_fetch_media(&mut self) -> Task<Message> {
        let Some((viewer_jid, viewer_idx)) = self
            .status_viewer
            .as_ref()
            .map(|v| (v.sender_jid.clone(), v.item_idx))
        else {
            return Task::none();
        };
        let mut status_to_mark: Option<(String, String)> = None;
        let mut status_to_download: Option<String> = None;
        let mut decode_targets: Vec<(String, u32)> = Vec::new();
        let now_ts = Utc::now().timestamp();
        let mut sender_had_all_viewed = false;

        if let Some(group) = self
            .status_groups
            .iter_mut()
            .find(|g| g.sender_jid == viewer_jid)
            && let Some(item) = group.items.get_mut(viewer_idx)
        {
            if !item.from_me && item.viewed_at.is_none() {
                item.viewed_at = Some(now_ts);
                status_to_mark = Some((item.id.clone(), item.sender_jid.clone()));
            }
            if let Some(ref lp) = item.media_path
                && Path::new(lp).exists()
                && item.kind == StatusMediaKind::Image
            {
                decode_targets.push((lp.clone(), MAX_INLINE_IMAGE_DECODE_SIDE));
            } else if let Some(ref tp) = item.thumb_path
                && Path::new(tp).exists()
            {
                decode_targets.push((tp.clone(), MAX_THUMB_DECODE_SIDE));
            }
            if matches!(item.kind, StatusMediaKind::Image | StatusMediaKind::Video)
                && item
                    .media_path
                    .as_deref()
                    .map(|p| p.is_empty() || !Path::new(p).exists())
                    .unwrap_or(true)
            {
                status_to_download = Some(item.id.clone());
            }
            group.unviewed_count = group
                .items
                .iter()
                .filter(|i| !i.from_me && i.viewed_at.is_none())
                .count();
            sender_had_all_viewed = group.unviewed_count == 0 && !group.is_me;
        }

        if let Some((status_id, sender_jid)) = status_to_mark {
            if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok()) {
                let _ = store.mark_status_viewed(&status_id, now_ts);
            }
            let _ = self.cmd_tx.send(WaCommand::MarkStatusViewed {
                status_id,
                sender_jid,
            });
        }
        if sender_had_all_viewed {
            let target_base = strip_device_suffix(&viewer_jid);
            for chat in &mut self.chats {
                if !chat.is_group
                    && (chat.jid == viewer_jid || strip_device_suffix(&chat.jid) == target_base)
                {
                    chat.has_unviewed_status = false;
                }
            }
        }
        if let Some(status_id) = status_to_download {
            let _ = self
                .cmd_tx
                .send(WaCommand::DownloadStatusMedia { status_id });
        }
        if !decode_targets.is_empty() {
            return self.queue_media_decodes(decode_targets);
        }
        Task::none()
    }

}
