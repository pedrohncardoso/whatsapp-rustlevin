use std::collections::HashMap;

use chrono::{Duration, Local, NaiveDate, TimeZone};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum MessageReceiptStatus {
    Pending = 0,
    #[default]
    Sent = 1,
    Delivered = 2,
    Read = 3,
    Played = 4,
}

impl MessageReceiptStatus {
    pub fn from_i32(v: i32) -> Self {
        match v {
            0 => Self::Pending,
            1 => Self::Sent,
            2 => Self::Delivered,
            3 => Self::Read,
            4.. => Self::Played,
            _ => Self::Sent,
        }
    }

    pub fn as_i32(self) -> i32 {
        self as i32
    }

    pub fn is_read_or_played(self) -> bool {
        matches!(self, Self::Read | Self::Played)
    }

    pub fn label_pt(self) -> &'static str {
        match self {
            Self::Pending => "Enviando...",
            Self::Sent => "Enviada",
            Self::Delivered => "Entregue",
            Self::Read => "Visualizada",
            Self::Played => "Reproduzida",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageReceiptEntry {
    pub recipient_jid: String,
    pub display_name: String,
    pub phone_number: Option<String>,
    pub delivered_at: Option<i64>,
    pub read_at: Option<i64>,
    pub played_at: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatMediaKind {
    Image,
    Video,
    Audio,
    Sticker,
    Album,
    Document,
}

impl ChatMediaKind {
    pub fn label_pt(self) -> &'static str {
        match self {
            Self::Image => "Imagem",
            Self::Video => "Vídeo",
            Self::Audio => "Áudio",
            Self::Sticker => "Figurinha",
            Self::Album => "Álbum",
            Self::Document => "Documento",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(dead_code)]
pub enum MediaDownloadState {
    #[default]
    NotDownloaded,
    Downloading,
    Ready,
    Failed(String),
    NeedsPhoneSync,
}

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageReactionEntry {
    pub sender_jid: String,
    pub sender_name: String,
    pub emoji: String,
    pub timestamp: i64,
}

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageReactionSummary {
    pub emoji: String,
    pub count: usize,
    pub reacted_by_me: bool,
    pub senders: Vec<String>,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatActivityKind {
    Composing,
    Recording,
    Paused,
}

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatPresenceStatus {
    Online,
    Offline(Option<i64>),
    Typing(Option<String>),
    Recording(Option<String>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageMediaInfo {
    pub kind: ChatMediaKind,
    pub mimetype: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub duration_secs: Option<u32>,
    pub file_length: Option<u64>,
    pub is_animated: bool,
    pub is_gif: bool,
    pub thumb_path: Option<String>,
    pub local_path: Option<String>,
    pub download_state: MediaDownloadState,
    pub caption: Option<String>,
    #[allow(dead_code)]
    pub file_name: Option<String>,
    #[allow(dead_code)]
    pub waveform: Option<Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedItem {
    pub message_id: String,
    pub kind: ChatMediaKind,
    pub caption: String,
    pub sender_name: String,
    pub timestamp: i64,
    pub from_me: bool,
    pub thumb_path: Option<String>,
    pub local_path: Option<String>,
    pub duration_secs: Option<u32>,
    #[allow(dead_code)]
    pub file_name: Option<String>,
    #[allow(dead_code)]
    pub file_length: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedLinkItem {
    pub message_id: String,
    pub url: String,
    pub context: String,
    pub sender_name: String,
    pub timestamp: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SharedItemsBundle {
    pub media: Vec<SharedItem>,
    pub links: Vec<SharedLinkItem>,
    pub documents: Vec<SharedItem>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommonGroupItem {
    pub jid: String,
    pub name: String,
    pub avatar_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupParticipantView {
    pub jid: String,
    pub display_name: String,
    pub phone_number: Option<String>,
    pub is_admin: bool,
    pub is_super_admin: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContactProfileData {
    pub jid: String,
    pub display_name: String,
    pub phone_number: Option<String>,
    pub about: Option<String>,
    pub verified_name: Option<String>,
    pub avatar_path: Option<String>,
    pub full_photo_path: Option<String>,
    pub dm_chat_jid: Option<String>,
    pub shared_scope_label: String,
    pub shared: SharedItemsBundle,
    pub common_groups: Vec<CommonGroupItem>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupInfoData {
    pub jid: String,
    pub name: String,
    pub description: Option<String>,
    pub creation_time: Option<i64>,
    pub avatar_path: Option<String>,
    pub full_photo_path: Option<String>,
    pub participants: Vec<GroupParticipantView>,
    pub participant_count: usize,
    pub shared: SharedItemsBundle,
}

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PollOptionView {
    pub name: String,
    pub votes: usize,
    pub voted_by_me: bool,
}

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PollMessageData {
    pub question: String,
    pub selectable_count: u32,
    pub options: Vec<PollOptionView>,
    pub total_votes: usize,
}

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ContactCardData {
    pub display_name: String,
    pub phone: Option<String>,
}

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct LocationData {
    pub latitude: f64,
    pub longitude: f64,
    pub name: Option<String>,
    pub address: Option<String>,
}

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkPreviewData {
    pub url: String,
    pub title: String,
    pub description: Option<String>,
    pub domain: String,
    pub image_path: Option<String>,
}

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentStickerItem {
    pub message_id: String,
    pub local_path: String,
    pub is_animated: bool,
    pub last_used_at: i64,
}

#[allow(dead_code)]
fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AppSettings {
    pub theme_light: bool,
    pub font_scale: f32,
    pub wallpaper_enabled: bool,
    pub notifications_enabled: bool,
    pub sound_enabled: bool,
    #[serde(default = "default_true")]
    pub minimize_to_tray: bool,
    #[serde(default = "default_true")]
    pub pause_external_media: bool,
    #[serde(default)]
    pub auto_lock_minutes: u32,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            theme_light: false,
            font_scale: 1.0,
            wallpaper_enabled: true,
            notifications_enabled: true,
            sound_enabled: true,
            minimize_to_tray: true,
            pause_external_media: true,
            auto_lock_minutes: 0,
        }
    }
}

pub fn format_disappearing_label(secs: u32) -> &'static str {
    match secs {
        0 => "Desativadas",
        86_400 => "24 horas",
        604_800 => "7 dias",
        7_776_000 => "90 dias",
        _ => "Ativadas",
    }
}

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallOutcome {
    Connected,
    Missed,
    Rejected,
    Cancelled,
    Unavailable,
}

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallLogEntry {
    pub call_id: String,
    pub peer_jid: String,
    pub display_name: String,
    pub avatar_path: Option<String>,
    pub is_group: bool,
    pub is_video: bool,
    pub from_me: bool,
    pub outcome: CallOutcome,
    pub start_time: i64,
    pub duration_secs: u32,
    pub group_count: u32,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusMediaKind {
    Text,
    Image,
    Video,
}

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusItem {
    pub id: String,
    pub sender_jid: String,
    pub sender_name: String,
    pub sender_avatar_path: Option<String>,
    pub kind: StatusMediaKind,
    pub body: String,
    pub bg_argb: Option<u32>,
    pub media_path: Option<String>,
    pub thumb_path: Option<String>,
    pub timestamp: i64,
    pub viewed_at: Option<i64>,
    pub from_me: bool,
}

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusContactGroup {
    pub sender_jid: String,
    pub sender_name: String,
    pub avatar_path: Option<String>,
    pub items: Vec<StatusItem>,
    pub unviewed_count: usize,
    pub latest_timestamp: i64,
    pub is_me: bool,
}

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelSummary {
    pub jid: String,
    pub name: String,
    pub description: Option<String>,
    pub avatar_path: Option<String>,
    pub subscriber_count: u64,
    pub is_muted: bool,
    pub is_verified: bool,
    pub last_message: String,
    pub last_timestamp: i64,
    pub unread_count: u32,
}

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelPost {
    pub id: String,
    pub channel_jid: String,
    pub server_id: Option<i64>,
    pub body: String,
    pub timestamp: i64,
    pub media_kind: Option<ChatMediaKind>,
    pub local_path: Option<String>,
    pub thumb_path: Option<String>,
    pub views_count: u64,
    pub reactions: Vec<(String, u64)>,
    pub direct_path: Option<String>,
    pub file_sha256: Option<Vec<u8>>,
    pub file_length: Option<u64>,
    pub mimetype: Option<String>,
    pub my_reaction: Option<String>,
}

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommunitySubgroup {
    pub jid: String,
    pub name: String,
    pub avatar_path: Option<String>,
    pub is_announcement: bool,
    pub participant_count: usize,
    pub joined: bool,
}

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommunitySummary {
    pub jid: String,
    pub name: String,
    pub description: Option<String>,
    pub avatar_path: Option<String>,
    pub subgroups: Vec<CommunitySubgroup>,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewMediaBadge {
    Photo,
    Video,
    Sticker,
    Audio,
    Document,
    Poll,
    Location,
    Contact,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupMemberAction {
    Promote,
    Demote,
    Remove,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chat {
    pub jid: String,
    pub name: String,
    pub phone_number: Option<String>,
    pub avatar_path: Option<String>,
    pub last_message: String,
    pub last_sender_name: Option<String>,
    pub last_from_me: bool,
    pub last_message_status: MessageReceiptStatus,
    pub last_timestamp: i64,
    pub unread_count: u32,
    pub is_group: bool,
    pub is_pinned: bool,
    pub is_muted: bool,
    pub is_favorite: bool,
    #[allow(dead_code)]
    pub is_archived: bool,
    #[allow(dead_code)]
    pub pinned_message_id: Option<String>,
    #[allow(dead_code)]
    pub has_unviewed_status: bool,
    #[allow(dead_code)]
    pub is_blocked: bool,
    #[allow(dead_code)]
    pub draft: Option<String>,
    #[allow(dead_code)]
    pub ephemeral_expiration: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChatMessage {
    pub id: String,
    pub chat_jid: String,
    pub sender: String,
    pub sender_name: String,
    pub body: String,
    pub timestamp: i64,
    pub from_me: bool,
    pub status: MessageReceiptStatus,
    pub is_forwarded: bool,
    pub is_deleted: bool,
    #[allow(dead_code)]
    pub is_edited: bool,
    #[allow(dead_code)]
    pub edited_at: Option<i64>,
    pub quoted_id: Option<String>,
    pub quoted_sender: Option<String>,
    pub quoted_body: Option<String>,
    pub media: Option<MessageMediaInfo>,
    #[allow(dead_code)]
    pub reactions: Vec<MessageReactionSummary>,
    #[allow(dead_code)]
    pub is_starred: bool,
    #[allow(dead_code)]
    pub is_pinned: bool,
    #[allow(dead_code)]
    pub is_view_once: bool,
    #[allow(dead_code)]
    pub poll: Option<PollMessageData>,
    #[allow(dead_code)]
    pub contact_card: Option<ContactCardData>,
    #[allow(dead_code)]
    pub location: Option<LocationData>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplyTarget {
    pub message_id: String,
    pub sender_jid: String,
    pub sender_name: String,
    pub body: String,
    pub from_me: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionStatus {
    Connecting,
    AwaitingQr,
    Connected,
    Disconnected(String),
    LoggedOut,
}

#[derive(Debug, Clone)]
pub enum WaCommand {
    SendText {
        chat_jid: String,
        text: String,
        reply_to: Option<ReplyTarget>,
    },
    ForwardMessages {
        source_chat_jid: String,
        message_ids: Vec<String>,
        target_chat_jids: Vec<String>,
    },
    DeleteMessagesForMe {
        chat_jid: String,
        message_ids: Vec<String>,
    },
    RevokeMessagesForEveryone {
        chat_jid: String,
        message_ids: Vec<String>,
    },
    StartNewChat {
        phone: String,
    },
    FetchGroupAvatars {
        chat_jid: String,
    },
    FetchContactProfile {
        jid: String,
        common_gid: Option<String>,
    },
    FetchGroupInfo {
        group_jid: String,
    },
    FetchFullPhoto {
        jid: String,
        is_group: bool,
        common_gid: Option<String>,
    },
    #[allow(dead_code)]
    DownloadMedia {
        chat_jid: String,
        message_id: String,
    },
    #[allow(dead_code)]
    RequestOldMediaFromPhone {
        chat_jid: String,
        message_id: String,
    },
    #[allow(dead_code)]
    FetchOlderHistory {
        chat_jid: String,
        count: i32,
    },
    #[allow(dead_code)]
    SendImage {
        chat_jid: String,
        file_path: String,
        caption: Option<String>,
        reply_to: Option<ReplyTarget>,
    },
    #[allow(dead_code)]
    SendVideo {
        chat_jid: String,
        file_path: String,
        caption: Option<String>,
        gif_playback: bool,
        reply_to: Option<ReplyTarget>,
    },
    #[allow(dead_code)]
    SendSticker {
        chat_jid: String,
        file_path: String,
        reply_to: Option<ReplyTarget>,
    },
    #[allow(dead_code)]
    SendAudio {
        chat_jid: String,
        file_path: String,
        duration_secs: u32,
        waveform: Vec<u8>,
        ptt: bool,
        reply_to: Option<ReplyTarget>,
    },
    #[allow(dead_code)]
    SendDocument {
        chat_jid: String,
        file_path: String,
        caption: Option<String>,
        reply_to: Option<ReplyTarget>,
    },
    #[allow(dead_code)]
    SendReaction {
        chat_jid: String,
        message_id: String,
        sender_jid: String,
        from_me: bool,
        emoji: String,
    },
    #[allow(dead_code)]
    EditMessage {
        chat_jid: String,
        message_id: String,
        new_text: String,
    },
    #[allow(dead_code)]
    MarkChatRead {
        chat_jid: String,
    },
    #[allow(dead_code)]
    MarkAudioPlayed {
        chat_jid: String,
        message_id: String,
        sender_jid: String,
    },
    #[allow(dead_code)]
    SubscribePresence {
        jid: String,
    },
    #[allow(dead_code)]
    SendChatState {
        chat_jid: String,
        state: ChatActivityKind,
    },
    #[allow(dead_code)]
    PinChat {
        chat_jid: String,
        pinned: bool,
    },
    #[allow(dead_code)]
    MuteChat {
        chat_jid: String,
        muted: bool,
    },
    #[allow(dead_code)]
    ArchiveChat {
        chat_jid: String,
        archived: bool,
    },
    #[allow(dead_code)]
    FavoriteChat {
        chat_jid: String,
        favorite: bool,
    },
    #[allow(dead_code)]
    MarkChatUnread {
        chat_jid: String,
        unread: bool,
    },
    #[allow(dead_code)]
    StarMessage {
        chat_jid: String,
        message_id: String,
        sender_jid: String,
        from_me: bool,
        starred: bool,
    },
    #[allow(dead_code)]
    PinMessage {
        chat_jid: String,
        message_id: String,
        sender_jid: String,
        from_me: bool,
        pinned: bool,
    },
    #[allow(dead_code)]
    CreatePoll {
        chat_jid: String,
        question: String,
        options: Vec<String>,
        allow_multiple: bool,
    },
    #[allow(dead_code)]
    VotePoll {
        chat_jid: String,
        poll_message_id: String,
        poll_sender_jid: String,
        poll_from_me: bool,
        selected_options: Vec<String>,
    },
    #[allow(dead_code)]
    UpdateGroupSubject {
        group_jid: String,
        subject: String,
    },
    #[allow(dead_code)]
    UpdateGroupDescription {
        group_jid: String,
        description: String,
    },
    #[allow(dead_code)]
    GetGroupInviteLink {
        group_jid: String,
    },
    #[allow(dead_code)]
    UpdateGroupParticipant {
        group_jid: String,
        participant_jid: String,
        action: GroupMemberAction,
    },
    #[allow(dead_code)]
    LeaveGroup {
        group_jid: String,
    },
    #[allow(dead_code)]
    RefreshCalls,
    #[allow(dead_code)]
    RefreshStatuses,
    #[allow(dead_code)]
    MarkStatusViewed {
        status_id: String,
        sender_jid: String,
    },
    #[allow(dead_code)]
    DownloadStatusMedia {
        status_id: String,
    },
    #[allow(dead_code)]
    PostTextStatus {
        text: String,
        bg_argb: u32,
    },
    #[allow(dead_code)]
    PostMediaStatus {
        file_path: String,
        is_video: bool,
        caption: Option<String>,
    },
    #[allow(dead_code)]
    RefreshChannels,
    #[allow(dead_code)]
    LoadChannelPosts {
        channel_jid: String,
    },
    #[allow(dead_code)]
    ToggleChannelMute {
        channel_jid: String,
        muted: bool,
    },
    #[allow(dead_code)]
    LeaveChannel {
        channel_jid: String,
    },
    #[allow(dead_code)]
    FollowChannel {
        jid_or_code: String,
    },
    #[allow(dead_code)]
    RefreshCommunities,
    #[allow(dead_code)]
    JoinCommunitySubgroup {
        community_jid: String,
        subgroup_jid: String,
    },
    #[allow(dead_code)]
    CreateCommunity {
        name: String,
        description: Option<String>,
    },
    #[allow(dead_code)]
    StartCall {
        peer_jid: String,
        is_video: bool,
    },
    #[allow(dead_code)]
    CreateCallLink {
        is_video: bool,
    },
    #[allow(dead_code)]
    BlockContact {
        jid: String,
        blocked: bool,
    },
    #[allow(dead_code)]
    ClearChat {
        chat_jid: String,
    },
    #[allow(dead_code)]
    DeleteChat {
        chat_jid: String,
    },
    #[allow(dead_code)]
    DownloadChannelMedia {
        channel_jid: String,
        post_id: String,
    },
    #[allow(dead_code)]
    ReactChannelPost {
        channel_jid: String,
        server_id: i64,
        post_id: String,
        emoji: String,
    },
    #[allow(dead_code)]
    ForwardChannelPost {
        channel_jid: String,
        post_id: String,
        target_chat_jids: Vec<String>,
    },
    #[allow(dead_code)]
    ReplyToStatus {
        status_id: String,
        sender_jid: String,
        status_body: String,
        reply_text: String,
    },
    #[allow(dead_code)]
    ReactToStatus {
        status_id: String,
        sender_jid: String,
        emoji: String,
    },
    RequestPairCode {
        phone_number: String,
    },
    CancelPairCode,
    SetDisappearingTimer {
        chat_jid: String,
        duration_secs: u32,
    },
    Reconnect,
    Logout,
}

#[derive(Debug, Clone)]
pub enum WaEvent {
    StatusChanged(ConnectionStatus),
    QrCode(String),
    IncomingMessage {
        message: ChatMessage,
        chat_name: Option<String>,
        is_group: bool,
    },
    HistorySynced,
    ChatsRefreshed,
    MessageStatusUpdated {
        chat_jid: String,
        message_id: String,
        status: MessageReceiptStatus,
    },
    ChatMessagesStatusUpgraded {
        chat_jid: String,
        up_to_timestamp: i64,
        min_status: MessageReceiptStatus,
    },
    AvatarUpdated {
        jid: String,
        path: Option<String>,
    },
    SenderAvatarUpdated {
        jids: Vec<String>,
        path: String,
    },
    ContactProfileLoaded(ContactProfileData),
    GroupInfoLoaded(GroupInfoData),
    FullPhotoLoaded {
        jid: String,
        path: Option<String>,
    },
    ChatOpened(Chat),
    MessageSent(ChatMessage),
    MessagesDeletedForMe {
        chat_jid: String,
        message_ids: Vec<String>,
    },
    MessageRevoked {
        chat_jid: String,
        message_id: String,
        by_me: bool,
    },
    MessagesForwarded {
        count: usize,
        targets: usize,
    },
    #[allow(dead_code)]
    MediaStateUpdated {
        chat_jid: String,
        message_id: String,
        media: MessageMediaInfo,
    },
    #[allow(dead_code)]
    OlderHistoryLoaded {
        chat_jid: String,
        requested: bool,
    },
    #[allow(dead_code)]
    ReactionsUpdated {
        chat_jid: String,
        message_id: String,
        reactions: Vec<MessageReactionSummary>,
    },
    #[allow(dead_code)]
    MessageEdited {
        chat_jid: String,
        message_id: String,
        new_body: String,
        edited_at: i64,
    },
    #[allow(dead_code)]
    PresenceUpdated {
        jid: String,
        online: bool,
        last_seen: Option<i64>,
    },
    #[allow(dead_code)]
    ChatStateUpdated {
        chat_jid: String,
        sender_name: Option<String>,
        state: ChatActivityKind,
    },
    #[allow(dead_code)]
    PollUpdated {
        chat_jid: String,
        message_id: String,
        poll: PollMessageData,
    },
    #[allow(dead_code)]
    MessageStarred {
        chat_jid: String,
        message_id: String,
        starred: bool,
    },
    #[allow(dead_code)]
    MessagePinned {
        chat_jid: String,
        message_id: Option<String>,
    },
    #[allow(dead_code)]
    GroupInviteLinkLoaded {
        group_jid: String,
        link: String,
    },
    #[allow(dead_code)]
    ChatActionFeedback(String),
    #[allow(dead_code)]
    CallsUpdated,
    #[allow(dead_code)]
    StatusesUpdated,
    #[allow(dead_code)]
    StatusMediaReady {
        status_id: String,
        local_path: Option<String>,
        thumb_path: Option<String>,
    },
    #[allow(dead_code)]
    ChannelsUpdated,
    #[allow(dead_code)]
    ChannelPostsLoaded {
        channel_jid: String,
        posts: Vec<ChannelPost>,
    },
    #[allow(dead_code)]
    CommunitiesUpdated,
    #[allow(dead_code)]
    CallLinkCreated(String),
    #[allow(dead_code)]
    IncomingCall {
        call_id: String,
        caller_name: String,
        peer_jid: String,
        is_video: bool,
    },
    #[allow(dead_code)]
    ChannelPostMediaReady {
        channel_jid: String,
        post_id: String,
        local_path: String,
    },
    #[allow(dead_code)]
    ChannelPostUpdated {
        channel_jid: String,
        post: ChannelPost,
    },
    #[allow(dead_code)]
    ChatCleared(String),
    #[allow(dead_code)]
    ChatDeleted(String),
    #[allow(dead_code)]
    ContactBlocked {
        jid: String,
        blocked: bool,
    },
    PairCodeGenerated(String),
    PairCodeError(String),
    DisappearingTimerUpdated {
        chat_jid: String,
        duration_secs: u32,
    },
    Error(String),
}

/// Normaliza um número de telefone digitado pelo usuário para um JID do WhatsApp.
/// Remove caracteres não numéricos e exige ao menos 8 dígitos.
pub fn normalize_phone_to_jid(input: &str) -> Option<String> {
    let trimmed = input.trim();
    if trimmed.contains('@') {
        let mut parts = trimmed.splitn(2, '@');
        let user = parts.next()?.trim();
        let server = parts.next()?.trim();
        if !user.is_empty() && !server.is_empty() {
            return Some(format!("{user}@{server}"));
        }
        return None;
    }

    let digits: String = trimmed.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.len() < 8 {
        return None;
    }

    Some(format!("{digits}@s.whatsapp.net"))
}

/// Extrai um nome amigável a partir de um JID quando não há nome salvo.
pub fn display_name_from_jid(jid: &str) -> String {
    if jid.ends_with("@newsletter") {
        return "Canal".to_string();
    }
    jid.split('@').next().unwrap_or(jid).to_string()
}

/// Indica se `name` é apenas um identificador cru (vazio, JID ou telefone só com dígitos/pontuação).
pub fn is_raw_identifier(name: &str, jid: &str) -> bool {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed == jid || trimmed == display_name_from_jid(jid) {
        return true;
    }
    trimmed
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, '+' | ' ' | '-' | '(' | ')'))
}

/// Extrai apenas os dígitos ASCII de uma string de telefone ou JID.
pub fn digits_only(input: &str) -> String {
    let base = input.split('@').next().unwrap_or(input);
    let base = base.split(':').next().unwrap_or(base);
    base.chars().filter(|c| c.is_ascii_digit()).collect()
}

/// Formata um número de telefone para exibição amigável (com destaque para números brasileiros `+55`).
pub fn format_phone_number(input: &str) -> String {
    let digits = digits_only(input);
    if digits.starts_with("55") && digits.len() == 13 {
        return format!(
            "+55 {} {}-{}",
            &digits[2..4],
            &digits[4..9],
            &digits[9..13]
        );
    }
    if digits.starts_with("55") && digits.len() == 12 {
        return format!(
            "+55 {} {}-{}",
            &digits[2..4],
            &digits[4..8],
            &digits[8..12]
        );
    }
    if digits.len() >= 8 {
        format!("+{digits}")
    } else {
        digits
    }
}

/// Retorna o subtítulo exibido no cabeçalho da conversa.
/// Nunca expõe identificadores `@lid`.
pub fn chat_subtitle(chat: &Chat) -> Option<String> {
    if chat.is_group {
        return Some("Grupo".to_string());
    }
    if chat.jid.ends_with("@newsletter") {
        return Some("Canal".to_string());
    }

    let raw_phone = chat
        .phone_number
        .as_deref()
        .map(digits_only)
        .filter(|d| !d.is_empty())
        .or_else(|| {
            chat.jid
                .strip_suffix("@s.whatsapp.net")
                .map(digits_only)
                .filter(|d| !d.is_empty())
        });

    let digits = raw_phone?;
    let formatted = format_phone_number(&digits);
    if formatted == chat.name || digits == chat.name {
        None
    } else {
        Some(formatted)
    }
}

/// Extrai até 2 iniciais para o avatar de fallback colorido quando não há foto.
pub fn avatar_initials(name: &str, is_group: bool) -> String {
    let words: Vec<&str> = name
        .split_whitespace()
        .filter(|w| w.chars().any(char::is_alphabetic))
        .collect();

    match words.as_slice() {
        [first, second, ..] => {
            let mut out = String::new();
            if let Some(c) = first.chars().find(|c| c.is_alphabetic()) {
                out.extend(c.to_uppercase());
            }
            if let Some(c) = second.chars().find(|c| c.is_alphabetic()) {
                out.extend(c.to_uppercase());
            }
            out
        }
        [only] => only
            .chars()
            .filter(|c| c.is_alphabetic())
            .take(2)
            .flat_map(char::to_uppercase)
            .collect(),
        [] => {
            if is_group {
                "G".to_string()
            } else {
                "#".to_string()
            }
        }
    }
}

/// Substitui menções numéricas `@103736580043004` por `@Nome` usando o mapa
/// de dígitos (LID ou telefone) para nome resolvido.
/// Preserva endereços de e-mail e códigos desconhecidos.
pub fn resolve_mentions_in_text(text: &str, digits_to_name: &HashMap<String, String>) -> String {
    if !text.contains('@') || digits_to_name.is_empty() {
        return text.to_string();
    }

    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i] == b'@' {
            let preceded_by_word = if i > 0 {
                let prev = bytes[i - 1];
                prev.is_ascii_alphanumeric() || prev == b'_' || prev == b'.'
            } else {
                false
            };

            if !preceded_by_word {
                let start = i + 1;
                let mut end = start;
                while end < bytes.len() && bytes[end].is_ascii_digit() {
                    end += 1;
                }
                let digit_len = end - start;
                let followed_by_domain = end < bytes.len()
                    && (bytes[end] == b'.' || bytes[end].is_ascii_alphabetic());

                if (8..=20).contains(&digit_len) && !followed_by_domain {
                    let digits = &text[start..end];
                    if let Some(name) = digits_to_name.get(digits) {
                        out.push('@');
                        out.push_str(name);
                        i = end;
                        continue;
                    }
                }
            }
        }

        let ch = text[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

/// Formata o rótulo de separador de data entre mensagens (`Hoje`, `Ontem` ou `dd/MM/yyyy`).
pub fn format_date_separator(ts: i64, now_date: NaiveDate) -> String {
    if ts <= 0 {
        return String::new();
    }
    let Some(dt) = Local.timestamp_opt(ts, 0).single() else {
        return String::new();
    };
    let date = dt.date_naive();
    if date == now_date {
        "Hoje".to_string()
    } else if date == now_date - Duration::days(1) {
        "Ontem".to_string()
    } else {
        date.format("%d/%m/%Y").to_string()
    }
}

/// Formata o horário exibido na lista de conversas (`HH:mm`, `Ontem` ou `dd/MM/yyyy`).
pub fn format_chat_list_time(ts: i64, now_date: NaiveDate) -> String {
    if ts <= 0 {
        return String::new();
    }
    let Some(dt) = Local.timestamp_opt(ts, 0).single() else {
        return String::new();
    };
    let date = dt.date_naive();
    if date == now_date {
        dt.format("%H:%M").to_string()
    } else if date == now_date - Duration::days(1) {
        "Ontem".to_string()
    } else {
        date.format("%d/%m/%Y").to_string()
    }
}

/// Remove o sufixo de dispositivo (`:28`) de um JID do WhatsApp, preservando `usuario@servidor`.
pub fn strip_device_suffix(jid: &str) -> String {
    let trimmed = jid.trim();
    if let Some((user_part, server)) = trimmed.split_once('@') {
        let bare_user = user_part.split(':').next().unwrap_or(user_part);
        format!("{bare_user}@{server}")
    } else {
        trimmed.to_string()
    }
}

/// Separa prefixos padronizados de prévia da barra lateral (`[Imagem]`, `[Vídeo]`, etc.)
/// em um badge de ícone e texto curto legível em português.
#[allow(dead_code)]
pub fn split_preview_media_prefix(preview: &str) -> (Option<PreviewMediaBadge>, String) {
    let trimmed = preview.trim();
    const PREFIXES: [(&str, PreviewMediaBadge, &str); 8] = [
        ("[Imagem]", PreviewMediaBadge::Photo, "Foto"),
        ("[Vídeo]", PreviewMediaBadge::Video, "Vídeo"),
        ("[Figurinha]", PreviewMediaBadge::Sticker, "Figurinha"),
        ("[Áudio]", PreviewMediaBadge::Audio, "Áudio"),
        ("[Documento]", PreviewMediaBadge::Document, "Documento"),
        ("[Enquete]", PreviewMediaBadge::Poll, "Enquete"),
        ("[Localização]", PreviewMediaBadge::Location, "Localização"),
        ("[Contato]", PreviewMediaBadge::Contact, "Contato"),
    ];
    for (prefix, badge, fallback) in PREFIXES {
        if let Some(rest) = trimmed.strip_prefix(prefix)
            && (rest.is_empty() || rest.starts_with(char::is_whitespace))
        {
            let clean = rest.trim();
            let text = if clean.is_empty() {
                fallback.to_string()
            } else {
                clean.to_string()
            };
            return (Some(badge), text);
        }
    }
    (None, preview.to_string())
}

/// Classifica mensagens de mídia/documento a partir dos prefixos padronizados (`[Imagem]`, `[Vídeo]`, etc.).
pub fn classify_message_media(body: &str) -> Option<(ChatMediaKind, String)> {
    let trimmed = body.trim();
    const PREFIXES: [(&str, ChatMediaKind); 6] = [
        ("[Imagem]", ChatMediaKind::Image),
        ("[Vídeo]", ChatMediaKind::Video),
        ("[Áudio]", ChatMediaKind::Audio),
        ("[Figurinha]", ChatMediaKind::Sticker),
        ("[Álbum]", ChatMediaKind::Album),
        ("[Documento]", ChatMediaKind::Document),
    ];
    for (prefix, kind) in PREFIXES {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            return Some((kind, rest.trim().to_string()));
        }
    }
    None
}

/// Extrai URLs (`https://`, `http://` ou `www.`) únicas de um texto, removendo pontuação final.
pub fn extract_links_from_text(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for raw in text.split_whitespace() {
        let trimmed = raw.trim_start_matches(['(', '[', '{', '"', '\'', '<']);
        let lower = trimmed.to_ascii_lowercase();
        let candidate = if lower.starts_with("https://") || lower.starts_with("http://") {
            Some(trimmed.to_string())
        } else if lower.starts_with("www.") && trimmed.len() > 6 && trimmed[4..].contains('.') {
            Some(format!("https://{trimmed}"))
        } else {
            None
        };
        let Some(url) = candidate else {
            continue;
        };
        let cleaned = url
            .trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']', '}', '"', '\'', '>'])
            .to_string();
        if cleaned.len() > 10 && !out.contains(&cleaned) {
            out.push(cleaned);
        }
    }
    out
}

/// Formata timestamp para exibição nos recibos de entrega/leitura.
pub fn format_receipt_timestamp(ts: i64, now_date: NaiveDate) -> String {
    if ts <= 0 {
        return String::new();
    }
    let Some(dt) = Local.timestamp_opt(ts, 0).single() else {
        return String::new();
    };
    let date = dt.date_naive();
    let time = dt.format("%H:%M");
    if date == now_date {
        format!("Hoje às {time}")
    } else if date == now_date - Duration::days(1) {
        format!("Ontem às {time}")
    } else {
        format!("{} às {time}", date.format("%d/%m/%Y"))
    }
}

/// Formata um tamanho de arquivo em bytes no padrão pt-BR (`4,2 MB`, `850 KB`, `120 B`).
#[allow(dead_code)]
pub fn format_file_size(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = 1024 * 1024;
    const GB: u64 = 1024 * 1024 * 1024;
    if bytes < KB {
        format!("{bytes} B")
    } else if bytes < MB {
        let kb = ((bytes as f64) / (KB as f64)).round() as u64;
        format!("{kb} KB")
    } else if bytes < GB {
        let mb = (bytes as f64) / (MB as f64);
        format!("{mb:.1} MB").replace('.', ",")
    } else {
        let gb = (bytes as f64) / (GB as f64);
        format!("{gb:.1} GB").replace('.', ",")
    }
}

/// Formata uma duração de mídia em segundos (`0:14`, `12:05`, `1:05:02`).
#[allow(dead_code)]
pub fn format_media_duration(secs: u32) -> String {
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// Formata o timestamp de "visto por último" em português em relação a `now_date`.
fn format_last_seen_pt_with_date(ts: i64, now_date: NaiveDate) -> String {
    if ts <= 0 {
        return String::new();
    }
    let Some(dt) = Local.timestamp_opt(ts, 0).single() else {
        return String::new();
    };
    let date = dt.date_naive();
    let time = dt.format("%H:%M");
    if date == now_date {
        format!("visto por último hoje às {time}")
    } else if date == now_date - Duration::days(1) {
        format!("visto por último ontem às {time}")
    } else {
        format!("visto por último em {} às {time}", date.format("%d/%m/%Y"))
    }
}

/// Formata o timestamp de "visto por último" em português.
#[allow(dead_code)]
pub fn format_last_seen_pt(ts: i64) -> String {
    format_last_seen_pt_with_date(ts, Local::now().date_naive())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_formatted_phone() {
        assert_eq!(
            normalize_phone_to_jid("+55 (11) 99999-8888"),
            Some("5511999998888@s.whatsapp.net".to_string())
        );
    }

    #[test]
    fn normalizes_plain_digits() {
        assert_eq!(
            normalize_phone_to_jid("5511999998888"),
            Some("5511999998888@s.whatsapp.net".to_string())
        );
    }

    #[test]
    fn preserves_explicit_jid() {
        assert_eq!(
            normalize_phone_to_jid("120363012345678901@g.us"),
            Some("120363012345678901@g.us".to_string())
        );
    }

    #[test]
    fn rejects_short_or_empty_input() {
        assert_eq!(normalize_phone_to_jid(""), None);
        assert_eq!(normalize_phone_to_jid("1234567"), None);
        assert_eq!(normalize_phone_to_jid("abc"), None);
        assert_eq!(normalize_phone_to_jid("@s.whatsapp.net"), None);
    }

    #[test]
    fn extracts_display_name_from_jid() {
        assert_eq!(
            display_name_from_jid("5511999998888@s.whatsapp.net"),
            "5511999998888"
        );
        assert_eq!(
            display_name_from_jid("120363398481030915@newsletter"),
            "Canal"
        );
    }

    #[test]
    fn formats_brazilian_and_international_phones() {
        assert_eq!(format_phone_number("5511999998888"), "+55 11 99999-8888");
        assert_eq!(format_phone_number("551133334444"), "+55 11 3333-4444");
        assert_eq!(format_phone_number("14155550123"), "+14155550123");
    }

    #[test]
    fn detects_raw_identifiers() {
        assert!(is_raw_identifier("", "123@lid"));
        assert!(is_raw_identifier("123@lid", "123@lid"));
        assert!(is_raw_identifier("123", "123@lid"));
        assert!(is_raw_identifier(
            "+55 11 99999-8888",
            "5511999998888@s.whatsapp.net"
        ));
        assert!(!is_raw_identifier("João Silva", "123@lid"));
        assert!(!is_raw_identifier("Grupo da Família", "120363@g.us"));
    }

    #[test]
    fn chat_subtitle_never_exposes_lid() {
        let lid_without_phone = Chat {
            jid: "108203144659156@lid".into(),
            name: "João".into(),
            phone_number: None,
            avatar_path: None,
            last_message: String::new(),
            last_sender_name: None,
            last_from_me: false,
            last_message_status: MessageReceiptStatus::Sent,
            last_timestamp: 0,
            unread_count: 0,
            is_group: false,
            is_pinned: false,
            is_muted: false,
            is_favorite: false,
            is_archived: false,
            pinned_message_id: None,
            has_unviewed_status: false,
            is_blocked: false,
            draft: None,
            ephemeral_expiration: 0,
        };
        assert_eq!(chat_subtitle(&lid_without_phone), None);

        let lid_with_phone = Chat {
            phone_number: Some("5511999998888".into()),
            ..lid_without_phone.clone()
        };
        assert_eq!(
            chat_subtitle(&lid_with_phone),
            Some("+55 11 99999-8888".into())
        );

        let group = Chat {
            jid: "120363@g.us".into(),
            name: "Futebol".into(),
            phone_number: None,
            avatar_path: None,
            last_message: String::new(),
            last_sender_name: None,
            last_from_me: false,
            last_message_status: MessageReceiptStatus::Sent,
            last_timestamp: 0,
            unread_count: 0,
            is_group: true,
            is_pinned: false,
            is_muted: false,
            is_favorite: false,
            is_archived: false,
            pinned_message_id: None,
            has_unviewed_status: false,
            is_blocked: false,
            draft: None,
            ephemeral_expiration: 0,
        };
        assert_eq!(chat_subtitle(&group), Some("Grupo".into()));
    }

    #[test]
    fn builds_avatar_initials() {
        assert_eq!(avatar_initials("João Silva", false), "JS");
        assert_eq!(avatar_initials("Maria", false), "MA");
        assert_eq!(avatar_initials("+55 11 99999-8888", false), "#");
        assert_eq!(avatar_initials("120363427980505402", true), "G");
    }

    #[test]
    fn formats_date_separator_and_chat_list_time() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 22).unwrap();
        let ts_today = Local
            .with_ymd_and_hms(2026, 12, 22, 16, 11, 0)
            .single()
            .unwrap()
            .timestamp();
        let ts_yesterday = Local
            .with_ymd_and_hms(2026, 12, 21, 9, 30, 0)
            .single()
            .unwrap()
            .timestamp();
        let ts_old = Local
            .with_ymd_and_hms(2026, 11, 5, 14, 0, 0)
            .single()
            .unwrap()
            .timestamp();

        assert_eq!(format_date_separator(ts_today, today), "Hoje");
        assert_eq!(format_date_separator(ts_yesterday, today), "Ontem");
        assert_eq!(format_date_separator(ts_old, today), "05/11/2026");

        assert_eq!(format_chat_list_time(ts_today, today), "16:11");
        assert_eq!(format_chat_list_time(ts_yesterday, today), "Ontem");
        assert_eq!(format_chat_list_time(ts_old, today), "05/11/2026");
    }

    #[test]
    fn resolves_numeric_mentions_without_touching_emails() {
        let mut map = HashMap::new();
        map.insert("103736580043004".to_string(), "João".to_string());
        map.insert("5581999990000".to_string(), "Brenno".to_string());

        assert_eq!(
            resolve_mentions_in_text("[Vídeo] mostra legal @103736580043004", &map),
            "[Vídeo] mostra legal @João"
        );
        assert_eq!(
            resolve_mentions_in_text("@103736580043004 e @5581999990000!", &map),
            "@João e @Brenno!"
        );
        assert_eq!(
            resolve_mentions_in_text("sem match @999999999999", &map),
            "sem match @999999999999"
        );
        assert_eq!(
            resolve_mentions_in_text("teste@103736580043004.com", &map),
            "teste@103736580043004.com"
        );
    }

    #[test]
    fn strips_device_suffix_from_jids() {
        assert_eq!(strip_device_suffix("169324874580187:28@lid"), "169324874580187@lid");
        assert_eq!(strip_device_suffix("5511999998888:0@s.whatsapp.net"), "5511999998888@s.whatsapp.net");
        assert_eq!(strip_device_suffix("120363@g.us"), "120363@g.us");
    }

    #[test]
    fn classifies_media_and_extracts_links() {
        assert_eq!(
            classify_message_media("[Imagem] olha isso"),
            Some((ChatMediaKind::Image, "olha isso".to_string()))
        );
        assert_eq!(
            classify_message_media("[Documento] contrato.pdf"),
            Some((ChatMediaKind::Document, "contrato.pdf".to_string()))
        );
        assert_eq!(classify_message_media("texto normal"), None);

        assert_eq!(
            extract_links_from_text("Veja https://rust-lang.org/learn, e (www.github.com/rust-lang). https://rust-lang.org/learn"),
            vec![
                "https://rust-lang.org/learn".to_string(),
                "https://www.github.com/rust-lang".to_string(),
            ]
        );
    }

    #[test]
    fn formats_receipt_timestamps() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 22).unwrap();
        let ts_today = Local
            .with_ymd_and_hms(2026, 12, 22, 14, 5, 0)
            .single()
            .unwrap()
            .timestamp();
        let ts_yesterday = Local
            .with_ymd_and_hms(2026, 12, 21, 8, 30, 0)
            .single()
            .unwrap()
            .timestamp();
        let ts_old = Local
            .with_ymd_and_hms(2026, 11, 2, 19, 45, 0)
            .single()
            .unwrap()
            .timestamp();

        assert_eq!(format_receipt_timestamp(ts_today, today), "Hoje às 14:05");
        assert_eq!(format_receipt_timestamp(ts_yesterday, today), "Ontem às 08:30");
        assert_eq!(format_receipt_timestamp(ts_old, today), "02/11/2026 às 19:45");
    }

    #[test]
    fn formats_file_sizes_in_pt_br() {
        assert_eq!(format_file_size(0), "0 B");
        assert_eq!(format_file_size(120), "120 B");
        assert_eq!(format_file_size(850 * 1024), "850 KB");
        assert_eq!(format_file_size(4_404_019), "4,2 MB");
        assert_eq!(format_file_size(2 * 1024 * 1024 * 1024), "2,0 GB");
    }

    #[test]
    fn formats_media_durations() {
        assert_eq!(format_media_duration(0), "0:00");
        assert_eq!(format_media_duration(14), "0:14");
        assert_eq!(format_media_duration(75), "1:15");
        assert_eq!(format_media_duration(3902), "1:05:02");
    }

    #[test]
    fn formats_last_seen_in_pt() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 22).unwrap();
        let ts_today = Local
            .with_ymd_and_hms(2026, 12, 22, 18, 20, 0)
            .single()
            .unwrap()
            .timestamp();
        let ts_yesterday = Local
            .with_ymd_and_hms(2026, 12, 21, 9, 15, 0)
            .single()
            .unwrap()
            .timestamp();
        let ts_old = Local
            .with_ymd_and_hms(2026, 11, 5, 14, 7, 0)
            .single()
            .unwrap()
            .timestamp();

        assert_eq!(
            format_last_seen_pt_with_date(ts_today, today),
            "visto por último hoje às 18:20"
        );
        assert_eq!(
            format_last_seen_pt_with_date(ts_yesterday, today),
            "visto por último ontem às 09:15"
        );
        assert_eq!(
            format_last_seen_pt_with_date(ts_old, today),
            "visto por último em 05/11/2026 às 14:07"
        );
        assert_eq!(format_last_seen_pt_with_date(0, today), "");
        assert_eq!(format_last_seen_pt(0), "");
    }

    #[test]
    fn splits_preview_media_prefixes_with_and_without_caption() {
        assert_eq!(
            split_preview_media_prefix("[Imagem]"),
            (Some(PreviewMediaBadge::Photo), "Foto".to_string())
        );
        assert_eq!(
            split_preview_media_prefix("[Imagem] Olha o pôr do sol"),
            (Some(PreviewMediaBadge::Photo), "Olha o pôr do sol".to_string())
        );
        assert_eq!(
            split_preview_media_prefix("[Vídeo]"),
            (Some(PreviewMediaBadge::Video), "Vídeo".to_string())
        );
        assert_eq!(
            split_preview_media_prefix("[Vídeo] Clipe novo"),
            (Some(PreviewMediaBadge::Video), "Clipe novo".to_string())
        );
        assert_eq!(
            split_preview_media_prefix("[Figurinha]"),
            (Some(PreviewMediaBadge::Sticker), "Figurinha".to_string())
        );
        assert_eq!(
            split_preview_media_prefix("[Figurinha] animada"),
            (Some(PreviewMediaBadge::Sticker), "animada".to_string())
        );
        assert_eq!(
            split_preview_media_prefix("[Áudio]"),
            (Some(PreviewMediaBadge::Audio), "Áudio".to_string())
        );
        assert_eq!(
            split_preview_media_prefix("[Áudio] 0:15"),
            (Some(PreviewMediaBadge::Audio), "0:15".to_string())
        );
        assert_eq!(
            split_preview_media_prefix("[Documento]"),
            (Some(PreviewMediaBadge::Document), "Documento".to_string())
        );
        assert_eq!(
            split_preview_media_prefix("[Documento] relatorio.pdf"),
            (Some(PreviewMediaBadge::Document), "relatorio.pdf".to_string())
        );
        assert_eq!(
            split_preview_media_prefix("[Enquete]"),
            (Some(PreviewMediaBadge::Poll), "Enquete".to_string())
        );
        assert_eq!(
            split_preview_media_prefix("[Enquete] Pizza hoje?"),
            (Some(PreviewMediaBadge::Poll), "Pizza hoje?".to_string())
        );
        assert_eq!(
            split_preview_media_prefix("[Localização]"),
            (Some(PreviewMediaBadge::Location), "Localização".to_string())
        );
        assert_eq!(
            split_preview_media_prefix("[Localização] Av. Paulista"),
            (Some(PreviewMediaBadge::Location), "Av. Paulista".to_string())
        );
        assert_eq!(
            split_preview_media_prefix("[Contato]"),
            (Some(PreviewMediaBadge::Contact), "Contato".to_string())
        );
        assert_eq!(
            split_preview_media_prefix("[Contato] Maria Silva"),
            (Some(PreviewMediaBadge::Contact), "Maria Silva".to_string())
        );
        assert_eq!(
            split_preview_media_prefix("Mensagem comum"),
            (None, "Mensagem comum".to_string())
        );
        assert_eq!(split_preview_media_prefix(""), (None, "".to_string()));
        assert_eq!(
            split_preview_media_prefix("[Imagem]sem-espaco"),
            (None, "[Imagem]sem-espaco".to_string())
        );
    }
}
