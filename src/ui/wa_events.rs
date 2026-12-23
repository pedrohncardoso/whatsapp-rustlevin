use std::time::{Duration, Instant};

use chrono::Utc;
use iced::widget::{image, qr_code};
use iced::Task;

use crate::models::{
    Chat, ChatActivityKind, ChatMediaKind, ChatMessage, ChatPresenceStatus, ConnectionStatus,
    MediaDownloadState, MessageReceiptStatus, StatusMediaKind, WaCommand, WaEvent,
    display_name_from_jid, is_raw_identifier, strip_device_suffix,
};
use crate::notify;

use super::helpers::*;
use super::state::*;
use super::{
    App, EXTRA_AVATAR_RGBA_SIZE, MAX_INLINE_IMAGE_DECODE_SIDE, MAX_THUMB_DECODE_SIDE,
    MESSAGE_LOAD_LIMIT, TYPING_EXPIRY_SECS,
};

impl App {
    pub(super) fn handle_wa_event(&mut self, event: WaEvent) -> Task<Message> {
        match event {
            WaEvent::StatusChanged(status) => {
                if matches!(status, ConnectionStatus::Connected) {
                    self.qr_data = None;
                    self.pairing_use_code = false;
                    self.pair_code = None;
                    self.pair_code_loading = false;
                    self.pair_code_error = None;
                    if matches!(self.banner, Some((_, true))) {
                        self.banner = None;
                    }
                    let _ = self.cmd_tx.send(WaCommand::RefreshCalls);
                    let _ = self.cmd_tx.send(WaCommand::RefreshStatuses);
                    let _ = self.cmd_tx.send(WaCommand::RefreshChannels);
                    let _ = self.cmd_tx.send(WaCommand::RefreshCommunities);
                }
                self.status = status;
            }
            WaEvent::QrCode(code) => match qr_code::Data::new(&code) {
                Ok(data) => {
                    self.qr_data = Some(data);
                    self.status = ConnectionStatus::AwaitingQr;
                }
                Err(e) => {
                    self.banner = Some((format!("Falha ao gerar QR Code: {e}"), true));
                }
            },
            WaEvent::IncomingMessage {
                message,
                chat_name,
                is_group,
            } => {
                let chat_jid = message.chat_jid.clone();
                let is_selected = self.selected_chat.as_deref() == Some(chat_jid.as_str());
                let from_me = message.from_me;
                let preview = message.body.clone();
                let ts = message.timestamp;
                let sender_name = if from_me {
                    Some("Você".to_string())
                } else if is_group {
                    Some(message.sender_name.clone())
                } else {
                    None
                };

                if let Some(ref media) = message.media {
                    self.cache_media_info_handles(media);
                }
                self.push_message(message);
                self.upsert_chat_in_memory(
                    &chat_jid,
                    chat_name.as_deref(),
                    &preview,
                    sender_name.as_deref(),
                    from_me,
                    message_status_for_event(from_me),
                    ts,
                    !from_me && !is_selected,
                    is_group,
                );

                if is_selected && !from_me {
                    if self.chat_scrolled_up {
                        self.unread_below_count += 1;
                    }
                    if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok()) {
                        let _ = store.mark_chat_read(&chat_jid);
                    }
                    if self.window_focused {
                        let _ = self.cmd_tx.send(WaCommand::MarkChatRead {
                            chat_jid: chat_jid.clone(),
                        });
                    }
                }
                self.update_tray_tooltip();
                if !from_me && !is_group {
                    self.typing_expiry.remove(&chat_jid);
                    if matches!(
                        self.presences.get(&chat_jid),
                        Some(ChatPresenceStatus::Typing(_) | ChatPresenceStatus::Recording(_))
                    ) {
                        self.presences.remove(&chat_jid);
                    }
                }
                if !from_me && !self.window_focused {
                    let chat_is_muted = self
                        .chats
                        .iter()
                        .find(|c| c.jid == chat_jid)
                        .map(|c| c.is_muted)
                        .unwrap_or(false);
                    if !chat_is_muted {
                        let title = self
                            .chats
                            .iter()
                            .find(|c| c.jid == chat_jid)
                            .map(|c| c.name.as_str())
                            .or(chat_name.as_deref())
                            .unwrap_or("Nova mensagem");
                        let notif_body = if is_group
                            && let Some(ref sname) = sender_name
                        {
                            format!("{sname}: {preview}")
                        } else {
                            preview.clone()
                        };
                        if self.settings.notifications_enabled {
                            notify::notify_incoming_message(title, &notif_body);
                            if self.settings.sound_enabled {
                                notify::play_notification_chime();
                            }
                        }
                    }
                }
                if is_selected {
                    self.maybe_auto_download_active_chat();
                    return Task::batch([
                        self.queue_media_decodes_for_active_chat(),
                        self.queue_animated_stickers_for_active_chat(),
                    ]);
                }
            }
            WaEvent::MessageSent(message) => {
                let chat_jid = message.chat_jid.clone();
                let preview = message.body.clone();
                let ts = message.timestamp;
                let msg_status = message.status;
                let is_group = chat_jid.ends_with("@g.us");

                if let Some(ref media) = message.media {
                    self.cache_media_info_handles(media);
                }
                self.push_message(message);
                self.upsert_chat_in_memory(
                    &chat_jid,
                    None,
                    &preview,
                    if is_group { Some("Você") } else { None },
                    true,
                    msg_status,
                    ts,
                    false,
                    is_group,
                );
                if matches!(self.banner, Some((_, true))) {
                    self.banner = None;
                }
                if self.selected_chat.as_deref() == Some(chat_jid.as_str()) {
                    return Task::batch([
                        self.queue_media_decodes_for_active_chat(),
                        self.queue_animated_stickers_for_active_chat(),
                    ]);
                }
            }
            WaEvent::MessagesDeletedForMe {
                chat_jid,
                message_ids,
            } => {
                if let Some(list) = self.messages_by_chat.get_mut(&chat_jid) {
                    list.retain(|m| !message_ids.contains(&m.id));
                }
                for id in &message_ids {
                    self.selected_messages.remove(id);
                }
                if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok())
                    && let Ok(chats) = store.load_chats()
                {
                    self.chats = chats;
                }
            }
            WaEvent::MessageRevoked {
                chat_jid,
                message_id,
                by_me,
            } => {
                if let Some(list) = self.messages_by_chat.get_mut(&chat_jid)
                    && let Some(msg) = list.iter_mut().find(|m| m.id == message_id)
                {
                    msg.is_deleted = true;
                    msg.from_me = by_me;
                    msg.body.clear();
                    msg.quoted_id = None;
                    msg.quoted_sender = None;
                    msg.quoted_body = None;
                }
                if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok())
                    && let Ok(chats) = store.load_chats()
                {
                    self.chats = chats;
                }
            }
            WaEvent::MessagesForwarded { count, targets } => {
                let msg_label = if count == 1 {
                    "Mensagem encaminhada"
                } else {
                    "Mensagens encaminhadas"
                };
                let dst_label = if targets == 1 {
                    "1 conversa"
                } else {
                    "várias conversas"
                };
                self.banner = Some((format!("{msg_label} para {dst_label}."), false));
            }
            WaEvent::MessageStatusUpdated {
                chat_jid,
                message_id,
                status,
            } => {
                if let Some(list) = self.messages_by_chat.get_mut(&chat_jid)
                    && let Some(msg) = list.iter_mut().find(|m| m.id == message_id)
                {
                    msg.status = status;
                }
                if let Some(chat) = self.chats.iter_mut().find(|c| c.jid == chat_jid)
                    && chat.last_from_me
                {
                    if let Some(last) = self
                        .messages_by_chat
                        .get(&chat_jid)
                        .and_then(|v| v.last())
                        && last.id == message_id
                    {
                        chat.last_message_status = status;
                    }
                }
                if let Some(RightPanel::MessageInfo(info)) = &mut self.right_panel
                    && info.message_id == message_id
                    && let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok())
                    && let Ok(receipts) = store.load_message_receipts(&message_id)
                {
                    info.receipts = receipts;
                }
            }
            WaEvent::ChatMessagesStatusUpgraded {
                chat_jid,
                up_to_timestamp,
                min_status,
            } => {
                if let Some(list) = self.messages_by_chat.get_mut(&chat_jid) {
                    for msg in list.iter_mut() {
                        if msg.from_me && msg.timestamp <= up_to_timestamp && msg.status < min_status
                        {
                            msg.status = min_status;
                        }
                    }
                }
                if let Some(chat) = self.chats.iter_mut().find(|c| c.jid == chat_jid)
                    && chat.last_from_me
                    && chat.last_timestamp <= up_to_timestamp
                    && chat.last_message_status < min_status
                {
                    chat.last_message_status = min_status;
                }
            }
            WaEvent::ContactProfileLoaded(profile) => {
                let decode_task = self.queue_media_decodes_for_shared(&profile.shared);
                if let Some(RightPanel::ContactProfile {
                    data,
                    loading,
                    ..
                }) = &mut self.right_panel
                    && (data.jid == profile.jid
                        || self
                            .storage
                            .as_ref()
                            .and_then(|s| s.lock().ok())
                            .map(|s| s.contact_aliases_for_jid(&data.jid).contains(&profile.jid))
                            .unwrap_or(false))
                {
                    *data = profile;
                    *loading = false;
                }
                return decode_task;
            }
            WaEvent::GroupInfoLoaded(info) => {
                let decode_task = self.queue_media_decodes_for_shared(&info.shared);
                if let Some(RightPanel::GroupInfo { data, loading, .. }) = &mut self.right_panel
                    && data.jid == info.jid
                {
                    *data = info;
                    *loading = false;
                }
                return decode_task;
            }
            WaEvent::FullPhotoLoaded { jid, path } => {
                if let Some(ref p) = path {
                    self.full_photo_handles
                        .insert(jid.clone(), (p.clone(), image::Handle::from_path(p)));
                }
                if let Some(lb) = &mut self.photo_lightbox
                    && lb.jid == jid
                {
                    if path.is_some() {
                        lb.full_path = path;
                    }
                    lb.loading = false;
                }
            }
            WaEvent::HistorySynced | WaEvent::ChatsRefreshed => {
                let mut chats_changed = false;
                if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok())
                    && let Ok(chats) = store.load_chats()
                    && chats != self.chats
                {
                    self.chats = chats;
                    chats_changed = true;
                }
                if chats_changed {
                    self.refresh_avatar_handles();
                    self.update_tray_tooltip();
                }
                if let Some(selected) = self.selected_chat.clone() {
                    let prev_msgs = self.messages_by_chat.get(&selected).cloned();
                    let new_msgs = self
                        .storage
                        .as_ref()
                        .and_then(|s| s.lock().ok())
                        .and_then(|store| store.load_messages(&selected, MESSAGE_LOAD_LIMIT).ok());
                    if let Some(msgs) = new_msgs {
                        let msgs_changed = prev_msgs.as_deref() != Some(msgs.as_slice());
                        if msgs_changed {
                            self.messages_by_chat.insert(selected, msgs);
                            self.maybe_auto_download_active_chat();
                            return Task::batch([
                                self.queue_media_decodes_for_active_chat(),
                                self.queue_animated_stickers_for_active_chat(),
                            ]);
                        }
                    }
                }
            }
            WaEvent::AvatarUpdated { jid, path } => {
                if let Some(chat) = self.chats.iter_mut().find(|c| c.jid == jid) {
                    chat.avatar_path = path.clone();
                }
                if let Some(p) = path {
                    let handle = match decode_circular_avatar_to_rgba(&p, EXTRA_AVATAR_RGBA_SIZE) {
                        Ok((w, h, rgba)) => image::Handle::from_rgba(w, h, rgba),
                        Err(_) => image::Handle::from_path(&p),
                    };
                    self.avatar_handles
                        .insert(jid.clone(), (p.clone(), handle.clone()));
                    self.sender_avatars
                        .insert(jid.clone(), (p.clone(), handle.clone()));
                    self.extra_avatar_handles.insert(jid, (p, handle));
                } else {
                    self.avatar_handles.remove(&jid);
                    self.sender_avatars.remove(&jid);
                    self.extra_avatar_handles.remove(&jid);
                }
            }
            WaEvent::SenderAvatarUpdated { jids, path } => {
                let handle = image::Handle::from_path(&path);
                for j in jids {
                    if let Some(chat) = self.chats.iter_mut().find(|c| c.jid == j) {
                        chat.avatar_path = Some(path.clone());
                        self.avatar_handles
                            .insert(j.clone(), (path.clone(), handle.clone()));
                    }
                    self.sender_avatars.insert(j, (path.clone(), handle.clone()));
                }
            }
            WaEvent::ChatOpened(chat) => {
                let jid = chat.jid.clone();
                if !self.chats.iter().any(|c| c.jid == jid) {
                    self.chats.insert(0, chat);
                    self.sort_chats();
                }
                self.selected_chat = Some(jid.clone());
                if !matches!(self.rail_section, RailSection::Chats | RailSection::Archived) {
                    self.rail_section = section_for_chat_filter(self.filter);
                }
                self.load_messages_for(&jid);
                self.banner = None;
                self.maybe_auto_download_active_chat();
                return Task::batch([
                    self.queue_media_decodes_for_active_chat(),
                    self.queue_animated_stickers_for_active_chat(),
                    snap_chat_to_bottom(),
                ]);
            }
            WaEvent::MediaStateUpdated {
                chat_jid,
                message_id,
                media,
            } => {
                let mut decode_targets = Vec::new();
                collect_media_decode_targets(&media, &mut decode_targets);

                if let Some(list) = self.messages_by_chat.get_mut(&chat_jid)
                    && let Some(msg) = list.iter_mut().find(|m| m.id == message_id)
                {
                    msg.media = Some(media.clone());
                }

                match &mut self.right_panel {
                    Some(RightPanel::ContactProfile { data, .. }) => {
                        if let Some(item) = data
                            .shared
                            .media
                            .iter_mut()
                            .find(|i| i.message_id == message_id)
                        {
                            if media.thumb_path.is_some() {
                                item.thumb_path = media.thumb_path.clone();
                            }
                            if media.local_path.is_some() {
                                item.local_path = media.local_path.clone();
                            }
                            if media.duration_secs.is_some() {
                                item.duration_secs = media.duration_secs;
                            }
                        }
                        if let Some(item) = data
                            .shared
                            .documents
                            .iter_mut()
                            .find(|i| i.message_id == message_id)
                        {
                            if media.local_path.is_some() {
                                item.local_path = media.local_path.clone();
                            }
                            if media.file_name.is_some() {
                                item.file_name = media.file_name.clone();
                            }
                            if media.file_length.is_some() {
                                item.file_length = media.file_length;
                            }
                        }
                    }
                    Some(RightPanel::GroupInfo { data, .. }) => {
                        if let Some(item) = data
                            .shared
                            .media
                            .iter_mut()
                            .find(|i| i.message_id == message_id)
                        {
                            if media.thumb_path.is_some() {
                                item.thumb_path = media.thumb_path.clone();
                            }
                            if media.local_path.is_some() {
                                item.local_path = media.local_path.clone();
                            }
                            if media.duration_secs.is_some() {
                                item.duration_secs = media.duration_secs;
                            }
                        }
                        if let Some(item) = data
                            .shared
                            .documents
                            .iter_mut()
                            .find(|i| i.message_id == message_id)
                        {
                            if media.local_path.is_some() {
                                item.local_path = media.local_path.clone();
                            }
                            if media.file_name.is_some() {
                                item.file_name = media.file_name.clone();
                            }
                            if media.file_length.is_some() {
                                item.file_length = media.file_length;
                            }
                        }
                    }
                    _ => {}
                }

                let mut tasks = Vec::new();
                if !decode_targets.is_empty() {
                    tasks.push(self.queue_media_decodes(decode_targets));
                }
                if media.kind == ChatMediaKind::Sticker
                    && media.is_animated
                    && media.download_state == MediaDownloadState::Ready
                    && self.selected_chat.as_deref() == Some(chat_jid.as_str())
                {
                    tasks.push(self.queue_animated_stickers_for_active_chat());
                }
                if !tasks.is_empty() {
                    return Task::batch(tasks);
                }
            }
            WaEvent::OlderHistoryLoaded {
                chat_jid,
                requested,
            } => {
                self.loading_older_history.remove(&chat_jid);
                if self.selected_chat.as_deref() == Some(chat_jid.as_str()) {
                    self.load_messages_for(&chat_jid);
                    return self.queue_media_decodes_for_active_chat();
                }
                if !requested {
                    self.banner = Some((
                        "Não há mais mensagens anteriores disponíveis para carregar.".to_string(),
                        false,
                    ));
                }
            }
            WaEvent::ReactionsUpdated {
                chat_jid,
                message_id,
                reactions,
            } => {
                if let Some(list) = self.messages_by_chat.get_mut(&chat_jid)
                    && let Some(msg) = list.iter_mut().find(|m| m.id == message_id)
                {
                    msg.reactions = reactions;
                }
            }
            WaEvent::MessageEdited {
                chat_jid,
                message_id,
                new_body,
                edited_at,
            } => {
                let mut is_last = false;
                if let Some(list) = self.messages_by_chat.get_mut(&chat_jid) {
                    if let Some(last) = list.last() {
                        is_last = last.id == message_id;
                    }
                    if let Some(msg) = list.iter_mut().find(|m| m.id == message_id) {
                        msg.body = new_body.clone();
                        msg.is_edited = true;
                        msg.edited_at = Some(edited_at);
                    }
                }
                if is_last && let Some(chat) = self.chats.iter_mut().find(|c| c.jid == chat_jid) {
                    chat.last_message = new_body;
                }
            }
            WaEvent::PresenceUpdated {
                jid,
                online,
                last_seen,
            } => {
                let bare = strip_device_suffix(&jid);
                let typing_active = self
                    .typing_expiry
                    .get(&bare)
                    .is_some_and(|exp| *exp > Instant::now());
                if !typing_active {
                    let status = if online {
                        ChatPresenceStatus::Online
                    } else {
                        ChatPresenceStatus::Offline(last_seen)
                    };
                    self.presences.insert(bare, status);
                }
            }
            WaEvent::ChatStateUpdated {
                chat_jid,
                sender_name,
                state,
            } => {
                let bare = strip_device_suffix(&chat_jid);
                match state {
                    ChatActivityKind::Composing => {
                        self.presences
                            .insert(bare.clone(), ChatPresenceStatus::Typing(sender_name));
                        self.typing_expiry
                            .insert(bare, Instant::now() + Duration::from_secs(TYPING_EXPIRY_SECS));
                    }
                    ChatActivityKind::Recording => {
                        self.presences
                            .insert(bare.clone(), ChatPresenceStatus::Recording(sender_name));
                        self.typing_expiry
                            .insert(bare, Instant::now() + Duration::from_secs(TYPING_EXPIRY_SECS));
                    }
                    ChatActivityKind::Paused => {
                        self.typing_expiry.remove(&bare);
                        if matches!(
                            self.presences.get(&bare),
                            Some(ChatPresenceStatus::Typing(_) | ChatPresenceStatus::Recording(_))
                        ) {
                            self.presences.remove(&bare);
                        }
                    }
                }
            }
            WaEvent::PollUpdated {
                chat_jid,
                message_id,
                poll,
            } => {
                if let Some(list) = self.messages_by_chat.get_mut(&chat_jid)
                    && let Some(msg) = list.iter_mut().find(|m| m.id == message_id)
                {
                    msg.poll = Some(poll);
                }
            }
            WaEvent::MessageStarred {
                chat_jid,
                message_id,
                starred,
            } => {
                if let Some(list) = self.messages_by_chat.get_mut(&chat_jid)
                    && let Some(msg) = list.iter_mut().find(|m| m.id == message_id)
                {
                    msg.is_starred = starred;
                }
            }
            WaEvent::MessagePinned {
                chat_jid,
                message_id,
            } => {
                if let Some(chat) = self.chats.iter_mut().find(|c| c.jid == chat_jid) {
                    chat.pinned_message_id = message_id.clone();
                }
                if let Some(list) = self.messages_by_chat.get_mut(&chat_jid) {
                    for msg in list.iter_mut() {
                        msg.is_pinned = message_id.as_deref() == Some(msg.id.as_str());
                    }
                }
            }
            WaEvent::GroupInviteLinkLoaded { group_jid: _, link } => {
                let toast_task = self.show_toast("Link de convite copiado!".to_string());
                return Task::batch([iced::clipboard::write(link), toast_task]);
            }
            WaEvent::ChatActionFeedback(feedback) => {
                let safe = feedback.replace("@lid", "");
                return self.show_toast(safe);
            }
            WaEvent::CallsUpdated => {
                self.reload_calls();
            }
            WaEvent::StatusesUpdated => {
                self.reload_statuses();
                if self.status_viewer.is_some() {
                    return self.mark_current_status_viewed_and_fetch_media();
                }
                if self.rail_section == RailSection::Status {
                    return self.prefetch_unviewed_status_media();
                }
            }
            WaEvent::StatusMediaReady {
                status_id,
                local_path,
                thumb_path,
            } => {
                let mut decode_targets = Vec::new();
                for group in &mut self.status_groups {
                    for item in &mut group.items {
                        if item.id == status_id {
                            if let Some(ref lp) = local_path {
                                item.media_path = Some(lp.clone());
                                if item.kind == StatusMediaKind::Image {
                                    decode_targets.push((lp.clone(), MAX_INLINE_IMAGE_DECODE_SIDE));
                                }
                            }
                            if let Some(ref tp) = thumb_path {
                                item.thumb_path = Some(tp.clone());
                                decode_targets.push((tp.clone(), MAX_THUMB_DECODE_SIDE));
                            }
                        }
                    }
                }
                if !decode_targets.is_empty() {
                    let task = self.queue_media_decodes(decode_targets);
                    self.sync_status_viewer_video();
                    return task;
                }
                self.sync_status_viewer_video();
            }
            WaEvent::ChannelsUpdated => {
                self.reload_channels();
            }
            WaEvent::ChannelPostsLoaded { channel_jid, posts } => {
                self.loading_channel_posts.remove(&channel_jid);
                self.channel_posts.insert(channel_jid.clone(), posts);
                let decode_targets = self.request_channel_media_if_needed(&channel_jid);
                if !decode_targets.is_empty() {
                    return self.queue_media_decodes(decode_targets);
                }
            }
            WaEvent::CommunitiesUpdated => {
                self.reload_communities();
            }
            WaEvent::CallLinkCreated(link) => {
                let safe_link = link.trim().to_string();
                self.last_call_link = Some(safe_link.clone());
                let toast_task =
                    self.show_toast("Link de ligação criado e copiado!".to_string());
                return Task::batch([iced::clipboard::write(safe_link), toast_task]);
            }
            WaEvent::IncomingCall {
                call_id,
                caller_name,
                peer_jid,
                is_video,
            } => {
                let safe_name = safe_display_name(&caller_name, &peer_jid);
                self.incoming_call = Some(IncomingCallBanner {
                    call_id,
                    caller_name: safe_name.clone(),
                    peer_jid,
                    is_video,
                });
                let kind = if is_video { "vídeo" } else { "voz" };
                return self.show_toast(format!("Ligação de {kind} recebida: {safe_name}"));
            }
            WaEvent::ChannelPostMediaReady {
                channel_jid,
                post_id,
                local_path,
            } => {
                let mut is_image = true;
                if let Some(posts) = self.channel_posts.get_mut(&channel_jid)
                    && let Some(post) = posts.iter_mut().find(|p| p.id == post_id)
                {
                    post.local_path = Some(local_path.clone());
                    is_image = !matches!(post.media_kind, Some(ChatMediaKind::Video));
                }
                if is_image && !local_path.is_empty() {
                    return self.queue_media_decodes(vec![(
                        local_path,
                        MAX_INLINE_IMAGE_DECODE_SIDE,
                    )]);
                }
            }
            WaEvent::ChannelPostUpdated { channel_jid, post } => {
                let lp_to_decode = post
                    .local_path
                    .clone()
                    .filter(|p| !p.is_empty() && matches!(post.media_kind, Some(ChatMediaKind::Image)));
                let posts = self.channel_posts.entry(channel_jid).or_default();
                if let Some(existing) = posts.iter_mut().find(|p| p.id == post.id) {
                    *existing = post;
                } else {
                    posts.push(post);
                    posts.sort_by_key(|p| p.timestamp);
                }
                if let Some(lp) = lp_to_decode {
                    return self.queue_media_decodes(vec![(lp, MAX_INLINE_IMAGE_DECODE_SIDE)]);
                }
            }
            WaEvent::ChatCleared(chat_jid) => {
                if let Some(list) = self.messages_by_chat.get_mut(&chat_jid) {
                    list.clear();
                }
                if let Some(chat) = self.chats.iter_mut().find(|c| c.jid == chat_jid) {
                    chat.last_message.clear();
                    chat.last_sender_name = None;
                    chat.last_from_me = false;
                    chat.unread_count = 0;
                    chat.pinned_message_id = None;
                }
                self.update_tray_tooltip();
            }
            WaEvent::ChatDeleted(chat_jid) => {
                self.messages_by_chat.remove(&chat_jid);
                self.drafts_by_chat.remove(&chat_jid);
                self.chats.retain(|c| c.jid != chat_jid);
                if self.selected_chat.as_deref() == Some(chat_jid.as_str()) {
                    self.selected_chat = None;
                    self.clear_chat_transient_ui();
                }
                self.update_tray_tooltip();
            }
            WaEvent::ContactBlocked { jid, blocked } => {
                if let Some(chat) = self.chats.iter_mut().find(|c| c.jid == jid) {
                    chat.is_blocked = blocked;
                }
            }
            WaEvent::PairCodeGenerated(code) => {
                self.pair_code = Some(code);
                self.pair_code_loading = false;
                self.pair_code_error = None;
                self.status = ConnectionStatus::AwaitingQr;
            }
            WaEvent::PairCodeError(err) => {
                self.pair_code_loading = false;
                self.pair_code_error = Some(err.clone());
                self.banner = Some((err, true));
            }
            WaEvent::DisappearingTimerUpdated {
                chat_jid,
                duration_secs,
            } => {
                if let Some(chat) = self.chats.iter_mut().find(|c| c.jid == chat_jid) {
                    chat.ephemeral_expiration = duration_secs;
                }
            }
            WaEvent::Error(err) => {
                self.banner = Some((err, true));
            }
        }
        Task::none()
    }

    pub(super) fn push_message(&mut self, msg: ChatMessage) {
        let entry = self
            .messages_by_chat
            .entry(msg.chat_jid.clone())
            .or_default();
        if !entry.iter().any(|existing| existing.id == msg.id) {
            entry.push(msg);
            entry.sort_by(|a, b| a.timestamp.cmp(&b.timestamp).then(a.id.cmp(&b.id)));
        }
    }

    pub(super) fn sort_chats(&mut self) {
        self.chats.sort_by(|a, b| {
            b.is_pinned
                .cmp(&a.is_pinned)
                .then_with(|| b.last_timestamp.cmp(&a.last_timestamp))
                .then_with(|| a.name.cmp(&b.name))
        });
    }

    pub(super) fn upsert_chat_in_memory(
        &mut self,
        jid: &str,
        name: Option<&str>,
        last_message: &str,
        last_sender_name: Option<&str>,
        last_from_me: bool,
        last_message_status: MessageReceiptStatus,
        timestamp: i64,
        increment_unread: bool,
        is_group: bool,
    ) {
        if let Some(chat) = self.chats.iter_mut().find(|c| c.jid == jid) {
            if let Some(new_name) = name.filter(|n| !n.trim().is_empty())
                && is_raw_identifier(&chat.name, &chat.jid)
            {
                chat.name = new_name.to_string();
            }
            if timestamp >= chat.last_timestamp {
                chat.last_timestamp = timestamp;
                chat.last_message = last_message.to_string();
                chat.last_from_me = last_from_me;
                chat.last_message_status = last_message_status;
                if let Some(s) = last_sender_name {
                    chat.last_sender_name = Some(s.to_string());
                }
            }
            if increment_unread {
                chat.unread_count += 1;
            }
            chat.is_group |= is_group;
        } else {
            let phone_number = jid.strip_suffix("@s.whatsapp.net").map(|s| s.to_string());
            self.chats.push(Chat {
                jid: jid.to_string(),
                name: name
                    .filter(|n| !n.trim().is_empty())
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| display_name_from_jid(jid)),
                phone_number,
                avatar_path: None,
                last_message: last_message.to_string(),
                last_sender_name: last_sender_name.map(ToOwned::to_owned),
                last_from_me,
                last_message_status,
                last_timestamp: timestamp,
                unread_count: if increment_unread { 1 } else { 0 },
                is_group,
                is_pinned: false,
                is_muted: false,
                is_favorite: false,
                is_archived: false,
                pinned_message_id: None,
                has_unviewed_status: false,
                is_blocked: false,
                draft: None,
                ephemeral_expiration: 0,
            });
        }

        self.sort_chats();
    }

    pub(super) fn reload_calls(&mut self) {
        if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok())
            && let Ok(calls) = store.load_call_logs(200)
        {
            self.call_logs = calls;
        }
        self.sync_extra_avatar_handles();
    }

    pub(super) fn reload_statuses(&mut self) {
        let now_ts = Utc::now().timestamp();
        if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok()) {
            if let Ok(groups) = store.load_active_status_groups(now_ts) {
                self.status_groups = groups;
            }
            let unviewed_jids = store.get_unviewed_status_sender_jids(now_ts);
            if let Ok(chats) = store.load_chats() {
                self.chats = chats;
            } else {
                for chat in &mut self.chats {
                    chat.has_unviewed_status = !chat.is_group
                        && (unviewed_jids.contains(&chat.jid)
                            || unviewed_jids.contains(&strip_device_suffix(&chat.jid)));
                }
            }
        }
        if let Some((viewer_jid, viewer_idx)) = self
            .status_viewer
            .as_ref()
            .map(|v| (v.sender_jid.clone(), v.item_idx))
        {
            if let Some(group) = self
                .status_groups
                .iter()
                .find(|g| g.sender_jid == viewer_jid)
            {
                if group.items.is_empty() {
                    if let Some(mut old) = self.status_viewer.take() {
                        old.stop_video();
                    }
                } else if viewer_idx >= group.items.len() {
                    if let Some(mut old) = self.status_viewer.take() {
                        old.stop_video();
                    }
                    self.status_viewer =
                        Some(StatusViewerState::new(viewer_jid, group.items.len() - 1));
                }
            } else if let Some(mut old) = self.status_viewer.take() {
                old.stop_video();
            }
        }
        self.sync_extra_avatar_handles();
    }

    pub(super) fn reload_channels(&mut self) {
        if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok())
            && let Ok(channels) = store.load_channels()
        {
            self.channels = channels;
        }
        if let Some(sel) = self.selected_channel_jid.clone()
            && !self.channels.iter().any(|c| c.jid == sel)
        {
            self.selected_channel_jid = None;
        }
        self.sync_extra_avatar_handles();
    }

    pub(super) fn load_channel_posts_from_db(&mut self, channel_jid: &str) {
        if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok())
            && let Ok(posts) = store.load_channel_posts(channel_jid, 100)
        {
            self.channel_posts.insert(channel_jid.to_string(), posts);
        }
    }

    pub(super) fn reload_communities(&mut self) {
        if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok())
            && let Ok(communities) = store.load_communities()
        {
            self.communities = communities;
        }
        if let Some(sel) = self.selected_community_jid.clone()
            && !self.communities.iter().any(|c| c.jid == sel)
        {
            self.selected_community_jid = None;
        }
        self.sync_extra_avatar_handles();
    }

}
