use std::collections::HashSet;
use std::time::Instant;

use iced::widget::{image, scrollable, text_editor};

use crate::audio::AudioPlayer;
use crate::media::AnimatedFrame;
use crate::models::{
    ChatMessage, ContactProfileData, GroupInfoData, GroupMemberAction, LinkPreviewData,
    MessageReceiptEntry, WaEvent,
};
use crate::video_player::VideoPlayer;

use super::STATUS_DEFAULT_SECS;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RailSection {
    Chats,
    Calls,
    Status,
    Channels,
    Communities,
    Archived,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StatusRingState {
    None,
    Unviewed,
    Viewed,
}

pub(super) struct StatusViewerState {
    pub(super) sender_jid: String,
    pub(super) item_idx: usize,
    pub(super) video_player: Option<VideoPlayer>,
    pub(super) video_path: Option<String>,
    pub(super) current_frame: Option<image::Handle>,
    pub(super) elapsed_secs: f64,
    pub(super) duration_secs: f64,
    pub(super) paused: bool,
    pub(super) last_tick: Instant,
    pub(super) reply_text: String,
}

impl StatusViewerState {
    pub(super) fn new(sender_jid: String, item_idx: usize) -> Self {
        Self {
            sender_jid,
            item_idx,
            video_player: None,
            video_path: None,
            current_frame: None,
            elapsed_secs: 0.0,
            duration_secs: STATUS_DEFAULT_SECS,
            paused: false,
            last_tick: Instant::now(),
            reply_text: String::new(),
        }
    }

    pub(super) fn stop_video(&mut self) {
        if let Some(mut p) = self.video_player.take() {
            p.stop();
        }
        self.video_path = None;
        self.current_frame = None;
    }
}

#[derive(Debug, Clone)]
pub(super) enum StatusComposerMode {
    Text,
    Media { file_path: String, is_video: bool },
}

#[derive(Debug, Clone)]
pub(super) struct StatusComposerState {
    pub(super) mode: StatusComposerMode,
    pub(super) text_or_caption: String,
    pub(super) bg_argb: u32,
}

#[derive(Debug, Clone)]
pub(super) struct FollowChannelModalState {
    pub(super) input: String,
}

#[derive(Debug, Clone)]
pub(super) struct CreateCommunityModalState {
    pub(super) name: String,
    pub(super) description: String,
}

#[derive(Debug, Clone)]
pub(super) struct NewCallModalState {
    pub(super) phone: String,
    pub(super) is_video: bool,
}

#[derive(Debug, Clone)]
pub(super) struct IncomingCallBanner {
    #[allow(dead_code)]
    pub(super) call_id: String,
    pub(super) caller_name: String,
    pub(super) peer_jid: String,
    pub(super) is_video: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatFilter {
    All,
    Unread,
    Favorites,
    Groups,
    Archived,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickerTab {
    Emojis,
    Stickers,
}

#[derive(Debug, Clone)]
pub(super) enum ForwardSource {
    ChatMessages {
        source_chat_jid: String,
        message_ids: Vec<String>,
    },
    ChannelPost {
        channel_jid: String,
        post_id: String,
    },
}

#[derive(Debug, Clone)]
pub(super) struct ForwardModalState {
    pub(super) source: ForwardSource,
    pub(super) item_count: usize,
    pub(super) search: String,
    pub(super) selected_targets: HashSet<String>,
}

#[derive(Debug, Clone)]
pub(super) enum ChatConfirmAction {
    Block { jid: String, name: String },
    Clear { jid: String, name: String },
    Delete { jid: String, name: String },
}

#[derive(Debug, Clone)]
pub(super) struct DeleteModalState {
    pub(super) chat_jid: String,
    pub(super) message_ids: Vec<String>,
    pub(super) can_delete_for_everyone: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InfoTab {
    Members,
    Media,
    Links,
    Documents,
}

#[derive(Debug, Clone)]
pub(super) struct MessageInfoState {
    pub(super) chat_jid: String,
    pub(super) message_id: String,
    pub(super) receipts: Vec<MessageReceiptEntry>,
}

#[derive(Debug, Clone)]
pub(super) struct CreatePollModalState {
    pub(super) question: String,
    pub(super) options: Vec<String>,
    pub(super) allow_multiple: bool,
}

#[derive(Debug, Clone)]
pub(super) struct ChatContextMenuState {
    pub(super) chat_jid: String,
}

#[derive(Debug, Clone)]
pub(super) enum RightPanel {
    MessageInfo(MessageInfoState),
    ContactProfile {
        data: ContactProfileData,
        common_gid: Option<String>,
        tab: InfoTab,
        loading: bool,
    },
    GroupInfo {
        data: GroupInfoData,
        tab: InfoTab,
        loading: bool,
    },
    StarredMessages {
        items: Vec<ChatMessage>,
    },
    MyProfile,
    #[allow(dead_code)]
    Settings,
}

#[derive(Debug, Clone)]
pub(super) struct PhotoLightboxState {
    pub(super) jid: String,
    pub(super) title: String,
    pub(super) is_group: bool,
    pub(super) full_path: Option<String>,
    pub(super) loading: bool,
}

#[derive(Debug, Clone)]
pub(super) struct MediaLightboxState {
    pub(super) local_path: String,
    pub(super) caption: Option<String>,
    pub(super) file_name: String,
    pub(super) handle: image::Handle,
    pub(super) gallery: Vec<(String, Option<String>, String)>,
    pub(super) gallery_idx: usize,
    pub(super) zoom: f32,
}

pub(super) struct AnimatedStickerState {
    pub(super) frames: Vec<(image::Handle, u64)>,
    pub(super) current_frame: usize,
    pub(super) elapsed_ms: u64,
}

pub(super) struct AudioModalState {
    pub(super) chat_jid: String,
    pub(super) message_id: String,
    pub(super) player: AudioPlayer,
    pub(super) speed: f32,
}

pub(super) struct VideoModalState {
    pub(super) player: VideoPlayer,
    pub(super) current_frame: Option<image::Handle>,
    pub(super) caption: Option<String>,
    pub(super) local_path: String,
    pub(super) file_name: String,
    pub(super) is_gif: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendPreviewKind {
    Image,
    Video,
    Sticker,
    Document,
}

#[derive(Debug, Clone)]
pub(super) struct SendPreviewState {
    pub(super) kind: SendPreviewKind,
    pub(super) file_path: String,
    pub(super) file_name: String,
    pub(super) file_size: u64,
    pub(super) caption: String,
    pub(super) gif_playback: bool,
    pub(super) preview_handle: Option<image::Handle>,
}

#[derive(Debug, Clone)]
pub enum Message {
    Wa(Box<WaEvent>),
    SelectChat(String),
    CloseChat,
    SetFilter(ChatFilter),
    SendMessage,
    SearchChanged(String),
    ToggleNewChat,
    NewChatPhoneChanged(String),
    SubmitNewChat,
    ToggleSidebarMenu,
    ToggleChatHeaderMenu,
    ToggleAttachMenu,
    ToggleChatSearch,
    ChatSearchChanged(String),
    ToggleMessageMenu(String),
    CloseOverlays,
    KeyEscape,
    KeySpace,
    CopyText(String),
    OpenMessageInfo(String),
    OpenContactProfile {
        jid: String,
        common_gid: Option<String>,
    },
    OpenGroupInfo(String),
    SetInfoTab(InfoTab),
    BackRightPanel,
    CloseRightPanel,
    OpenPhotoLightbox {
        jid: String,
        title: String,
        is_group: bool,
        common_gid: Option<String>,
    },
    ClosePhotoLightbox,
    OpenMediaLightbox {
        local_path: String,
        caption: Option<String>,
        file_name: String,
    },
    CloseMediaLightbox,
    SaveMediaAs {
        source_path: String,
        file_name: String,
    },
    MediaSaved(Option<Result<String, String>>),
    DownloadMedia(String),
    DownloadMediaInChat {
        chat_jid: String,
        message_id: String,
    },
    RequestOldMedia(String),
    FetchOlderHistory,
    StickerTick,
    AnimatedStickerLoaded {
        path: String,
        frames: Result<Vec<AnimatedFrame>, String>,
    },
    MediaHandlesDecoded(Vec<(String, Result<(u32, u32, Vec<u8>), String>)>),
    OpenVideoModal {
        local_path: String,
        caption: Option<String>,
        is_gif: bool,
    },
    CloseVideoModal,
    VideoTick,
    VideoTogglePlay,
    VideoSeek(f64),
    VideoToggleMute,
    VideoVolumeChanged(f32),
    PickMediaFile {
        sticker: bool,
    },
    MediaFilePicked {
        sticker: bool,
        path: Option<String>,
    },
    PickDocumentFile,
    DocumentFilePicked(Option<String>),
    OpenDocumentFile(String),
    SendPreviewCaptionChanged(String),
    SendPreviewToggleGif(bool),
    ConfirmSendPreview,
    CancelSendPreview,
    AudioTogglePlay {
        message_id: String,
        local_path: String,
        duration_secs: Option<u32>,
        from_me: bool,
        sender_jid: String,
    },
    AudioSeek {
        message_id: String,
        local_path: String,
        duration_secs: Option<u32>,
        fraction: f64,
    },
    AudioCycleSpeed {
        message_id: String,
    },
    AudioTick,
    StartVoiceRecording,
    CancelVoiceRecording,
    FinishVoiceRecording,
    ToggleReaction {
        message_id: String,
        emoji: String,
    },
    StartEdit(String),
    CancelEdit,
    CheckClipboardImagePaste,
    ClipboardImageReady(Option<String>),
    FileDragHovered,
    FileDragLeft,
    FileDropped(String),
    WindowFocused(bool),
    ToggleNotificationSound,
    PresenceTick,
    OpenDmFromProfile(String),
    StartReply(String),
    CancelReply,
    EnterSelectionMode(Option<String>),
    ExitSelectionMode,
    ToggleMessageSelected(String),
    OpenForwardForMessage(String),
    OpenForwardForSelected,
    ForwardSearchChanged(String),
    ToggleForwardTarget(String),
    ConfirmForward,
    CancelForward,
    OpenDeleteForMessage(String),
    OpenDeleteForSelected,
    ConfirmDeleteForMe,
    ConfirmDeleteForEveryone,
    CancelDelete,
    Reconnect,
    Logout,
    DismissBanner,
    // Bloco 1: Composer, Picker, Links, Mentions, Navigation
    DraftEditorAction(text_editor::Action),
    TogglePickerTray,
    SetPickerTab(PickerTab),
    SetEmojiCategory(usize),
    InsertEmoji(&'static str),
    SendRecentSticker(String),
    OpenUrl(String),
    LinkPreviewLoaded {
        url: String,
        data: Option<LinkPreviewData>,
    },
    InsertMention {
        display_name: String,
    },
    DismissMentionPopup,
    JumpToMessage(String),
    ClearMessageHighlight(u64),
    ChatScrolled(scrollable::Viewport),
    ScrollChatToBottom,
    // Bloco 2: Sidebar actions, Starred, Pinned, Polls, Contact/Location cards
    OpenChatContextMenu(String),
    TogglePinChat(String),
    ToggleMuteChat(String),
    ToggleArchiveChat(String),
    ToggleFavoriteChat(String),
    ToggleUnreadChat(String),
    RequestBlockChat(String),
    UnblockChat(String),
    RequestClearChat(String),
    RequestDeleteChat(String),
    ConfirmChatAction,
    CancelChatAction,
    ChatSearchPrev,
    ChatSearchNext,
    LightboxPrev,
    LightboxNext,
    LightboxToggleZoom,
    LightboxZoomOut,
    KeyCtrlF,
    KeyCtrlK,
    KeyUp,
    KeyLeft,
    KeyRight,
    EmojiSearchChanged(String),
    ToggleGroupMemberMenu(String),
    OpenMyProfile,
    OpenStatusFromProfile,
    StatusTick,
    StatusTogglePause,
    StatusToggleMute,
    StatusReplyChanged(String),
    StatusSendReply,
    StatusReact(String),
    ChannelReactPost {
        channel_jid: String,
        server_id: i64,
        post_id: String,
        emoji: String,
    },
    OpenForwardChannelPost {
        channel_jid: String,
        post_id: String,
    },
    ToggleStarMessage(String),
    TogglePinMessage(String),
    UnpinCurrentMessage,
    OpenStarredMessagesDrawer,
    OpenMessageFromStarred {
        chat_jid: String,
        message_id: String,
    },
    OpenCreatePollModal,
    CloseCreatePollModal,
    PollQuestionChanged(String),
    PollOptionChanged(usize, String),
    AddPollOption,
    RemovePollOption(usize),
    TogglePollAllowMultiple(bool),
    SubmitCreatePoll,
    VotePollOption {
        message_id: String,
        option_name: String,
    },
    StartChatFromContactCard(String),
    // Bloco 3: Settings & Group Management
    OpenSettingsPanel,
    SetThemeLight(bool),
    ToggleWallpaper(bool),
    SetFontScale(f32),
    ToggleNotificationsEnabled(bool),
    ToggleSoundEnabled(bool),
    ClearMediaCache,
    MediaCacheCleared(Result<u64, String>),
    StartEditGroupSubject(String),
    GroupSubjectInputChanged(String),
    SaveGroupSubject,
    CancelEditGroupSubject,
    StartEditGroupDescription(String),
    GroupDescriptionInputChanged(String),
    SaveGroupDescription,
    CancelEditGroupDescription,
    RequestGroupInviteLink(String),
    GroupMemberQuickAction {
        group_jid: String,
        participant_jid: String,
        action: GroupMemberAction,
    },
    RequestLeaveGroup(String),
    CancelLeaveGroup,
    ConfirmLeaveGroup(String),
    DismissToast(u64),
    // Left Rail & WhatsApp Desktop Tabs
    SelectRailSection(RailSection),
    CallsSearchChanged(String),
    SelectCallEntry(String),
    OpenNewCallModal {
        is_video: bool,
    },
    CloseNewCallModal,
    NewCallPhoneChanged(String),
    ToggleNewCallVideo(bool),
    SubmitNewCall,
    StartCallWith {
        peer_jid: String,
        is_video: bool,
    },
    CreateCallLink {
        is_video: bool,
    },
    DismissIncomingCall,
    ChatFromCall(String),
    OpenStatusGroup(String),
    CloseStatusViewer,
    StatusViewerNext,
    StatusViewerPrev,
    OpenTextStatusComposer,
    PickStatusMedia,
    StatusMediaPicked(Option<String>),
    StatusComposerTextChanged(String),
    StatusComposerBgSelected(u32),
    CloseStatusComposer,
    SubmitStatusComposer,
    ChannelsSearchChanged(String),
    SelectChannel(String),
    OpenFollowChannelModal,
    CloseFollowChannelModal,
    FollowChannelInputChanged(String),
    SubmitFollowChannel,
    ToggleChannelMute {
        channel_jid: String,
        muted: bool,
    },
    LeaveChannel(String),
    SelectCommunity(String),
    OpenCreateCommunityModal,
    CloseCreateCommunityModal,
    CommunityNameChanged(String),
    CommunityDescriptionChanged(String),
    SubmitCreateCommunity,
    JoinCommunitySubgroup {
        community_jid: String,
        subgroup_jid: String,
    },
    OpenChatFromCommunity(String),
    Tray(crate::desktop::TrayCommand),
    WindowCloseRequested(iced::window::Id),
    AutoLockTick,
    LockAppNow,
    LockInputChanged(String),
    SubmitUnlock,
    LockSetupCurrentChanged(String),
    LockSetupNewChanged(String),
    LockSetupConfirmChanged(String),
    SaveAppLock,
    RemoveAppLock,
    SetAutoLockMinutes(u32),
    ToggleMinimizeToTray(bool),
    TogglePauseExternalMedia(bool),
    SetPairingMode(bool),
    PairPhoneChanged(String),
    SubmitPairCode,
    CancelPairCode,
    ExportChat {
        chat_jid: String,
        with_media: bool,
    },
    ChatExportFinished(Option<Result<String, String>>),
    SetDisappearingTimer {
        chat_jid: String,
        duration_secs: u32,
    },
}
