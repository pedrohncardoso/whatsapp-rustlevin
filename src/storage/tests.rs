use std::collections::HashMap;

use anyhow::Result;
use chrono::{Local, TimeZone, Utc};
use rusqlite::params;

use super::*;
use crate::models::{
    CallOutcome, ChannelPost, ChannelSummary, Chat, ChatMediaKind, ChatMessage,
    CommunitySubgroup, ContactCardData, LocationData, MediaDownloadState, MessageReceiptStatus,
    StatusMediaKind,
};

    fn sample_msg(id: &str, chat: &str, body: &str, ts: i64, from_me: bool) -> ChatMessage {
        ChatMessage {
            id: id.into(),
            chat_jid: chat.into(),
            sender: if from_me { "me".into() } else { chat.into() },
            sender_name: if from_me { "Você".into() } else { "Alice".into() },
            body: body.into(),
            timestamp: ts,
            from_me,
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
        }
    }

    #[test]
    fn upserts_and_orders_chats_by_pinned_then_timestamp_desc() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;

        storage.upsert_chat(&Chat {
            jid: "1@s.whatsapp.net".into(),
            name: "Alice".into(),
            phone_number: None,
            avatar_path: None,
            last_message: "Oi".into(),
            last_sender_name: None,
            last_from_me: false,
            last_message_status: MessageReceiptStatus::Sent,
            last_timestamp: 100,
            unread_count: 1,
            is_group: false,
            is_pinned: true,
            is_muted: false,
            is_favorite: false,
            is_archived: false,
            pinned_message_id: None,
            has_unviewed_status: false,
            is_blocked: false,
            draft: None,
            ephemeral_expiration: 0,
        })?;
        storage.upsert_chat(&Chat {
            jid: "2@s.whatsapp.net".into(),
            name: "Bob".into(),
            phone_number: None,
            avatar_path: None,
            last_message: "Tudo bem?".into(),
            last_sender_name: None,
            last_from_me: false,
            last_message_status: MessageReceiptStatus::Sent,
            last_timestamp: 200,
            unread_count: 2,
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
        })?;

        let chats = storage.load_chats()?;
        assert_eq!(chats.len(), 2);
        // Pinned Alice deve aparecer acima de Bob mesmo com timestamp menor
        assert_eq!(chats[0].jid, "1@s.whatsapp.net");
        assert_eq!(chats[1].jid, "2@s.whatsapp.net");
        Ok(())
    }

    #[test]
    fn inserts_and_loads_messages_in_chronological_order() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;

        let m2 = sample_msg("m2", "1@s.whatsapp.net", "Segunda", 20, false);
        let m1 = sample_msg("m1", "1@s.whatsapp.net", "Primeira", 10, true);

        storage.insert_message(&m2)?;
        storage.insert_message(&m1)?;
        storage.insert_message(&m1)?;

        let msgs = storage.load_messages("1@s.whatsapp.net", 50)?;
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0].body, "Primeira");
        assert_eq!(msgs[1].body, "Segunda");
        Ok(())
    }

    #[test]
    fn marks_chat_as_read_and_clears_all() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;
        storage.upsert_chat_on_message("1@s.whatsapp.net", Some("Alice"), "Oi", 10, true, false)?;
        storage.upsert_chat_on_message("1@s.whatsapp.net", None, "Cadê você?", 20, true, false)?;

        let chats = storage.load_chats()?;
        assert_eq!(chats[0].unread_count, 2);
        assert_eq!(chats[0].name, "Alice");

        storage.mark_chat_read("1@s.whatsapp.net")?;
        let chats = storage.load_chats()?;
        assert_eq!(chats[0].unread_count, 0);

        storage.clear_all()?;
        assert!(storage.load_chats()?.is_empty());
        Ok(())
    }

    #[test]
    fn contact_priority_and_lid_resolution() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;

        storage.upsert_chat_on_message("108203144659156@lid", None, "Oi", 100, false, false)?;
        storage.upsert_contact(
            "108203144659156@lid",
            None,
            None,
            Some("Joaozinho"),
            Some("5511999998888"),
            Some("108203144659156"),
        )?;
        storage.resolve_and_refresh_all_chat_names()?;
        let chats = storage.load_chats()?;
        assert_eq!(chats[0].name, "Joaozinho");
        assert_eq!(chats[0].phone_number.as_deref(), Some("5511999998888"));

        storage.upsert_contact(
            "5511999998888@s.whatsapp.net",
            Some("João da Silva"),
            Some("João"),
            None,
            Some("5511999998888"),
            None,
        )?;
        storage.resolve_and_refresh_all_chat_names()?;
        let chats = storage.load_chats()?;
        assert_eq!(chats[0].name, "João da Silva");

        storage.upsert_chat_on_message(
            "108203144659156@lid",
            Some("108203144659156"),
            "Nova",
            200,
            true,
            false,
        )?;
        let chats = storage.load_chats()?;
        assert_eq!(chats[0].name, "João da Silva");
        Ok(())
    }

    #[test]
    fn backfills_push_names_from_existing_messages() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;
        storage.upsert_chat_on_message("999999@lid", None, "E aí", 50, false, false)?;
        let mut msg = sample_msg("m1", "999999@lid", "E aí", 50, false);
        msg.sender_name = "Carlos".into();
        storage.insert_message(&msg)?;

        let count = storage.backfill_push_names_from_messages()?;
        assert!(count >= 1);
        storage.resolve_and_refresh_all_chat_names()?;

        let chats = storage.load_chats()?;
        assert_eq!(chats[0].name, "Carlos");
        Ok(())
    }

    #[test]
    fn deletes_for_me_and_marks_revoked() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;
        storage.upsert_chat_on_message("1@s.whatsapp.net", Some("Alice"), "M2", 20, false, false)?;
        storage.insert_message(&sample_msg("m1", "1@s.whatsapp.net", "M1", 10, true))?;
        storage.insert_message(&sample_msg("m2", "1@s.whatsapp.net", "M2", 20, true))?;

        storage.delete_messages_for_me("1@s.whatsapp.net", &["m2".into()])?;
        let msgs = storage.load_messages("1@s.whatsapp.net", 50)?;
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].id, "m1");
        assert_eq!(storage.load_chats()?[0].last_message, "M1");

        assert!(storage.mark_message_revoked("1@s.whatsapp.net", "m1", true)?);
        let msgs = storage.load_messages("1@s.whatsapp.net", 50)?;
        assert!(msgs[0].is_deleted);
        assert_eq!(
            storage.load_chats()?[0].last_message,
            "Você apagou esta mensagem"
        );
        Ok(())
    }

    #[test]
    fn fills_empty_preview_without_overwriting_non_empty() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;
        storage.upsert_chat(&Chat {
            jid: "120363@g.us".into(),
            name: "Grupo".into(),
            phone_number: None,
            avatar_path: None,
            last_message: String::new(),
            last_sender_name: None,
            last_from_me: false,
            last_message_status: MessageReceiptStatus::Sent,
            last_timestamp: 200,
            unread_count: 3,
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
        })?;
        storage.upsert_chat(&Chat {
            jid: "120363@g.us".into(),
            name: "Grupo".into(),
            phone_number: None,
            avatar_path: None,
            last_message: "Mensagem real".into(),
            last_sender_name: None,
            last_from_me: false,
            last_message_status: MessageReceiptStatus::Sent,
            last_timestamp: 150,
            unread_count: 3,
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
        })?;
        let chats = storage.load_chats()?;
        assert_eq!(chats[0].last_message, "Mensagem real");
        assert_eq!(chats[0].last_timestamp, 200);

        storage.upsert_chat(&Chat {
            jid: "120363@g.us".into(),
            name: "Grupo".into(),
            phone_number: None,
            avatar_path: None,
            last_message: String::new(),
            last_sender_name: None,
            last_from_me: false,
            last_message_status: MessageReceiptStatus::Sent,
            last_timestamp: 250,
            unread_count: 4,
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
        })?;
        assert_eq!(storage.load_chats()?[0].last_message, "Mensagem real");
        Ok(())
    }

    #[test]
    fn backfills_missing_previews_from_messages() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;
        storage.upsert_chat(&Chat {
            jid: "120363@g.us".into(),
            name: "Kizai".into(),
            phone_number: None,
            avatar_path: None,
            last_message: String::new(),
            last_sender_name: None,
            last_from_me: false,
            last_message_status: MessageReceiptStatus::Sent,
            last_timestamp: 500,
            unread_count: 39,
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
        })?;
        storage.insert_message(&sample_msg("m1", "120363@g.us", "Novidade!", 400, false))?;
        assert_eq!(storage.backfill_missing_previews()?, 1);
        assert_eq!(storage.load_chats()?[0].last_message, "Novidade!");
        Ok(())
    }

    #[test]
    fn saved_name_overrides_push_name_and_resolves_mentions_and_group_preview() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;
        storage.upsert_chat_on_message(
            "120363000@g.us",
            Some("quilombo do juvas"),
            "mostra @103736580043004",
            100,
            false,
            true,
        )?;
        // Mensagem salva inicialmente com push_name "Brenno"
        storage.insert_message(&ChatMessage {
            id: "m1".into(),
            chat_jid: "120363000@g.us".into(),
            sender: "103736580043004@lid".into(),
            sender_name: "Brenno".into(),
            body: "mostra @103736580043004".into(),
            timestamp: 100,
            from_me: false,
            status: MessageReceiptStatus::Delivered,
            is_forwarded: false,
            is_deleted: false,
            is_edited: false,
            edited_at: None,
            quoted_id: None,
            quoted_sender: Some("103736580043004@lid".into()),
            quoted_body: Some("olha @103736580043004".into()),
            media: None,
            reactions: Vec::new(),
            is_starred: false,
            is_pinned: false,
            is_view_once: false,
            poll: None,
            contact_card: None,
            location: None,
        })?;
        // Mapeamento LID -> telefone (12 dígitos) e agenda salva com 13 dígitos (BR 9º dígito)
        storage.upsert_contact(
            "103736580043004@lid",
            None,
            None,
            Some("Brenno"),
            Some("558199990000"),
            Some("103736580043004"),
        )?;
        storage.upsert_contact(
            "5581999990000@s.whatsapp.net",
            Some("Brenno Salvo"),
            Some("Brenno"),
            None,
            Some("5581999990000"),
            None,
        )?;

        let msgs = storage.load_messages("120363000@g.us", 50)?;
        assert_eq!(msgs[0].sender_name, "Brenno Salvo");
        assert_eq!(msgs[0].quoted_sender.as_deref(), Some("Brenno Salvo"));
        assert_eq!(msgs[0].body, "mostra @Brenno Salvo");
        assert_eq!(msgs[0].quoted_body.as_deref(), Some("olha @Brenno Salvo"));

        let chats = storage.load_chats()?;
        assert_eq!(chats[0].last_sender_name.as_deref(), Some("Brenno Salvo"));
        assert_eq!(chats[0].last_message, "mostra @Brenno Salvo");
        Ok(())
    }

    #[test]
    fn records_and_resolves_message_receipts() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;
        storage.upsert_chat_on_message("120363@g.us", Some("Time"), "Oi", 100, false, true)?;
        storage.upsert_group_participant_count("120363@g.us", 2)?;
        storage.insert_message(&sample_msg("out1", "120363@g.us", "Oi", 100, true))?;
        storage.upsert_contact(
            "103736580043004@lid",
            Some("Mestre Chimpa"),
            None,
            Some("Brenno"),
            Some("5581999990000"),
            Some("103736580043004"),
        )?;

        let r1 = storage.record_message_receipt(
            "120363@g.us",
            "out1",
            "103736580043004:28@lid",
            MessageReceiptStatus::Delivered,
            110,
        )?;
        assert_eq!(r1, Some(("120363@g.us".to_string(), MessageReceiptStatus::Delivered)));

        let r2 = storage.record_message_receipt(
            "120363@g.us",
            "out1",
            "5581999990000@s.whatsapp.net",
            MessageReceiptStatus::Read,
            125,
        )?;
        assert_eq!(r2, Some(("120363@g.us".to_string(), MessageReceiptStatus::Read)));

        // Status não deve regredir ao receber Delivered depois de Read
        let r3 = storage.record_message_receipt(
            "120363@g.us",
            "out1",
            "103736580043004@lid",
            MessageReceiptStatus::Delivered,
            105,
        )?;
        assert_eq!(r3, Some(("120363@g.us".to_string(), MessageReceiptStatus::Read)));

        let msgs = storage.load_messages("120363@g.us", 10)?;
        assert_eq!(msgs[0].status, MessageReceiptStatus::Read);

        let receipts = storage.load_message_receipts("out1")?;
        assert_eq!(receipts.len(), 1);
        assert_eq!(receipts[0].display_name, "Mestre Chimpa");
        assert_eq!(receipts[0].delivered_at, Some(105));
        assert_eq!(receipts[0].read_at, Some(125));
        Ok(())
    }

    #[test]
    fn group_message_turns_blue_only_when_all_other_members_read() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;
        let gid = "120363999@g.us";
        storage.upsert_chat_on_message(gid, Some("Pelada"), "to no legends", 100, false, true)?;
        // Grupo com 4 pessoas (você + Alice, Bob, Carol)
        storage.upsert_group_participant_count(gid, 4)?;
        storage.insert_message(&sample_msg("g1", gid, "to no legends", 100, true))?;

        // 1 pessoa recebeu -> Entregue (2 riscos cinza)
        let r = storage.record_message_receipt(
            gid,
            "g1",
            "5511000000001@s.whatsapp.net",
            MessageReceiptStatus::Delivered,
            101,
        )?;
        assert_eq!(r, Some((gid.to_string(), MessageReceiptStatus::Delivered)));

        // Alice leu (1 de 3) -> continua Entregue (cinza)
        let r = storage.record_message_receipt(
            gid,
            "g1",
            "5511000000001@s.whatsapp.net",
            MessageReceiptStatus::Read,
            105,
        )?;
        assert_eq!(r, Some((gid.to_string(), MessageReceiptStatus::Delivered)));

        // Bob leu (2 de 3) -> continua Entregue (cinza)
        let r = storage.record_message_receipt(
            gid,
            "g1",
            "5511000000002@s.whatsapp.net",
            MessageReceiptStatus::Read,
            108,
        )?;
        assert_eq!(r, Some((gid.to_string(), MessageReceiptStatus::Delivered)));

        // Carol leu (3 de 3) -> TODOS leram -> Visualizada (azul)!
        let r = storage.record_message_receipt(
            gid,
            "g1",
            "5511000000003@s.whatsapp.net",
            MessageReceiptStatus::Read,
            112,
        )?;
        assert_eq!(r, Some((gid.to_string(), MessageReceiptStatus::Read)));

        // Se o grupo ainda não tem tamanho conhecido, não fica azul prematuramente
        let gid_unknown = "120363888@g.us";
        storage.upsert_chat_on_message(gid_unknown, Some("Novo"), "oi", 200, false, true)?;
        storage.insert_message(&sample_msg("g2", gid_unknown, "oi", 200, true))?;
        let r = storage.record_message_receipt(
            gid_unknown,
            "g2",
            "5511000000001@s.whatsapp.net",
            MessageReceiptStatus::Read,
            205,
        )?;
        assert_eq!(r, Some((gid_unknown.to_string(), MessageReceiptStatus::Delivered)));
        Ok(())
    }

    #[test]
    fn loads_contact_profile_and_group_info_with_shared_items() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;
        let gid = "120363000@g.us";
        storage.upsert_chat_on_message(gid, Some("Quilombo"), "doc", 300, false, true)?;
        storage.upsert_contact(
            "103736580043004@lid",
            Some("Mestre Chimpa"),
            None,
            None,
            Some("5581999990000"),
            Some("103736580043004"),
        )?;
        storage.update_contact_about("103736580043004@lid", "Disponível")?;
        storage.save_group_metadata(
            gid,
            Some("Grupo dos amigos"),
            Some(1_700_000_000),
            &[(
                "103736580043004@lid".into(),
                Some("5581999990000".into()),
                Some("103736580043004".into()),
                true,
                false,
            )],
        )?;
        storage.insert_message(&ChatMessage {
            id: "m_img".into(),
            chat_jid: gid.into(),
            sender: "103736580043004@lid".into(),
            sender_name: "Brenno".into(),
            body: "[Imagem] foto legal".into(),
            timestamp: 100,
            from_me: false,
            status: MessageReceiptStatus::Delivered,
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
        })?;
        storage.insert_message(&ChatMessage {
            id: "m_link".into(),
            chat_jid: gid.into(),
            sender: "103736580043004@lid".into(),
            sender_name: "Brenno".into(),
            body: "confere https://example.com/abc".into(),
            timestamp: 200,
            from_me: false,
            status: MessageReceiptStatus::Delivered,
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
        })?;
        storage.insert_message(&ChatMessage {
            id: "m_doc".into(),
            chat_jid: gid.into(),
            sender: "103736580043004@lid".into(),
            sender_name: "Brenno".into(),
            body: "[Documento] relatorio.pdf".into(),
            timestamp: 300,
            from_me: false,
            status: MessageReceiptStatus::Delivered,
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
        })?;

        let group = storage.load_group_info(gid)?;
        assert_eq!(group.name, "Quilombo");
        assert_eq!(group.description.as_deref(), Some("Grupo dos amigos"));
        assert_eq!(group.participants.len(), 1);
        assert_eq!(group.participants[0].display_name, "Mestre Chimpa");
        assert!(group.participants[0].is_admin);
        assert_eq!(group.shared.media.len(), 1);
        assert_eq!(group.shared.links.len(), 1);
        assert_eq!(group.shared.documents.len(), 1);

        let profile = storage.load_contact_profile("103736580043004@lid", Some(gid))?;
        assert_eq!(profile.display_name, "Mestre Chimpa");
        assert_eq!(profile.about.as_deref(), Some("Disponível"));
        assert_eq!(profile.phone_number.as_deref(), Some("+55 81 99999-0000"));
        assert_eq!(profile.shared.media.len(), 1);
        assert_eq!(profile.shared.links.len(), 1);
        assert_eq!(profile.shared.documents.len(), 1);
        assert_eq!(profile.common_groups.len(), 1);
        Ok(())
    }

    #[test]
    fn ignores_zero_ts_receipts_and_repairs_historical_statuses() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;
        let dm = "5511999990001@s.whatsapp.net";
        storage.upsert_chat_on_message(dm, Some("Contato"), "msg", 500, false, false)?;

        // Mensagens antigas no DM (status=1 por padrão da migração)
        storage.insert_message(&sample_msg("m1", dm, "Oi", 100, true))?;
        storage.insert_message(&sample_msg("m2", dm, "Tudo bem?", 200, true))?;
        storage.insert_message(&sample_msg("m3", dm, "Sim e vc?", 250, false))?;
        storage.insert_message(&sample_msg("m4", dm, "Bora jogar", 300, true))?;
        // Timestamp 0 não deve criar recibo vazio nem virar Played
        let res_zero = storage.record_message_receipt(
            dm,
            "m4",
            dm,
            MessageReceiptStatus::Played,
            0,
        )?;
        assert_eq!(res_zero, Some((dm.to_string(), MessageReceiptStatus::Sent)));
        assert!(storage.load_message_receipts("m4")?.is_empty());

        // Simula caso antigo corrompido: recibo vazio + status=4 indevido em m4 e recibo real read em m1
        storage.record_message_receipt(dm, "m1", dm, MessageReceiptStatus::Read, 150)?;
        storage.conn.execute(
            "INSERT INTO message_receipts (message_id, chat_jid, recipient_jid, delivered_at, read_at, played_at) VALUES ('m4', ?1, ?2, 310, NULL, NULL)",
            params![dm, dm],
        )?;
        storage.conn.execute("UPDATE messages SET status = 4 WHERE id = 'm4'", [])?;
        storage.conn.execute("UPDATE messages SET status = 4 WHERE id = 'm1'", [])?;
        // Mensagem mais recente ainda não entregue/lida
        storage.insert_message(&sample_msg("m5", dm, "Ei?", 500, true))?;

        let _ = storage.repair_and_backfill_receipt_statuses()?;
        let msgs = storage.load_messages(dm, 10)?;
        let by_id: HashMap<_, _> = msgs.into_iter().map(|m| (m.id, m.status)).collect();

        // m1 tem recibo real read_at -> Read (3), não Played (4)
        assert_eq!(by_id["m1"], MessageReceiptStatus::Read);
        // m2 foi respondida por m3 -> Delivered (2)
        assert_eq!(by_id["m2"], MessageReceiptStatus::Delivered);
        // m4 só tinha delivered_at -> corrigida de 4 para Delivered (2)
        assert_eq!(by_id["m4"], MessageReceiptStatus::Delivered);
        // m5 não teve entrega nem resposta -> continua Sent (1)
        assert_eq!(by_id["m5"], MessageReceiptStatus::Sent);

        // Idempotente na segunda chamada
        assert_eq!(storage.repair_and_backfill_receipt_statuses()?, 0);
        Ok(())
    }

    #[test]
    fn message_media_crud_hydration_and_recovery_queries() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;
        let chat = "5511999990001@s.whatsapp.net";
        storage.upsert_chat_on_message(chat, Some("Alice"), "[Imagem] foto", 400, false, false)?;

        // Create temporary local media and thumb files for Ready verification
        let tmp_dir = std::env::temp_dir().join(format!(
            "wa_rustlevin_media_test_{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&tmp_dir)?;
        let img_file = tmp_dir.join("m_ready.jpg");
        let thumb_file = tmp_dir.join("m_ready_thumb.jpg");
        std::fs::write(&img_file, b"fake-jpeg")?;
        std::fs::write(&thumb_file, b"fake-thumb")?;
        let img_path = img_file.to_string_lossy().to_string();
        let thumb_path = thumb_file.to_string_lossy().to_string();

        // 1. Message with no media row -> synthesized NeedsPhoneSync
        storage.insert_message_with_proto(
            &sample_msg("m_missing", chat, "[Imagem] antiga", 100, false),
            Some(b"raw-img-1"),
        )?;
        // 2. Non-media message with raw_proto -> must NOT show up in list_raw_protos_missing_media
        storage.insert_message_with_proto(
            &sample_msg("m_text", chat, "oi texto", 150, false),
            Some(b"raw-text"),
        )?;
        // 3. Video with crypto present, not downloaded -> NotDownloaded
        storage.insert_message_with_proto(
            &sample_msg("m_vid", chat, "[Vídeo] clipe", 200, false),
            Some(b"raw-vid"),
        )?;
        storage.upsert_message_media(&StoredMediaRecord {
            chat_jid: chat.into(),
            message_id: "m_vid".into(),
            kind: ChatMediaKind::Video,
            mimetype: "video/mp4".into(),
            direct_path: Some("/v/t62/abc".into()),
            media_key: Some(vec![1, 2, 3, 4]),
            file_sha256: Some(vec![5, 6]),
            file_enc_sha256: Some(vec![7, 8]),
            file_length: Some(1024 * 1024),
            width: Some(1280),
            height: Some(720),
            duration_secs: Some(14),
            is_animated: false,
            is_gif: false,
            caption: Some("clipe".into()),
            thumb_path: Some(thumb_path.clone()),
            local_path: None,
            download_error: None,
            file_name: None,
            waveform: None,
        })?;
        // 4. Sticker missing direct_path/media_key -> NeedsPhoneSync
        storage.insert_message_with_proto(
            &sample_msg("m_stk", chat, "[Figurinha]", 300, true),
            Some(b"raw-stk"),
        )?;
        storage.upsert_message_media(&StoredMediaRecord {
            chat_jid: chat.into(),
            message_id: "m_stk".into(),
            kind: ChatMediaKind::Sticker,
            mimetype: "image/webp".into(),
            direct_path: None,
            media_key: None,
            file_sha256: None,
            file_enc_sha256: None,
            file_length: Some(2048),
            width: Some(512),
            height: Some(512),
            duration_secs: None,
            is_animated: true,
            is_gif: false,
            caption: None,
            thumb_path: None,
            local_path: None,
            download_error: None,
            file_name: None,
            waveform: None,
        })?;
        // 5. Image with existing local file -> Ready
        storage.insert_message(&sample_msg("m_ready", chat, "[Imagem] pronta", 400, false))?;
        storage.upsert_message_media(&StoredMediaRecord {
            chat_jid: chat.into(),
            message_id: "m_ready".into(),
            kind: ChatMediaKind::Image,
            mimetype: "image/jpeg".into(),
            direct_path: Some("/v/t62/ready".into()),
            media_key: Some(vec![9, 9]),
            file_sha256: None,
            file_enc_sha256: None,
            file_length: Some(4096),
            width: Some(800),
            height: Some(600),
            duration_secs: None,
            is_animated: false,
            is_gif: false,
            caption: Some("pronta".into()),
            thumb_path: Some(thumb_path.clone()),
            local_path: Some(img_path.clone()),
            download_error: Some("stale error".into()),
            file_name: None,
            waveform: None,
        })?;

        // Check recovery queries
        let missing = storage.list_raw_protos_missing_media(10)?;
        assert_eq!(missing.len(), 1);
        assert_eq!(missing[0].0, chat);
        assert_eq!(missing[0].1, "m_missing");
        assert_eq!(missing[0].2, b"raw-img-1".to_vec());

        assert_eq!(
            storage.get_oldest_message_key(chat)?,
            Some(("m_missing".into(), false, 100))
        );
        assert_eq!(
            storage.get_message_for_pdo(chat, "m_stk")?,
            Some(("me".into(), true, 300))
        );
        assert_eq!(storage.get_message_for_pdo(chat, "nope")?, None);

        // Check crypto lookup & to_media_info
        let crypto = storage.get_message_media_crypto(chat, "m_vid")?.unwrap();
        assert_eq!(crypto.duration_secs, Some(14));
        assert_eq!(
            crypto.to_media_info(MediaDownloadState::NotDownloaded).download_state,
            MediaDownloadState::NotDownloaded
        );

        // Check load_messages hydration
        let msgs = storage.load_messages(chat, 10)?;
        let by_id: HashMap<_, _> = msgs.into_iter().map(|m| (m.id.clone(), m)).collect();

        let missing_media = by_id["m_missing"].media.as_ref().unwrap();
        assert_eq!(missing_media.kind, ChatMediaKind::Image);
        assert_eq!(missing_media.download_state, MediaDownloadState::NeedsPhoneSync);
        assert!(missing_media.mimetype.is_empty());
        assert!(missing_media.local_path.is_none());

        assert!(by_id["m_text"].media.is_none());

        let vid_media = by_id["m_vid"].media.as_ref().unwrap();
        assert_eq!(vid_media.download_state, MediaDownloadState::NotDownloaded);
        assert_eq!(vid_media.duration_secs, Some(14));
        assert_eq!(vid_media.thumb_path.as_deref(), Some(thumb_path.as_str()));

        let stk_media = by_id["m_stk"].media.as_ref().unwrap();
        assert_eq!(stk_media.download_state, MediaDownloadState::NeedsPhoneSync);
        assert!(stk_media.is_animated);

        let ready_media = by_id["m_ready"].media.as_ref().unwrap();
        assert_eq!(ready_media.download_state, MediaDownloadState::Ready);
        assert_eq!(ready_media.local_path.as_deref(), Some(img_path.as_str()));

        // Test error / direct_path / local_path updates
        storage.update_message_media_error(chat, "m_vid", Some("timeout"))?;
        let msgs_err = storage.load_messages(chat, 10)?;
        let vid_err = msgs_err.iter().find(|m| m.id == "m_vid").unwrap().media.as_ref().unwrap();
        assert_eq!(vid_err.download_state, MediaDownloadState::Failed("timeout".into()));

        storage.update_message_media_direct_path(chat, "m_vid", "/v/t62/new")?;
        let crypto_new = storage.get_message_media_crypto(chat, "m_vid")?.unwrap();
        assert_eq!(crypto_new.direct_path.as_deref(), Some("/v/t62/new"));

        storage.update_message_media_local_path(chat, "m_vid", &img_path, None)?;
        let msgs_ok = storage.load_messages(chat, 10)?;
        let vid_ok = msgs_ok.iter().find(|m| m.id == "m_vid").unwrap().media.as_ref().unwrap();
        assert_eq!(vid_ok.download_state, MediaDownloadState::Ready);

        // Verify shared items carry thumb_path, local_path, duration_secs
        let profile = storage.load_contact_profile(chat, None)?;
        let vid_shared = profile.shared.media.iter().find(|s| s.message_id == "m_vid").unwrap();
        assert_eq!(vid_shared.duration_secs, Some(14));
        assert_eq!(vid_shared.thumb_path.as_deref(), Some(thumb_path.as_str()));
        assert_eq!(vid_shared.local_path.as_deref(), Some(img_path.as_str()));

        // Cleanup temp dir
        let _ = std::fs::remove_dir_all(&tmp_dir);
        Ok(())
    }

    #[test]
    fn reactions_upsert_toggle_remove_and_hydrate() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;
        let chat = "5511999990001@s.whatsapp.net";
        let my_jid = "5511888880000@s.whatsapp.net";
        let my_device_jid = "5511888880000:12@s.whatsapp.net";
        let other = "5511777770000@s.whatsapp.net";
        storage.set_my_jids(&[my_device_jid.into(), "1234567890@lid".into()])?;
        assert_eq!(
            storage.get_my_jids(),
            vec![my_jid.to_string(), "1234567890@lid".to_string()]
        );

        storage.upsert_chat_on_message(chat, Some("Alice"), "oi", 100, false, false)?;
        storage.upsert_contact(other, Some("Carlos"), None, None, None, None)?;
        storage.insert_message(&sample_msg("m1", chat, "oi", 100, false))?;
        storage.insert_message(&sample_msg("m2", chat, "tudo bem", 110, true))?;

        // Multiple users react with same emoji (one with device suffix matching my_jid)
        storage.upsert_message_reaction(chat, "m1", "5511888880000:5@s.whatsapp.net", "👍", 200)?;
        storage.upsert_message_reaction(chat, "m1", other, "👍", 210)?;
        storage.upsert_message_reaction(chat, "m2", other, "❤️", 220)?;

        let r1 = storage.load_reactions_for_message(chat, "m1", &storage.get_my_jids())?;
        assert_eq!(r1.len(), 1);
        assert_eq!(r1[0].emoji, "👍");
        assert_eq!(r1[0].count, 2);
        assert!(r1[0].reacted_by_me);
        assert_eq!(r1[0].senders, vec!["Carlos".to_string(), "Você".to_string()]);

        // Change my reaction emoji (upsert replaces existing row for same sender)
        storage.upsert_message_reaction(chat, "m1", my_jid, "🔥", 230)?;
        let by_msg = storage.load_reactions_for_chat(chat, &storage.get_my_jids())?;
        assert_eq!(by_msg["m1"].len(), 2);
        assert_eq!(by_msg["m2"].len(), 1);

        // Remove my reaction with empty string
        storage.upsert_message_reaction(chat, "m1", my_jid, "   ", 240)?;
        let msgs = storage.load_messages(chat, 10)?;
        let m1 = msgs.iter().find(|m| m.id == "m1").unwrap();
        assert_eq!(m1.reactions.len(), 1);
        assert_eq!(m1.reactions[0].emoji, "👍");
        assert_eq!(m1.reactions[0].count, 1);
        assert!(!m1.reactions[0].reacted_by_me);

        // clear_all removes reactions
        storage.clear_all()?;
        assert!(
            storage
                .load_reactions_for_message(chat, "m1", &[])?
                .is_empty()
        );
        Ok(())
    }

    #[test]
    fn edits_update_message_and_latest_chat_preview() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;
        let chat = "5511999990001@s.whatsapp.net";
        storage.upsert_chat_on_message(chat, Some("Alice"), "segunda", 200, false, false)?;
        storage.insert_message(&sample_msg("m1", chat, "primeira", 100, true))?;
        storage.insert_message(&sample_msg("m2", chat, "segunda", 200, true))?;

        // Editing older message does not overwrite chats.last_message
        assert!(storage.update_message_edited(chat, "m1", "primeira editada", 250)?);
        let chats = storage.load_chats()?;
        assert_eq!(chats[0].last_message, "segunda");

        // Editing latest message updates chats.last_message
        assert!(storage.update_message_edited(chat, "m2", "segunda editada", 300)?);
        let chats = storage.load_chats()?;
        assert_eq!(chats[0].last_message, "segunda editada");

        let msgs = storage.load_messages(chat, 10)?;
        let m1 = msgs.iter().find(|m| m.id == "m1").unwrap();
        let m2 = msgs.iter().find(|m| m.id == "m2").unwrap();
        assert!(m1.is_edited);
        assert_eq!(m1.edited_at, Some(250));
        assert_eq!(m1.body, "primeira editada");
        assert!(m2.is_edited);
        assert_eq!(m2.edited_at, Some(300));
        assert_eq!(m2.body, "segunda editada");

        // Non-existent message returns false
        assert!(!storage.update_message_edited(chat, "nope", "x", 310)?);
        Ok(())
    }

    #[test]
    fn audio_document_metadata_backfill_unread_keys_and_shared_filter() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;
        let chat = "5511999990002@s.whatsapp.net";
        storage.upsert_chat_on_message(chat, Some("Bob"), "[Documento] relatorio.pdf", 500, true, false)?;

        // Audio & Document without message_media row appear in backfill query and synthesize NeedsPhoneSync
        storage.insert_message_with_proto(
            &sample_msg("m_aud_miss", chat, "[Áudio]", 100, false),
            Some(b"raw-aud"),
        )?;
        storage.insert_message_with_proto(
            &sample_msg("m_doc_miss", chat, "[Documento] antigo.pdf", 110, false),
            Some(b"raw-doc"),
        )?;
        let missing = storage.list_raw_protos_missing_media(10)?;
        let missing_ids: Vec<&str> = missing.iter().map(|(_, id, _)| id.as_str()).collect();
        assert!(missing_ids.contains(&"m_aud_miss"));
        assert!(missing_ids.contains(&"m_doc_miss"));
        assert_eq!(
            storage.get_raw_proto(chat, "m_aud_miss")?,
            Some(b"raw-aud".to_vec())
        );
        assert_eq!(storage.get_raw_proto(chat, "nope")?, None);

        // Rich audio, document, sticker, and image
        storage.insert_message(&sample_msg("m_aud", chat, "[Áudio]", 200, false))?;
        let wave = vec![0u8, 25, 50, 75, 100];
        storage.upsert_message_media(&StoredMediaRecord {
            chat_jid: chat.into(),
            message_id: "m_aud".into(),
            kind: ChatMediaKind::Audio,
            mimetype: "audio/ogg; codecs=opus".into(),
            direct_path: Some("/v/t62/aud".into()),
            media_key: Some(vec![1, 2, 3]),
            file_sha256: None,
            file_enc_sha256: None,
            file_length: Some(12345),
            width: None,
            height: None,
            duration_secs: Some(9),
            is_animated: false,
            is_gif: false,
            caption: None,
            thumb_path: None,
            local_path: None,
            download_error: None,
            file_name: None,
            waveform: Some(wave.clone()),
        })?;
        storage.insert_message(&sample_msg("m_doc", chat, "[Documento] contrato.pdf", 300, false))?;
        storage.upsert_message_media(&StoredMediaRecord {
            chat_jid: chat.into(),
            message_id: "m_doc".into(),
            kind: ChatMediaKind::Document,
            mimetype: "application/pdf".into(),
            direct_path: Some("/v/t62/doc".into()),
            media_key: Some(vec![4, 5, 6]),
            file_sha256: None,
            file_enc_sha256: None,
            file_length: Some(98_765),
            width: None,
            height: None,
            duration_secs: None,
            is_animated: false,
            is_gif: false,
            caption: None,
            thumb_path: None,
            local_path: None,
            download_error: None,
            file_name: Some("contrato.pdf".into()),
            waveform: None,
        })?;
        storage.insert_message(&sample_msg("m_stk", chat, "[Figurinha]", 350, false))?;
        storage.insert_message(&sample_msg("m_img", chat, "[Imagem] foto", 400, true))?;

        let msgs = storage.load_messages(chat, 20)?;
        let by_id: HashMap<_, _> = msgs.iter().map(|m| (m.id.as_str(), m)).collect();
        assert_eq!(
            by_id["m_aud_miss"].media.as_ref().unwrap().download_state,
            MediaDownloadState::NeedsPhoneSync
        );
        assert_eq!(
            by_id["m_doc_miss"].media.as_ref().unwrap().download_state,
            MediaDownloadState::NeedsPhoneSync
        );
        assert_eq!(
            by_id["m_aud"].media.as_ref().unwrap().waveform.as_deref(),
            Some(wave.as_slice())
        );
        assert_eq!(
            by_id["m_doc"].media.as_ref().unwrap().file_name.as_deref(),
            Some("contrato.pdf")
        );

        // get_unread_incoming_message_keys returns only !from_me, newest first
        let unread_keys = storage.get_unread_incoming_message_keys(chat, 3)?;
        assert_eq!(
            unread_keys,
            vec![
                ("m_stk".to_string(), chat.to_string()),
                ("m_doc".to_string(), chat.to_string()),
                ("m_aud".to_string(), chat.to_string()),
            ]
        );

        // Shared media excludes Sticker and Audio; documents carry file_name and file_length
        let profile = storage.load_contact_profile(chat, None)?;
        let media_ids: Vec<&str> = profile
            .shared
            .media
            .iter()
            .map(|s| s.message_id.as_str())
            .collect();
        assert_eq!(media_ids, vec!["m_img"]);
        let doc_item = profile
            .shared
            .documents
            .iter()
            .find(|s| s.message_id == "m_doc")
            .unwrap();
        assert_eq!(doc_item.file_name.as_deref(), Some("contrato.pdf"));
        assert_eq!(doc_item.file_length, Some(98_765));
        Ok(())
    }

    #[test]
    fn quoted_sender_never_leaks_lid_and_resolves_fast_display_name() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;
        let gid = "120363999@g.us";
        storage.upsert_chat_on_message(gid, Some("NBATT"), "larp", 200, false, true)?;
        storage.insert_message(&ChatMessage {
            id: "m_orig".into(),
            chat_jid: gid.into(),
            sender: "122857690505217@lid".into(),
            sender_name: "Kairo".into(),
            body: "Larpei".into(),
            timestamp: 100,
            from_me: false,
            status: MessageReceiptStatus::Delivered,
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
        })?;
        storage.insert_message(&ChatMessage {
            id: "m_reply_known".into(),
            chat_jid: gid.into(),
            sender: "5511999990001@s.whatsapp.net".into(),
            sender_name: "Matheus".into(),
            body: "Larpou".into(),
            timestamp: 200,
            from_me: false,
            status: MessageReceiptStatus::Delivered,
            is_forwarded: false,
            is_deleted: false,
            is_edited: false,
            edited_at: None,
            quoted_id: Some("m_orig".into()),
            quoted_sender: Some("122857690505217@lid".into()),
            quoted_body: Some("Larpei".into()),
            media: None,
            reactions: Vec::new(),
            is_starred: false,
            is_pinned: false,
            is_view_once: false,
            poll: None,
            contact_card: None,
            location: None,
        })?;
        storage.insert_message(&ChatMessage {
            id: "m_reply_unknown_lid".into(),
            chat_jid: gid.into(),
            sender: "5511999990001@s.whatsapp.net".into(),
            sender_name: "Matheus".into(),
            body: "oi".into(),
            timestamp: 210,
            from_me: false,
            status: MessageReceiptStatus::Delivered,
            is_forwarded: false,
            is_deleted: false,
            is_edited: false,
            edited_at: None,
            quoted_id: None,
            quoted_sender: Some("999888777666555@lid".into()),
            quoted_body: Some("texto".into()),
            media: None,
            reactions: Vec::new(),
            is_starred: false,
            is_pinned: false,
            is_view_once: false,
            poll: None,
            contact_card: None,
            location: None,
        })?;

        let msgs = storage.load_messages(gid, 10)?;
        let by_id: HashMap<_, _> = msgs.iter().map(|m| (m.id.as_str(), m)).collect();
        assert_eq!(by_id["m_reply_known"].quoted_sender.as_deref(), Some("Kairo"));
        assert_eq!(
            by_id["m_reply_unknown_lid"].quoted_sender.as_deref(),
            Some("Contato")
        );
        assert_eq!(
            storage.resolve_display_name_fast("122857690505217@lid").as_deref(),
            Some("Kairo")
        );
        assert_eq!(
            storage.resolve_display_name_fast("999888777666555@lid"),
            None
        );
        Ok(())
    }

    #[test]
    fn chat_actions_starred_and_pinned_messages_persist() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;
        let chat = "5511999990010@s.whatsapp.net";
        storage.upsert_chat_on_message(chat, Some("Alice"), "oi", 100, false, false)?;
        storage.insert_message(&sample_msg("m1", chat, "Primeira", 100, false))?;
        storage.insert_message(&sample_msg("m2", chat, "Segunda", 200, true))?;

        storage.set_chat_pinned(chat, true)?;
        storage.set_chat_muted(chat, true)?;
        storage.set_chat_archived(chat, true)?;
        storage.set_chat_favorite(chat, true)?;
        storage.set_chat_unread(chat, 5)?;
        storage.set_chat_pinned_message(chat, Some("m1"))?;
        storage.set_message_starred(chat, "m2", true)?;
        storage.set_message_view_once(chat, "m1", true)?;

        let chats = storage.load_chats()?;
        assert!(chats[0].is_pinned);
        assert!(chats[0].is_muted);
        assert!(chats[0].is_archived);
        assert!(chats[0].is_favorite);
        assert_eq!(chats[0].unread_count, 5);
        assert_eq!(chats[0].pinned_message_id.as_deref(), Some("m1"));

        let msgs = storage.load_messages(chat, 10)?;
        let by_id: HashMap<_, _> = msgs.iter().map(|m| (m.id.as_str(), m)).collect();
        assert!(by_id["m1"].is_pinned);
        assert!(by_id["m1"].is_view_once);
        assert!(!by_id["m2"].is_pinned);
        assert!(by_id["m2"].is_starred);

        let starred = storage.load_starred_messages(10)?;
        assert_eq!(starred.len(), 1);
        assert_eq!(starred[0].id, "m2");

        // Unpin clears both chat column and message flag
        storage.set_chat_pinned_message(chat, None)?;
        assert_eq!(storage.load_chats()?[0].pinned_message_id, None);
        assert!(
            storage
                .load_messages(chat, 10)?
                .iter()
                .all(|m| !m.is_pinned)
        );
        Ok(())
    }

    #[test]
    fn polls_votes_and_extras_hydrate_and_clear() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;
        let chat = "120363555@g.us";
        let my_jid = "5511888880000@s.whatsapp.net";
        let other = "5511777770000@s.whatsapp.net";
        storage.set_my_jids(&[my_jid.into()])?;
        storage.upsert_chat_on_message(chat, Some("Time"), "enquete", 100, false, true)?;
        storage.insert_message(&sample_msg("p1", chat, "[Enquete]", 100, true))?;
        storage.insert_message(&sample_msg("c1", chat, "[Contato]", 110, false))?;
        storage.insert_message(&sample_msg("l1", chat, "[Localização]", 120, false))?;

        let opts = vec!["Pizza".to_string(), "Sushi".to_string(), "Churras".to_string()];
        storage.upsert_poll(chat, "p1", "Jantar hoje?", 2, &opts)?;
        storage.upsert_poll_vote(
            chat,
            "p1",
            "5511888880000:4@s.whatsapp.net",
            &["Pizza".to_string(), "Sushi".to_string()],
            105,
        )?;
        storage.upsert_poll_vote(chat, "p1", other, &["Sushi".to_string()], 106)?;

        let card = ContactCardData {
            display_name: "Maria Souza".to_string(),
            phone: Some("+55 11 98888-7777".to_string()),
        };
        let loc = LocationData {
            latitude: -23.55052,
            longitude: -46.633308,
            name: Some("Praça da Sé".to_string()),
            address: Some("São Paulo, SP".to_string()),
        };
        storage.upsert_contact_card(chat, "c1", &card)?;
        storage.upsert_location(chat, "l1", &loc)?;

        let poll = storage
            .load_poll_for_message(chat, "p1", &storage.get_my_jids())?
            .unwrap();
        assert_eq!(poll.question, "Jantar hoje?");
        assert_eq!(poll.selectable_count, 2);
        assert_eq!(poll.total_votes, 3);
        assert_eq!(poll.options[0].votes, 1);
        assert!(poll.options[0].voted_by_me);
        assert_eq!(poll.options[1].votes, 2);
        assert!(poll.options[1].voted_by_me);
        assert_eq!(poll.options[2].votes, 0);
        assert!(!poll.options[2].voted_by_me);

        let msgs = storage.load_messages(chat, 10)?;
        let by_id: HashMap<_, _> = msgs.iter().map(|m| (m.id.as_str(), m)).collect();
        assert_eq!(by_id["p1"].poll.as_ref().unwrap().total_votes, 3);
        assert_eq!(by_id["c1"].contact_card.as_ref(), Some(&card));
        assert_eq!(by_id["l1"].location.as_ref(), Some(&loc));

        storage.clear_all()?;
        assert!(storage.load_poll_for_message(chat, "p1", &[])?.is_none());
        let (cards, locs) = storage.load_extras_for_chat(chat)?;
        assert!(cards.is_empty());
        assert!(locs.is_empty());
        Ok(())
    }

    #[test]
    fn recent_stickers_app_settings_and_mention_participants() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;
        let chat = "120363777@g.us";
        storage.upsert_chat_on_message(chat, Some("Amigos"), "stk", 300, false, true)?;

        let tmp_dir = std::env::temp_dir().join(format!(
            "wa_rustlevin_stk_test_{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&tmp_dir)?;
        let f1 = tmp_dir.join("s1.webp");
        let f2 = tmp_dir.join("s2.webp");
        std::fs::write(&f1, b"stk1")?;
        std::fs::write(&f2, b"stk2")?;
        let p1 = f1.to_string_lossy().to_string();
        let p2 = f2.to_string_lossy().to_string();

        for (id, ts, path, sha, anim) in [
            ("s1", 100, p1.clone(), vec![1u8, 2, 3], false),
            ("s1_dup", 200, p1.clone(), vec![1u8, 2, 3], false),
            ("s2", 300, p2.clone(), vec![4u8, 5, 6], true),
            ("s_missing", 400, tmp_dir.join("gone.webp").to_string_lossy().to_string(), vec![9u8], false),
        ] {
            storage.insert_message(&sample_msg(id, chat, "[Figurinha]", ts, false))?;
            storage.upsert_message_media(&StoredMediaRecord {
                chat_jid: chat.into(),
                message_id: id.into(),
                kind: ChatMediaKind::Sticker,
                mimetype: "image/webp".into(),
                direct_path: None,
                media_key: None,
                file_sha256: Some(sha),
                file_enc_sha256: None,
                file_length: Some(4),
                width: Some(512),
                height: Some(512),
                duration_secs: None,
                is_animated: anim,
                is_gif: false,
                caption: None,
                thumb_path: None,
                local_path: Some(path),
                download_error: None,
                file_name: None,
                waveform: None,
            })?;
        }

        let recent = storage.load_recent_stickers(10)?;
        assert_eq!(recent.len(), 2);
        assert_eq!(recent[0].message_id, "s2");
        assert!(recent[0].is_animated);
        assert_eq!(recent[1].message_id, "s1_dup");
        assert!(!recent[1].is_animated);

        // App settings default + round-trip
        let defaults = storage.load_app_settings();
        assert_eq!(defaults, AppSettings::default());
        let custom = AppSettings {
            theme_light: true,
            font_scale: 1.15,
            wallpaper_enabled: false,
            notifications_enabled: true,
            sound_enabled: false,
            minimize_to_tray: false,
            pause_external_media: false,
            auto_lock_minutes: 5,
        };
        storage.save_app_settings(&custom)?;
        assert_eq!(storage.load_app_settings(), custom);

        // Group participants for mentions never leak @lid
        storage.upsert_contact(
            "111222333444555@lid",
            Some("João Silva"),
            None,
            None,
            Some("5511999990001"),
            Some("111222333444555"),
        )?;
        storage.save_group_metadata(
            chat,
            None,
            None,
            &[
                ("111222333444555@lid".into(), Some("5511999990001".into()), Some("111222333444555".into()), true, false),
                ("999888777666555@lid".into(), None, Some("999888777666555".into()), false, false),
                ("5511999990002@s.whatsapp.net".into(), Some("5511999990002".into()), None, false, false),
            ],
        )?;
        let mentions = storage.list_group_participants_for_mentions(chat)?;
        assert_eq!(mentions.len(), 2);
        assert!(mentions.iter().all(|(_, name)| !name.contains("@lid")));
        assert!(mentions.iter().any(|(_, name)| name == "João Silva"));
        assert!(mentions.iter().any(|(_, name)| name == "+55 11 99999-0002"));

        let _ = std::fs::remove_dir_all(&tmp_dir);
        Ok(())
    }

    #[test]
    fn call_logs_collapse_consecutive_same_day_and_resolve_lid() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;
        storage.upsert_contact(
            "111222333444555@lid",
            Some("Maria Souza"),
            None,
            None,
            Some("5511988887777"),
            Some("111222333444555"),
        )?;

        let day1_t1 = Local
            .with_ymd_and_hms(2026, 12, 22, 10, 0, 0)
            .single()
            .unwrap()
            .timestamp();
        let day1_t2 = Local
            .with_ymd_and_hms(2026, 12, 22, 10, 15, 0)
            .single()
            .unwrap()
            .timestamp();
        let day1_t3 = Local
            .with_ymd_and_hms(2026, 12, 22, 11, 0, 0)
            .single()
            .unwrap()
            .timestamp();
        let day2_t1 = Local
            .with_ymd_and_hms(2026, 12, 21, 9, 0, 0)
            .single()
            .unwrap()
            .timestamp();

        // Consecutive missed calls from same contact (LID & PN) on same local day -> collapse to group_count 2
        storage.upsert_call_log("c1", "111222333444555@lid", false, false, false, CallOutcome::Missed, day1_t1, 0)?;
        storage.upsert_call_log("c2", "5511988887777@s.whatsapp.net", false, true, false, CallOutcome::Missed, day1_t2, 0)?;
        // Different outcome interrupts collapsing
        storage.upsert_call_log("c3", "5511988887777@s.whatsapp.net", false, false, false, CallOutcome::Connected, day1_t3, 125)?;
        // Previous day -> separate entry
        storage.upsert_call_log("c4", "999000111222333@lid", false, false, false, CallOutcome::Missed, day2_t1, 0)?;

        let logs = storage.load_call_logs(20)?;
        assert_eq!(logs.len(), 3);
        assert_eq!(logs[0].call_id, "c3");
        assert_eq!(logs[0].display_name, "Maria Souza");
        assert_eq!(logs[0].group_count, 1);
        assert_eq!(logs[0].duration_secs, 125);

        assert_eq!(logs[1].call_id, "c2");
        assert_eq!(logs[1].display_name, "Maria Souza");
        assert_eq!(logs[1].group_count, 2);
        assert!(logs[1].is_video);

        assert_eq!(logs[2].call_id, "c4");
        assert_eq!(logs[2].display_name, "Contato");
        assert!(!logs[2].display_name.contains("@lid"));

        // limit works after collapsing
        assert_eq!(storage.load_call_logs(2)?.len(), 2);

        storage.clear_all()?;
        assert!(storage.load_call_logs(10)?.is_empty());
        Ok(())
    }

    #[test]
    fn status_groups_24h_ordering_lid_ring_and_newsletter_exclusion() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;
        let now = Utc::now().timestamp();

        // Link LID <-> PN for Alice
        storage.upsert_contact(
            "222333444555666@lid",
            Some("Alice"),
            None,
            None,
            Some("5511977776666"),
            Some("222333444555666"),
        )?;
        storage.upsert_chat_on_message("222333444555666@lid", None, "Oi", now - 100, false, false)?;
        storage.upsert_chat_on_message("5511966665555@s.whatsapp.net", Some("Bob"), "E aí", now - 90, false, false)?;
        storage.upsert_chat_on_message("120363000111222333@g.us", Some("Grupo X"), "Msg", now - 80, false, true)?;
        storage.upsert_chat_on_message("120363398481030915@newsletter", Some("Canal Tech"), "Post", now - 70, false, false)?;

        // Alice posts 2 active statuses via PN (one viewed, one unviewed) + 1 expired (>24h)
        storage.upsert_status_update(&StoredStatusRecord {
            id: "st_old".into(),
            sender_jid: "5511977776666@s.whatsapp.net".into(),
            kind: StatusMediaKind::Text,
            body: "Expirado".into(),
            bg_argb: Some(0xFF1F2C34),
            mimetype: None,
            direct_path: None,
            media_key: None,
            file_sha256: None,
            file_enc_sha256: None,
            file_length: None,
            thumb_path: None,
            local_path: None,
            timestamp: now - 90_000,
            viewed_at: None,
            from_me: false,
        })?;
        storage.upsert_status_update(&StoredStatusRecord {
            id: "st_a1".into(),
            sender_jid: "5511977776666@s.whatsapp.net".into(),
            kind: StatusMediaKind::Text,
            body: "Primeiro".into(),
            bg_argb: Some(0xFF005C4B),
            mimetype: None,
            direct_path: None,
            media_key: None,
            file_sha256: None,
            file_enc_sha256: None,
            file_length: None,
            thumb_path: None,
            local_path: None,
            timestamp: now - 600,
            viewed_at: Some(now - 500),
            from_me: false,
        })?;
        storage.upsert_status_update(&StoredStatusRecord {
            id: "st_a2".into(),
            sender_jid: "5511977776666:1@s.whatsapp.net".into(),
            kind: StatusMediaKind::Image,
            body: "Foto!".into(),
            bg_argb: None,
            mimetype: Some("image/jpeg".into()),
            direct_path: Some("/v/t62/abc".into()),
            media_key: Some(vec![1, 2, 3]),
            file_sha256: None,
            file_enc_sha256: None,
            file_length: Some(4096),
            thumb_path: None,
            local_path: None,
            timestamp: now - 300,
            viewed_at: None,
            from_me: false,
        })?;
        // Own status -> must appear first with is_me = true
        storage.upsert_status_update(&StoredStatusRecord {
            id: "st_me".into(),
            sender_jid: "me@s.whatsapp.net".into(),
            kind: StatusMediaKind::Text,
            body: "Meu post".into(),
            bg_argb: Some(0xFF202C33),
            mimetype: None,
            direct_path: None,
            media_key: None,
            file_sha256: None,
            file_enc_sha256: None,
            file_length: None,
            thumb_path: None,
            local_path: None,
            timestamp: now - 1000,
            viewed_at: None,
            from_me: true,
        })?;
        // Unknown LID sender -> must NOT leak @lid
        storage.upsert_status_update(&StoredStatusRecord {
            id: "st_lid".into(),
            sender_jid: "777888999000111@lid".into(),
            kind: StatusMediaKind::Video,
            body: String::new(),
            bg_argb: None,
            mimetype: Some("video/mp4".into()),
            direct_path: None,
            media_key: None,
            file_sha256: None,
            file_enc_sha256: None,
            file_length: None,
            thumb_path: None,
            local_path: None,
            timestamp: now - 200,
            viewed_at: None,
            from_me: false,
        })?;

        // Check crypto & media path update
        let crypto = storage.get_status_crypto("st_a2")?.expect("crypto present");
        assert_eq!(crypto.kind, ChatMediaKind::Image);
        assert_eq!(crypto.direct_path.as_deref(), Some("/v/t62/abc"));
        assert_eq!(crypto.file_length, Some(4096));
        storage.update_status_media_paths("st_a2", Some("/cache/st_a2.jpg"), Some("/cache/st_a2_t.jpg"))?;
        let crypto2 = storage.get_status_crypto("st_a2")?.unwrap();
        assert_eq!(crypto2.local_path.as_deref(), Some("/cache/st_a2.jpg"));
        assert_eq!(crypto2.thumb_path.as_deref(), Some("/cache/st_a2_t.jpg"));

        // Check active status groups ordering
        let groups = storage.load_active_status_groups(now)?;
        assert_eq!(groups.len(), 3);
        assert!(groups[0].is_me);
        assert_eq!(groups[0].sender_name, "Meu status");
        assert_eq!(groups[0].unviewed_count, 0);

        let alice_group = groups.iter().find(|g| g.sender_name == "Alice").unwrap();
        assert_eq!(alice_group.items.len(), 2);
        // Oldest -> newest inside contact
        assert_eq!(alice_group.items[0].id, "st_a1");
        assert_eq!(alice_group.items[1].id, "st_a2");
        assert_eq!(alice_group.unviewed_count, 1);

        let unknown_group = groups.iter().find(|g| g.sender_jid == "777888999000111@lid").unwrap();
        assert_eq!(unknown_group.sender_name, "Contato");
        assert!(!unknown_group.sender_name.contains("@lid"));

        // Check load_chats: LID chat gets has_unviewed_status = true via PN status, Bob = false, group = false, newsletter excluded
        let chats = storage.load_chats()?;
        assert!(chats.iter().all(|c| !c.jid.ends_with("@newsletter")));
        assert_eq!(chats.len(), 3);
        assert!(chats.iter().find(|c| c.jid == "222333444555666@lid").unwrap().has_unviewed_status);
        assert!(!chats.iter().find(|c| c.jid == "5511966665555@s.whatsapp.net").unwrap().has_unviewed_status);
        assert!(!chats.iter().find(|c| c.jid == "120363000111222333@g.us").unwrap().has_unviewed_status);

        // Marking Alice's status viewed clears ring on load_chats
        storage.mark_status_viewed("st_a2", now)?;
        let chats_after = storage.load_chats()?;
        assert!(!chats_after.iter().find(|c| c.jid == "222333444555666@lid").unwrap().has_unviewed_status);

        storage.clear_all()?;
        assert!(storage.load_active_status_groups(now)?.is_empty());
        Ok(())
    }

    #[test]
    fn channels_posts_and_communities_round_trip() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;

        let ch = ChannelSummary {
            jid: "120363398481030915@newsletter".into(),
            name: "Rust Brasil".into(),
            description: Some("Novidades de Rust".into()),
            avatar_path: None,
            subscriber_count: 1500,
            is_muted: false,
            is_verified: true,
            last_message: "Saiu versão nova!".into(),
            last_timestamp: 500,
            unread_count: 2,
        };
        storage.upsert_channel(&ch)?;
        storage.set_channel_muted(&ch.jid, true)?;
        let channels = storage.load_channels()?;
        assert_eq!(channels.len(), 1);
        assert!(channels[0].is_muted);
        assert!(channels[0].is_verified);
        assert_eq!(channels[0].subscriber_count, 1500);

        storage.upsert_channel_post(&ChannelPost {
            id: "p2".into(),
            channel_jid: ch.jid.clone(),
            server_id: Some(42),
            body: "Post 2".into(),
            timestamp: 200,
            media_kind: Some(ChatMediaKind::Image),
            local_path: Some("/tmp/p2.jpg".into()),
            thumb_path: None,
            views_count: 300,
            reactions: vec![("🔥".into(), 12), ("❤️".into(), 5)],
            direct_path: None,
            file_sha256: None,
            file_length: None,
            mimetype: None,
            my_reaction: None,
        })?;
        storage.upsert_channel_post(&ChannelPost {
            id: "p1".into(),
            channel_jid: ch.jid.clone(),
            server_id: Some(41),
            body: "Post 1".into(),
            timestamp: 100,
            media_kind: None,
            local_path: None,
            thumb_path: None,
            views_count: 500,
            reactions: vec![],
            direct_path: None,
            file_sha256: None,
            file_length: None,
            mimetype: None,
            my_reaction: None,
        })?;
        let posts = storage.load_channel_posts(&ch.jid, 10)?;
        assert_eq!(posts.len(), 2);
        assert_eq!(posts[0].id, "p1");
        assert_eq!(posts[1].id, "p2");
        assert_eq!(posts[1].media_kind, Some(ChatMediaKind::Image));
        assert_eq!(posts[1].reactions, vec![("🔥".into(), 12), ("❤️".into(), 5)]);

        storage.delete_channel(&ch.jid)?;
        assert!(storage.load_channels()?.is_empty());
        assert!(storage.load_channel_posts(&ch.jid, 10)?.is_empty());

        // Communities + subgroups
        storage.upsert_community("120363000999888777@g.us", "Devs SP", Some("Comunidade de devs"), None)?;
        storage.replace_community_subgroups(
            "120363000999888777@g.us",
            &[
                CommunitySubgroup {
                    jid: "120363111@g.us".into(),
                    name: "Geral".into(),
                    avatar_path: None,
                    is_announcement: false,
                    participant_count: 42,
                    joined: true,
                },
                CommunitySubgroup {
                    jid: "120363222@g.us".into(),
                    name: "Avisos".into(),
                    avatar_path: None,
                    is_announcement: true,
                    participant_count: 100,
                    joined: true,
                },
            ],
        )?;
        let comms = storage.load_communities()?;
        assert_eq!(comms.len(), 1);
        assert_eq!(comms[0].name, "Devs SP");
        assert_eq!(comms[0].subgroups.len(), 2);
        // Announcement subgroup ordered first
        assert!(comms[0].subgroups[0].is_announcement);
        assert_eq!(comms[0].subgroups[0].name, "Avisos");

        storage.clear_all()?;
        assert!(storage.load_communities()?.is_empty());
        Ok(())
    }

    #[test]
    fn hides_status_broadcast_from_chats_and_backfills_status_updates() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;
        let now = Utc::now().timestamp();

        storage.upsert_chat_on_message("status@broadcast", Some("status"), "[Vídeo]", now - 60, false, false)?;
        storage.upsert_chat_on_message("5511999990001@s.whatsapp.net", Some("Pai"), "Oi", now - 120, false, false)?;
        storage.insert_message(&ChatMessage {
            id: "st_bf_1".into(),
            chat_jid: "status@broadcast".into(),
            sender: "5511999990001@s.whatsapp.net".into(),
            sender_name: "Pai".into(),
            body: "[Vídeo] Churrasco".into(),
            timestamp: now - 60,
            from_me: false,
            status: MessageReceiptStatus::Sent,
            is_forwarded: false,
            is_deleted: false,
            is_edited: false,
            edited_at: None,
            quoted_id: None,
            quoted_sender: None,
            quoted_body: None,
            media: None,
            reactions: vec![],
            is_starred: false,
            is_pinned: false,
            is_view_once: false,
            poll: None,
            contact_card: None,
            location: None,
        })?;

        assert_eq!(storage.backfill_status_updates_from_messages()?, 1);
        assert_eq!(storage.backfill_status_updates_from_messages()?, 0);

        let chats = storage.load_chats()?;
        assert_eq!(chats.len(), 1);
        assert_eq!(chats[0].jid, "5511999990001@s.whatsapp.net");
        assert!(chats[0].has_unviewed_status);

        let groups = storage.load_active_status_groups(now)?;
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].items[0].kind, StatusMediaKind::Video);
        assert_eq!(groups[0].items[0].body, "Churrasco");
        Ok(())
    }

    #[test]
    fn contact_directory_cache_invalidates_on_mutations_and_is_send() -> Result<()> {
        fn assert_send<T: Send>() {}
        assert_send::<AppStorage>();

        let storage = AppStorage::open_in_memory()?;
        assert!(storage
            .contact_directory()
            .resolve_jid("5511999990009@s.whatsapp.net")
            .is_none());

        storage.upsert_contact(
            "5511999990009@s.whatsapp.net",
            Some("Maria Silva"),
            None,
            None,
            Some("5511999990009"),
            None,
        )?;
        assert!(storage.cached_dir.lock().unwrap().is_none());
        assert_eq!(
            storage
                .resolve_display_name_fast("5511999990009@s.whatsapp.net")
                .as_deref(),
            Some("Maria Silva")
        );

        // Cache hit keeps returning the resolved name
        assert!(storage.cached_dir.lock().unwrap().is_some());
        assert_eq!(
            storage
                .resolve_display_name_fast("5511999990009@s.whatsapp.net")
                .as_deref(),
            Some("Maria Silva")
        );

        storage.update_contact_about("5511999990009@s.whatsapp.net", "Ocupada")?;
        assert!(storage.cached_dir.lock().unwrap().is_none());
        assert_eq!(
            storage
                .contact_directory()
                .about_for_jid("5511999990009@s.whatsapp.net")
                .as_deref(),
            Some("Ocupada")
        );

        storage.clear_all()?;
        assert!(storage.cached_dir.lock().unwrap().is_none());
        assert!(storage
            .contact_directory()
            .resolve_jid("5511999990009@s.whatsapp.net")
            .is_none());
        Ok(())
    }

    #[test]
    fn backfills_channel_posts_from_messages_and_updates_channel_preview() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;
        let nl_jid = "120363000000000123@newsletter";
        storage.upsert_channel(&ChannelSummary {
            jid: nl_jid.into(),
            name: "Canal Teste".into(),
            description: None,
            avatar_path: None,
            subscriber_count: 100,
            is_muted: false,
            is_verified: false,
            last_message: String::new(),
            last_timestamp: 0,
            unread_count: 0,
        })?;
        storage.insert_message(&sample_msg("ch_p1", nl_jid, "Primeiro post", 1000, false))?;
        storage.insert_message(&sample_msg("ch_p2", nl_jid, "Post com mídia", 2000, false))?;
        storage.upsert_message_media(&StoredMediaRecord {
            chat_jid: nl_jid.into(),
            message_id: "ch_p2".into(),
            kind: ChatMediaKind::Image,
            mimetype: "image/jpeg".into(),
            direct_path: Some("/v/t62/test".into()),
            media_key: None,
            file_sha256: None,
            file_enc_sha256: None,
            file_length: Some(1234),
            width: Some(800),
            height: Some(600),
            duration_secs: None,
            is_animated: false,
            is_gif: false,
            caption: None,
            thumb_path: Some("thumb_p2.jpg".into()),
            local_path: Some("local_p2.jpg".into()),
            download_error: None,
            file_name: None,
            waveform: None,
        })?;
        // Mensagem de DM comum não deve ser migrada
        storage.insert_message(&sample_msg("dm_1", "5511999990001@s.whatsapp.net", "Oi", 3000, false))?;

        assert_eq!(storage.backfill_channel_posts_from_messages()?, 2);
        // Idempotente
        assert_eq!(storage.backfill_channel_posts_from_messages()?, 0);

        let posts = storage.load_channel_posts(nl_jid, 10)?;
        assert_eq!(posts.len(), 2);
        assert_eq!(posts[0].id, "ch_p1");
        assert_eq!(posts[1].id, "ch_p2");
        assert_eq!(posts[1].media_kind, Some(ChatMediaKind::Image));
        assert_eq!(posts[1].thumb_path.as_deref(), Some("thumb_p2.jpg"));
        assert_eq!(posts[1].local_path.as_deref(), Some("local_p2.jpg"));

        let channels = storage.load_channels()?;
        assert_eq!(channels[0].last_message, "Post com mídia");
        assert_eq!(channels[0].last_timestamp, 2000);
        Ok(())
    }

    #[test]
    fn lists_unviewed_media_status_ids_for_prefetch() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;
        let now = Utc::now().timestamp();

        let make_rec = |id: &str, kind: StatusMediaKind, ts: i64, viewed: Option<i64>, from_me: bool, local: Option<&str>| {
            StoredStatusRecord {
                id: id.into(),
                sender_jid: "5511999990002@s.whatsapp.net".into(),
                kind,
                body: String::new(),
                bg_argb: None,
                mimetype: Some("image/jpeg".into()),
                direct_path: Some("/v/t62/s".into()),
                media_key: Some(vec![1u8; 32]),
                file_sha256: Some(vec![2u8; 32]),
                file_enc_sha256: Some(vec![3u8; 32]),
                file_length: Some(100),
                thumb_path: None,
                local_path: local.map(ToOwned::to_owned),
                timestamp: ts,
                viewed_at: viewed,
                from_me,
            }
        };

        storage.upsert_status_update(&make_rec("want_new", StatusMediaKind::Video, now - 10, None, false, None))?;
        storage.upsert_status_update(&make_rec("want_old", StatusMediaKind::Image, now - 20, None, false, None))?;
        storage.upsert_status_update(&make_rec("skip_viewed", StatusMediaKind::Image, now - 5, Some(now), false, None))?;
        storage.upsert_status_update(&make_rec("skip_me", StatusMediaKind::Image, now - 5, None, true, None))?;
        storage.upsert_status_update(&make_rec("skip_local", StatusMediaKind::Image, now - 5, None, false, Some("cached.jpg")))?;
        storage.upsert_status_update(&make_rec("skip_text", StatusMediaKind::Text, now - 5, None, false, None))?;
        storage.upsert_status_update(&make_rec("skip_expired", StatusMediaKind::Image, now - 90_000, None, false, None))?;

        let ids = storage.list_unviewed_media_status_ids(now, 6);
        assert_eq!(ids, vec!["want_new", "want_old"]);
        assert_eq!(storage.list_unviewed_media_status_ids(now, 1), vec!["want_new"]);
        Ok(())
    }

    #[test]
    fn blocks_clears_and_deletes_chat_locally() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;
        let jid = "5511999990010@s.whatsapp.net";
        storage.upsert_chat(&Chat {
            jid: jid.into(),
            name: "Contato Teste".into(),
            phone_number: Some("5511999990010".into()),
            avatar_path: None,
            last_message: "Oi".into(),
            last_sender_name: None,
            last_from_me: false,
            last_message_status: MessageReceiptStatus::Sent,
            last_timestamp: 100,
            unread_count: 3,
            is_group: false,
            is_pinned: false,
            is_muted: false,
            is_favorite: false,
            is_archived: false,
            pinned_message_id: Some("m1".into()),
            has_unviewed_status: false,
            is_blocked: false,
            draft: None,
            ephemeral_expiration: 0,
        })?;
        storage.insert_message(&sample_msg("m1", jid, "Oi", 100, false))?;
        storage.upsert_message_media(&StoredMediaRecord {
            chat_jid: jid.into(),
            message_id: "m1".into(),
            kind: ChatMediaKind::Image,
            mimetype: "image/jpeg".into(),
            direct_path: None,
            media_key: None,
            file_sha256: None,
            file_enc_sha256: None,
            file_length: Some(10),
            width: None,
            height: None,
            duration_secs: None,
            is_animated: false,
            is_gif: false,
            caption: None,
            thumb_path: None,
            local_path: None,
            download_error: None,
            file_name: None,
            waveform: None,
        })?;
        storage.conn.execute(
            "INSERT INTO message_receipts (message_id, chat_jid, recipient_jid, delivered_at)
             VALUES (?1, ?2, ?3, ?4)",
            params!["m1", jid, jid, 101i64],
        )?;
        storage.upsert_message_reaction(jid, "m1", jid, "👍", 102)?;
        storage.upsert_poll(jid, "m1", "Pergunta?", 1, &["A".into(), "B".into()])?;
        storage.upsert_poll_vote(jid, "m1", jid, &["A".into()], 103)?;
        storage.conn.execute(
            "INSERT INTO message_extras (chat_jid, message_id, kind, data_json)
             VALUES (?1, ?2, ?3, ?4)",
            params![jid, "m1", "location", "{}"],
        )?;

        storage.set_chat_blocked(jid, true)?;
        assert!(storage.load_chats()?[0].is_blocked);
        // Upsert com is_blocked=false não deve desbloquear silenciosamente
        storage.upsert_chat_on_message(jid, None, "Nova", 200, true, false)?;
        assert!(storage.load_chats()?[0].is_blocked);

        storage.set_chat_blocked(jid, false)?;
        assert!(!storage.load_chats()?[0].is_blocked);

        storage.clear_chat_messages(jid)?;
        assert!(storage.load_messages(jid, 50)?.is_empty());
        for table in [
            "messages",
            "message_media",
            "message_receipts",
            "message_reactions",
            "polls",
            "poll_votes",
            "message_extras",
        ] {
            let count: i64 = storage.conn.query_row(
                &format!("SELECT COUNT(*) FROM {table} WHERE chat_jid = ?1"),
                params![jid],
                |row| row.get(0),
            )?;
            assert_eq!(count, 0, "expected {table} cleared for {jid}");
        }
        let chats = storage.load_chats()?;
        assert_eq!(chats.len(), 1);
        assert_eq!(chats[0].last_message, "");
        assert_eq!(chats[0].last_sender_name, None);
        assert!(!chats[0].last_from_me);
        assert_eq!(chats[0].unread_count, 0);
        assert_eq!(chats[0].pinned_message_id, None);

        storage.insert_message(&sample_msg("m2", jid, "Depois", 300, false))?;
        storage.delete_chat_local(jid)?;
        assert!(storage.load_chats()?.is_empty());
        assert!(storage.load_messages(jid, 50)?.is_empty());
        Ok(())
    }

    #[test]
    fn channel_posts_hd_metadata_chronological_order_and_channel_preservation() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;
        let nl_jid = "120363999000111222@newsletter";

        storage.upsert_channel(&ChannelSummary {
            jid: nl_jid.into(),
            name: "Promoções De Perfumes".into(),
            description: Some("Ofertas diárias".into()),
            avatar_path: Some("avatar_nl.png".into()),
            subscriber_count: 54_321,
            is_muted: false,
            is_verified: true,
            last_message: "Oferta top".into(),
            last_timestamp: 300,
            unread_count: 1,
        })?;
        // Upsert parcial/frio não deve apagar nome real, inscritos, descrição ou prévia
        storage.upsert_channel(&ChannelSummary {
            jid: nl_jid.into(),
            name: "Canal".into(),
            description: None,
            avatar_path: None,
            subscriber_count: 0,
            is_muted: false,
            is_verified: false,
            last_message: String::new(),
            last_timestamp: 310,
            unread_count: 0,
        })?;
        let chs = storage.load_channels()?;
        assert_eq!(chs[0].name, "Promoções De Perfumes");
        assert_eq!(chs[0].description.as_deref(), Some("Ofertas diárias"));
        assert_eq!(chs[0].avatar_path.as_deref(), Some("avatar_nl.png"));
        assert_eq!(chs[0].subscriber_count, 54_321);
        assert_eq!(chs[0].last_message, "Oferta top");

        let sha = vec![0xAAu8; 32];
        storage.upsert_channel_post(&ChannelPost {
            id: "old".into(),
            channel_jid: nl_jid.into(),
            server_id: Some(1),
            body: "Antigo".into(),
            timestamp: 100,
            media_kind: None,
            local_path: None,
            thumb_path: None,
            views_count: 10,
            reactions: vec![],
            direct_path: None,
            file_sha256: None,
            file_length: None,
            mimetype: None,
            my_reaction: None,
        })?;
        storage.upsert_channel_post(&ChannelPost {
            id: "mid".into(),
            channel_jid: nl_jid.into(),
            server_id: Some(2),
            body: "Meio".into(),
            timestamp: 200,
            media_kind: Some(ChatMediaKind::Image),
            local_path: Some("hd_mid.jpg".into()),
            thumb_path: Some("thumb_mid.jpg".into()),
            views_count: 50,
            reactions: vec![("🔥".into(), 3)],
            direct_path: Some("/v/t62/mid".into()),
            file_sha256: Some(sha.clone()),
            file_length: Some(98_765),
            mimetype: Some("image/jpeg".into()),
            my_reaction: Some("🔥".into()),
        })?;
        storage.upsert_channel_post(&ChannelPost {
            id: "new".into(),
            channel_jid: nl_jid.into(),
            server_id: Some(3),
            body: "Recente".into(),
            timestamp: 300,
            media_kind: None,
            local_path: None,
            thumb_path: None,
            views_count: 80,
            reactions: vec![],
            direct_path: None,
            file_sha256: None,
            file_length: None,
            mimetype: None,
            my_reaction: None,
        })?;

        // Re-upsert com campos None não pode limpar local_path, my_reaction nem metadados HD
        storage.upsert_channel_post(&ChannelPost {
            id: "mid".into(),
            channel_jid: nl_jid.into(),
            server_id: None,
            body: String::new(),
            timestamp: 200,
            media_kind: None,
            local_path: None,
            thumb_path: None,
            views_count: 60,
            reactions: vec![("🔥".into(), 4)],
            direct_path: None,
            file_sha256: None,
            file_length: None,
            mimetype: None,
            my_reaction: None,
        })?;

        let post = storage.get_channel_post(nl_jid, "mid")?.expect("post mid");
        assert_eq!(post.body, "Meio");
        assert_eq!(post.local_path.as_deref(), Some("hd_mid.jpg"));
        assert_eq!(post.direct_path.as_deref(), Some("/v/t62/mid"));
        assert_eq!(post.file_sha256.as_deref(), Some(sha.as_slice()));
        assert_eq!(post.file_length, Some(98_765));
        assert_eq!(post.mimetype.as_deref(), Some("image/jpeg"));
        assert_eq!(post.my_reaction.as_deref(), Some("🔥"));
        assert_eq!(post.views_count, 60);

        storage.update_channel_post_local_path(nl_jid, "new", "hd_new.jpg")?;
        storage.update_channel_post_reaction(
            nl_jid,
            "new",
            Some("❤️"),
            &[("❤️".into(), 1)],
        )?;
        let post_new = storage.get_channel_post(nl_jid, "new")?.expect("post new");
        assert_eq!(post_new.local_path.as_deref(), Some("hd_new.jpg"));
        assert_eq!(post_new.my_reaction.as_deref(), Some("❤️"));
        assert_eq!(post_new.reactions, vec![("❤️".into(), 1)]);

        // Limite retorna os 2 mais novos em ordem cronológica ASC
        let recent = storage.load_channel_posts(nl_jid, 2)?;
        assert_eq!(recent.len(), 2);
        assert_eq!(recent[0].id, "mid");
        assert_eq!(recent[1].id, "new");
        Ok(())
    }

    #[test]
    fn nested_run_in_transaction_uses_savepoint_and_rolls_back_cleanly() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;

        // (a) Transação aninhada com commit interno persiste ambos os valores
        storage.run_in_transaction(|s| {
            s.set_meta("outer_ok", "1")?;
            s.run_in_transaction(|inner| {
                inner.set_meta("inner_ok", "2")?;
                Ok(())
            })?;
            Ok(())
        })?;
        assert_eq!(storage.get_meta("outer_ok")?.as_deref(), Some("1"));
        assert_eq!(storage.get_meta("inner_ok")?.as_deref(), Some("2"));

        // (b) Erro na transação interna desfaz só o savepoint e preserva a escrita externa
        storage.run_in_transaction(|s| {
            s.set_meta("outer_keep", "yes")?;
            let inner_res: Result<()> = s.run_in_transaction(|inner| {
                inner.set_meta("inner_abort", "no")?;
                Err(anyhow::anyhow!("erro simulado no savepoint"))
            });
            assert!(inner_res.is_err());
            Ok(())
        })?;
        assert_eq!(storage.get_meta("outer_keep")?.as_deref(), Some("yes"));
        assert_eq!(storage.get_meta("inner_abort")?, None);

        // Profundidade voltou a 0: nova transação normal funciona normalmente
        storage.run_in_transaction(|s| {
            s.set_meta("after", "ok")?;
            Ok(())
        })?;
        assert_eq!(storage.get_meta("after")?.as_deref(), Some("ok"));
        Ok(())
    }

    #[test]
    fn persists_clears_and_loads_chat_drafts_and_ephemeral_expiration() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;
        let jid = "5511999990001@s.whatsapp.net";
        storage.upsert_chat(&Chat {
            jid: jid.into(),
            name: "João".into(),
            phone_number: Some("5511999990001".into()),
            avatar_path: None,
            last_message: "oi".into(),
            last_sender_name: None,
            last_from_me: false,
            last_message_status: MessageReceiptStatus::Sent,
            last_timestamp: 100,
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
        })?;

        storage.upsert_chat_draft(jid, "rascunho importante")?;
        storage.set_chat_ephemeral_expiration(jid, 604_800)?;
        assert_eq!(storage.get_chat_ephemeral_expiration(jid), 604_800);

        let chats = storage.load_chats()?;
        assert_eq!(chats[0].draft.as_deref(), Some("rascunho importante"));
        assert_eq!(chats[0].ephemeral_expiration, 604_800);
        assert_eq!(
            storage.load_all_chat_drafts()?.get(jid).map(String::as_str),
            Some("rascunho importante")
        );

        // Limpar rascunho com string vazia/espaço remove do banco
        storage.upsert_chat_draft(jid, "   ")?;
        assert!(storage.load_all_chat_drafts()?.is_empty());
        assert_eq!(storage.load_chats()?[0].draft, None);
        Ok(())
    }

    #[test]
    fn migrates_relative_cache_paths_to_data_dir_when_files_exist() -> Result<()> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir().join(format!("wa_rustlevin_mig_{nanos}"));
        std::fs::create_dir_all(base.join("avatars_cache"))?;
        let avatar_abs = base.join("avatars_cache/alice_1.png");
        std::fs::write(&avatar_abs, b"png")?;

        let storage = AppStorage::open_in_memory()?;
        storage.set_avatar_found(
            "alice@s.whatsapp.net",
            "1",
            "avatars_cache/alice_1.png",
            100,
        )?;
        let count = storage.migrate_relative_cache_paths(&base)?;
        assert_eq!(count, 1);

        let entry = storage
            .get_avatar_cache("alice@s.whatsapp.net")?
            .expect("avatar entry");
        assert_eq!(
            entry.file_path.as_deref(),
            Some(avatar_abs.to_string_lossy().as_ref())
        );

        let _ = std::fs::remove_dir_all(&base);
        Ok(())
    }
