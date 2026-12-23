use iced::Color;

use crate::models::{
    AppSettings, ChatMediaKind, ChatMessage, MediaDownloadState, MessageMediaInfo,
    MessageReceiptStatus, PreviewMediaBadge,
};

use super::helpers::*;
use super::state::*;
use super::theme::*;
use super::{
    MAX_ACTIVE_ANIMATED_STICKERS, MAX_INLINE_IMAGE_DECODE_SIDE, MAX_THUMB_DECODE_SIDE,
};

    #[test]
    fn proportional_media_size_scales_and_clamps() {
        assert_eq!(proportional_media_size(None, None, 280.0, 320.0), (240.0, 180.0));
        assert_eq!(
            proportional_media_size(Some(200), Some(150), 280.0, 320.0),
            (200.0, 150.0)
        );
        let (w, h) = proportional_media_size(Some(1600), Some(800), 280.0, 320.0);
        assert!((w - 280.0).abs() < 0.01);
        assert!((h - 140.0).abs() < 0.01);
        let (tw, th) = proportional_media_size(Some(400), Some(1600), 280.0, 320.0);
        assert!((140.0..=280.0).contains(&tw));
        assert!((th - 320.0).abs() < 0.01);
    }

    #[test]
    fn classifies_picked_media_correctly() {
        assert_eq!(
            classify_picked_media_kind("C:\\fotos\\praia.jpg", false),
            (SendPreviewKind::Image, false)
        );
        assert_eq!(
            classify_picked_media_kind("C:\\vids\\clip.MP4", false),
            (SendPreviewKind::Video, false)
        );
        assert_eq!(
            classify_picked_media_kind("C:\\vids\\loop.gif", false),
            (SendPreviewKind::Video, true)
        );
        assert_eq!(
            classify_picked_media_kind("C:\\fig\\gato.webp", true),
            (SendPreviewKind::Sticker, false)
        );
        assert!(is_previewable_image_path("foto.PNG"));
        assert!(!is_previewable_image_path("video.mp4"));
        assert!(!is_previewable_image_path("anim.gif"));
    }

    #[test]
    fn extracts_file_name_from_path() {
        assert_eq!(file_name_from_path("media_cache/images/abc.jpg"), "abc.jpg");
        assert_eq!(file_name_from_path(""), "midia");
    }

    #[test]
    fn decode_media_to_rgba_handles_jpeg_webp_and_mismatched_extension() {
        let dir = std::env::temp_dir().join(format!(
            "wa_rustlevin_decode_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let img = ::image::RgbaImage::from_pixel(160, 80, ::image::Rgba([20, 180, 120, 255]));
        let dyn_img = ::image::DynamicImage::ImageRgba8(img);

        let jpg_path = dir.join("sample.jpg");
        dyn_img
            .to_rgb8()
            .save_with_format(&jpg_path, ::image::ImageFormat::Jpeg)
            .unwrap();
        let (w, h, rgba) = decode_media_to_rgba(jpg_path.to_str().unwrap(), 480).unwrap();
        assert_eq!((w, h), (160, 80));
        assert_eq!(rgba.len(), (160 * 80 * 4) as usize);

        let (dw, dh, drgba) = decode_media_to_rgba(jpg_path.to_str().unwrap(), 80).unwrap();
        assert_eq!((dw, dh), (80, 40));
        assert_eq!(drgba.len(), (80 * 40 * 4) as usize);

        let mut webp_bytes = std::io::Cursor::new(Vec::new());
        dyn_img
            .write_to(&mut webp_bytes, ::image::ImageFormat::WebP)
            .unwrap();
        let webp_raw = webp_bytes.into_inner();

        let webp_path = dir.join("sample.webp");
        std::fs::write(&webp_path, &webp_raw).unwrap();
        let (ww, wh, wrgba) = decode_media_to_rgba(webp_path.to_str().unwrap(), 320).unwrap();
        assert_eq!((ww, wh), (160, 80));
        assert_eq!(wrgba.len(), (160 * 80 * 4) as usize);

        let mismatched_path = dir.join("actually_webp.jpg");
        std::fs::write(&mismatched_path, &webp_raw).unwrap();
        let (mw, mh, mrgba) =
            decode_media_to_rgba(mismatched_path.to_str().unwrap(), 320).unwrap();
        assert_eq!((mw, mh), (160, 80));
        assert_eq!(mrgba.len(), (160 * 80 * 4) as usize);

        let bad_path = dir.join("bad.jpg");
        std::fs::write(&bad_path, b"not an image").unwrap();
        assert!(decode_media_to_rgba(bad_path.to_str().unwrap(), 320).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn waveform_bars_resamples_and_falls_back_deterministically() {
        let fallback_a = waveform_bars_for_audio(None, "msg-123", 30);
        let fallback_b = waveform_bars_for_audio(None, "msg-123", 30);
        let fallback_c = waveform_bars_for_audio(None, "msg-456", 30);
        assert_eq!(fallback_a.len(), 30);
        assert_eq!(fallback_a, fallback_b);
        assert_ne!(fallback_a, fallback_c);
        assert!(fallback_a.iter().all(|&v| (12..=100).contains(&v)));

        let raw = vec![0u8, 25, 50, 75, 100];
        let resampled = waveform_bars_for_audio(Some(&raw), "msg-123", 5);
        assert_eq!(resampled, vec![12, 25, 50, 75, 100]);
        assert!(waveform_bars_for_audio(None, "msg-123", 0).is_empty());
    }

    #[test]
    fn document_badge_info_maps_extensions_and_fallback() {
        let pdf = document_badge_info("contrato.pdf");
        assert_eq!(pdf.label, "PDF");
        assert_eq!(pdf.color, Color::from_rgb(0.898, 0.282, 0.282));

        let zip = document_badge_info("backup.ZIP");
        assert_eq!(zip.label, "ZIP");
        assert_eq!(zip.color, Color::from_rgb(0.925, 0.659, 0.176));

        let docx = document_badge_info("relatorio.docx");
        assert_eq!(docx.label, "DOCX");
        assert_eq!(docx.color, Color::from_rgb(0.235, 0.565, 0.910));

        let csv = document_badge_info("dados.csv");
        assert_eq!(csv.label, "CSV");
        assert_eq!(csv.color, WA_GREEN);

        let txt = document_badge_info("notas.txt");
        assert_eq!(txt.label, "TXT");
        assert_eq!(txt.color, Color::from_rgb(0.420, 0.490, 0.565));

        let no_ext = document_badge_info("Makefile");
        assert_eq!(no_ext.label, "ARQ");
        assert_eq!(no_ext.color, Color::from_rgb(0.455, 0.482, 0.506));
    }

    #[test]
    fn edit_eligibility_respects_15_minute_window_and_type() {
        let now = 2_000_000i64;
        let base_msg = ChatMessage {
            id: "1".into(),
            chat_jid: "5511999998888@s.whatsapp.net".into(),
            sender: "me".into(),
            sender_name: "Você".into(),
            body: "olá".into(),
            timestamp: now - 300,
            from_me: true,
            status: MessageReceiptStatus::Sent,
            is_forwarded: false,
            is_deleted: false,
            is_edited: false,
            edited_at: None,
            quoted_id: None,
            quoted_sender: None,
            quoted_body: None,
            media: None,
            reactions: Vec::new(),
            is_starred: false,
            is_pinned: false,
            is_view_once: false,
            poll: None,
            contact_card: None,
            location: None,
        };
        assert!(can_edit_message(&base_msg, now));

        let boundary = ChatMessage {
            timestamp: now - 900,
            ..base_msg.clone()
        };
        assert!(can_edit_message(&boundary, now));

        let expired = ChatMessage {
            timestamp: now - 901,
            ..base_msg.clone()
        };
        assert!(!can_edit_message(&expired, now));

        let not_mine = ChatMessage {
            from_me: false,
            ..base_msg.clone()
        };
        assert!(!can_edit_message(&not_mine, now));

        let deleted = ChatMessage {
            is_deleted: true,
            ..base_msg.clone()
        };
        assert!(!can_edit_message(&deleted, now));

        let with_media = ChatMessage {
            media: Some(MessageMediaInfo {
                kind: ChatMediaKind::Image,
                mimetype: "image/jpeg".into(),
                width: None,
                height: None,
                duration_secs: None,
                file_length: None,
                is_animated: false,
                is_gif: false,
                thumb_path: None,
                local_path: None,
                download_state: MediaDownloadState::Ready,
                caption: None,
                file_name: None,
                waveform: None,
            }),
            ..base_msg
        };
        assert!(!can_edit_message(&with_media, now));
    }

    #[test]
    fn classifies_dropped_files_and_audio_speed_cycle() {
        assert_eq!(
            classify_dropped_file_kind("C:\\docs\\foto.png"),
            (SendPreviewKind::Image, false)
        );
        assert_eq!(
            classify_dropped_file_kind("C:\\docs\\clip.mov"),
            (SendPreviewKind::Video, false)
        );
        assert_eq!(
            classify_dropped_file_kind("C:\\docs\\anim.gif"),
            (SendPreviewKind::Video, true)
        );
        assert_eq!(
            classify_dropped_file_kind("C:\\docs\\relatorio.pdf"),
            (SendPreviewKind::Document, false)
        );
        assert_eq!(next_audio_speed(1.0), 1.5);
        assert_eq!(next_audio_speed(1.5), 2.0);
        assert_eq!(next_audio_speed(2.0), 1.0);
        assert_eq!(format_audio_speed_label(1.0), "1x");
        assert_eq!(format_audio_speed_label(1.5), "1.5x");
        assert_eq!(format_audio_speed_label(2.0), "2x");
    }

    #[test]
    fn sanitizes_quoted_sender_and_collapses_preview_whitespace() {
        assert_eq!(sanitize_quoted_sender(None), "Mensagem");
        assert_eq!(sanitize_quoted_sender(Some("   ")), "Mensagem");
        assert_eq!(
            sanitize_quoted_sender(Some("122857690505217@lid")),
            "Contato"
        );
        assert_eq!(
            sanitize_quoted_sender(Some("5511999998888@s.whatsapp.net")),
            "+55 11 99999-8888"
        );
        assert_eq!(sanitize_quoted_sender(Some("Kairo")), "Kairo");

        assert_eq!(
            collapse_preview_whitespace("  - bala\r\n-\n-\t fim  "),
            "- bala - - fim"
        );
        assert_eq!(collapse_preview_whitespace("\n\n  \t "), "");
    }

    #[test]
    fn collect_media_decode_targets_skips_audio_and_document_local_paths() {
        let base_media = MessageMediaInfo {
            kind: ChatMediaKind::Audio,
            mimetype: "audio/ogg".into(),
            width: None,
            height: None,
            duration_secs: Some(5),
            file_length: None,
            is_animated: false,
            is_gif: false,
            thumb_path: None,
            local_path: Some("media_cache/audio/a.ogg".into()),
            download_state: MediaDownloadState::Ready,
            caption: None,
            file_name: None,
            waveform: None,
        };
        let mut out = Vec::new();
        collect_media_decode_targets(&base_media, &mut out);
        assert!(out.is_empty());

        let doc_with_thumb = MessageMediaInfo {
            kind: ChatMediaKind::Document,
            mimetype: "application/pdf".into(),
            thumb_path: Some("media_cache/thumbs/d.jpg".into()),
            local_path: Some("media_cache/docs/d.pdf".into()),
            ..base_media.clone()
        };
        collect_media_decode_targets(&doc_with_thumb, &mut out);
        assert_eq!(out, vec![("media_cache/thumbs/d.jpg".to_string(), MAX_THUMB_DECODE_SIDE)]);

        out.clear();
        let img = MessageMediaInfo {
            kind: ChatMediaKind::Image,
            mimetype: "image/jpeg".into(),
            thumb_path: None,
            local_path: Some("media_cache/images/i.jpg".into()),
            ..base_media
        };
        collect_media_decode_targets(&img, &mut out);
        assert_eq!(out, vec![("media_cache/images/i.jpg".to_string(), MAX_INLINE_IMAGE_DECODE_SIDE)]);
    }

    #[test]
    fn extract_mention_query_handles_boundaries_and_whitespace() {
        assert_eq!(extract_mention_query("@jo"), Some((0, "jo".to_string())));
        assert_eq!(extract_mention_query("oi @Ana"), Some((3, "Ana".to_string())));
        assert_eq!(extract_mention_query("fala @"), Some((5, String::new())));
        assert_eq!(extract_mention_query("oi @Ana tudo"), None);
        assert_eq!(extract_mention_query("email@dominio.com"), None);
        assert_eq!(extract_mention_query("sem arroba"), None);

        let filtered = filter_mention_candidates(
            &[
                ("123@lid".to_string(), "Leak".to_string()),
                ("5511999@s.whatsapp.net".to_string(), "Ana Silva".to_string()),
                ("5511888@s.whatsapp.net".to_string(), "Bruno".to_string()),
            ],
            "an",
        );
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].1, "Ana Silva");
    }

    #[test]
    fn group_messages_groups_three_plain_images_within_60s() {
        let make_img = |id: &str, ts: i64, caption: Option<&str>| ChatMessage {
            id: id.to_string(),
            chat_jid: "g@g.us".to_string(),
            sender: "a@s.whatsapp.net".to_string(),
            sender_name: "Ana".to_string(),
            body: String::new(),
            timestamp: ts,
            from_me: false,
            status: MessageReceiptStatus::Delivered,
            is_forwarded: false,
            is_deleted: false,
            is_edited: false,
            edited_at: None,
            quoted_id: None,
            quoted_sender: None,
            quoted_body: None,
            media: Some(MessageMediaInfo {
                kind: ChatMediaKind::Image,
                mimetype: "image/jpeg".to_string(),
                width: Some(100),
                height: Some(100),
                duration_secs: None,
                file_length: Some(1000),
                is_animated: false,
                is_gif: false,
                thumb_path: None,
                local_path: None,
                download_state: MediaDownloadState::NotDownloaded,
                caption: caption.map(ToOwned::to_owned),
                file_name: None,
                waveform: None,
            }),
            reactions: Vec::new(),
            is_starred: false,
            is_pinned: false,
            is_view_once: false,
            poll: None,
            contact_card: None,
            location: None,
        };

        let m1 = make_img("1", 100, None);
        let m2 = make_img("2", 120, None);
        let m3 = make_img("3", 150, None);
        let m4 = make_img("4", 160, Some("com legenda"));
        let m5 = make_img("5", 300, None);
        let refs = vec![&m1, &m2, &m3, &m4, &m5];
        let grouped = group_messages_for_display(&refs);
        assert_eq!(grouped.len(), 3);
        assert!(matches!(&grouped[0], MessageDisplayItem::Album(v) if v.len() == 3));
        assert!(matches!(&grouped[1], MessageDisplayItem::Single(m) if m.id == "4"));
        assert!(matches!(&grouped[2], MessageDisplayItem::Single(m) if m.id == "5"));
    }

    #[test]
    fn quote_jump_offset_maps_newest_to_zero_and_oldest_to_one() {
        let make = |id: &str| ChatMessage {
            id: id.to_string(),
            chat_jid: "c@s.whatsapp.net".to_string(),
            sender: "a@s.whatsapp.net".to_string(),
            sender_name: "Ana".to_string(),
            body: id.to_string(),
            timestamp: 1,
            from_me: false,
            status: MessageReceiptStatus::Read,
            is_forwarded: false,
            is_deleted: false,
            is_edited: false,
            edited_at: None,
            quoted_id: None,
            quoted_sender: None,
            quoted_body: None,
            media: None,
            reactions: Vec::new(),
            is_starred: false,
            is_pinned: false,
            is_view_once: false,
            poll: None,
            contact_card: None,
            location: None,
        };
        let msgs = vec![make("a"), make("b"), make("c")];
        assert_eq!(compute_quote_jump_offset(&msgs, "c"), Some(0.0));
        assert_eq!(compute_quote_jump_offset(&msgs, "b"), Some(0.5));
        assert_eq!(compute_quote_jump_offset(&msgs, "a"), Some(1.0));
        assert_eq!(compute_quote_jump_offset(&msgs, "missing"), None);
    }

    #[test]
    fn filter_mention_candidates_allows_resolved_lid_jids_and_blocks_lid_names() {
        let participants = vec![
            ("12345@lid".to_string(), "Kairo".to_string()),
            ("67890@lid".to_string(), "67890@lid".to_string()),
            ("5511999990001@s.whatsapp.net".to_string(), "Carlos".to_string()),
            ("11111@lid".to_string(), "   ".to_string()),
        ];

        let all = filter_mention_candidates(&participants, "");
        assert_eq!(all.len(), 2);
        assert_eq!(all[0], ("12345@lid".to_string(), "Kairo".to_string()));
        assert_eq!(
            all[1],
            ("5511999990001@s.whatsapp.net".to_string(), "Carlos".to_string())
        );

        let k = filter_mention_candidates(&participants, "k");
        assert_eq!(k, vec![("12345@lid".to_string(), "Kairo".to_string())]);
    }

    #[test]
    fn scaled_font_size_clamps_and_scales_settings() {
        let settings = AppSettings::default();
        assert_eq!(scaled_font_size(14.0, settings.font_scale), 14.0);
        assert_eq!(scaled_font_size(14.0, 0.9), 13.0);
        assert_eq!(scaled_font_size(14.0, 1.15), 16.0);
        assert_eq!(scaled_font_size(14.0, 9.0), 18.0);
        assert_eq!(scaled_font_size(14.0, 0.1), 11.0);
    }

    #[test]
    fn preview_badge_label_maps_all_media_badges_in_portuguese() {
        assert_eq!(preview_badge_label(PreviewMediaBadge::Photo), "Foto");
        assert_eq!(preview_badge_label(PreviewMediaBadge::Video), "Vídeo");
        assert_eq!(preview_badge_label(PreviewMediaBadge::Sticker), "Figurinha");
        assert_eq!(preview_badge_label(PreviewMediaBadge::Audio), "Áudio");
        assert_eq!(preview_badge_label(PreviewMediaBadge::Document), "Documento");
        assert_eq!(preview_badge_label(PreviewMediaBadge::Poll), "Enquete");
        assert_eq!(
            preview_badge_label(PreviewMediaBadge::Location),
            "Localização"
        );
        assert_eq!(preview_badge_label(PreviewMediaBadge::Contact), "Contato");
    }

    #[test]
    fn rail_section_and_chat_filter_transitions_stay_consistent() {
        assert_eq!(section_for_chat_filter(ChatFilter::All), RailSection::Chats);
        assert_eq!(
            section_for_chat_filter(ChatFilter::Unread),
            RailSection::Chats
        );
        assert_eq!(
            section_for_chat_filter(ChatFilter::Groups),
            RailSection::Chats
        );
        assert_eq!(
            section_for_chat_filter(ChatFilter::Archived),
            RailSection::Archived
        );

        assert_eq!(
            filter_for_rail_section(RailSection::Archived, ChatFilter::All),
            ChatFilter::Archived
        );
        assert_eq!(
            filter_for_rail_section(RailSection::Chats, ChatFilter::Archived),
            ChatFilter::All
        );
        assert_eq!(
            filter_for_rail_section(RailSection::Chats, ChatFilter::Groups),
            ChatFilter::Groups
        );
        assert_eq!(
            filter_for_rail_section(RailSection::Calls, ChatFilter::Unread),
            ChatFilter::Unread
        );
        assert_eq!(
            filter_for_rail_section(RailSection::Status, ChatFilter::Favorites),
            ChatFilter::Favorites
        );
        assert_eq!(
            filter_for_rail_section(RailSection::Channels, ChatFilter::All),
            ChatFilter::All
        );
        assert_eq!(
            filter_for_rail_section(RailSection::Communities, ChatFilter::All),
            ChatFilter::All
        );
    }

    #[test]
    fn sanitize_group_sender_prefix_strips_invisible_and_blocks_lid() {
        assert_eq!(sanitize_group_sender_prefix(None), None);
        assert_eq!(sanitize_group_sender_prefix(Some("   ")), None);
        assert_eq!(
            sanitize_group_sender_prefix(Some("\u{200B}\u{200E}\u{FEFF}\u{3164}\u{2800}")),
            None
        );
        assert_eq!(
            sanitize_group_sender_prefix(Some("123456@lid")),
            None
        );
        assert_eq!(
            sanitize_group_sender_prefix(Some("\u{200E}João  Silva\u{200F}")),
            Some("João Silva".to_string())
        );
        assert_eq!(sanitize_group_sender_prefix(Some("🔥")), Some("🔥".to_string()));
    }

    #[test]
    fn format_subscriber_count_uses_pt_br_and_hides_zero() {
        assert_eq!(format_subscriber_count(0), "Canal");
        assert_eq!(format_subscriber_count(1), "1 seguidor");
        assert_eq!(format_subscriber_count(845), "845 seguidores");
        assert_eq!(format_subscriber_count(12_400), "12,4 mil seguidores");
        assert_eq!(format_subscriber_count(10_000), "10 mil seguidores");
        assert_eq!(format_subscriber_count(1_200_000), "1,2 mi seguidores");
        assert_eq!(format_subscriber_count(2_000_000), "2 mi seguidores");
    }

    #[test]
    fn select_active_animated_sticker_paths_caps_window_and_count() {
        let make_sticker = |idx: usize, animated: bool, deleted: bool| ChatMessage {
            id: format!("m{idx}"),
            chat_jid: "chat@s.whatsapp.net".to_string(),
            sender: "chat@s.whatsapp.net".to_string(),
            sender_name: "Ana".to_string(),
            body: String::new(),
            timestamp: idx as i64,
            from_me: false,
            status: MessageReceiptStatus::Sent,
            is_forwarded: false,
            is_deleted: deleted,
            is_edited: false,
            edited_at: None,
            quoted_id: None,
            quoted_sender: None,
            quoted_body: None,
            media: Some(MessageMediaInfo {
                kind: ChatMediaKind::Sticker,
                mimetype: "image/webp".to_string(),
                width: Some(512),
                height: Some(512),
                duration_secs: None,
                file_length: None,
                is_animated: animated,
                is_gif: false,
                thumb_path: None,
                local_path: Some(format!("stk_{idx}.webp")),
                download_state: MediaDownloadState::Ready,
                caption: None,
                file_name: None,
                waveform: None,
            }),
            reactions: Vec::new(),
            is_starred: false,
            is_pinned: false,
            is_view_once: false,
            poll: None,
            contact_card: None,
            location: None,
        };

        // Old animated stickers outside last 14 messages must be ignored.
        let mut msgs = vec![make_sticker(0, true, false)];
        for i in 1..=14 {
            msgs.push(make_sticker(i, false, false));
        }
        assert!(select_active_animated_sticker_paths(&msgs).is_empty());

        // Inside the last 14 messages, cap to at most 4 newest animated non-deleted stickers.
        let mut many = Vec::new();
        for i in 0..8 {
            many.push(make_sticker(i, true, false));
        }
        many.push(make_sticker(99, true, true)); // deleted must be skipped
        let selected = select_active_animated_sticker_paths(&many);
        assert_eq!(selected.len(), MAX_ACTIVE_ANIMATED_STICKERS);
        for expected in ["stk_7.webp", "stk_6.webp", "stk_5.webp", "stk_4.webp"] {
            assert!(selected.contains(expected), "missing {expected}");
        }
        assert!(!selected.contains("stk_99.webp"));
        assert!(!selected.contains("stk_3.webp"));
    }

    #[test]
    fn in_chat_search_matches_filters_case_insensitively_and_skips_deleted() {
        let mk = |id: &str, body: &str, sender: &str, deleted: bool| ChatMessage {
            id: id.to_string(),
            chat_jid: "c@s.whatsapp.net".to_string(),
            sender: "s@s.whatsapp.net".to_string(),
            sender_name: sender.to_string(),
            body: body.to_string(),
            timestamp: 100,
            from_me: false,
            status: MessageReceiptStatus::Sent,
            is_forwarded: false,
            is_deleted: deleted,
            is_edited: false,
            edited_at: None,
            quoted_id: None,
            quoted_sender: None,
            quoted_body: None,
            media: None,
            reactions: Vec::new(),
            is_starred: false,
            is_pinned: false,
            is_view_once: false,
            poll: None,
            contact_card: None,
            location: None,
        };
        let msgs = vec![
            mk("1", "Promoção de perfume hoje", "Loja", false),
            mk("2", "Nada aqui", "João", false),
            mk("3", "PERFUMES importados", "Loja", false),
            mk("4", "perfume apagado", "Loja", true),
        ];
        assert_eq!(in_chat_search_matches(&msgs, ""), Vec::<String>::new());
        assert_eq!(in_chat_search_matches(&msgs, "perfume"), vec!["1", "3"]);
        assert_eq!(in_chat_search_matches(&msgs, "joão"), vec!["2"]);
    }

    #[test]
    fn next_lightbox_zoom_cycles_1_to_1_5_to_2_to_1() {
        assert!((next_lightbox_zoom(1.0) - 1.5).abs() < 1e-4);
        assert!((next_lightbox_zoom(1.5) - 2.0).abs() < 1e-4);
        assert!((next_lightbox_zoom(2.0) - 1.0).abs() < 1e-4);
        assert!((zoom_out_lightbox(2.0) - 1.5).abs() < 1e-4);
        assert!((zoom_out_lightbox(1.5) - 1.0).abs() < 1e-4);
        assert!((zoom_out_lightbox(1.0) - 1.0).abs() < 1e-4);
    }
