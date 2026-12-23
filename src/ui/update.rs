use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;
use iced::widget::{image, scrollable, text_editor};
use iced::{Task, window};

use crate::audio::{AudioPlayer, VoiceRecorder};
use crate::desktop::TrayCommand;
use crate::export;
use crate::formatting;
use crate::link_preview;
use crate::models::{
    ChatActivityKind, ChatMediaKind, ChatMessage, ChatPresenceStatus, ContactProfileData,
    GroupInfoData, MediaDownloadState, ReplyTarget, SharedItemsBundle, StatusMediaKind, WaCommand,
    normalize_phone_to_jid,
};
use crate::paths;
use crate::security;
use crate::storage::AppStorage;
use crate::video_player::VideoPlayer;

use super::helpers::*;
use super::state::*;
use super::theme::STATUS_BG_COLORS;
use super::{
    App, COMPOSING_THROTTLE_SECS, MAX_CACHED_ANIMATED_STICKERS, MAX_INLINE_IMAGE_DECODE_SIDE,
    MAX_LINK_PREVIEWS_PER_CHAT, MAX_THUMB_DECODE_SIDE, RECENT_STICKERS_LIMIT, STATUS_DEFAULT_SECS,
    STICKER_TICK_MS,
};

impl App {
    pub fn update(&mut self, message: Message) -> Task<Message> {
        let is_background_msg = matches!(
            message,
            Message::Wa(_)
                | Message::Tray(_)
                | Message::AutoLockTick
                | Message::StickerTick
                | Message::VideoTick
                | Message::AudioTick
                | Message::PresenceTick
                | Message::StatusTick
                | Message::DismissToast(_)
                | Message::WindowCloseRequested(_)
                | Message::ChatExportFinished(_)
        );
        if !is_background_msg && !self.app_locked {
            self.last_activity_at = Instant::now();
        }
        match message {
            Message::Wa(event) => return self.handle_wa_event(*event),
            Message::SelectChat(jid) => {
                let already_selected = self.selected_chat.as_deref() == Some(jid.as_str());
                let had_unread = self
                    .chats
                    .iter()
                    .find(|c| c.jid == jid)
                    .map(|c| c.unread_count > 0)
                    .unwrap_or(false);
                if already_selected {
                    if !matches!(self.rail_section, RailSection::Chats | RailSection::Archived) {
                        self.rail_section = section_for_chat_filter(self.filter);
                    }
                    if had_unread {
                        if let Some(chat) = self.chats.iter_mut().find(|c| c.jid == jid) {
                            chat.unread_count = 0;
                        }
                        if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok()) {
                            let _ = store.mark_chat_read(&jid);
                        }
                        let _ = self.cmd_tx.send(WaCommand::MarkChatRead {
                            chat_jid: jid.clone(),
                        });
                        self.update_tray_tooltip();
                    }
                    self.clear_chat_transient_ui();
                    self.chat_scrolled_up = false;
                    self.unread_below_count = 0;
                    return snap_chat_to_bottom();
                }
                self.save_current_draft();
                if let Some(prev) = self.selected_chat.clone()
                    && prev != jid
                    && self.last_composing_sent.remove(&prev).is_some()
                {
                    let _ = self.cmd_tx.send(WaCommand::SendChatState {
                        chat_jid: prev,
                        state: ChatActivityKind::Paused,
                    });
                }
                self.selected_chat = Some(jid.clone());
                if !matches!(self.rail_section, RailSection::Chats | RailSection::Archived) {
                    self.rail_section = section_for_chat_filter(self.filter);
                }
                self.load_messages_for(&jid);
                self.prune_media_handles_for_active_chat();
                if let Some(chat) = self.chats.iter_mut().find(|c| c.jid == jid) {
                    chat.unread_count = 0;
                }
                if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok()) {
                    let _ = store.mark_chat_read(&jid);
                }
                if had_unread {
                    let _ = self.cmd_tx.send(WaCommand::MarkChatRead {
                        chat_jid: jid.clone(),
                    });
                    self.update_tray_tooltip();
                }
                self.clear_chat_transient_ui();
                let restored_draft = self
                    .drafts_by_chat
                    .get(&jid)
                    .cloned()
                    .or_else(|| {
                        self.chats
                            .iter()
                            .find(|c| c.jid == jid)
                            .and_then(|c| c.draft.clone())
                    })
                    .unwrap_or_default();
                self.set_draft_text(&restored_draft);
                if matches!(self.banner, Some((_, false))) {
                    self.banner = None;
                }
                if jid.ends_with("@g.us") {
                    self.group_mention_participants = self
                        .storage
                        .as_ref()
                        .and_then(|s| s.lock().ok())
                        .and_then(|s| s.list_group_participants_for_mentions(&jid).ok())
                        .unwrap_or_default();
                    let _ = self.cmd_tx.send(WaCommand::FetchGroupAvatars { chat_jid: jid });
                } else {
                    self.group_mention_participants.clear();
                    if !jid.ends_with("@newsletter") && jid != "status@broadcast" {
                        let _ = self.cmd_tx.send(WaCommand::SubscribePresence { jid });
                    }
                }
                self.chat_scrolled_up = false;
                self.unread_below_count = 0;
                self.maybe_auto_download_active_chat();
                return Task::batch([
                    self.queue_media_decodes_for_active_chat(),
                    self.queue_animated_stickers_for_active_chat(),
                    self.queue_link_previews_for_active_chat(),
                    snap_chat_to_bottom(),
                ]);
            }
            Message::CloseChat => {
                self.save_current_draft();
                if let Some(prev) = self.selected_chat.take()
                    && self.last_composing_sent.remove(&prev).is_some()
                {
                    let _ = self.cmd_tx.send(WaCommand::SendChatState {
                        chat_jid: prev,
                        state: ChatActivityKind::Paused,
                    });
                }
                self.clear_chat_transient_ui();
                self.set_draft_text("");
            }
            Message::SetFilter(filter) => {
                self.filter = filter;
                self.rail_section = section_for_chat_filter(filter);
                self.sidebar_menu_open = false;
            }
            Message::DraftEditorAction(action) => {
                let is_edit = action.is_edit();
                self.draft_editor.perform(action);
                if is_edit {
                    let new_text = self.draft_editor.text();
                    // text_editor::Content::text() ends with trailing '\n' in some versions; strip only final single line ending added by buffer
                    let trimmed_buf = new_text
                        .strip_suffix("\r\n")
                        .or_else(|| new_text.strip_suffix('\n'))
                        .unwrap_or(&new_text);
                    self.draft = trimmed_buf.to_string();
                    self.update_mention_query();
                    self.send_composing_if_needed();
                } else {
                    self.update_mention_query();
                }
            }
            Message::SendMessage => {
                let text = self.draft.trim().to_string();
                self.mention_query = None;
                self.mention_dismissed_for = None;
                if let Some(chat_jid) = self.selected_chat.clone() {
                    if let Some((message_id, original_body)) = self.editing_target.take() {
                        if !text.is_empty() && text != original_body.trim() {
                            let _ = self.cmd_tx.send(WaCommand::EditMessage {
                                chat_jid: chat_jid.clone(),
                                message_id,
                                new_text: text,
                            });
                        }
                        self.set_draft_text("");
                        if self.last_composing_sent.remove(&chat_jid).is_some() {
                            let _ = self.cmd_tx.send(WaCommand::SendChatState {
                                chat_jid,
                                state: ChatActivityKind::Paused,
                            });
                        }
                    } else if !text.is_empty() {
                        let reply_to = self.replying_to.take();
                        let _ = self.cmd_tx.send(WaCommand::SendText {
                            chat_jid: chat_jid.clone(),
                            text,
                            reply_to,
                        });
                        self.set_draft_text("");
                        self.drafts_by_chat.remove(&chat_jid);
                        if let Some(chat) = self.chats.iter_mut().find(|c| c.jid == chat_jid) {
                            chat.draft = None;
                        }
                        if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok()) {
                            let _ = store.upsert_chat_draft(&chat_jid, "");
                        }
                        if self.last_composing_sent.remove(&chat_jid).is_some() {
                            let _ = self.cmd_tx.send(WaCommand::SendChatState {
                                chat_jid,
                                state: ChatActivityKind::Paused,
                            });
                        }
                        self.chat_scrolled_up = false;
                        self.unread_below_count = 0;
                        return snap_chat_to_bottom();
                    }
                }
            }
            Message::SearchChanged(value) => {
                self.search = value;
            }
            Message::ToggleNewChat => {
                self.show_new_chat = !self.show_new_chat;
                self.sidebar_menu_open = false;
                if !self.show_new_chat {
                    self.new_chat_phone.clear();
                }
            }
            Message::NewChatPhoneChanged(value) => {
                self.new_chat_phone = value;
            }
            Message::SubmitNewChat => {
                let phone = self.new_chat_phone.trim().to_string();
                if !phone.is_empty() {
                    let _ = self.cmd_tx.send(WaCommand::StartNewChat { phone });
                    self.new_chat_phone.clear();
                    self.show_new_chat = false;
                }
            }
            Message::ToggleSidebarMenu => {
                self.sidebar_menu_open = !self.sidebar_menu_open;
                self.chat_header_menu_open = false;
                self.attach_menu_open = false;
                self.chat_context_menu = None;
                self.picker_open = false;
                self.open_message_menu = None;
            }
            Message::ToggleChatHeaderMenu => {
                self.chat_header_menu_open = !self.chat_header_menu_open;
                self.sidebar_menu_open = false;
                self.attach_menu_open = false;
                self.chat_context_menu = None;
                self.picker_open = false;
                self.open_message_menu = None;
            }
            Message::ToggleAttachMenu => {
                self.attach_menu_open = !self.attach_menu_open;
                self.sidebar_menu_open = false;
                self.chat_header_menu_open = false;
                self.chat_context_menu = None;
                self.picker_open = false;
                self.open_message_menu = None;
            }
            Message::ToggleChatSearch => {
                self.show_chat_search = !self.show_chat_search;
                self.chat_header_menu_open = false;
                if self.show_chat_search {
                    return iced::widget::operation::focus(chat_search_id());
                } else {
                    self.chat_search_query.clear();
                    self.chat_search_match_idx = 0;
                    self.highlighted_message_id = None;
                }
            }
            Message::ChatSearchChanged(value) => {
                self.chat_search_query = value;
                self.chat_search_match_idx = 0;
                if !self.chat_search_query.trim().is_empty() {
                    return self.jump_to_chat_search_match();
                } else {
                    self.highlighted_message_id = None;
                }
            }
            Message::ChatSearchPrev => {
                let total = self
                    .selected_chat
                    .as_deref()
                    .and_then(|j| self.messages_by_chat.get(j))
                    .map(|msgs| in_chat_search_matches(msgs, &self.chat_search_query).len())
                    .unwrap_or(0);
                if total > 0 {
                    self.chat_search_match_idx = if self.chat_search_match_idx == 0 {
                        total - 1
                    } else {
                        self.chat_search_match_idx - 1
                    };
                    return self.jump_to_chat_search_match();
                }
            }
            Message::ChatSearchNext => {
                let total = self
                    .selected_chat
                    .as_deref()
                    .and_then(|j| self.messages_by_chat.get(j))
                    .map(|msgs| in_chat_search_matches(msgs, &self.chat_search_query).len())
                    .unwrap_or(0);
                if total > 0 {
                    self.chat_search_match_idx = (self.chat_search_match_idx + 1) % total;
                    return self.jump_to_chat_search_match();
                }
            }
            Message::ToggleMessageMenu(msg_id) => {
                self.sidebar_menu_open = false;
                self.chat_header_menu_open = false;
                self.attach_menu_open = false;
                self.chat_context_menu = None;
                self.picker_open = false;
                if self.open_message_menu.as_deref() == Some(msg_id.as_str()) {
                    self.open_message_menu = None;
                } else {
                    self.open_message_menu = Some(msg_id);
                }
            }
            Message::CloseOverlays => {
                self.sidebar_menu_open = false;
                self.chat_header_menu_open = false;
                self.attach_menu_open = false;
                self.chat_context_menu = None;
                self.picker_open = false;
                self.open_message_menu = None;
            }
            Message::KeyEscape => {
                if let Some(mut modal) = self.video_modal.take() {
                    modal.player.stop();
                } else if self.status_composer.take().is_some() {
                    // Fechou compositor de status
                } else if let Some(mut viewer) = self.status_viewer.take() {
                    viewer.stop_video();
                } else if self.follow_channel_modal.take().is_some()
                    || self.create_community_modal.take().is_some()
                    || self.new_call_modal.take().is_some()
                    || self.media_lightbox.take().is_some()
                    || self.photo_lightbox.take().is_some()
                    || self.create_poll_modal.take().is_some()
                    || self.send_preview.take().is_some()
                    || self.forward_modal.take().is_some()
                    || self.delete_modal.take().is_some()
                    || self.chat_confirm_modal.take().is_some()
                    || self.confirm_leave_group_jid.take().is_some()
                    || self.open_group_member_menu.take().is_some()
                {
                    // Fechou modal/lightbox no topo da pilha
                } else if let Some(rec) = self.voice_recorder.take() {
                    rec.cancel();
                    if let Some(chat_jid) = self.selected_chat.clone() {
                        let _ = self.cmd_tx.send(WaCommand::SendChatState {
                            chat_jid,
                            state: ChatActivityKind::Paused,
                        });
                    }
                } else if self.editing_target.take().is_some() {
                    self.set_draft_text("");
                } else if self.mention_query.is_some() {
                    if let Some((_, q)) = self.mention_query.take() {
                        self.mention_dismissed_for = Some(q);
                    }
                } else if self.picker_open
                    || self.attach_menu_open
                    || self.sidebar_menu_open
                    || self.chat_header_menu_open
                    || self.chat_context_menu.is_some()
                    || self.open_message_menu.is_some()
                {
                    self.picker_open = false;
                    self.attach_menu_open = false;
                    self.sidebar_menu_open = false;
                    self.chat_header_menu_open = false;
                    self.chat_context_menu = None;
                    self.open_message_menu = None;
                } else if self.show_chat_search {
                    self.show_chat_search = false;
                    self.chat_search_query.clear();
                    self.chat_search_match_idx = 0;
                    self.highlighted_message_id = None;
                } else if self.show_new_chat {
                    self.show_new_chat = false;
                    self.new_chat_phone.clear();
                }
            }
            Message::KeySpace => {
                if let Some(modal) = &mut self.video_modal {
                    modal.player.toggle_play();
                } else if self.status_viewer.is_some() {
                    return self.update(Message::StatusTogglePause);
                }
            }
            Message::KeyCtrlF => {
                if self.selected_chat.is_some()
                    && matches!(self.rail_section, RailSection::Chats | RailSection::Archived)
                {
                    return self.update(Message::ToggleChatSearch);
                }
            }
            Message::KeyCtrlK => {
                if !matches!(self.rail_section, RailSection::Chats | RailSection::Archived) {
                    self.rail_section = RailSection::Chats;
                }
                return iced::widget::operation::focus(sidebar_search_id());
            }
            Message::KeyUp => {
                if self.status_viewer.is_none()
                    && self.media_lightbox.is_none()
                    && self.video_modal.is_none()
                    && self.draft.trim().is_empty()
                    && self.editing_target.is_none()
                    && matches!(self.rail_section, RailSection::Chats | RailSection::Archived)
                {
                    let now_ts = Utc::now().timestamp();
                    let editable_id = self
                        .selected_chat
                        .as_deref()
                        .and_then(|jid| self.messages_by_chat.get(jid))
                        .and_then(|list| {
                            list.iter()
                                .rev()
                                .find(|m| can_edit_message(m, now_ts))
                                .map(|m| m.id.clone())
                        });
                    if let Some(msg_id) = editable_id {
                        return self.update(Message::StartEdit(msg_id));
                    }
                }
            }
            Message::KeyLeft => {
                if self.media_lightbox.is_some() {
                    return self.update(Message::LightboxPrev);
                } else if self.status_viewer.is_some() {
                    return self.update(Message::StatusViewerPrev);
                }
            }
            Message::KeyRight => {
                if self.media_lightbox.is_some() {
                    return self.update(Message::LightboxNext);
                } else if self.status_viewer.is_some() {
                    return self.update(Message::StatusViewerNext);
                }
            }
            Message::CopyText(value) => {
                self.open_message_menu = None;
                self.banner = Some(("Copiado para a área de transferência.".to_string(), false));
                return iced::clipboard::write(value);
            }
            Message::OpenMessageInfo(msg_id) => {
                self.open_message_menu = None;
                self.chat_header_menu_open = false;
                self.sidebar_menu_open = false;
                if let Some(chat_jid) = self.selected_chat.clone() {
                    let receipts = self
                        .storage
                        .as_ref()
                        .and_then(|s| s.lock().ok())
                        .and_then(|s| s.load_message_receipts(&msg_id).ok())
                        .unwrap_or_default();
                    self.previous_right_panel = None;
                    self.right_panel = Some(RightPanel::MessageInfo(MessageInfoState {
                        chat_jid,
                        message_id: msg_id,
                        receipts,
                    }));
                }
            }
            Message::OpenContactProfile { jid, common_gid } => {
                self.open_message_menu = None;
                self.chat_header_menu_open = false;
                self.sidebar_menu_open = false;
                if jid.ends_with("@g.us") {
                    return self.update(Message::OpenGroupInfo(jid));
                }
                if let Some(cur) = self.right_panel.take() {
                    let keep_prev = match &cur {
                        RightPanel::ContactProfile { data, .. } if data.jid == jid => false,
                        _ => true,
                    };
                    if keep_prev {
                        self.previous_right_panel = Some(cur);
                    }
                }
                let data = self
                    .storage
                    .as_ref()
                    .and_then(|s| s.lock().ok())
                    .and_then(|s| s.load_contact_profile(&jid, common_gid.as_deref()).ok())
                    .unwrap_or_else(|| ContactProfileData {
                        jid: jid.clone(),
                        display_name: "Contato".to_string(),
                        phone_number: None,
                        about: None,
                        verified_name: None,
                        avatar_path: None,
                        full_photo_path: None,
                        dm_chat_jid: None,
                        shared_scope_label: "Nesta conversa".to_string(),
                        shared: SharedItemsBundle::default(),
                        common_groups: Vec::new(),
                    });
                let shared_decode_task = self.queue_media_decodes_for_shared(&data.shared);
                self.right_panel = Some(RightPanel::ContactProfile {
                    data,
                    common_gid: common_gid.clone(),
                    tab: InfoTab::Media,
                    loading: true,
                });
                let _ = self.cmd_tx.send(WaCommand::FetchContactProfile { jid, common_gid });
                return shared_decode_task;
            }
            Message::OpenGroupInfo(group_jid) => {
                self.open_message_menu = None;
                self.chat_header_menu_open = false;
                self.sidebar_menu_open = false;
                self.previous_right_panel = None;
                let data = self
                    .storage
                    .as_ref()
                    .and_then(|s| s.lock().ok())
                    .and_then(|s| s.load_group_info(&group_jid).ok())
                    .unwrap_or_else(|| GroupInfoData {
                        jid: group_jid.clone(),
                        name: "Grupo".to_string(),
                        description: None,
                        creation_time: None,
                        avatar_path: None,
                        full_photo_path: None,
                        participants: Vec::new(),
                        participant_count: 0,
                        shared: SharedItemsBundle::default(),
                    });
                let shared_decode_task = self.queue_media_decodes_for_shared(&data.shared);
                self.right_panel = Some(RightPanel::GroupInfo {
                    data,
                    tab: InfoTab::Members,
                    loading: true,
                });
                let _ = self.cmd_tx.send(WaCommand::FetchGroupInfo { group_jid });
                return shared_decode_task;
            }
            Message::SetInfoTab(new_tab) => {
                match &mut self.right_panel {
                    Some(RightPanel::ContactProfile { tab, .. }) => *tab = new_tab,
                    Some(RightPanel::GroupInfo { tab, .. }) => *tab = new_tab,
                    _ => {}
                }
            }
            Message::BackRightPanel => {
                if let Some(prev) = self.previous_right_panel.take() {
                    self.right_panel = Some(prev);
                } else {
                    self.right_panel = None;
                }
            }
            Message::CloseRightPanel => {
                self.right_panel = None;
                self.previous_right_panel = None;
            }
            Message::OpenPhotoLightbox {
                jid,
                title,
                is_group,
                common_gid,
            } => {
                let existing = crate::avatars::find_existing_full_avatar(&jid);
                if let Some(ref p) = existing {
                    let needs = self
                        .full_photo_handles
                        .get(&jid)
                        .map(|(cp, _)| cp != p)
                        .unwrap_or(true);
                    if needs {
                        self.full_photo_handles
                            .insert(jid.clone(), (p.clone(), image::Handle::from_path(p)));
                    }
                }
                self.photo_lightbox = Some(PhotoLightboxState {
                    jid: jid.clone(),
                    title,
                    is_group,
                    full_path: existing,
                    loading: true,
                });
                let _ = self.cmd_tx.send(WaCommand::FetchFullPhoto {
                    jid,
                    is_group,
                    common_gid,
                });
            }
            Message::ClosePhotoLightbox => {
                self.photo_lightbox = None;
            }
            Message::OpenMediaLightbox {
                local_path,
                caption,
                file_name,
            } => {
                self.open_message_menu = None;
                self.attach_menu_open = false;
                let gallery = self.collect_chat_image_gallery(&local_path, &caption, &file_name);
                let gallery_idx = gallery
                    .iter()
                    .position(|(p, _, _)| p == &local_path)
                    .unwrap_or(0);
                let handle = self
                    .media_handles
                    .get(&local_path)
                    .cloned()
                    .unwrap_or_else(|| image::Handle::from_path(&local_path));
                self.media_lightbox = Some(MediaLightboxState {
                    local_path,
                    caption,
                    file_name,
                    handle,
                    gallery,
                    gallery_idx,
                    zoom: 1.0,
                });
            }
            Message::CloseMediaLightbox => {
                self.media_lightbox = None;
            }
            Message::LightboxPrev => {
                if let Some(lb) = &mut self.media_lightbox
                    && lb.gallery.len() > 1
                {
                    let next_idx = if lb.gallery_idx == 0 {
                        lb.gallery.len() - 1
                    } else {
                        lb.gallery_idx - 1
                    };
                    let (lp, cap, fname) = lb.gallery[next_idx].clone();
                    let handle = self
                        .media_handles
                        .get(&lp)
                        .cloned()
                        .unwrap_or_else(|| image::Handle::from_path(&lp));
                    lb.gallery_idx = next_idx;
                    lb.local_path = lp;
                    lb.caption = cap;
                    lb.file_name = fname;
                    lb.handle = handle;
                    lb.zoom = 1.0;
                }
            }
            Message::LightboxNext => {
                if let Some(lb) = &mut self.media_lightbox
                    && lb.gallery.len() > 1
                {
                    let next_idx = (lb.gallery_idx + 1) % lb.gallery.len();
                    let (lp, cap, fname) = lb.gallery[next_idx].clone();
                    let handle = self
                        .media_handles
                        .get(&lp)
                        .cloned()
                        .unwrap_or_else(|| image::Handle::from_path(&lp));
                    lb.gallery_idx = next_idx;
                    lb.local_path = lp;
                    lb.caption = cap;
                    lb.file_name = fname;
                    lb.handle = handle;
                    lb.zoom = 1.0;
                }
            }
            Message::LightboxToggleZoom => {
                if let Some(lb) = &mut self.media_lightbox {
                    lb.zoom = next_lightbox_zoom(lb.zoom);
                }
            }
            Message::LightboxZoomOut => {
                if let Some(lb) = &mut self.media_lightbox {
                    lb.zoom = zoom_out_lightbox(lb.zoom);
                }
            }
            Message::SaveMediaAs {
                source_path,
                file_name,
            } => {
                return Task::perform(
                    async move {
                        let dest_opt = tokio::task::spawn_blocking(move || {
                            rfd::FileDialog::new()
                                .set_file_name(&file_name)
                                .save_file()
                        })
                        .await
                        .ok()
                        .flatten();
                        let dest = dest_opt?;
                        match std::fs::copy(&source_path, &dest) {
                            Ok(_) => Some(Ok(dest.to_string_lossy().to_string())),
                            Err(e) => Some(Err(format!("Falha ao salvar arquivo: {e}"))),
                        }
                    },
                    Message::MediaSaved,
                );
            }
            Message::MediaSaved(result) => match result {
                Some(Ok(dest)) => {
                    let name = file_name_from_path(&dest);
                    self.banner = Some((format!("Arquivo salvo: {name}"), false));
                }
                Some(Err(err)) => {
                    self.banner = Some((err, true));
                }
                None => {}
            },
            Message::DownloadMedia(message_id) => {
                if let Some(chat_jid) = self.selected_chat.clone() {
                    self.mark_message_downloading(&chat_jid, &message_id);
                    let _ = self.cmd_tx.send(WaCommand::DownloadMedia {
                        chat_jid,
                        message_id,
                    });
                }
            }
            Message::DownloadMediaInChat {
                chat_jid,
                message_id,
            } => {
                self.mark_message_downloading(&chat_jid, &message_id);
                let _ = self.cmd_tx.send(WaCommand::DownloadMedia {
                    chat_jid,
                    message_id,
                });
            }
            Message::RequestOldMedia(message_id) => {
                if let Some(chat_jid) = self.selected_chat.clone() {
                    self.mark_message_downloading(&chat_jid, &message_id);
                    let _ = self.cmd_tx.send(WaCommand::RequestOldMediaFromPhone {
                        chat_jid,
                        message_id,
                    });
                }
            }
            Message::FetchOlderHistory => {
                if let Some(chat_jid) = self.selected_chat.clone()
                    && self.loading_older_history.insert(chat_jid.clone())
                {
                    let _ = self.cmd_tx.send(WaCommand::FetchOlderHistory {
                        chat_jid,
                        count: 50,
                    });
                }
            }
            Message::StickerTick => {
                let active_paths = self.active_chat_sticker_paths();
                for (path, st) in &mut self.animated_stickers {
                    if !active_paths.contains(path) || st.frames.len() <= 1 {
                        continue;
                    }
                    st.elapsed_ms = st.elapsed_ms.saturating_add(STICKER_TICK_MS);
                    let delay = st.frames[st.current_frame].1.max(33);
                    if st.elapsed_ms >= delay {
                        st.elapsed_ms %= delay;
                        st.current_frame = (st.current_frame + 1) % st.frames.len();
                    }
                }
            }
            Message::AnimatedStickerLoaded { path, frames } => {
                self.loading_animated_stickers.remove(&path);
                match frames {
                    Ok(decoded) if decoded.len() > 1 => {
                        let handles = decoded
                            .into_iter()
                            .map(|f| {
                                (
                                    image::Handle::from_rgba(f.width, f.height, f.rgba),
                                    f.delay_ms.max(33),
                                )
                            })
                            .collect();
                        self.animated_stickers.insert(
                            path,
                            AnimatedStickerState {
                                frames: handles,
                                current_frame: 0,
                                elapsed_ms: 0,
                            },
                        );
                        if self.animated_stickers.len() > MAX_CACHED_ANIMATED_STICKERS {
                            let active = self.active_chat_sticker_paths();
                            self.animated_stickers.retain(|k, _| active.contains(k));
                        }
                    }
                    Ok(mut decoded) if decoded.len() == 1 => {
                        let frame = decoded.remove(0);
                        self.media_handles
                            .entry(path.clone())
                            .or_insert_with(|| {
                                image::Handle::from_rgba(frame.width, frame.height, frame.rgba)
                            });
                        self.failed_animated_stickers.insert(path);
                    }
                    _ => {
                        self.failed_animated_stickers.insert(path);
                    }
                }
            }
            Message::MediaHandlesDecoded(results) => {
                for (path, decoded) in results {
                    self.loading_media_handles.remove(&path);
                    match decoded {
                        Ok((w, h, rgba)) => {
                            self.media_handles
                                .insert(path, image::Handle::from_rgba(w, h, rgba));
                        }
                        Err(err) => {
                            tracing::warn!("Falha ao decodificar mídia em cache: {err}");
                            self.failed_media_handles.insert(path);
                        }
                    }
                }
            }
            Message::OpenVideoModal {
                local_path,
                caption,
                is_gif,
            } => {
                self.open_message_menu = None;
                self.attach_menu_open = false;
                if let Some(mut audio) = self.audio_player.take() {
                    audio.player.stop();
                }
                if let Some(mut old) = self.video_modal.take() {
                    old.player.stop();
                }
                match VideoPlayer::open(Path::new(&local_path), is_gif) {
                    Ok(mut player) => {
                        let initial_frame = player
                            .poll_frame()
                            .map(|f| image::Handle::from_rgba(f.width, f.height, f.rgba));
                        let file_name = file_name_from_path(&local_path);
                        if !is_gif {
                            self.media_pauser
                                .pause_external_if_playing(self.settings.pause_external_media);
                        }
                        self.video_modal = Some(VideoModalState {
                            player,
                            current_frame: initial_frame,
                            caption,
                            local_path,
                            file_name,
                            is_gif,
                        });
                    }
                    Err(err) => {
                        self.banner = Some((
                            format!("Não foi possível reproduzir o vídeo: {err}"),
                            true,
                        ));
                    }
                }
            }
            Message::CloseVideoModal => {
                if let Some(mut modal) = self.video_modal.take() {
                    modal.player.stop();
                    self.media_pauser.resume_if_paused_by_us();
                }
            }
            Message::VideoTick => {
                if let Some(modal) = &mut self.video_modal
                    && let Some(frame) = modal.player.poll_frame()
                {
                    modal.current_frame =
                        Some(image::Handle::from_rgba(frame.width, frame.height, frame.rgba));
                }
            }
            Message::VideoTogglePlay => {
                if let Some(modal) = &mut self.video_modal {
                    let was_playing = modal.player.is_playing();
                    modal.player.toggle_play();
                    let now_playing = modal.player.is_playing();
                    if now_playing && !was_playing && !modal.is_gif && !modal.player.is_muted() {
                        self.media_pauser
                            .pause_external_if_playing(self.settings.pause_external_media);
                    } else if !now_playing && was_playing {
                        self.media_pauser.resume_if_paused_by_us();
                    }
                }
            }
            Message::VideoSeek(secs) => {
                if let Some(modal) = &mut self.video_modal {
                    modal.player.seek(secs);
                    if let Some(frame) = modal.player.poll_frame() {
                        modal.current_frame =
                            Some(image::Handle::from_rgba(frame.width, frame.height, frame.rgba));
                    }
                }
            }
            Message::VideoToggleMute => {
                if let Some(modal) = &mut self.video_modal {
                    modal.player.toggle_mute();
                }
            }
            Message::VideoVolumeChanged(vol) => {
                if let Some(modal) = &mut self.video_modal {
                    modal.player.set_volume(vol);
                    if vol > 0.01 && modal.player.is_muted() {
                        modal.player.toggle_mute();
                    }
                }
            }
            Message::PickMediaFile { sticker } => {
                self.attach_menu_open = false;
                return Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || {
                            let dialog = if sticker {
                                rfd::FileDialog::new().add_filter(
                                    "Imagem ou figurinha",
                                    &["webp", "png", "jpg", "jpeg"],
                                )
                            } else {
                                rfd::FileDialog::new().add_filter(
                                    "Foto ou vídeo",
                                    &["jpg", "jpeg", "png", "webp", "gif", "mp4", "mov", "webm"],
                                )
                            };
                            dialog
                                .pick_file()
                                .map(|p| p.to_string_lossy().to_string())
                        })
                        .await
                        .ok()
                        .flatten()
                    },
                    move |path| Message::MediaFilePicked { sticker, path },
                );
            }
            Message::MediaFilePicked { sticker, path } => {
                let Some(file_path) = path else {
                    return Task::none();
                };
                let (kind, default_gif) = classify_picked_media_kind(&file_path, sticker);
                let file_name = file_name_from_path(&file_path);
                let file_size = std::fs::metadata(&file_path).map(|m| m.len()).unwrap_or(0);
                let preview_handle = if is_previewable_image_path(&file_path) {
                    Some(image::Handle::from_path(&file_path))
                } else {
                    None
                };
                self.send_preview = Some(SendPreviewState {
                    kind,
                    file_path,
                    file_name,
                    file_size,
                    caption: String::new(),
                    gif_playback: default_gif,
                    preview_handle,
                });
            }
            Message::PickDocumentFile => {
                self.attach_menu_open = false;
                return Task::perform(
                    async move {
                        tokio::task::spawn_blocking(|| {
                            rfd::FileDialog::new()
                                .pick_file()
                                .map(|p| p.to_string_lossy().to_string())
                        })
                        .await
                        .ok()
                        .flatten()
                    },
                    Message::DocumentFilePicked,
                );
            }
            Message::DocumentFilePicked(path) => {
                if let Some(file_path) = path {
                    self.open_send_preview_for_path(file_path, SendPreviewKind::Document, false);
                }
            }
            Message::OpenDocumentFile(path) => {
                if let Err(err) = open_document_with_os(&path) {
                    self.banner = Some((format!("Não foi possível abrir o arquivo: {err}"), true));
                }
            }
            Message::SendPreviewCaptionChanged(value) => {
                if let Some(preview) = &mut self.send_preview {
                    preview.caption = value;
                }
            }
            Message::SendPreviewToggleGif(checked) => {
                if let Some(preview) = &mut self.send_preview {
                    preview.gif_playback = checked;
                }
            }
            Message::ConfirmSendPreview => {
                if let Some(preview) = self.send_preview.take()
                    && let Some(chat_jid) = self.selected_chat.clone()
                {
                    let caption = {
                        let trimmed = preview.caption.trim();
                        (!trimmed.is_empty()).then(|| trimmed.to_string())
                    };
                    let reply_to = self.replying_to.take();
                    match preview.kind {
                        SendPreviewKind::Image => {
                            let _ = self.cmd_tx.send(WaCommand::SendImage {
                                chat_jid,
                                file_path: preview.file_path,
                                caption,
                                reply_to,
                            });
                        }
                        SendPreviewKind::Video => {
                            let _ = self.cmd_tx.send(WaCommand::SendVideo {
                                chat_jid,
                                file_path: preview.file_path,
                                caption,
                                gif_playback: preview.gif_playback,
                                reply_to,
                            });
                        }
                        SendPreviewKind::Sticker => {
                            let _ = self.cmd_tx.send(WaCommand::SendSticker {
                                chat_jid,
                                file_path: preview.file_path,
                                reply_to,
                            });
                        }
                        SendPreviewKind::Document => {
                            let _ = self.cmd_tx.send(WaCommand::SendDocument {
                                chat_jid,
                                file_path: preview.file_path,
                                caption,
                                reply_to,
                            });
                        }
                    }
                }
            }
            Message::CancelSendPreview => {
                self.send_preview = None;
            }
            Message::AudioTogglePlay {
                message_id,
                local_path,
                duration_secs,
                from_me,
                sender_jid,
            } => {
                let Some(chat_jid) = self.selected_chat.clone() else {
                    return Task::none();
                };
                let is_same = self
                    .audio_player
                    .as_ref()
                    .is_some_and(|a| a.chat_jid == chat_jid && a.message_id == message_id);
                if is_same {
                    if let Some(ref mut modal) = self.audio_player {
                        let will_play = !modal.player.is_playing();
                        if will_play {
                            if modal.player.is_finished() {
                                modal.player.seek(0.0);
                            }
                            if let Some(mut v) = self.video_modal.take() {
                                v.player.stop();
                            }
                            self.media_pauser
                                .pause_external_if_playing(self.settings.pause_external_media);
                        } else {
                            self.media_pauser.resume_if_paused_by_us();
                        }
                        modal.player.toggle_play();
                    }
                } else {
                    if let Some(mut old_audio) = self.audio_player.take() {
                        old_audio.player.stop();
                    }
                    if let Some(mut old_video) = self.video_modal.take() {
                        old_video.player.stop();
                    }
                    match AudioPlayer::open(Path::new(&local_path), duration_secs) {
                        Ok(mut player) => {
                            player.toggle_play();
                            self.media_pauser
                                .pause_external_if_playing(self.settings.pause_external_media);
                            self.audio_player = Some(AudioModalState {
                                chat_jid: chat_jid.clone(),
                                message_id: message_id.clone(),
                                player,
                                speed: 1.0,
                            });
                            if !from_me && self.played_audio_ids.insert(message_id.clone()) {
                                let _ = self.cmd_tx.send(WaCommand::MarkAudioPlayed {
                                    chat_jid,
                                    message_id,
                                    sender_jid,
                                });
                            }
                        }
                        Err(err) => {
                            self.banner = Some((
                                format!("Não foi possível reproduzir o áudio: {err}"),
                                true,
                            ));
                        }
                    }
                }
            }
            Message::AudioSeek {
                message_id,
                local_path,
                duration_secs,
                fraction,
            } => {
                let frac = fraction.clamp(0.0, 1.0);
                let Some(chat_jid) = self.selected_chat.clone() else {
                    return Task::none();
                };
                let is_same = self
                    .audio_player
                    .as_ref()
                    .is_some_and(|a| a.chat_jid == chat_jid && a.message_id == message_id);
                if is_same {
                    if let Some(ref mut modal) = self.audio_player {
                        let dur = modal.player.duration_secs();
                        let target = if dur > 0.0 {
                            dur * frac
                        } else {
                            duration_secs.unwrap_or(0) as f64 * frac
                        };
                        modal.player.seek(target);
                    }
                } else {
                    if let Some(mut old_audio) = self.audio_player.take() {
                        old_audio.player.stop();
                    }
                    if let Some(mut old_video) = self.video_modal.take() {
                        old_video.player.stop();
                    }
                    match AudioPlayer::open(Path::new(&local_path), duration_secs) {
                        Ok(mut player) => {
                            let dur = player.duration_secs().max(duration_secs.unwrap_or(0) as f64);
                            player.seek(dur * frac);
                            player.toggle_play();
                            self.audio_player = Some(AudioModalState {
                                chat_jid,
                                message_id,
                                player,
                                speed: 1.0,
                            });
                        }
                        Err(err) => {
                            self.banner = Some((
                                format!("Não foi possível reproduzir o áudio: {err}"),
                                true,
                            ));
                        }
                    }
                }
            }
            Message::AudioCycleSpeed { message_id } => {
                if let Some(ref mut modal) = self.audio_player
                    && modal.message_id == message_id
                {
                    let next = next_audio_speed(modal.speed);
                    modal.speed = next;
                    modal.player.set_speed(next);
                }
            }
            Message::AudioTick => {
                if let Some(ref mut modal) = self.audio_player
                    && modal.player.is_finished()
                {
                    modal.player.stop();
                    self.media_pauser.resume_if_paused_by_us();
                }
            }
            Message::StartVoiceRecording => {
                let Some(chat_jid) = self.selected_chat.clone() else {
                    return Task::none();
                };
                if self.voice_recorder.is_some() {
                    return Task::none();
                }
                if let Some(mut audio) = self.audio_player.take() {
                    audio.player.stop();
                }
                if let Some(mut video) = self.video_modal.take() {
                    video.player.stop();
                }
                self.editing_target = None;
                self.attach_menu_open = false;
                match VoiceRecorder::start() {
                    Ok(rec) => {
                        self.voice_recorder = Some(rec);
                        self.media_pauser
                            .pause_external_if_playing(self.settings.pause_external_media);
                        let _ = self.cmd_tx.send(WaCommand::SendChatState {
                            chat_jid,
                            state: ChatActivityKind::Recording,
                        });
                    }
                    Err(err) => {
                        self.banner = Some((
                            format!("Não foi possível iniciar gravação de áudio: {err}"),
                            true,
                        ));
                    }
                }
            }
            Message::CancelVoiceRecording => {
                if let Some(rec) = self.voice_recorder.take() {
                    rec.cancel();
                    self.media_pauser.resume_if_paused_by_us();
                }
                if let Some(chat_jid) = self.selected_chat.clone() {
                    let _ = self.cmd_tx.send(WaCommand::SendChatState {
                        chat_jid,
                        state: ChatActivityKind::Paused,
                    });
                }
            }
            Message::FinishVoiceRecording => {
                let Some(rec) = self.voice_recorder.take() else {
                    return Task::none();
                };
                self.media_pauser.resume_if_paused_by_us();
                let Some(chat_jid) = self.selected_chat.clone() else {
                    rec.cancel();
                    return Task::none();
                };
                let _ = self.cmd_tx.send(WaCommand::SendChatState {
                    chat_jid: chat_jid.clone(),
                    state: ChatActivityKind::Paused,
                });
                match rec.finish() {
                    Ok(recorded) => {
                        let reply_to = self.replying_to.take();
                        let _ = self.cmd_tx.send(WaCommand::SendAudio {
                            chat_jid,
                            file_path: recorded.file_path,
                            duration_secs: recorded.duration_secs,
                            waveform: recorded.waveform,
                            ptt: true,
                            reply_to,
                        });
                    }
                    Err(err) => {
                        self.banner = Some((
                            format!("Falha ao finalizar gravação: {err}"),
                            true,
                        ));
                    }
                }
            }
            Message::ToggleReaction { message_id, emoji } => {
                self.open_message_menu = None;
                if let Some(chat_jid) = self.selected_chat.clone()
                    && let Some(msg) = self.find_message_in_selected(&message_id)
                {
                    let already_reacted = msg
                        .reactions
                        .iter()
                        .any(|r| r.reacted_by_me && r.emoji == emoji);
                    let send_emoji = if already_reacted {
                        String::new()
                    } else {
                        emoji
                    };
                    let _ = self.cmd_tx.send(WaCommand::SendReaction {
                        chat_jid,
                        message_id: msg.id.clone(),
                        sender_jid: msg.sender.clone(),
                        from_me: msg.from_me,
                        emoji: send_emoji,
                    });
                }
            }
            Message::StartEdit(msg_id) => {
                self.open_message_menu = None;
                let editable = self
                    .find_message_in_selected(&msg_id)
                    .filter(|msg| can_edit_message(msg, Utc::now().timestamp()))
                    .map(|msg| (msg.id.clone(), msg.body.clone()));
                if let Some((id, body)) = editable {
                    if let Some(rec) = self.voice_recorder.take() {
                        rec.cancel();
                    }
                    self.replying_to = None;
                    self.editing_target = Some((id, body.clone()));
                    self.set_draft_text(&body);
                }
            }
            Message::CancelEdit => {
                self.editing_target = None;
                self.set_draft_text("");
                if let Some(chat_jid) = self.selected_chat.clone()
                    && self.last_composing_sent.remove(&chat_jid).is_some()
                {
                    let _ = self.cmd_tx.send(WaCommand::SendChatState {
                        chat_jid,
                        state: ChatActivityKind::Paused,
                    });
                }
            }
            Message::CheckClipboardImagePaste => {
                if self.selected_chat.is_none()
                    || self.video_modal.is_some()
                    || self.media_lightbox.is_some()
                    || self.photo_lightbox.is_some()
                {
                    return Task::none();
                }
                return Task::perform(
                    async move {
                        tokio::task::spawn_blocking(read_clipboard_image_to_temp_png)
                            .await
                            .ok()
                            .flatten()
                    },
                    Message::ClipboardImageReady,
                );
            }
            Message::ClipboardImageReady(path_opt) => {
                if let Some(file_path) = path_opt
                    && self.selected_chat.is_some()
                {
                    self.open_send_preview_for_path(file_path, SendPreviewKind::Image, false);
                }
            }
            Message::FileDragHovered => {
                if self.selected_chat.is_some() {
                    self.is_dragging_file = true;
                }
            }
            Message::FileDragLeft => {
                self.is_dragging_file = false;
            }
            Message::FileDropped(file_path) => {
                self.is_dragging_file = false;
                if self.selected_chat.is_none() {
                    return Task::none();
                }
                let (kind, default_gif) = classify_dropped_file_kind(&file_path);
                self.open_send_preview_for_path(file_path, kind, default_gif);
            }
            Message::WindowFocused(focused) => {
                self.window_focused = focused;
            }
            Message::ToggleNotificationSound => {
                self.settings.sound_enabled = !self.settings.sound_enabled;
                self.notifications_sound_enabled = self.settings.sound_enabled;
                self.persist_settings();
                self.sidebar_menu_open = false;
            }
            Message::PresenceTick => {
                let now = Instant::now();
                let expired: Vec<String> = self
                    .typing_expiry
                    .iter()
                    .filter(|(_, exp)| **exp <= now)
                    .map(|(k, _)| k.clone())
                    .collect();
                for jid in expired {
                    self.typing_expiry.remove(&jid);
                    if matches!(
                        self.presences.get(&jid),
                        Some(ChatPresenceStatus::Typing(_) | ChatPresenceStatus::Recording(_))
                    ) {
                        self.presences.remove(&jid);
                    }
                }
            }
            Message::OpenDmFromProfile(target) => {
                self.right_panel = None;
                self.previous_right_panel = None;
                if self.chats.iter().any(|c| c.jid == target) {
                    return self.update(Message::SelectChat(target));
                }
                let _ = self.cmd_tx.send(WaCommand::StartNewChat { phone: target });
            }
            Message::StartReply(msg_id) => {
                self.open_message_menu = None;
                if let Some(msg) = self.find_message_in_selected(&msg_id)
                    && !msg.is_deleted
                {
                    self.replying_to = Some(ReplyTarget {
                        message_id: msg.id.clone(),
                        sender_jid: msg.sender.clone(),
                        sender_name: if msg.from_me {
                            "Você".to_string()
                        } else {
                            msg.sender_name.clone()
                        },
                        body: msg.body.clone(),
                        from_me: msg.from_me,
                    });
                }
            }
            Message::CancelReply => {
                self.replying_to = None;
            }
            Message::EnterSelectionMode(initial_id) => {
                self.open_message_menu = None;
                self.chat_header_menu_open = false;
                self.selection_mode = true;
                self.selected_messages.clear();
                if let Some(id) = initial_id {
                    self.selected_messages.insert(id);
                }
            }
            Message::ExitSelectionMode => {
                self.selection_mode = false;
                self.selected_messages.clear();
            }
            Message::ToggleMessageSelected(msg_id) => {
                if !self.selected_messages.remove(&msg_id) {
                    self.selected_messages.insert(msg_id);
                }
            }
            Message::OpenForwardForMessage(msg_id) => {
                self.open_message_menu = None;
                if let Some(chat_jid) = self.selected_chat.clone() {
                    self.forward_modal = Some(ForwardModalState {
                        source: ForwardSource::ChatMessages {
                            source_chat_jid: chat_jid,
                            message_ids: vec![msg_id],
                        },
                        item_count: 1,
                        search: String::new(),
                        selected_targets: HashSet::new(),
                    });
                }
            }
            Message::OpenForwardChannelPost {
                channel_jid,
                post_id,
            } => {
                self.forward_modal = Some(ForwardModalState {
                    source: ForwardSource::ChannelPost {
                        channel_jid,
                        post_id,
                    },
                    item_count: 1,
                    search: String::new(),
                    selected_targets: HashSet::new(),
                });
            }
            Message::OpenForwardForSelected => {
                if let Some(chat_jid) = self.selected_chat.clone() {
                    let ids: Vec<String> = self
                        .selected_messages_ordered()
                        .into_iter()
                        .filter(|m| !m.is_deleted)
                        .map(|m| m.id.clone())
                        .collect();
                    if !ids.is_empty() {
                        let item_count = ids.len();
                        self.forward_modal = Some(ForwardModalState {
                            source: ForwardSource::ChatMessages {
                                source_chat_jid: chat_jid,
                                message_ids: ids,
                            },
                            item_count,
                            search: String::new(),
                            selected_targets: HashSet::new(),
                        });
                    }
                }
            }
            Message::ForwardSearchChanged(value) => {
                if let Some(modal) = &mut self.forward_modal {
                    modal.search = value;
                }
            }
            Message::ToggleForwardTarget(jid) => {
                if let Some(modal) = &mut self.forward_modal
                    && !modal.selected_targets.remove(&jid)
                {
                    modal.selected_targets.insert(jid);
                }
            }
            Message::ConfirmForward => {
                if let Some(modal) = self.forward_modal.take() {
                    let targets: Vec<String> = modal.selected_targets.into_iter().collect();
                    if !targets.is_empty() {
                        match modal.source {
                            ForwardSource::ChatMessages {
                                source_chat_jid,
                                message_ids,
                            } if !message_ids.is_empty() => {
                                let _ = self.cmd_tx.send(WaCommand::ForwardMessages {
                                    source_chat_jid,
                                    message_ids,
                                    target_chat_jids: targets,
                                });
                                self.selection_mode = false;
                                self.selected_messages.clear();
                            }
                            ForwardSource::ChannelPost {
                                channel_jid,
                                post_id,
                            } => {
                                let target_count = targets.len();
                                let _ = self.cmd_tx.send(WaCommand::ForwardChannelPost {
                                    channel_jid,
                                    post_id,
                                    target_chat_jids: targets,
                                });
                                return self.show_toast(format!(
                                    "Encaminhando publicação para {target_count} conversa(s)..."
                                ));
                            }
                            _ => {}
                        }
                    }
                }
            }
            Message::CancelForward => {
                self.forward_modal = None;
            }
            Message::OpenDeleteForMessage(msg_id) => {
                self.open_message_menu = None;
                if let Some(chat_jid) = self.selected_chat.clone() {
                    let can_revoke = self
                        .find_message_in_selected(&msg_id)
                        .map(|m| m.from_me && !m.is_deleted)
                        .unwrap_or(false);
                    self.delete_modal = Some(DeleteModalState {
                        chat_jid,
                        message_ids: vec![msg_id],
                        can_delete_for_everyone: can_revoke,
                    });
                }
            }
            Message::OpenDeleteForSelected => {
                if let Some(chat_jid) = self.selected_chat.clone() {
                    let selected = self.selected_messages_ordered();
                    if !selected.is_empty() {
                        let can_revoke = selected.iter().all(|m| m.from_me && !m.is_deleted);
                        let ids = selected.into_iter().map(|m| m.id.clone()).collect();
                        self.delete_modal = Some(DeleteModalState {
                            chat_jid,
                            message_ids: ids,
                            can_delete_for_everyone: can_revoke,
                        });
                    }
                }
            }
            Message::ConfirmDeleteForMe => {
                if let Some(modal) = self.delete_modal.take() {
                    let _ = self.cmd_tx.send(WaCommand::DeleteMessagesForMe {
                        chat_jid: modal.chat_jid,
                        message_ids: modal.message_ids,
                    });
                    self.selection_mode = false;
                    self.selected_messages.clear();
                }
            }
            Message::ConfirmDeleteForEveryone => {
                if let Some(modal) = self.delete_modal.take() {
                    let _ = self.cmd_tx.send(WaCommand::RevokeMessagesForEveryone {
                        chat_jid: modal.chat_jid,
                        message_ids: modal.message_ids,
                    });
                    self.selection_mode = false;
                    self.selected_messages.clear();
                }
            }
            Message::CancelDelete => {
                self.delete_modal = None;
            }
            Message::Reconnect => {
                self.banner = None;
                self.qr_data = None;
                self.sidebar_menu_open = false;
                let _ = self.cmd_tx.send(WaCommand::Reconnect);
            }
            Message::Logout => {
                self.banner = None;
                self.qr_data = None;
                self.chats.clear();
                self.avatar_handles.clear();
                self.sender_avatars.clear();
                self.full_photo_handles.clear();
                self.media_handles.clear();
                self.loading_media_handles.clear();
                self.failed_media_handles.clear();
                self.animated_stickers.clear();
                self.loading_animated_stickers.clear();
                self.failed_animated_stickers.clear();
                self.auto_requested_media.clear();
                self.auto_requested_status_media.clear();
                self.loading_channel_posts.clear();
                self.extra_avatar_handles.clear();
                self.loading_older_history.clear();
                self.played_audio_ids.clear();
                self.presences.clear();
                self.typing_expiry.clear();
                self.last_composing_sent.clear();
                self.is_dragging_file = false;
                self.messages_by_chat.clear();
                self.drafts_by_chat.clear();
                self.selected_chat = None;
                self.pairing_use_code = false;
                self.pair_code = None;
                self.pair_code_loading = false;
                self.pair_code_error = None;
                self.clear_chat_transient_ui();
                self.set_draft_text("");
                self.sidebar_menu_open = false;
                self.update_tray_tooltip();
                let _ = self.cmd_tx.send(WaCommand::Logout);
            }
            Message::DismissBanner => {
                self.banner = None;
            }
            // ---- Bloco 1 ----
            Message::TogglePickerTray => {
                self.picker_open = !self.picker_open;
                self.attach_menu_open = false;
                self.sidebar_menu_open = false;
                self.chat_header_menu_open = false;
                self.chat_context_menu = None;
                self.open_message_menu = None;
                if self.picker_open {
                    return self.load_recent_stickers_and_decode();
                }
            }
            Message::SetPickerTab(tab) => {
                self.picker_tab = tab;
                if tab == PickerTab::Stickers {
                    return self.load_recent_stickers_and_decode();
                }
            }
            Message::SetEmojiCategory(idx) => {
                self.emoji_category_idx = idx;
            }
            Message::EmojiSearchChanged(val) => {
                self.emoji_search_query = val;
            }
            Message::ToggleGroupMemberMenu(jid) => {
                if self.open_group_member_menu.as_deref() == Some(jid.as_str()) {
                    self.open_group_member_menu = None;
                } else {
                    self.open_group_member_menu = Some(jid);
                }
            }
            Message::OpenMyProfile => {
                self.previous_right_panel = None;
                self.right_panel = Some(RightPanel::MyProfile);
                if !matches!(self.rail_section, RailSection::Chats | RailSection::Archived) {
                    self.rail_section = RailSection::Chats;
                }
            }
            Message::OpenStatusFromProfile => {
                self.right_panel = None;
                self.rail_section = RailSection::Status;
                self.reload_statuses();
                return self.prefetch_unviewed_status_media();
            }
            Message::InsertEmoji(emoji) => {
                self.draft_editor.perform(text_editor::Action::Edit(
                    text_editor::Edit::Paste(Arc::new(emoji.to_string())),
                ));
                let new_text = self.draft_editor.text();
                self.draft = new_text
                    .strip_suffix("\r\n")
                    .or_else(|| new_text.strip_suffix('\n'))
                    .unwrap_or(&new_text)
                    .to_string();
                self.send_composing_if_needed();
            }
            Message::SendRecentSticker(file_path) => {
                self.picker_open = false;
                if let Some(chat_jid) = self.selected_chat.clone() {
                    let reply_to = self.replying_to.take();
                    let _ = self.cmd_tx.send(WaCommand::SendSticker {
                        chat_jid,
                        file_path,
                        reply_to,
                    });
                }
            }
            Message::OpenUrl(url) => {
                if let Err(err) = open_url_in_browser(&url) {
                    return self.show_toast(format!("Não foi possível abrir o link: {err}"));
                }
            }
            Message::LinkPreviewLoaded { url, data } => {
                self.fetching_link_previews.remove(&url);
                if let Some(preview) = data {
                    let mut targets = Vec::new();
                    if let Some(ref img_path) = preview.image_path
                        && !img_path.is_empty()
                    {
                        targets.push((img_path.clone(), MAX_THUMB_DECODE_SIDE));
                    }
                    self.link_previews.insert(url, preview);
                    if !targets.is_empty() {
                        return self.queue_media_decodes(targets);
                    }
                }
            }
            Message::InsertMention { display_name } => {
                let before = extract_text_before_cursor(&self.draft_editor);
                if let Some((at_pos, _)) = extract_mention_query(&before) {
                    let full = self.draft_editor.text();
                    let full = full
                        .strip_suffix("\r\n")
                        .or_else(|| full.strip_suffix('\n'))
                        .unwrap_or(&full);
                    let before_len = before.len().min(full.len());
                    let after = &full[before_len..];
                    let safe_name = display_name.replace("@lid", "").trim().to_string();
                    let inserted = format!("@{} ", safe_name);
                    let next = format!("{}{}{}", &full[..at_pos], inserted, after);
                    self.set_draft_text(&next);
                }
                self.mention_query = None;
                self.mention_dismissed_for = None;
            }
            Message::DismissMentionPopup => {
                if let Some((_, q)) = self.mention_query.take() {
                    self.mention_dismissed_for = Some(q);
                }
            }
            Message::JumpToMessage(msg_id) => {
                return self.jump_to_message_in_active_chat(&msg_id);
            }
            Message::ClearMessageHighlight(seq) => {
                if self.highlight_seq == seq {
                    self.highlighted_message_id = None;
                }
            }
            Message::ChatScrolled(viewport) => {
                let scrolled_up = viewport.relative_offset().y > 0.015;
                self.chat_scrolled_up = scrolled_up;
                if !scrolled_up {
                    self.unread_below_count = 0;
                }
            }
            Message::ScrollChatToBottom => {
                self.chat_scrolled_up = false;
                self.unread_below_count = 0;
                return snap_chat_to_bottom();
            }
            // ---- Bloco 2 ----
            Message::OpenChatContextMenu(chat_jid) => {
                self.sidebar_menu_open = false;
                self.chat_header_menu_open = false;
                self.attach_menu_open = false;
                self.picker_open = false;
                self.open_message_menu = None;
                self.chat_context_menu = Some(ChatContextMenuState { chat_jid });
            }
            Message::TogglePinChat(chat_jid) => {
                self.chat_context_menu = None;
                if let Some(chat) = self.chats.iter_mut().find(|c| c.jid == chat_jid) {
                    let next = !chat.is_pinned;
                    chat.is_pinned = next;
                    if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok()) {
                        let _ = store.set_chat_pinned(&chat_jid, next);
                    }
                    let _ = self.cmd_tx.send(WaCommand::PinChat {
                        chat_jid,
                        pinned: next,
                    });
                    self.sort_chats();
                    return self.show_toast(
                        if next {
                            "Conversa fixada."
                        } else {
                            "Conversa desafixada."
                        }
                        .to_string(),
                    );
                }
            }
            Message::ToggleMuteChat(chat_jid) => {
                self.chat_context_menu = None;
                if let Some(chat) = self.chats.iter_mut().find(|c| c.jid == chat_jid) {
                    let next = !chat.is_muted;
                    chat.is_muted = next;
                    if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok()) {
                        let _ = store.set_chat_muted(&chat_jid, next);
                    }
                    let _ = self.cmd_tx.send(WaCommand::MuteChat {
                        chat_jid,
                        muted: next,
                    });
                    return self.show_toast(
                        if next {
                            "Conversa silenciada."
                        } else {
                            "Som da conversa reativado."
                        }
                        .to_string(),
                    );
                }
            }
            Message::ToggleArchiveChat(chat_jid) => {
                self.chat_context_menu = None;
                if let Some(chat) = self.chats.iter_mut().find(|c| c.jid == chat_jid) {
                    let next = !chat.is_archived;
                    chat.is_archived = next;
                    if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok()) {
                        let _ = store.set_chat_archived(&chat_jid, next);
                    }
                    let _ = self.cmd_tx.send(WaCommand::ArchiveChat {
                        chat_jid,
                        archived: next,
                    });
                    return self.show_toast(
                        if next {
                            "Conversa arquivada."
                        } else {
                            "Conversa desarquivada."
                        }
                        .to_string(),
                    );
                }
            }
            Message::ToggleFavoriteChat(chat_jid) => {
                self.chat_context_menu = None;
                if let Some(chat) = self.chats.iter_mut().find(|c| c.jid == chat_jid) {
                    let next = !chat.is_favorite;
                    chat.is_favorite = next;
                    if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok()) {
                        let _ = store.set_chat_favorite(&chat_jid, next);
                    }
                    let _ = self.cmd_tx.send(WaCommand::FavoriteChat {
                        chat_jid,
                        favorite: next,
                    });
                    return self.show_toast(
                        if next {
                            "Adicionada aos favoritos."
                        } else {
                            "Removida dos favoritos."
                        }
                        .to_string(),
                    );
                }
            }
            Message::ToggleUnreadChat(chat_jid) => {
                self.chat_context_menu = None;
                if let Some(chat) = self.chats.iter_mut().find(|c| c.jid == chat_jid) {
                    let mark_unread = chat.unread_count == 0;
                    chat.unread_count = if mark_unread { 1 } else { 0 };
                    if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok()) {
                        let _ = store.set_chat_unread(&chat_jid, chat.unread_count);
                    }
                    let _ = self.cmd_tx.send(WaCommand::MarkChatUnread {
                        chat_jid,
                        unread: mark_unread,
                    });
                    return self.show_toast(
                        if mark_unread {
                            "Marcada como não lida."
                        } else {
                            "Marcada como lida."
                        }
                        .to_string(),
                    );
                }
            }
            Message::RequestBlockChat(chat_jid) => {
                self.chat_context_menu = None;
                let name = self
                    .chats
                    .iter()
                    .find(|c| c.jid == chat_jid)
                    .map(|c| safe_display_name(&c.name, &c.jid))
                    .unwrap_or_else(|| "este contato".to_string());
                self.chat_confirm_modal = Some(ChatConfirmAction::Block { jid: chat_jid, name });
            }
            Message::UnblockChat(chat_jid) => {
                self.chat_context_menu = None;
                if let Some(chat) = self.chats.iter_mut().find(|c| c.jid == chat_jid) {
                    chat.is_blocked = false;
                }
                if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok()) {
                    let _ = store.set_chat_blocked(&chat_jid, false);
                }
                let _ = self.cmd_tx.send(WaCommand::BlockContact {
                    jid: chat_jid,
                    blocked: false,
                });
                return self.show_toast("Contato desbloqueado.".to_string());
            }
            Message::RequestClearChat(chat_jid) => {
                self.chat_context_menu = None;
                let name = self
                    .chats
                    .iter()
                    .find(|c| c.jid == chat_jid)
                    .map(|c| safe_display_name(&c.name, &c.jid))
                    .unwrap_or_else(|| "esta conversa".to_string());
                self.chat_confirm_modal = Some(ChatConfirmAction::Clear { jid: chat_jid, name });
            }
            Message::RequestDeleteChat(chat_jid) => {
                self.chat_context_menu = None;
                let name = self
                    .chats
                    .iter()
                    .find(|c| c.jid == chat_jid)
                    .map(|c| safe_display_name(&c.name, &c.jid))
                    .unwrap_or_else(|| "esta conversa".to_string());
                self.chat_confirm_modal = Some(ChatConfirmAction::Delete { jid: chat_jid, name });
            }
            Message::CancelChatAction => {
                self.chat_confirm_modal = None;
            }
            Message::ConfirmChatAction => {
                if let Some(action) = self.chat_confirm_modal.take() {
                    match action {
                        ChatConfirmAction::Block { jid, .. } => {
                            if let Some(chat) = self.chats.iter_mut().find(|c| c.jid == jid) {
                                chat.is_blocked = true;
                            }
                            if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok()) {
                                let _ = store.set_chat_blocked(&jid, true);
                            }
                            let _ = self.cmd_tx.send(WaCommand::BlockContact {
                                jid,
                                blocked: true,
                            });
                            return self.show_toast("Contato bloqueado.".to_string());
                        }
                        ChatConfirmAction::Clear { jid, .. } => {
                            if let Some(list) = self.messages_by_chat.get_mut(&jid) {
                                list.clear();
                            }
                            if let Some(chat) = self.chats.iter_mut().find(|c| c.jid == jid) {
                                chat.last_message.clear();
                                chat.last_sender_name = None;
                                chat.last_from_me = false;
                                chat.unread_count = 0;
                                chat.pinned_message_id = None;
                            }
                            if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok()) {
                                let _ = store.clear_chat_messages(&jid);
                            }
                            let _ = self.cmd_tx.send(WaCommand::ClearChat { chat_jid: jid });
                            return self.show_toast("Conversa limpa.".to_string());
                        }
                        ChatConfirmAction::Delete { jid, .. } => {
                            self.messages_by_chat.remove(&jid);
                            self.chats.retain(|c| c.jid != jid);
                            if self.selected_chat.as_deref() == Some(jid.as_str()) {
                                self.selected_chat = None;
                                self.clear_chat_transient_ui();
                            }
                            if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok()) {
                                let _ = store.delete_chat_local(&jid);
                            }
                            let _ = self.cmd_tx.send(WaCommand::DeleteChat { chat_jid: jid });
                            return self.show_toast("Conversa apagada.".to_string());
                        }
                    }
                }
            }
            Message::ToggleStarMessage(msg_id) => {
                self.open_message_menu = None;
                if let Some(chat_jid) = self.selected_chat.clone()
                    && let Some(info) = self
                        .find_message_in_selected(&msg_id)
                        .map(|m| (m.sender.clone(), m.from_me, !m.is_starred))
                {
                    let (sender_jid, from_me, next_starred) = info;
                    if let Some(list) = self.messages_by_chat.get_mut(&chat_jid)
                        && let Some(m) = list.iter_mut().find(|m| m.id == msg_id)
                    {
                        m.is_starred = next_starred;
                    }
                    if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok()) {
                        let _ = store.set_message_starred(&chat_jid, &msg_id, next_starred);
                    }
                    let _ = self.cmd_tx.send(WaCommand::StarMessage {
                        chat_jid,
                        message_id: msg_id,
                        sender_jid,
                        from_me,
                        starred: next_starred,
                    });
                    return self.show_toast(
                        if next_starred {
                            "Mensagem favoritada."
                        } else {
                            "Removida das favoritas."
                        }
                        .to_string(),
                    );
                }
            }
            Message::TogglePinMessage(msg_id) => {
                self.open_message_menu = None;
                if let Some(chat_jid) = self.selected_chat.clone()
                    && let Some(info) = self
                        .find_message_in_selected(&msg_id)
                        .map(|m| (m.sender.clone(), m.from_me, !m.is_pinned))
                {
                    let (sender_jid, from_me, next_pinned) = info;
                    if let Some(list) = self.messages_by_chat.get_mut(&chat_jid) {
                        for m in list.iter_mut() {
                            m.is_pinned = next_pinned && m.id == msg_id;
                        }
                    }
                    if let Some(chat) = self.chats.iter_mut().find(|c| c.jid == chat_jid) {
                        chat.pinned_message_id = if next_pinned {
                            Some(msg_id.clone())
                        } else {
                            None
                        };
                    }
                    if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok()) {
                        let _ = store.set_chat_pinned_message(
                            &chat_jid,
                            if next_pinned { Some(&msg_id) } else { None },
                        );
                    }
                    let _ = self.cmd_tx.send(WaCommand::PinMessage {
                        chat_jid,
                        message_id: msg_id,
                        sender_jid,
                        from_me,
                        pinned: next_pinned,
                    });
                    return self.show_toast(
                        if next_pinned {
                            "Mensagem fixada no topo."
                        } else {
                            "Mensagem desafixada."
                        }
                        .to_string(),
                    );
                }
            }
            Message::UnpinCurrentMessage => {
                if let Some(chat_jid) = self.selected_chat.clone()
                    && let Some(pinned_id) = self
                        .chats
                        .iter()
                        .find(|c| c.jid == chat_jid)
                        .and_then(|c| c.pinned_message_id.clone())
                {
                    return self.update(Message::TogglePinMessage(pinned_id));
                }
            }
            Message::OpenStarredMessagesDrawer => {
                self.sidebar_menu_open = false;
                self.chat_header_menu_open = false;
                self.previous_right_panel = None;
                let items = self
                    .storage
                    .as_ref()
                    .and_then(|s| s.lock().ok())
                    .and_then(|s| s.load_starred_messages(100).ok())
                    .unwrap_or_default();
                self.right_panel = Some(RightPanel::StarredMessages { items });
            }
            Message::OpenMessageFromStarred {
                chat_jid,
                message_id,
            } => {
                self.right_panel = None;
                let select_task = self.update(Message::SelectChat(chat_jid));
                let jump_task = self.jump_to_message_in_active_chat(&message_id);
                return Task::batch([select_task, jump_task]);
            }
            Message::OpenCreatePollModal => {
                self.attach_menu_open = false;
                self.picker_open = false;
                self.create_poll_modal = Some(CreatePollModalState {
                    question: String::new(),
                    options: vec![String::new(), String::new()],
                    allow_multiple: false,
                });
            }
            Message::CloseCreatePollModal => {
                self.create_poll_modal = None;
            }
            Message::PollQuestionChanged(q) => {
                if let Some(ref mut modal) = self.create_poll_modal {
                    modal.question = q;
                }
            }
            Message::PollOptionChanged(idx, val) => {
                if let Some(ref mut modal) = self.create_poll_modal
                    && let Some(opt) = modal.options.get_mut(idx)
                {
                    *opt = val;
                }
            }
            Message::AddPollOption => {
                if let Some(ref mut modal) = self.create_poll_modal
                    && modal.options.len() < 6
                {
                    modal.options.push(String::new());
                }
            }
            Message::RemovePollOption(idx) => {
                if let Some(ref mut modal) = self.create_poll_modal
                    && modal.options.len() > 2
                    && idx < modal.options.len()
                {
                    modal.options.remove(idx);
                }
            }
            Message::TogglePollAllowMultiple(allow) => {
                if let Some(ref mut modal) = self.create_poll_modal {
                    modal.allow_multiple = allow;
                }
            }
            Message::SubmitCreatePoll => {
                if let Some(modal) = self.create_poll_modal.take()
                    && let Some(chat_jid) = self.selected_chat.clone()
                {
                    let question = modal.question.trim().to_string();
                    let options: Vec<String> = modal
                        .options
                        .into_iter()
                        .map(|o| o.trim().to_string())
                        .filter(|o| !o.is_empty())
                        .collect();
                    if !question.is_empty() && options.len() >= 2 {
                        let _ = self.cmd_tx.send(WaCommand::CreatePoll {
                            chat_jid,
                            question,
                            options,
                            allow_multiple: modal.allow_multiple,
                        });
                    } else {
                        self.create_poll_modal = Some(CreatePollModalState {
                            question,
                            options: if options.len() >= 2 {
                                options
                            } else {
                                vec![String::new(), String::new()]
                            },
                            allow_multiple: modal.allow_multiple,
                        });
                        return self.show_toast("Informe a pergunta e ao menos 2 opções.".to_string());
                    }
                }
            }
            Message::VotePollOption {
                message_id,
                option_name,
            } => {
                if let Some(chat_jid) = self.selected_chat.clone()
                    && let Some(list) = self.messages_by_chat.get_mut(&chat_jid)
                    && let Some(msg) = list.iter_mut().find(|m| m.id == message_id)
                    && let Some(ref mut poll) = msg.poll
                {
                    let allow_multi = poll.selectable_count != 1;
                    let mut selected: Vec<String> = Vec::new();
                    for opt in &mut poll.options {
                        if opt.name == option_name {
                            opt.voted_by_me = !opt.voted_by_me;
                        } else if !allow_multi {
                            opt.voted_by_me = false;
                        }
                        if opt.voted_by_me {
                            selected.push(opt.name.clone());
                        }
                    }
                    let _ = self.cmd_tx.send(WaCommand::VotePoll {
                        chat_jid,
                        poll_message_id: message_id,
                        poll_sender_jid: msg.sender.clone(),
                        poll_from_me: msg.from_me,
                        selected_options: selected,
                    });
                }
            }
            Message::StartChatFromContactCard(phone) => {
                let cleaned = phone.trim().to_string();
                if !cleaned.is_empty() {
                    let _ = self.cmd_tx.send(WaCommand::StartNewChat { phone: cleaned });
                }
            }
            // ---- Bloco 3 ----
            Message::OpenSettingsPanel => {
                self.sidebar_menu_open = false;
                self.chat_header_menu_open = false;
                self.previous_right_panel = None;
                self.media_cache_bytes =
                    link_preview::cache_dir_size_bytes(&crate::paths::media_cache_dir())
                        + link_preview::cache_dir_size_bytes(&crate::paths::avatars_cache_dir());
                self.rail_section = RailSection::Settings;
                self.right_panel = None;
            }
            Message::SetThemeLight(light) => {
                self.settings.theme_light = light;
                self.persist_settings();
            }
            Message::ToggleWallpaper(enabled) => {
                self.settings.wallpaper_enabled = enabled;
                self.persist_settings();
            }
            Message::SetFontScale(scale) => {
                self.settings.font_scale = scale;
                self.persist_settings();
            }
            Message::ToggleNotificationsEnabled(enabled) => {
                self.settings.notifications_enabled = enabled;
                self.persist_settings();
            }
            Message::ToggleSoundEnabled(enabled) => {
                self.settings.sound_enabled = enabled;
                self.notifications_sound_enabled = enabled;
                self.persist_settings();
            }
            Message::ClearMediaCache => {
                return Task::perform(
                    async move {
                        tokio::task::spawn_blocking(|| {
                            link_preview::clear_media_cache_keep_active()
                                .map_err(|e| e.to_string())
                        })
                        .await
                        .unwrap_or_else(|e| Err(e.to_string()))
                    },
                    Message::MediaCacheCleared,
                );
            }
            Message::MediaCacheCleared(res) => {
                self.media_cache_bytes =
                    link_preview::cache_dir_size_bytes(&crate::paths::media_cache_dir())
                        + link_preview::cache_dir_size_bytes(&crate::paths::avatars_cache_dir());
                match res {
                    Ok(freed) => {
                        return self.show_toast(format!(
                            "Cache limpo ({} liberados).",
                            format_bytes_human(freed)
                        ));
                    }
                    Err(e) => {
                        return self.show_toast(format!("Erro ao limpar cache: {e}"));
                    }
                }
            }
            Message::StartEditGroupSubject(current) => {
                self.editing_group_subject = Some(current);
            }
            Message::GroupSubjectInputChanged(val) => {
                self.editing_group_subject = Some(val);
            }
            Message::SaveGroupSubject => {
                if let Some(subject) = self.editing_group_subject.take()
                    && let Some(RightPanel::GroupInfo { data, .. }) = self.right_panel.as_mut()
                {
                    let trimmed = subject.trim().to_string();
                    if !trimmed.is_empty() {
                        data.name = trimmed.clone();
                        let _ = self.cmd_tx.send(WaCommand::UpdateGroupSubject {
                            group_jid: data.jid.clone(),
                            subject: trimmed,
                        });
                    }
                }
            }
            Message::CancelEditGroupSubject => {
                self.editing_group_subject = None;
            }
            Message::StartEditGroupDescription(current) => {
                self.editing_group_description = Some(current);
            }
            Message::GroupDescriptionInputChanged(val) => {
                self.editing_group_description = Some(val);
            }
            Message::SaveGroupDescription => {
                if let Some(desc) = self.editing_group_description.take()
                    && let Some(RightPanel::GroupInfo { data, .. }) = self.right_panel.as_mut()
                {
                    let trimmed = desc.trim().to_string();
                    data.description = if trimmed.is_empty() {
                        None
                    } else {
                        Some(trimmed.clone())
                    };
                    let _ = self.cmd_tx.send(WaCommand::UpdateGroupDescription {
                        group_jid: data.jid.clone(),
                        description: trimmed,
                    });
                }
            }
            Message::CancelEditGroupDescription => {
                self.editing_group_description = None;
            }
            Message::RequestGroupInviteLink(group_jid) => {
                let _ = self.cmd_tx.send(WaCommand::GetGroupInviteLink { group_jid });
            }
            Message::GroupMemberQuickAction {
                group_jid,
                participant_jid,
                action,
            } => {
                let _ = self.cmd_tx.send(WaCommand::UpdateGroupParticipant {
                    group_jid,
                    participant_jid,
                    action,
                });
            }
            Message::RequestLeaveGroup(group_jid) => {
                self.confirm_leave_group_jid = Some(group_jid);
            }
            Message::CancelLeaveGroup => {
                self.confirm_leave_group_jid = None;
            }
            Message::ConfirmLeaveGroup(group_jid) => {
                self.confirm_leave_group_jid = None;
                self.right_panel = None;
                let _ = self.cmd_tx.send(WaCommand::LeaveGroup { group_jid });
                return self.show_toast("Solicitação para sair do grupo enviada.".to_string());
            }
            Message::DismissToast(seq) => {
                if self.toast_seq == seq {
                    self.toast_message = None;
                }
            }
            // ---- Left Rail & WhatsApp Desktop Tabs ----
            Message::SelectRailSection(section) => {
                self.sidebar_menu_open = false;
                self.chat_header_menu_open = false;
                self.attach_menu_open = false;
                self.chat_context_menu = None;
                self.open_message_menu = None;
                self.picker_open = false;
                self.rail_section = section;
                self.filter = filter_for_rail_section(section, self.filter);
                match section {
                    RailSection::Calls => {
                        self.reload_calls();
                        let _ = self.cmd_tx.send(WaCommand::RefreshCalls);
                    }
                    RailSection::Status => {
                        self.reload_statuses();
                        let _ = self.cmd_tx.send(WaCommand::RefreshStatuses);
                        return self.prefetch_unviewed_status_media();
                    }
                    RailSection::Channels => {
                        self.reload_channels();
                        let _ = self.cmd_tx.send(WaCommand::RefreshChannels);
                        if let Some(ch_jid) = self.selected_channel_jid.clone() {
                            self.load_channel_posts_from_db(&ch_jid);
                            self.loading_channel_posts.insert(ch_jid.clone());
                            let _ = self
                                .cmd_tx
                                .send(WaCommand::LoadChannelPosts { channel_jid: ch_jid });
                        }
                    }
                    RailSection::Communities => {
                        self.reload_communities();
                        let _ = self.cmd_tx.send(WaCommand::RefreshCommunities);
                    }
                    RailSection::Settings => {
                        self.media_cache_bytes =
                            link_preview::cache_dir_size_bytes(&crate::paths::media_cache_dir())
                                + link_preview::cache_dir_size_bytes(&crate::paths::avatars_cache_dir());
                        self.right_panel = None;
                    }
                    RailSection::Chats | RailSection::Archived => {}
                }
            }
            Message::CallsSearchChanged(val) => {
                self.calls_search = val;
            }
            Message::SelectCallEntry(call_id) => {
                self.selected_call_id = Some(call_id);
            }
            Message::OpenNewCallModal { is_video } => {
                self.new_call_modal = Some(NewCallModalState {
                    phone: String::new(),
                    is_video,
                });
            }
            Message::CloseNewCallModal => {
                self.new_call_modal = None;
            }
            Message::NewCallPhoneChanged(val) => {
                if let Some(modal) = &mut self.new_call_modal {
                    modal.phone = val;
                }
            }
            Message::ToggleNewCallVideo(is_video) => {
                if let Some(modal) = &mut self.new_call_modal {
                    modal.is_video = is_video;
                }
            }
            Message::SubmitNewCall => {
                if let Some(modal) = self.new_call_modal.take() {
                    if let Some(jid) = normalize_phone_to_jid(&modal.phone) {
                        let _ = self.cmd_tx.send(WaCommand::StartCall {
                            peer_jid: jid,
                            is_video: modal.is_video,
                        });
                        return self.show_toast("Iniciando ligação...".to_string());
                    } else {
                        self.new_call_modal = Some(modal);
                        return self.show_toast("Digite um número válido com DDI e DDD.".to_string());
                    }
                }
            }
            Message::StartCallWith { peer_jid, is_video } => {
                let _ = self
                    .cmd_tx
                    .send(WaCommand::StartCall { peer_jid, is_video });
                return self.show_toast(if is_video {
                    "Iniciando chamada de vídeo...".to_string()
                } else {
                    "Iniciando ligação de voz...".to_string()
                });
            }
            Message::CreateCallLink { is_video } => {
                let _ = self.cmd_tx.send(WaCommand::CreateCallLink { is_video });
                return self.show_toast("Gerando link de ligação...".to_string());
            }
            Message::DismissIncomingCall => {
                self.incoming_call = None;
            }
            Message::ChatFromCall(peer_jid) => {
                self.rail_section = RailSection::Chats;
                self.filter = ChatFilter::All;
                return self.update(Message::SelectChat(peer_jid));
            }
            Message::OpenStatusGroup(sender_jid) => {
                if let Some(mut old) = self.status_viewer.take() {
                    old.stop_video();
                }
                if let Some(group) = self
                    .status_groups
                    .iter()
                    .find(|g| g.sender_jid == sender_jid)
                {
                    let first_unviewed = group
                        .items
                        .iter()
                        .position(|i| !i.from_me && i.viewed_at.is_none())
                        .unwrap_or(0);
                    self.status_viewer = Some(StatusViewerState::new(sender_jid, first_unviewed));
                    let task = self.mark_current_status_viewed_and_fetch_media();
                    self.sync_status_viewer_video();
                    return task;
                }
            }
            Message::CloseStatusViewer => {
                if let Some(mut v) = self.status_viewer.take() {
                    v.stop_video();
                }
            }
            Message::StatusViewerNext => {
                return self.advance_status_viewer();
            }
            Message::StatusViewerPrev => {
                return self.prev_status_viewer();
            }
            Message::StatusTogglePause => {
                if let Some(v) = &mut self.status_viewer {
                    v.paused = !v.paused;
                    v.last_tick = Instant::now();
                    if let Some(player) = &mut v.video_player {
                        if player.is_playing() == v.paused {
                            player.toggle_play();
                        }
                    }
                }
            }
            Message::StatusToggleMute => {
                self.status_muted = !self.status_muted;
                if let Some(v) = &mut self.status_viewer
                    && let Some(player) = &mut v.video_player
                    && player.is_muted() != self.status_muted
                {
                    player.toggle_mute();
                }
            }
            Message::StatusReplyChanged(val) => {
                if let Some(v) = &mut self.status_viewer {
                    let was_empty = v.reply_text.is_empty();
                    v.reply_text = val;
                    let now_empty = v.reply_text.is_empty();
                    if now_empty && !was_empty {
                        v.last_tick = Instant::now();
                    }
                    if let Some(player) = &mut v.video_player {
                        let should_pause = v.paused || !now_empty;
                        if player.is_playing() == should_pause {
                            player.toggle_play();
                        }
                    }
                }
            }
            Message::StatusSendReply => {
                if let Some(v) = &mut self.status_viewer {
                    let reply_text = v.reply_text.trim().to_string();
                    if !reply_text.is_empty() {
                        let info = self
                            .status_groups
                            .iter()
                            .find(|g| g.sender_jid == v.sender_jid)
                            .and_then(|g| g.items.get(v.item_idx))
                            .map(|item| {
                                (
                                    item.id.clone(),
                                    item.sender_jid.clone(),
                                    item.body.clone(),
                                )
                            });
                        if let Some((status_id, sender_jid, status_body)) = info {
                            let _ = self.cmd_tx.send(WaCommand::ReplyToStatus {
                                status_id,
                                sender_jid,
                                status_body,
                                reply_text,
                            });
                            v.reply_text.clear();
                            v.last_tick = Instant::now();
                            if let Some(player) = &mut v.video_player
                                && !v.paused
                                && !player.is_playing()
                            {
                                player.toggle_play();
                            }
                            return self.show_toast("Resposta enviada!".to_string());
                        }
                    }
                }
            }
            Message::StatusReact(emoji) => {
                if let Some(v) = &self.status_viewer {
                    let info = self
                        .status_groups
                        .iter()
                        .find(|g| g.sender_jid == v.sender_jid)
                        .and_then(|g| g.items.get(v.item_idx))
                        .map(|item| (item.id.clone(), item.sender_jid.clone()));
                    if let Some((status_id, sender_jid)) = info {
                        let _ = self.cmd_tx.send(WaCommand::ReactToStatus {
                            status_id,
                            sender_jid,
                            emoji: emoji.clone(),
                        });
                        return self.show_toast(format!("Reagiu com {emoji}"));
                    }
                }
            }
            Message::StatusTick => {
                let mut should_advance = false;
                if let Some(v) = &mut self.status_viewer {
                    if v.paused || !v.reply_text.is_empty() {
                        v.last_tick = Instant::now();
                    } else {
                        let now = Instant::now();
                        let dt = now.saturating_duration_since(v.last_tick).as_secs_f64().min(0.25);
                        v.last_tick = now;

                        if let Some(player) = &mut v.video_player {
                            if let Some(frame) = player.poll_frame() {
                                v.current_frame = Some(image::Handle::from_rgba(
                                    frame.width,
                                    frame.height,
                                    frame.rgba,
                                ));
                            }
                            let dur = player.duration_secs();
                            if dur > 0.2 {
                                v.duration_secs = dur;
                            }
                            v.elapsed_secs = player.position_secs().max(v.elapsed_secs + dt);
                            if v.duration_secs > 0.2 && v.elapsed_secs >= v.duration_secs {
                                should_advance = true;
                            }
                        } else {
                            v.elapsed_secs += dt;
                            if v.elapsed_secs >= v.duration_secs.max(0.5) {
                                should_advance = true;
                            }
                        }
                    }
                }
                if should_advance {
                    return self.advance_status_viewer();
                }
            }
            Message::OpenTextStatusComposer => {
                self.status_composer = Some(StatusComposerState {
                    mode: StatusComposerMode::Text,
                    text_or_caption: String::new(),
                    bg_argb: STATUS_BG_COLORS[0],
                });
            }
            Message::PickStatusMedia => {
                return Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || {
                            rfd::FileDialog::new()
                                .add_filter(
                                    "Foto ou vídeo",
                                    &["jpg", "jpeg", "png", "webp", "mp4", "mov", "webm"],
                                )
                                .pick_file()
                                .map(|p| p.to_string_lossy().to_string())
                        })
                        .await
                        .ok()
                        .flatten()
                    },
                    Message::StatusMediaPicked,
                );
            }
            Message::StatusMediaPicked(path) => {
                if let Some(file_path) = path {
                    let ext = Path::new(&file_path)
                        .extension()
                        .and_then(|e| e.to_str())
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    let is_video = matches!(ext.as_str(), "mp4" | "mov" | "webm" | "mkv");
                    self.status_composer = Some(StatusComposerState {
                        mode: StatusComposerMode::Media {
                            file_path: file_path.clone(),
                            is_video,
                        },
                        text_or_caption: String::new(),
                        bg_argb: STATUS_BG_COLORS[0],
                    });
                    if !is_video {
                        return self.queue_media_decodes(vec![(
                            file_path,
                            MAX_INLINE_IMAGE_DECODE_SIDE,
                        )]);
                    }
                }
            }
            Message::StatusComposerTextChanged(val) => {
                if let Some(comp) = &mut self.status_composer {
                    comp.text_or_caption = val;
                }
            }
            Message::StatusComposerBgSelected(argb) => {
                if let Some(comp) = &mut self.status_composer {
                    comp.bg_argb = argb;
                }
            }
            Message::CloseStatusComposer => {
                self.status_composer = None;
            }
            Message::SubmitStatusComposer => {
                if let Some(comp) = self.status_composer.take() {
                    match comp.mode {
                        StatusComposerMode::Text => {
                            let body = comp.text_or_caption.trim().to_string();
                            if body.is_empty() {
                                self.status_composer = Some(comp);
                                return self
                                    .show_toast("Escreva um texto para o status.".to_string());
                            }
                            let _ = self.cmd_tx.send(WaCommand::PostTextStatus {
                                text: body,
                                bg_argb: comp.bg_argb,
                            });
                            return self.show_toast("Publicando status de texto...".to_string());
                        }
                        StatusComposerMode::Media {
                            file_path,
                            is_video,
                        } => {
                            let caption = {
                                let t = comp.text_or_caption.trim();
                                if t.is_empty() {
                                    None
                                } else {
                                    Some(t.to_string())
                                }
                            };
                            let _ = self.cmd_tx.send(WaCommand::PostMediaStatus {
                                file_path,
                                is_video,
                                caption,
                            });
                            return self.show_toast("Publicando status de mídia...".to_string());
                        }
                    }
                }
            }
            Message::ChannelsSearchChanged(val) => {
                self.channels_search = val;
            }
            Message::SelectChannel(channel_jid) => {
                self.selected_channel_jid = Some(channel_jid.clone());
                self.load_channel_posts_from_db(&channel_jid);
                self.loading_channel_posts.insert(channel_jid.clone());
                let _ = self.cmd_tx.send(WaCommand::LoadChannelPosts {
                    channel_jid: channel_jid.clone(),
                });
                let decode_targets = self.request_channel_media_if_needed(&channel_jid);
                return self.queue_media_decodes(decode_targets);
            }
            Message::ChannelReactPost {
                channel_jid,
                server_id,
                post_id,
                emoji,
            } => {
                let mut send_emoji = emoji.clone();
                if let Some(posts) = self.channel_posts.get_mut(&channel_jid)
                    && let Some(post) = posts.iter_mut().find(|p| p.id == post_id)
                {
                    let prev = post.my_reaction.clone();
                    if prev.as_deref() == Some(emoji.as_str()) {
                        // Toggle off
                        send_emoji.clear();
                        post.my_reaction = None;
                        if let Some(entry) = post.reactions.iter_mut().find(|(e, _)| e == &emoji) {
                            entry.1 = entry.1.saturating_sub(1);
                        }
                        post.reactions.retain(|(_, c)| *c > 0);
                    } else {
                        if let Some(old_em) = prev {
                            if let Some(entry) = post.reactions.iter_mut().find(|(e, _)| e == &old_em) {
                                entry.1 = entry.1.saturating_sub(1);
                            }
                            post.reactions.retain(|(_, c)| *c > 0);
                        }
                        post.my_reaction = Some(emoji.clone());
                        if let Some(entry) = post.reactions.iter_mut().find(|(e, _)| e == &emoji) {
                            entry.1 = entry.1.saturating_add(1);
                        } else {
                            post.reactions.push((emoji.clone(), 1));
                        }
                    }
                    if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok()) {
                        let _ = store.update_channel_post_reaction(
                            &channel_jid,
                            &post_id,
                            post.my_reaction.as_deref(),
                            &post.reactions,
                        );
                    }
                }
                let _ = self.cmd_tx.send(WaCommand::ReactChannelPost {
                    channel_jid,
                    server_id,
                    post_id,
                    emoji: send_emoji,
                });
            }
            Message::OpenFollowChannelModal => {
                self.follow_channel_modal = Some(FollowChannelModalState {
                    input: String::new(),
                });
            }
            Message::CloseFollowChannelModal => {
                self.follow_channel_modal = None;
            }
            Message::FollowChannelInputChanged(val) => {
                if let Some(modal) = &mut self.follow_channel_modal {
                    modal.input = val;
                }
            }
            Message::SubmitFollowChannel => {
                if let Some(modal) = self.follow_channel_modal.take() {
                    let trimmed = modal.input.trim().to_string();
                    if trimmed.is_empty() {
                        self.follow_channel_modal = Some(modal);
                        return self.show_toast(
                            "Informe o link, código de convite ou JID do canal.".to_string(),
                        );
                    }
                    let _ = self.cmd_tx.send(WaCommand::FollowChannel {
                        jid_or_code: trimmed,
                    });
                    return self.show_toast("Seguindo canal...".to_string());
                }
            }
            Message::ToggleChannelMute { channel_jid, muted } => {
                if let Some(ch) = self.channels.iter_mut().find(|c| c.jid == channel_jid) {
                    ch.is_muted = muted;
                }
                if let Some(store) = self.storage.as_ref().and_then(|s| s.lock().ok()) {
                    let _ = store.set_channel_muted(&channel_jid, muted);
                }
                let _ = self
                    .cmd_tx
                    .send(WaCommand::ToggleChannelMute { channel_jid, muted });
            }
            Message::LeaveChannel(channel_jid) => {
                if self.selected_channel_jid.as_deref() == Some(channel_jid.as_str()) {
                    self.selected_channel_jid = None;
                }
                self.channels.retain(|c| c.jid != channel_jid);
                self.channel_posts.remove(&channel_jid);
                let _ = self.cmd_tx.send(WaCommand::LeaveChannel { channel_jid });
                return self.show_toast("Você deixou de seguir o canal.".to_string());
            }
            Message::SelectCommunity(community_jid) => {
                self.selected_community_jid = Some(community_jid);
            }
            Message::OpenCreateCommunityModal => {
                self.create_community_modal = Some(CreateCommunityModalState {
                    name: String::new(),
                    description: String::new(),
                });
            }
            Message::CloseCreateCommunityModal => {
                self.create_community_modal = None;
            }
            Message::CommunityNameChanged(val) => {
                if let Some(modal) = &mut self.create_community_modal {
                    modal.name = val;
                }
            }
            Message::CommunityDescriptionChanged(val) => {
                if let Some(modal) = &mut self.create_community_modal {
                    modal.description = val;
                }
            }
            Message::SubmitCreateCommunity => {
                if let Some(modal) = self.create_community_modal.take() {
                    let name = modal.name.trim().to_string();
                    if name.is_empty() {
                        self.create_community_modal = Some(modal);
                        return self
                            .show_toast("Informe o nome da comunidade.".to_string());
                    }
                    let description = {
                        let d = modal.description.trim();
                        if d.is_empty() {
                            None
                        } else {
                            Some(d.to_string())
                        }
                    };
                    let _ = self
                        .cmd_tx
                        .send(WaCommand::CreateCommunity { name, description });
                    return self.show_toast("Criando comunidade...".to_string());
                }
            }
            Message::JoinCommunitySubgroup {
                community_jid,
                subgroup_jid,
            } => {
                let _ = self.cmd_tx.send(WaCommand::JoinCommunitySubgroup {
                    community_jid,
                    subgroup_jid,
                });
                return self.show_toast("Entrando no grupo da comunidade...".to_string());
            }
            Message::OpenChatFromCommunity(chat_jid) => {
                self.rail_section = RailSection::Chats;
                self.filter = ChatFilter::All;
                return self.update(Message::SelectChat(chat_jid));
            }
            Message::Tray(cmd) => match cmd {
                TrayCommand::ShowWindow => {
                    self.window_hidden_to_tray = false;
                    return window::oldest().and_then(|id| {
                        Task::batch([
                            window::set_mode(id, window::Mode::Windowed),
                            window::gain_focus(id),
                        ])
                    });
                }
                TrayCommand::LockApp => {
                    if security::is_app_lock_configured() {
                        self.app_locked = true;
                        self.lock_input.clear();
                        self.lock_error = None;
                    }
                    self.window_hidden_to_tray = false;
                    return window::oldest().and_then(|id| {
                        Task::batch([
                            window::set_mode(id, window::Mode::Windowed),
                            window::gain_focus(id),
                        ])
                    });
                }
                TrayCommand::Quit => {
                    self.save_current_draft();
                    self.media_pauser.resume_if_paused_by_us();
                    self.tray_handle.take();
                    return iced::exit();
                }
            },
            Message::WindowCloseRequested(id) => {
                self.save_current_draft();
                if self.settings.minimize_to_tray && self.tray_handle.is_some() {
                    self.window_hidden_to_tray = true;
                    return window::set_mode(id, window::Mode::Hidden);
                }
                self.media_pauser.resume_if_paused_by_us();
                self.tray_handle.take();
                return iced::exit();
            }
            Message::AutoLockTick => {
                if security::is_app_lock_configured()
                    && self.settings.auto_lock_minutes > 0
                    && !self.app_locked
                {
                    let timeout = Duration::from_secs(self.settings.auto_lock_minutes as u64 * 60);
                    if self.last_activity_at.elapsed() >= timeout {
                        self.app_locked = true;
                        self.lock_input.clear();
                        self.lock_error = None;
                    }
                }
            }
            Message::LockAppNow => {
                if security::is_app_lock_configured() {
                    self.app_locked = true;
                    self.lock_input.clear();
                    self.lock_error = None;
                }
            }
            Message::LockInputChanged(val) => {
                self.lock_input = val;
                self.lock_error = None;
            }
            Message::SubmitUnlock => {
                if security::verify_app_lock_passcode(&self.lock_input) {
                    self.app_locked = false;
                    self.lock_input.clear();
                    self.lock_error = None;
                    self.last_activity_at = Instant::now();
                } else {
                    self.lock_error = Some("Senha incorreta.".to_string());
                }
            }
            Message::LockSetupCurrentChanged(val) => {
                self.lock_setup_current = val;
                self.lock_setup_feedback = None;
            }
            Message::LockSetupNewChanged(val) => {
                self.lock_setup_new = val;
                self.lock_setup_feedback = None;
            }
            Message::LockSetupConfirmChanged(val) => {
                self.lock_setup_confirm = val;
                self.lock_setup_feedback = None;
            }
            Message::SaveAppLock => {
                let configured = security::is_app_lock_configured();
                if configured && !security::verify_app_lock_passcode(&self.lock_setup_current) {
                    self.lock_setup_feedback = Some(("Senha atual incorreta.".to_string(), true));
                    return Task::none();
                }
                if self.lock_setup_new.chars().count() < 4 {
                    self.lock_setup_feedback = Some((
                        "A nova senha deve ter pelo menos 4 caracteres.".to_string(),
                        true,
                    ));
                    return Task::none();
                }
                if self.lock_setup_new != self.lock_setup_confirm {
                    self.lock_setup_feedback =
                        Some(("As senhas não coincidem.".to_string(), true));
                    return Task::none();
                }
                match security::set_app_lock_passcode(&self.lock_setup_new) {
                    Ok(()) => {
                        self.lock_setup_current.clear();
                        self.lock_setup_new.clear();
                        self.lock_setup_confirm.clear();
                        self.lock_setup_feedback = Some((
                            if configured {
                                "Senha alterada com sucesso."
                            } else {
                                "Bloqueio ativado com Windows DPAPI."
                            }
                            .to_string(),
                            false,
                        ));
                    }
                    Err(e) => {
                        self.lock_setup_feedback = Some((e.to_string(), true));
                    }
                }
            }
            Message::RemoveAppLock => {
                if !security::is_app_lock_configured() {
                    return Task::none();
                }
                if !security::verify_app_lock_passcode(&self.lock_setup_current) {
                    self.lock_setup_feedback = Some((
                        "Digite a senha atual para remover o bloqueio.".to_string(),
                        true,
                    ));
                    return Task::none();
                }
                match security::clear_app_lock_passcode() {
                    Ok(()) => {
                        self.app_locked = false;
                        self.lock_input.clear();
                        self.lock_error = None;
                        self.lock_setup_current.clear();
                        self.lock_setup_new.clear();
                        self.lock_setup_confirm.clear();
                        self.lock_setup_feedback =
                            Some(("Bloqueio removido.".to_string(), false));
                    }
                    Err(e) => {
                        self.lock_setup_feedback = Some((e.to_string(), true));
                    }
                }
            }
            Message::SetAutoLockMinutes(mins) => {
                self.settings.auto_lock_minutes = mins;
                self.last_activity_at = Instant::now();
                self.persist_settings();
            }
            Message::ToggleMinimizeToTray(enabled) => {
                self.settings.minimize_to_tray = enabled;
                self.persist_settings();
            }
            Message::TogglePauseExternalMedia(enabled) => {
                self.settings.pause_external_media = enabled;
                if !enabled {
                    self.media_pauser.resume_if_paused_by_us();
                }
                self.persist_settings();
            }
            Message::SetPairingMode(use_code) => {
                self.pairing_use_code = use_code;
                self.pair_code_error = None;
                if !use_code {
                    self.pair_code_loading = false;
                    self.pair_code = None;
                    let _ = self.cmd_tx.send(WaCommand::CancelPairCode);
                }
            }
            Message::PairPhoneChanged(val) => {
                self.pair_phone_input = val;
                self.pair_code_error = None;
            }
            Message::SubmitPairCode => {
                let digits: String = self
                    .pair_phone_input
                    .chars()
                    .filter(|c| c.is_ascii_digit())
                    .collect();
                if digits.len() < 8 {
                    self.pair_code_error =
                        Some("Digite o número com código do país e DDD.".to_string());
                    return Task::none();
                }
                self.pair_code_loading = true;
                self.pair_code_error = None;
                self.pair_code = None;
                let _ = self.cmd_tx.send(WaCommand::RequestPairCode {
                    phone_number: digits,
                });
            }
            Message::CancelPairCode => {
                self.pair_code = None;
                self.pair_code_loading = false;
                self.pair_code_error = None;
                let _ = self.cmd_tx.send(WaCommand::CancelPairCode);
            }
            Message::ExportChat {
                chat_jid,
                with_media,
            } => {
                if self.export_in_progress {
                    return self.show_toast("Já existe uma exportação em andamento.".to_string());
                }
                self.chat_header_menu_open = false;
                let chat_name = self
                    .chats
                    .iter()
                    .find(|c| c.jid == chat_jid)
                    .map(|c| c.name.clone())
                    .unwrap_or_else(|| "conversa".to_string());
                let safe_stem: String = chat_name
                    .chars()
                    .map(|c| {
                        if c.is_alphanumeric() || c == ' ' || c == '-' || c == '_' {
                            c
                        } else {
                            '_'
                        }
                    })
                    .collect::<String>()
                    .trim()
                    .chars()
                    .take(48)
                    .collect();
                let stem = if safe_stem.is_empty() {
                    "conversa".to_string()
                } else {
                    safe_stem
                };
                let ext = if with_media { "zip" } else { "txt" };
                let default_name = format!("whatsapp-{stem}.{ext}");
                self.export_in_progress = true;
                return Task::perform(
                    async move {
                        let dialog = rfd::AsyncFileDialog::new()
                            .set_title(if with_media {
                                "Exportar conversa com mídias"
                            } else {
                                "Exportar conversa"
                            })
                            .set_file_name(&default_name)
                            .add_filter(
                                if with_media { "Arquivo ZIP" } else { "Texto" },
                                &[ext],
                            );
                        let Some(file_handle) = dialog.save_file().await else {
                            return None;
                        };
                        let dest = file_handle.path().to_path_buf();
                        let res = tokio::task::spawn_blocking(move || {
                            let store = AppStorage::open(paths::messages_db_path())
                                .map_err(|e| format!("Falha ao abrir banco de mensagens: {e}"))?;
                            if with_media {
                                let (msgs, medias) =
                                    export::export_chat_to_zip(&store, &chat_jid, &chat_name, &dest)
                                        .map_err(|e| format!("Falha ao exportar ZIP: {e}"))?;
                                Ok(format!(
                                    "Conversa exportada ({msgs} mensagens, {medias} mídias)."
                                ))
                            } else {
                                let msgs =
                                    export::export_chat_to_txt(&store, &chat_jid, &chat_name, &dest)
                                        .map_err(|e| format!("Falha ao exportar TXT: {e}"))?;
                                Ok(format!("Conversa exportada ({msgs} mensagens)."))
                            }
                        })
                        .await
                        .unwrap_or_else(|e| Err(format!("Erro interno na exportação: {e}")));
                        Some(res)
                    },
                    Message::ChatExportFinished,
                );
            }
            Message::ChatExportFinished(outcome) => {
                self.export_in_progress = false;
                if let Some(res) = outcome {
                    match res {
                        Ok(msg) => return self.show_toast(msg),
                        Err(err) => self.banner = Some((err, true)),
                    }
                }
            }
            Message::SetDisappearingTimer {
                chat_jid,
                duration_secs,
            } => {
                if let Some(chat) = self.chats.iter_mut().find(|c| c.jid == chat_jid) {
                    chat.ephemeral_expiration = duration_secs;
                }
                let _ = self.cmd_tx.send(WaCommand::SetDisappearingTimer {
                    chat_jid,
                    duration_secs,
                });
                let label = crate::models::format_disappearing_label(duration_secs);
                return self.show_toast(format!("Mensagens temporárias: {label}"));
            }
        }
        Task::none()
    }

    pub(super) fn open_send_preview_for_path(
        &mut self,
        file_path: String,
        kind: SendPreviewKind,
        default_gif: bool,
    ) {
        let file_name = file_name_from_path(&file_path);
        let file_size = std::fs::metadata(&file_path).map(|m| m.len()).unwrap_or(0);
        let preview_handle = if matches!(kind, SendPreviewKind::Image | SendPreviewKind::Sticker)
            && is_previewable_image_path(&file_path)
        {
            Some(image::Handle::from_path(&file_path))
        } else {
            None
        };
        self.send_preview = Some(SendPreviewState {
            kind,
            file_path,
            file_name,
            file_size,
            caption: String::new(),
            gif_playback: default_gif,
            preview_handle,
        });
    }

    pub(super) fn send_composing_if_needed(&mut self) {
        if let Some(chat_jid) = self.selected_chat.clone() {
            if !self.draft.trim().is_empty() {
                let should_send = self
                    .last_composing_sent
                    .get(&chat_jid)
                    .map(|t| t.elapsed() >= Duration::from_secs(COMPOSING_THROTTLE_SECS))
                    .unwrap_or(true);
                if should_send {
                    self.last_composing_sent
                        .insert(chat_jid.clone(), Instant::now());
                    let _ = self.cmd_tx.send(WaCommand::SendChatState {
                        chat_jid,
                        state: ChatActivityKind::Composing,
                    });
                }
            } else if self.last_composing_sent.remove(&chat_jid).is_some() {
                let _ = self.cmd_tx.send(WaCommand::SendChatState {
                    chat_jid,
                    state: ChatActivityKind::Paused,
                });
            }
        }
    }

    pub(super) fn update_mention_query(&mut self) {
        let is_group = self
            .selected_chat
            .as_deref()
            .is_some_and(|j| j.ends_with("@g.us"));
        if !is_group || self.group_mention_participants.is_empty() {
            self.mention_query = None;
            return;
        }
        let before = extract_text_before_cursor(&self.draft_editor);
        let parsed = extract_mention_query(&before);
        if let Some((_, ref q)) = parsed {
            if self.mention_dismissed_for.as_deref() == Some(q.as_str()) {
                self.mention_query = None;
                return;
            }
            self.mention_dismissed_for = None;
        } else {
            self.mention_dismissed_for = None;
        }
        self.mention_query = parsed;
    }

    pub(super) fn queue_link_previews_for_active_chat(&mut self) -> Task<Message> {
        let Some(chat_jid) = self.selected_chat.clone() else {
            return Task::none();
        };
        let Some(msgs) = self.messages_by_chat.get(&chat_jid) else {
            return Task::none();
        };
        let mut urls = Vec::new();
        for msg in msgs.iter().rev() {
            if msg.is_deleted {
                continue;
            }
            if let Some(url) = formatting::extract_first_url(&msg.body)
                && !self.link_previews.contains_key(&url)
                && !self.fetching_link_previews.contains(&url)
                && !urls.contains(&url)
            {
                urls.push(url);
                if urls.len() >= MAX_LINK_PREVIEWS_PER_CHAT {
                    break;
                }
            }
        }
        if urls.is_empty() {
            return Task::none();
        }
        let mut tasks = Vec::new();
        for url in urls {
            self.fetching_link_previews.insert(url.clone());
            tasks.push(Task::perform(
                async move {
                    let data = link_preview::fetch_link_preview(url.clone()).await;
                    (url, data)
                },
                |(url, data)| Message::LinkPreviewLoaded { url, data },
            ));
        }
        Task::batch(tasks)
    }

    pub(super) fn load_recent_stickers_and_decode(&mut self) -> Task<Message> {
        let items = self
            .storage
            .as_ref()
            .and_then(|s| s.lock().ok())
            .and_then(|s| s.load_recent_stickers(RECENT_STICKERS_LIMIT).ok())
            .unwrap_or_default();
        let targets: Vec<(String, u32)> = items
            .iter()
            .map(|s| (s.local_path.clone(), 120))
            .collect();
        self.recent_stickers = items;
        self.queue_media_decodes(targets)
    }

    pub(super) fn jump_to_message_in_active_chat(&mut self, msg_id: &str) -> Task<Message> {
        let Some(chat_jid) = self.selected_chat.clone() else {
            return Task::none();
        };
        let Some(list) = self.messages_by_chat.get(&chat_jid) else {
            return Task::none();
        };
        let Some(raw_offset_y) = compute_quote_jump_offset(list, msg_id) else {
            return self.show_toast("Mensagem citada não encontrada no histórico carregado.".to_string());
        };
        let offset_y = if raw_offset_y > 0.0 && raw_offset_y < 1.0 {
            (raw_offset_y - 0.04).clamp(0.0, 1.0)
        } else {
            raw_offset_y
        };
        self.highlight_seq = self.highlight_seq.wrapping_add(1);
        let seq = self.highlight_seq;
        self.highlighted_message_id = Some(msg_id.to_string());
        self.chat_scrolled_up = offset_y > 0.015;
        let scroll_task = iced::widget::operation::snap_to(
            chat_scroll_id(),
            scrollable::RelativeOffset {
                x: 0.0,
                y: offset_y,
            },
        );
        let clear_task = Task::perform(
            async move {
                tokio::time::sleep(Duration::from_millis(2000)).await;
                seq
            },
            Message::ClearMessageHighlight,
        );
        Task::batch([scroll_task, clear_task])
    }

    pub(super) fn clear_chat_transient_ui(&mut self) {
        self.open_message_menu = None;
        self.chat_header_menu_open = false;
        self.attach_menu_open = false;
        self.chat_context_menu = None;
        self.picker_open = false;
        self.mention_query = None;
        self.mention_dismissed_for = None;
        self.show_chat_search = false;
        self.chat_search_query.clear();
        self.chat_search_match_idx = 0;
        self.open_group_member_menu = None;
        self.selection_mode = false;
        self.selected_messages.clear();
        self.replying_to = None;
        self.editing_target = None;
        self.editing_group_subject = None;
        self.editing_group_description = None;
        self.confirm_leave_group_jid = None;
        self.chat_confirm_modal = None;
        self.create_poll_modal = None;
        self.send_preview = None;
        self.is_dragging_file = false;
        if let Some(mut modal) = self.video_modal.take() {
            modal.player.stop();
        }
        if let Some(mut audio) = self.audio_player.take() {
            audio.player.stop();
        }
        if let Some(rec) = self.voice_recorder.take() {
            rec.cancel();
        }
        self.right_panel = None;
        self.previous_right_panel = None;
        self.photo_lightbox = None;
        self.media_lightbox = None;
    }

    pub(super) fn jump_to_chat_search_match(&mut self) -> Task<Message> {
        let Some(jid) = self.selected_chat.as_deref() else {
            return Task::none();
        };
        let matches = self
            .messages_by_chat
            .get(jid)
            .map(|msgs| in_chat_search_matches(msgs, &self.chat_search_query))
            .unwrap_or_default();
        if matches.is_empty() {
            self.chat_search_match_idx = 0;
            self.highlighted_message_id = None;
            return Task::none();
        }
        let idx = self.chat_search_match_idx.min(matches.len() - 1);
        self.chat_search_match_idx = idx;
        let target_id = matches[idx].clone();
        self.jump_to_message_in_active_chat(&target_id)
    }

    pub(super) fn collect_chat_image_gallery(
        &self,
        initial_path: &str,
        initial_caption: &Option<String>,
        initial_name: &str,
    ) -> Vec<(String, Option<String>, String)> {
        let mut gallery = Vec::new();
        if let Some(jid) = self.selected_chat.as_deref()
            && let Some(msgs) = self.messages_by_chat.get(jid)
        {
            for m in msgs {
                if m.is_deleted {
                    continue;
                }
                if let Some(ref media) = m.media
                    && media.kind == ChatMediaKind::Image
                    && media.download_state == MediaDownloadState::Ready
                    && let Some(ref lp) = media.local_path
                    && !lp.is_empty()
                {
                    let fname = media
                        .file_name
                        .clone()
                        .unwrap_or_else(|| file_name_from_path(lp));
                    gallery.push((lp.clone(), media.caption.clone(), fname));
                }
            }
        }
        if !gallery.iter().any(|(p, _, _)| p == initial_path) {
            gallery.push((
                initial_path.to_string(),
                initial_caption.clone(),
                initial_name.to_string(),
            ));
        }
        gallery
    }

    pub(super) fn advance_status_viewer(&mut self) -> Task<Message> {
        let current = self
            .status_viewer
            .as_ref()
            .map(|v| (v.sender_jid.clone(), v.item_idx));
        if let Some(mut old) = self.status_viewer.take() {
            old.stop_video();
        }
        if let Some((sender_jid, item_idx)) = current
            && let Some(g_pos) = self
                .status_groups
                .iter()
                .position(|g| g.sender_jid == sender_jid)
        {
            let items_len = self.status_groups[g_pos].items.len();
            if item_idx + 1 < items_len {
                self.status_viewer = Some(StatusViewerState::new(sender_jid, item_idx + 1));
                let task = self.mark_current_status_viewed_and_fetch_media();
                self.sync_status_viewer_video();
                return task;
            } else if g_pos + 1 < self.status_groups.len() {
                let next_jid = self.status_groups[g_pos + 1].sender_jid.clone();
                self.status_viewer = Some(StatusViewerState::new(next_jid, 0));
                let task = self.mark_current_status_viewed_and_fetch_media();
                self.sync_status_viewer_video();
                return task;
            }
        }
        Task::none()
    }

    pub(super) fn prev_status_viewer(&mut self) -> Task<Message> {
        let current = self
            .status_viewer
            .as_ref()
            .map(|v| (v.sender_jid.clone(), v.item_idx));
        if let Some((sender_jid, item_idx)) = current
            && let Some(g_pos) = self
                .status_groups
                .iter()
                .position(|g| g.sender_jid == sender_jid)
        {
            if let Some(mut old) = self.status_viewer.take() {
                old.stop_video();
            }
            if item_idx > 0 {
                self.status_viewer = Some(StatusViewerState::new(sender_jid, item_idx - 1));
            } else if g_pos > 0 {
                let prev_group = &self.status_groups[g_pos - 1];
                let last_idx = prev_group.items.len().saturating_sub(1);
                self.status_viewer = Some(StatusViewerState::new(
                    prev_group.sender_jid.clone(),
                    last_idx,
                ));
            } else {
                self.status_viewer = Some(StatusViewerState::new(sender_jid, 0));
            }
            let task = self.mark_current_status_viewed_and_fetch_media();
            self.sync_status_viewer_video();
            return task;
        }
        Task::none()
    }

    pub(super) fn sync_status_viewer_video(&mut self) {
        let Some(viewer) = self.status_viewer.as_ref() else {
            return;
        };
        let target = self
            .status_groups
            .iter()
            .find(|g| g.sender_jid == viewer.sender_jid)
            .and_then(|g| g.items.get(viewer.item_idx))
            .and_then(|item| {
                if item.kind == StatusMediaKind::Video {
                    item.media_path
                        .as_deref()
                        .filter(|p| !p.is_empty() && Path::new(p).exists())
                        .map(ToOwned::to_owned)
                } else {
                    None
                }
            });
        let Some(video_path) = target else {
            return;
        };
        let already_open = self
            .status_viewer
            .as_ref()
            .is_some_and(|v| v.video_path.as_deref() == Some(video_path.as_str()) && v.video_player.is_some());
        if already_open {
            return;
        }
        let muted = self.status_muted;
        if let Some(v) = &mut self.status_viewer {
            v.stop_video();
            if let Ok(mut player) = VideoPlayer::open(Path::new(&video_path), false) {
                if player.is_muted() != muted {
                    player.toggle_mute();
                }
                let dur = player.duration_secs();
                v.duration_secs = if dur > 0.2 { dur } else { STATUS_DEFAULT_SECS };
                v.elapsed_secs = 0.0;
                v.last_tick = Instant::now();
                v.current_frame = player
                    .poll_frame()
                    .map(|f| image::Handle::from_rgba(f.width, f.height, f.rgba));
                if (v.paused || !v.reply_text.is_empty()) && player.is_playing() {
                    player.toggle_play();
                }
                v.video_player = Some(player);
                v.video_path = Some(video_path);
            }
        }
    }

    pub(super) fn request_channel_media_if_needed(&mut self, channel_jid: &str) -> Vec<(String, u32)> {
        let mut decode_targets: Vec<(String, u32)> = Vec::new();
        let mut to_download: Vec<String> = Vec::new();
        if let Some(posts) = self.channel_posts.get(channel_jid) {
            for p in posts {
                if let Some(ref lp) = p.local_path
                    && !lp.is_empty()
                {
                    if matches!(p.media_kind, Some(ChatMediaKind::Image)) {
                        decode_targets.push((lp.clone(), MAX_INLINE_IMAGE_DECODE_SIDE));
                    }
                } else if p.direct_path.as_deref().is_some_and(|d| !d.is_empty())
                    && matches!(p.media_kind, Some(ChatMediaKind::Image | ChatMediaKind::Video))
                    && self.requested_channel_media.insert(p.id.clone())
                {
                    to_download.push(p.id.clone());
                }
                if let Some(ref tp) = p.thumb_path
                    && !tp.is_empty()
                    && p.local_path.as_deref() != Some(tp.as_str())
                {
                    decode_targets.push((tp.clone(), MAX_THUMB_DECODE_SIDE));
                }
            }
        }
        for post_id in to_download {
            let _ = self.cmd_tx.send(WaCommand::DownloadChannelMedia {
                channel_jid: channel_jid.to_string(),
                post_id,
            });
        }
        decode_targets
    }

    pub(super) fn find_message_in_selected(&self, msg_id: &str) -> Option<&ChatMessage> {
        let jid = self.selected_chat.as_deref()?;
        self.messages_by_chat
            .get(jid)?
            .iter()
            .find(|m| m.id == msg_id)
    }

    pub(super) fn selected_messages_ordered(&self) -> Vec<&ChatMessage> {
        let Some(jid) = self.selected_chat.as_deref() else {
            return Vec::new();
        };
        let Some(msgs) = self.messages_by_chat.get(jid) else {
            return Vec::new();
        };
        msgs.iter()
            .filter(|m| self.selected_messages.contains(&m.id))
            .collect()
    }

}
