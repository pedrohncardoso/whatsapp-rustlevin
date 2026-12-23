use std::path::Path;
use std::sync::{Arc, Mutex};

use whatsapp_rust::prelude::*;
use whatsapp_rust::wacore::types::message::EditAttribute;
use whatsapp_rust::waproto::whatsapp as wa;
use whatsapp_rust::{MessageId, NewsletterMediaType, NewsletterMessage};

use crate::media;
use crate::models::{CallOutcome, ChatMediaKind, MediaDownloadState, StatusMediaKind};
use crate::storage::AppStorage;

use super::calls_communities::*;
use super::channels::*;
use super::proto::*;
use super::status::*;
use super::write_batching::{StorageWriteOp, WriteBatcher};

    #[test]
    fn extract_direct_path_prefers_explicit_then_url_path() {
        assert_eq!(
            extract_direct_path(Some("/v/t62/abc"), Some("https://mmg.whatsapp.net/other")),
            Some("/v/t62/abc".to_string())
        );
        assert_eq!(
            extract_direct_path(None, Some("https://mmg.whatsapp.net/v/t62/xyz?token=1")),
            Some("/v/t62/xyz?token=1".to_string())
        );
        assert_eq!(extract_direct_path(Some(""), Some("")), None);
    }

    #[test]
    fn extract_media_from_proto_covers_image_sticker_lottie_video_ptv() {
        let key32 = vec![1u8; 32];
        let sha32 = vec![2u8; 32];
        let enc32 = vec![3u8; 32];

        // Image
        let mut img = wa::message::ImageMessage::default();
        img.url = Some("https://mmg.whatsapp.net/v/t62/img".into());
        img.mimetype = Some("image/jpeg".into());
        img.media_key = Some(key32.clone());
        img.file_sha256 = Some(sha32.clone());
        img.file_enc_sha256 = Some(enc32.clone());
        img.file_length = Some(1234);
        img.width = Some(800);
        img.height = Some(600);
        img.caption = Some("legenda".into());
        let mut msg = wa::Message::default();
        msg.image_message = MessageField::some(img);
        let rec = extract_media_from_proto("c@s.whatsapp.net", "m1", &msg).unwrap();
        assert_eq!(rec.kind, ChatMediaKind::Image);
        assert_eq!(rec.direct_path.as_deref(), Some("/v/t62/img"));
        assert_eq!(rec.caption.as_deref(), Some("legenda"));
        assert_eq!(rec.width, Some(800));
        assert_eq!(rec.height, Some(600));
        assert_eq!(
            stored_media_to_info(&rec).download_state,
            MediaDownloadState::NotDownloaded
        );

        // Sticker
        let mut stk = wa::message::StickerMessage::default();
        stk.direct_path = Some("/v/t62/stk".into());
        stk.is_animated = Some(false);
        let mut msg = wa::Message::default();
        msg.sticker_message = MessageField::some(stk.clone());
        let rec = extract_media_from_proto("c@s.whatsapp.net", "m2", &msg).unwrap();
        assert_eq!(rec.kind, ChatMediaKind::Sticker);
        assert!(!rec.is_animated);
        assert_eq!(
            stored_media_to_info(&rec).download_state,
            MediaDownloadState::NeedsPhoneSync
        );

        // Lottie sticker wrapping sticker_message
        let mut inner = wa::Message::default();
        inner.sticker_message = MessageField::some(stk);
        let mut lottie = wa::message::FutureProofMessage::default();
        lottie.message = MessageField::some(inner);
        let mut msg = wa::Message::default();
        msg.lottie_sticker_message = MessageField::some(lottie);
        let rec = extract_media_from_proto("c@s.whatsapp.net", "m3", &msg).unwrap();
        assert_eq!(rec.kind, ChatMediaKind::Sticker);
        assert!(rec.is_animated);

        // Video
        let mut vid = wa::message::VideoMessage::default();
        vid.direct_path = Some("/v/t62/vid".into());
        vid.seconds = Some(15);
        vid.gif_playback = Some(true);
        vid.caption = Some("clip".into());
        let mut msg = wa::Message::default();
        msg.video_message = MessageField::some(vid.clone());
        let rec = extract_media_from_proto("c@s.whatsapp.net", "m4", &msg).unwrap();
        assert_eq!(rec.kind, ChatMediaKind::Video);
        assert_eq!(rec.duration_secs, Some(15));
        assert!(rec.is_gif);
        assert_eq!(rec.caption.as_deref(), Some("clip"));

        // PTV
        let mut msg = wa::Message::default();
        msg.ptv_message = MessageField::some(vid);
        let rec = extract_media_from_proto("c@s.whatsapp.net", "m5", &msg).unwrap();
        assert_eq!(rec.kind, ChatMediaKind::Video);
        assert_eq!(rec.duration_secs, Some(15));

        // Non-media
        let msg = wa::Message::text("olá");
        assert!(extract_media_from_proto("c@s.whatsapp.net", "m6", &msg).is_none());
    }

    #[test]
    fn media_body_label_matches_portuguese_prefixes() {
        assert_eq!(media_body_label(ChatMediaKind::Image, None), "[Imagem]");
        assert_eq!(
            media_body_label(ChatMediaKind::Image, Some("oi")),
            "[Imagem] oi"
        );
        assert_eq!(media_body_label(ChatMediaKind::Sticker, None), "[Figurinha]");
        assert_eq!(
            media_body_label(ChatMediaKind::Video, Some("  ")),
            "[Vídeo]"
        );
        assert_eq!(
            media_body_label(ChatMediaKind::Video, Some("gol")),
            "[Vídeo] gol"
        );
        assert_eq!(media_body_label(ChatMediaKind::Audio, None), "[Áudio]");
        assert_eq!(
            media_body_label(ChatMediaKind::Document, Some("contrato")),
            "[Documento] contrato"
        );
        assert_eq!(
            media_body_label(ChatMediaKind::Document, None),
            "[Documento]"
        );
    }

    #[test]
    fn extract_media_from_proto_covers_audio_and_document() {
        let key32 = vec![10u8; 32];
        let sha32 = vec![20u8; 32];
        let enc32 = vec![30u8; 32];
        let wave = vec![5u8, 40, 80, 100, 20];

        // Audio
        let mut aud = wa::message::AudioMessage::default();
        aud.direct_path = Some("/v/t62/aud".into());
        aud.mimetype = Some("audio/ogg; codecs=opus".into());
        aud.media_key = Some(key32.clone());
        aud.file_sha256 = Some(sha32.clone());
        aud.file_enc_sha256 = Some(enc32.clone());
        aud.file_length = Some(9876);
        aud.seconds = Some(17);
        aud.waveform = Some(wave.clone());
        let mut msg = wa::Message::default();
        msg.audio_message = MessageField::some(aud);
        let rec = extract_media_from_proto("c@s.whatsapp.net", "ma1", &msg).unwrap();
        assert_eq!(rec.kind, ChatMediaKind::Audio);
        assert_eq!(rec.mimetype, "audio/ogg; codecs=opus");
        assert_eq!(rec.duration_secs, Some(17));
        assert_eq!(rec.file_length, Some(9876));
        assert_eq!(rec.waveform.as_deref(), Some(wave.as_slice()));
        let info = stored_media_to_info(&rec);
        assert_eq!(info.download_state, MediaDownloadState::NotDownloaded);
        assert_eq!(info.waveform.as_deref(), Some(wave.as_slice()));

        // Document (wrapped in document_with_caption_message)
        let mut doc = wa::message::DocumentMessage::default();
        doc.url = Some("https://mmg.whatsapp.net/v/t62/doc".into());
        doc.mimetype = Some("application/pdf".into());
        doc.file_name = Some("contrato_final.pdf".into());
        doc.caption = Some("Segue o PDF".into());
        doc.media_key = Some(key32);
        doc.file_sha256 = Some(sha32);
        doc.file_enc_sha256 = Some(enc32);
        doc.file_length = Some(54321);
        let mut inner = wa::Message::default();
        inner.document_message = MessageField::some(doc);
        let mut wrapper = wa::message::FutureProofMessage::default();
        wrapper.message = MessageField::some(inner);
        let mut msg = wa::Message::default();
        msg.document_with_caption_message = MessageField::some(wrapper);
        let rec = extract_media_from_proto("c@s.whatsapp.net", "md1", &msg).unwrap();
        assert_eq!(rec.kind, ChatMediaKind::Document);
        assert_eq!(rec.direct_path.as_deref(), Some("/v/t62/doc"));
        assert_eq!(rec.mimetype, "application/pdf");
        assert_eq!(rec.file_name.as_deref(), Some("contrato_final.pdf"));
        assert_eq!(rec.caption.as_deref(), Some("Segue o PDF"));
        assert_eq!(rec.file_length, Some(54321));
        assert_eq!(
            media_body_label_for_rec(&rec),
            "[Documento] Segue o PDF"
        );
        let info = stored_media_to_info(&rec);
        assert_eq!(info.file_name.as_deref(), Some("contrato_final.pdf"));
        assert_eq!(info.download_state, MediaDownloadState::NotDownloaded);
    }

    #[test]
    fn extract_reaction_and_edit_info() {
        // Reaction set
        let mut rkey = wa::MessageKey::default();
        rkey.id = Some("TARGET_1".into());
        let mut rx = wa::message::ReactionMessage::default();
        rx.key = MessageField::some(rkey.clone());
        rx.text = Some("👍".into());
        rx.sender_timestamp_ms = Some(1_700_000_123_000);
        let mut msg = wa::Message::default();
        msg.reaction_message = MessageField::some(rx);
        assert_eq!(
            extract_reaction_info(&msg),
            Some(("TARGET_1".to_string(), "👍".to_string(), Some(1_700_000_123_000)))
        );

        // Reaction removal (empty emoji)
        let mut rx_rm = wa::message::ReactionMessage::default();
        rx_rm.key = MessageField::some(rkey.clone());
        rx_rm.text = Some("".into());
        let mut msg_rm = wa::Message::default();
        msg_rm.reaction_message = MessageField::some(rx_rm);
        assert_eq!(
            extract_reaction_info(&msg_rm),
            Some(("TARGET_1".to_string(), String::new(), None))
        );

        // Enc reaction detected safely
        let mut enc_rx = wa::message::EncReactionMessage::default();
        enc_rx.target_message_key = MessageField::some(rkey.clone());
        let mut msg_enc = wa::Message::default();
        msg_enc.enc_reaction_message = MessageField::some(enc_rx);
        assert!(is_enc_reaction_message(&msg_enc));
        assert!(extract_reaction_info(&msg_enc).is_none());

        // Message edit
        let mut edited = wa::Message::default();
        edited.conversation = Some("texto editado".into());
        let mut pm = wa::message::ProtocolMessage::default();
        pm.r#type = Some(wa::message::protocol_message::Type::MESSAGE_EDIT);
        pm.key = MessageField::some(rkey);
        pm.edited_message = MessageField::some(edited);
        pm.timestamp_ms = Some(1_700_000_500_000);
        let mut msg_edit = wa::Message::default();
        msg_edit.protocol_message = MessageField::some(pm);
        assert_eq!(
            extract_edit_info(&msg_edit),
            Some((
                "TARGET_1".to_string(),
                "texto editado".to_string(),
                Some(1_700_000_500_000)
            ))
        );

        // Revoke is NOT an edit
        let mut revoke_pm = wa::message::ProtocolMessage::default();
        revoke_pm.r#type = Some(wa::message::protocol_message::Type::REVOKE);
        let mut msg_revoke = wa::Message::default();
        msg_revoke.protocol_message = MessageField::some(revoke_pm);
        assert!(extract_edit_info(&msg_revoke).is_none());
    }

    #[test]
    fn sanitize_and_target_document_path_stay_safe() {
        let p = target_document_path("MSG/1", "application/pdf", Some("../../evil/relatório:2026.pdf"));
        assert!(p.starts_with(Path::new(media::MEDIA_CACHE_DIR).join("docs")));
        let fname = p.file_name().unwrap().to_string_lossy();
        assert!(fname.contains("relatório_2026.pdf"));
        assert!(!fname.contains(".."));
    }

    #[test]
    fn parse_vcard_phone_and_contact_card() {
        let vcard_waid = "BEGIN:VCARD\nVERSION:3.0\nFN:Maria Silva\nTEL;type=CELL;waid=5511998887777:+55 11 99888-7777\nEND:VCARD";
        assert_eq!(parse_vcard_phone(vcard_waid).as_deref(), Some("5511998887777"));

        let vcard_plain = "BEGIN:VCARD\r\nVERSION:3.0\r\nitem1.TEL:+55 (21) 91234-5678\r\nEND:VCARD";
        assert_eq!(parse_vcard_phone(vcard_plain).as_deref(), Some("5521912345678"));

        assert_eq!(parse_vcard_phone("BEGIN:VCARD\nFN:Sem Tel\nEND:VCARD"), None);

        let mut c = wa::message::ContactMessage::default();
        c.display_name = Some("Maria Silva".into());
        c.vcard = Some(vcard_waid.into());
        let mut msg = wa::Message::default();
        msg.contact_message = MessageField::some(c);
        let card = extract_contact_card(&msg).unwrap();
        assert_eq!(card.display_name, "Maria Silva");
        assert_eq!(card.phone.as_deref(), Some("5511998887777"));
        assert_eq!(extract_message_body(&msg).as_deref(), Some("[Contato] Maria Silva"));
    }

    #[test]
    fn extract_poll_creation_supports_v1_v2_v3() {
        let make_poll = |name: &str, opts: &[&str], sel: u32| {
            let mut p = wa::message::PollCreationMessage::default();
            p.name = Some(name.into());
            p.selectable_options_count = Some(sel);
            p.options = opts
                .iter()
                .map(|o| {
                    let mut opt = wa::message::poll_creation_message::Option::default();
                    opt.option_name = Some((*o).into());
                    opt
                })
                .collect();
            p
        };

        let mut v1 = wa::Message::default();
        v1.poll_creation_message = MessageField::some(make_poll("Almoço?", &["Pizza", "Sushi"], 2));
        assert_eq!(
            extract_poll_creation(&v1),
            Some((
                "Almoço?".to_string(),
                2,
                vec!["Pizza".to_string(), "Sushi".to_string()]
            ))
        );
        assert_eq!(extract_message_body(&v1).as_deref(), Some("[Enquete] Almoço?"));

        let mut v2 = wa::Message::default();
        v2.poll_creation_message_v2 = MessageField::some(make_poll("Dia?", &["Seg", "Ter"], 1));
        assert_eq!(
            extract_poll_creation(&v2),
            Some(("Dia?".to_string(), 1, vec!["Seg".to_string(), "Ter".to_string()]))
        );

        let mut v3 = wa::Message::default();
        v3.poll_creation_message_v3 =
            MessageField::some(make_poll("Horário?", &["10h", "14h", "18h"], 1));
        assert_eq!(
            extract_poll_creation(&v3),
            Some((
                "Horário?".to_string(),
                1,
                vec!["10h".to_string(), "14h".to_string(), "18h".to_string()]
            ))
        );
        assert_eq!(extract_message_body(&v3).as_deref(), Some("[Enquete] Horário?"));
    }

    #[test]
    fn extract_location_and_view_once_detection() {
        let mut loc = wa::message::LocationMessage::default();
        loc.degrees_latitude = Some(-23.55052);
        loc.degrees_longitude = Some(-46.633308);
        loc.name = Some("Praça da Sé".into());
        loc.address = Some("São Paulo, SP".into());
        let mut msg = wa::Message::default();
        msg.location_message = MessageField::some(loc);
        let parsed = extract_location(&msg).unwrap();
        assert!((parsed.latitude - (-23.55052)).abs() < 1e-6);
        assert!((parsed.longitude - (-46.633308)).abs() < 1e-6);
        assert_eq!(parsed.name.as_deref(), Some("Praça da Sé"));
        assert_eq!(parsed.address.as_deref(), Some("São Paulo, SP"));
        assert_eq!(extract_message_body(&msg).as_deref(), Some("[Localização] Praça da Sé"));

        // Plain message is not view-once
        assert!(!is_view_once_message(&msg));

        // view_once_message wrapper
        let mut inner = wa::Message::default();
        inner.image_message = MessageField::some(wa::message::ImageMessage::default());
        let mut vo1 = wa::message::FutureProofMessage::default();
        vo1.message = MessageField::some(inner.clone());
        let mut m1 = wa::Message::default();
        m1.view_once_message = MessageField::some(vo1);
        assert!(is_view_once_message(&m1));

        // view_once_message_v2 wrapper
        let mut vo2 = wa::message::FutureProofMessage::default();
        vo2.message = MessageField::some(inner.clone());
        let mut m2 = wa::Message::default();
        m2.view_once_message_v2 = MessageField::some(vo2);
        assert!(is_view_once_message(&m2));

        // view_once_message_v2_extension wrapper
        let mut vo2e = wa::message::FutureProofMessage::default();
        vo2e.message = MessageField::some(inner);
        let mut m3 = wa::Message::default();
        m3.view_once_message_v2_extension = MessageField::some(vo2e);
        assert!(is_view_once_message(&m3));

        // Flag on inner ImageMessage
        let mut img = wa::message::ImageMessage::default();
        img.view_once = Some(true);
        let mut m4 = wa::Message::default();
        m4.image_message = MessageField::some(img);
        assert!(is_view_once_message(&m4));
    }

    #[test]
    fn call_result_maps_to_expected_call_outcome() {
        use wa::call_log_record::CallResult;
        assert_eq!(
            map_call_result_to_outcome(Some(CallResult::CONNECTED)),
            CallOutcome::Connected
        );
        assert_eq!(
            map_call_result_to_outcome(Some(CallResult::ACCEPTEDELSEWHERE)),
            CallOutcome::Connected
        );
        assert_eq!(
            map_call_result_to_outcome(Some(CallResult::ONGOING)),
            CallOutcome::Connected
        );
        assert_eq!(
            map_call_result_to_outcome(Some(CallResult::REJECTED)),
            CallOutcome::Rejected
        );
        assert_eq!(
            map_call_result_to_outcome(Some(CallResult::CANCELLED)),
            CallOutcome::Cancelled
        );
        assert_eq!(
            map_call_result_to_outcome(Some(CallResult::MISSED)),
            CallOutcome::Missed
        );
        assert_eq!(
            map_call_result_to_outcome(Some(CallResult::ABANDONED)),
            CallOutcome::Missed
        );
        assert_eq!(
            map_call_result_to_outcome(Some(CallResult::UNAVAILABLE)),
            CallOutcome::Unavailable
        );
        assert_eq!(
            map_call_result_to_outcome(Some(CallResult::FAILED)),
            CallOutcome::Unavailable
        );
        assert_eq!(map_call_result_to_outcome(None), CallOutcome::Unavailable);
    }

    #[test]
    fn parse_call_log_record_resolves_peer_and_direction() {
        let my_jids = vec![
            "5511999990000@s.whatsapp.net".to_string(),
            "111222333@lid".to_string(),
        ];

        // Incoming DM call
        let mut inc = wa::CallLogRecord::default();
        inc.call_id = Some("c1".into());
        inc.call_creator_jid = Some("5511888881111@s.whatsapp.net".into());
        inc.is_video = Some(true);
        inc.call_result = Some(wa::call_log_record::CallResult::MISSED);
        inc.start_time = Some(1_700_000_100);
        inc.duration = Some(0);
        let parsed = parse_call_log_record(&inc, None, None, None, &my_jids).unwrap();
        assert_eq!(parsed.call_id, "c1");
        assert_eq!(parsed.peer_jid, "5511888881111@s.whatsapp.net");
        assert!(!parsed.from_me);
        assert!(!parsed.is_group);
        assert!(parsed.is_video);
        assert_eq!(parsed.outcome, CallOutcome::Missed);

        // Outgoing DM call picks first non-own participant
        let mut out = wa::CallLogRecord::default();
        out.call_id = Some("c2".into());
        out.call_creator_jid = Some("111222333@lid".into());
        out.call_result = Some(wa::call_log_record::CallResult::CONNECTED);
        out.start_time = Some(1_700_000_200);
        out.duration = Some(42);
        let mut p_me = wa::call_log_record::ParticipantInfo::default();
        p_me.user_jid = Some("5511999990000@s.whatsapp.net".into());
        let mut p_peer = wa::call_log_record::ParticipantInfo::default();
        p_peer.user_jid = Some("5521777772222:1@s.whatsapp.net".into());
        out.participants = vec![p_me, p_peer];
        let parsed_out = parse_call_log_record(&out, None, None, None, &my_jids).unwrap();
        assert!(parsed_out.from_me);
        assert_eq!(parsed_out.peer_jid, "5521777772222@s.whatsapp.net");
        assert_eq!(parsed_out.duration_secs, 42);
        assert_eq!(parsed_out.outcome, CallOutcome::Connected);

        // Group call uses group_jid
        let mut grp = wa::CallLogRecord::default();
        grp.group_jid = Some("120363000000@g.us".into());
        grp.call_result = Some(wa::call_log_record::CallResult::CANCELLED);
        let parsed_grp =
            parse_call_log_record(&grp, Some("c3"), Some("5511999990000@s.whatsapp.net"), Some(true), &my_jids)
                .unwrap();
        assert!(parsed_grp.is_group);
        assert_eq!(parsed_grp.peer_jid, "120363000000@g.us");
        assert_eq!(parsed_grp.outcome, CallOutcome::Cancelled);
    }

    #[test]
    fn extract_status_text_image_video_and_skips_noise() {
        // Text status with bg_argb
        let mut ext = wa::message::ExtendedTextMessage::default();
        ext.text = Some("  Bom dia!  ".into());
        ext.background_argb = Some(0xFF1E_6E4F);
        let mut text_msg = wa::Message::default();
        text_msg.extended_text_message = MessageField::some(ext);
        let st_text = extract_status_from_proto(
            "st1",
            "5511888881111:2@s.whatsapp.net",
            false,
            1_700_000_000,
            &text_msg,
            None,
            false,
        )
        .unwrap();
        assert_eq!(st_text.kind, StatusMediaKind::Text);
        assert_eq!(st_text.body, "Bom dia!");
        assert_eq!(st_text.bg_argb, Some(0xFF1E_6E4F));
        assert_eq!(st_text.sender_jid, "5511888881111@s.whatsapp.net");

        // Image status with caption & crypto
        let mut img = wa::message::ImageMessage::default();
        img.caption = Some("Olha essa foto".into());
        img.mimetype = Some("image/jpeg".into());
        img.direct_path = Some("/v/t62/img".into());
        img.media_key = Some(vec![7u8; 32]);
        img.file_sha256 = Some(vec![8u8; 32]);
        img.file_enc_sha256 = Some(vec![9u8; 32]);
        img.file_length = Some(1234);
        let mut img_msg = wa::Message::default();
        img_msg.image_message = MessageField::some(img);
        let st_img = extract_status_from_proto(
            "st2",
            "5511888881111@s.whatsapp.net",
            false,
            1_700_000_010,
            &img_msg,
            None,
            false,
        )
        .unwrap();
        assert_eq!(st_img.kind, StatusMediaKind::Image);
        assert_eq!(st_img.body, "Olha essa foto");
        assert_eq!(st_img.direct_path.as_deref(), Some("/v/t62/img"));
        assert_eq!(st_img.media_key.as_deref(), Some(&[7u8; 32][..]));

        // Video status
        let mut vid = wa::message::VideoMessage::default();
        vid.caption = Some("Clipe curto".into());
        vid.mimetype = Some("video/mp4".into());
        vid.direct_path = Some("/v/t62/vid".into());
        let mut vid_msg = wa::Message::default();
        vid_msg.video_message = MessageField::some(vid);
        let st_vid = extract_status_from_proto(
            "st3",
            "5511888881111@s.whatsapp.net",
            false,
            1_700_000_020,
            &vid_msg,
            None,
            false,
        )
        .unwrap();
        assert_eq!(st_vid.kind, StatusMediaKind::Video);
        assert_eq!(st_vid.body, "Clipe curto");
        assert_eq!(st_vid.mimetype.as_deref(), Some("video/mp4"));

        // Skip revoke
        let mut rev_proto = wa::message::ProtocolMessage::default();
        rev_proto.r#type = Some(wa::message::protocol_message::Type::REVOKE);
        let mut rev_key = wa::MessageKey::default();
        rev_key.id = Some("st1".into());
        rev_proto.key = MessageField::some(rev_key);
        let mut rev_msg = wa::Message::default();
        rev_msg.protocol_message = MessageField::some(rev_proto);
        assert!(
            extract_status_from_proto("st4", "5511888881111@s.whatsapp.net", false, 1, &rev_msg, None, false)
                .is_none()
        );

        // Skip reaction
        let mut rx = wa::message::ReactionMessage::default();
        let mut rx_key = wa::MessageKey::default();
        rx_key.id = Some("st1".into());
        rx.key = MessageField::some(rx_key);
        rx.text = Some("🔥".into());
        let mut rx_msg = wa::Message::default();
        rx_msg.reaction_message = MessageField::some(rx);
        assert!(
            extract_status_from_proto("st5", "5511888881111@s.whatsapp.net", false, 1, &rx_msg, None, false)
                .is_none()
        );

        // Skip empty
        let empty = wa::Message::default();
        assert!(
            extract_status_from_proto("st6", "5511888881111@s.whatsapp.net", false, 1, &empty, None, false)
                .is_none()
        );
    }

    #[test]
    fn parse_newsletter_post_extracts_hd_media_metadata() {
        let sha_img = vec![11u8; 32];
        let mut img = wa::message::ImageMessage::default();
        img.caption = Some("Foto HD".into());
        img.direct_path = Some("/v/t62/ch_img".into());
        img.file_sha256 = Some(sha_img.clone());
        img.file_length = Some(245_760);
        img.mimetype = Some("image/jpeg".into());
        let mut img_proto = wa::Message::default();
        img_proto.image_message = MessageField::some(img);
        let nl_img = NewsletterMessage::builder()
            .message_id(MessageId::new("NL_IMG_1").unwrap())
            .server_id(101)
            .timestamp(1_700_000_100)
            .message_type(whatsapp_rust::NewsletterMessageType::Media)
            .edit(EditAttribute::Empty)
            .is_sender(false)
            .is_wamo_sub(false)
            .message(img_proto)
            .media_type(NewsletterMediaType::Image)
            .build();
        let parsed_img = parse_newsletter_post("120363000@newsletter", &nl_img).unwrap();
        assert_eq!(parsed_img.media_kind, Some(ChatMediaKind::Image));
        assert_eq!(parsed_img.direct_path.as_deref(), Some("/v/t62/ch_img"));
        assert_eq!(parsed_img.file_sha256.as_deref(), Some(sha_img.as_slice()));
        assert_eq!(parsed_img.file_length, Some(245_760));
        assert_eq!(parsed_img.mimetype.as_deref(), Some("image/jpeg"));

        // Video using url fallback (relative path preserved)
        let sha_vid = vec![22u8; 32];
        let mut vid = wa::message::VideoMessage::default();
        vid.caption = Some("Vídeo canal".into());
        vid.url = Some("https://mmg.whatsapp.net/v/t62/ch_vid?ccb=11-4".into());
        vid.file_sha256 = Some(sha_vid.clone());
        vid.file_length = Some(1_048_576);
        vid.mimetype = Some("video/mp4".into());
        let mut vid_proto = wa::Message::default();
        vid_proto.video_message = MessageField::some(vid);
        let nl_vid = NewsletterMessage::builder()
            .message_id(MessageId::new("NL_VID_1").unwrap())
            .server_id(102)
            .timestamp(1_700_000_200)
            .message_type(whatsapp_rust::NewsletterMessageType::Media)
            .edit(EditAttribute::Empty)
            .is_sender(false)
            .is_wamo_sub(false)
            .message(vid_proto)
            .media_type(NewsletterMediaType::Video)
            .build();
        let parsed_vid = parse_newsletter_post("120363000@newsletter", &nl_vid).unwrap();
        assert_eq!(parsed_vid.media_kind, Some(ChatMediaKind::Video));
        assert_eq!(
            parsed_vid.direct_path.as_deref(),
            Some("/v/t62/ch_vid?ccb=11-4")
        );
        assert_eq!(parsed_vid.file_sha256.as_deref(), Some(sha_vid.as_slice()));
        assert_eq!(parsed_vid.file_length, Some(1_048_576));
        assert_eq!(parsed_vid.mimetype.as_deref(), Some("video/mp4"));

        // Document
        let sha_doc = vec![33u8; 32];
        let mut doc = wa::message::DocumentMessage::default();
        doc.direct_path = Some("/v/t62/ch_doc".into());
        doc.file_sha256 = Some(sha_doc.clone());
        doc.file_length = Some(99_000);
        doc.mimetype = Some("application/pdf".into());
        let mut doc_proto = wa::Message::default();
        doc_proto.document_message = MessageField::some(doc);
        let nl_doc = NewsletterMessage::builder()
            .message_id(MessageId::new("NL_DOC_1").unwrap())
            .server_id(103)
            .timestamp(1_700_000_300)
            .message_type(whatsapp_rust::NewsletterMessageType::Media)
            .edit(EditAttribute::Empty)
            .is_sender(false)
            .is_wamo_sub(false)
            .message(doc_proto)
            .media_type(NewsletterMediaType::Document)
            .build();
        let parsed_doc = parse_newsletter_post("120363000@newsletter", &nl_doc).unwrap();
        assert_eq!(parsed_doc.media_kind, Some(ChatMediaKind::Document));
        assert_eq!(parsed_doc.direct_path.as_deref(), Some("/v/t62/ch_doc"));
        assert_eq!(parsed_doc.file_sha256.as_deref(), Some(sha_doc.as_slice()));
        assert_eq!(parsed_doc.file_length, Some(99_000));
        assert_eq!(parsed_doc.mimetype.as_deref(), Some("application/pdf"));
    }

    #[test]
    fn toggle_channel_reaction_counts_updates_cleanly() {
        let base = vec![("👍".to_string(), 3), ("❤️".to_string(), 1)];

        // Add new reaction
        let added = toggle_channel_reaction_counts(&base, None, Some("🔥"));
        assert_eq!(
            added,
            vec![
                ("👍".to_string(), 3),
                ("❤️".to_string(), 1),
                ("🔥".to_string(), 1)
            ]
        );

        // Switch reaction from count 1 -> removes old entry, increments existing
        let switched = toggle_channel_reaction_counts(&base, Some("❤️"), Some("👍"));
        assert_eq!(switched, vec![("👍".to_string(), 4)]);

        // Remove reaction with count > 1
        let dec = toggle_channel_reaction_counts(&base, Some("👍"), None);
        assert_eq!(dec, vec![("👍".to_string(), 2), ("❤️".to_string(), 1)]);

        // No-op when same emoji
        let same = toggle_channel_reaction_counts(&base, Some("👍"), Some("👍"));
        assert_eq!(same, base);

        // Remove missing reaction is safe
        let missing = toggle_channel_reaction_counts(&base, Some("😂"), None);
        assert_eq!(missing, base);
    }

    #[tokio::test]
    async fn write_batcher_coalesces_avatar_and_media_ops_in_single_batch() {
        let storage = Arc::new(Mutex::new(AppStorage::open_in_memory().unwrap()));
        {
            let store = storage.lock().unwrap();
            let _ = store.upsert_message_media(&crate::storage::StoredMediaRecord {
                chat_jid: "123@s.whatsapp.net".to_string(),
                message_id: "m1".to_string(),
                kind: ChatMediaKind::Image,
                mimetype: "image/jpeg".to_string(),
                direct_path: None,
                media_key: None,
                file_sha256: None,
                file_enc_sha256: None,
                file_length: Some(100),
                width: Some(10),
                height: Some(10),
                duration_secs: None,
                is_animated: false,
                is_gif: false,
                caption: None,
                thumb_path: None,
                local_path: None,
                download_error: None,
                file_name: None,
                waveform: None,
            });
        }

        let batcher = WriteBatcher::spawn(storage.clone());
        batcher.enqueue(StorageWriteOp::AvatarNotFound {
            jid: "alice@s.whatsapp.net".to_string(),
            checked_at: 100,
        });
        batcher.enqueue(StorageWriteOp::AvatarFound {
            jid: "alice@s.whatsapp.net".to_string(),
            pic_id: "pic1".to_string(),
            avatar_path: "avatars_cache/alice.png".to_string(),
            checked_at: 101,
        });
        batcher.enqueue(StorageWriteOp::AvatarTouchChecked {
            jid: "alice@s.whatsapp.net".to_string(),
            checked_at: 102,
        });
        batcher.enqueue(StorageWriteOp::MediaError {
            chat_jid: "123@s.whatsapp.net".to_string(),
            message_id: "m1".to_string(),
            error: "falha temporaria".to_string(),
        });
        batcher.enqueue(StorageWriteOp::MediaLocalPath {
            chat_jid: "123@s.whatsapp.net".to_string(),
            message_id: "m1".to_string(),
            local_path: "media_cache/images/m1.jpg".to_string(),
            thumb_path: None,
        });
        batcher.enqueue(StorageWriteOp::MediaLocalPath {
            chat_jid: "123@s.whatsapp.net".to_string(),
            message_id: "m1".to_string(),
            local_path: "media_cache/images/m1.jpg".to_string(),
            thumb_path: Some("media_cache/thumbs/m1.jpg".to_string()),
        });
        batcher.flush().await;

        assert_eq!(batcher.stats(), (1, 2));

        let store = storage.lock().unwrap();
        let av = store
            .get_avatar_cache("alice@s.whatsapp.net")
            .unwrap()
            .unwrap();
        assert_eq!(av.checked_at, 102);
        assert_eq!(av.picture_id.as_deref(), Some("pic1"));
        assert_eq!(av.file_path.as_deref(), Some("avatars_cache/alice.png"));
        assert!(!av.not_found);

        let media = store
            .get_message_media_crypto("123@s.whatsapp.net", "m1")
            .unwrap()
            .unwrap();
        assert_eq!(media.local_path.as_deref(), Some("media_cache/images/m1.jpg"));
        assert_eq!(media.thumb_path.as_deref(), Some("media_cache/thumbs/m1.jpg"));
    }

    #[tokio::test]
    async fn write_batcher_persists_status_and_channel_updates_on_flush() {
        let storage = Arc::new(Mutex::new(AppStorage::open_in_memory().unwrap()));
        let now = chrono::Utc::now().timestamp();
        {
            let store = storage.lock().unwrap();
            store
                .upsert_status_update(&crate::storage::StoredStatusRecord {
                    id: "st1".to_string(),
                    sender_jid: "bob@s.whatsapp.net".to_string(),
                    kind: StatusMediaKind::Video,
                    body: String::new(),
                    bg_argb: None,
                    mimetype: Some("video/mp4".to_string()),
                    direct_path: None,
                    media_key: None,
                    file_sha256: None,
                    file_enc_sha256: None,
                    file_length: Some(500),
                    thumb_path: None,
                    local_path: None,
                    timestamp: now,
                    from_me: false,
                    viewed_at: None,
                })
                .unwrap();
            store
                .upsert_channel_post(&crate::models::ChannelPost {
                    id: "p1".to_string(),
                    channel_jid: "123@newsletter".to_string(),
                    server_id: None,
                    body: "post".to_string(),
                    timestamp: now,
                    media_kind: Some(ChatMediaKind::Image),
                    local_path: None,
                    thumb_path: None,
                    views_count: 1,
                    reactions: Vec::new(),
                    direct_path: None,
                    file_sha256: None,
                    file_length: None,
                    mimetype: Some("image/jpeg".to_string()),
                    my_reaction: None,
                })
                .unwrap();
        }

        let batcher = WriteBatcher::spawn(storage.clone());
        batcher.enqueue(StorageWriteOp::StatusViewed {
            status_id: "st1".to_string(),
            viewed_at: now + 10,
        });
        batcher.enqueue(StorageWriteOp::StatusMediaPaths {
            status_id: "st1".to_string(),
            local_path: Some("media_cache/videos/st1.mp4".to_string()),
            thumb_path: None,
        });
        batcher.enqueue(StorageWriteOp::StatusMediaPaths {
            status_id: "st1".to_string(),
            local_path: None,
            thumb_path: Some("media_cache/thumbs/st1.jpg".to_string()),
        });
        batcher.enqueue(StorageWriteOp::ChannelPostLocalPath {
            channel_jid: "123@newsletter".to_string(),
            post_id: "p1".to_string(),
            local_path: "media_cache/images/p1.jpg".to_string(),
        });
        batcher.flush().await;

        assert_eq!(batcher.stats(), (1, 3));

        let store = storage.lock().unwrap();
        let st = store.get_status_crypto("st1").unwrap().unwrap();
        assert_eq!(st.local_path.as_deref(), Some("media_cache/videos/st1.mp4"));
        assert_eq!(st.thumb_path.as_deref(), Some("media_cache/thumbs/st1.jpg"));
        assert!(store.get_unviewed_status_sender_jids(now).is_empty());

        let post = store
            .get_channel_post("123@newsletter", "p1")
            .unwrap()
            .unwrap();
        assert_eq!(post.local_path.as_deref(), Some("media_cache/images/p1.jpg"));
    }

    #[test]
    fn extract_ephemeral_setting_parses_enable_and_disable() {
        use whatsapp_rust::waproto::protobuf::MessageField;

        let mut pm_on = wa::message::ProtocolMessage::default();
        pm_on.r#type = Some(wa::message::protocol_message::Type::EPHEMERAL_SETTING.into());
        pm_on.ephemeral_expiration = Some(604_800);
        let mut enable = wa::Message::default();
        enable.protocol_message = MessageField::some(pm_on);
        assert_eq!(extract_ephemeral_setting(&enable), Some(604_800));

        let mut pm_off = wa::message::ProtocolMessage::default();
        pm_off.r#type = Some(wa::message::protocol_message::Type::EPHEMERAL_SETTING.into());
        pm_off.ephemeral_expiration = Some(0);
        let mut disable = wa::Message::default();
        disable.protocol_message = MessageField::some(pm_off);
        assert_eq!(extract_ephemeral_setting(&disable), Some(0));

        let mut plain = wa::Message::default();
        plain.conversation = Some("oi".to_string());
        assert_eq!(extract_ephemeral_setting(&plain), None);
    }
