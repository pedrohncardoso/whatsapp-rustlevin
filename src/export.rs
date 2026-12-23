use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;

use anyhow::{Context, Result};
use chrono::{Local, TimeZone};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::models::ChatMessage;
use crate::paths;
use crate::storage::AppStorage;

const EXPORT_MAX_MESSAGES: usize = 100_000;

/// Formata as mensagens de uma conversa em texto legível (padrão WhatsApp PT-BR).
pub fn format_chat_transcript(chat_name: &str, messages: &[ChatMessage]) -> String {
    let mut out = String::new();
    out.push_str(&format!("Histórico de conversa — {chat_name}\n"));
    out.push_str("========================================\n\n");

    for msg in messages {
        let dt_str = Local
            .timestamp_opt(msg.timestamp, 0)
            .single()
            .map(|dt| dt.format("%d/%m/%Y, %H:%M").to_string())
            .unwrap_or_else(|| "??/??/????, ??:??".to_string());
        let sender = if msg.from_me {
            "Você"
        } else if !msg.sender_name.trim().is_empty() {
            msg.sender_name.trim()
        } else {
            chat_name
        };

        if msg.is_deleted {
            out.push_str(&format!("[{dt_str}] {sender}: [Mensagem apagada]\n"));
            continue;
        }

        let mut body = msg.body.clone();
        if let Some(ref media) = msg.media {
            let label = media
                .file_name
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .map(|s| s.to_string())
                .or_else(|| {
                    media
                        .local_path
                        .as_deref()
                        .and_then(|p| Path::new(p).file_name())
                        .and_then(|n| n.to_str())
                        .map(|s| s.to_string())
                });
            if let Some(name) = label {
                if body.trim().is_empty() {
                    body = format!("<anexado: {name}>");
                } else {
                    body = format!("{body} <anexado: {name}>");
                }
            }
        }

        out.push_str(&format!("[{dt_str}] {sender}: {body}\n"));
    }

    out
}

pub fn export_chat_to_txt(
    storage: &AppStorage,
    chat_jid: &str,
    chat_name: &str,
    dest: &Path,
) -> Result<usize> {
    let messages = storage.load_messages(chat_jid, EXPORT_MAX_MESSAGES)?;
    let transcript = format_chat_transcript(chat_name, &messages);
    if let Some(parent) = dest.parent() {
        let _ = fs::create_dir_all(parent);
    }
    fs::write(dest, transcript.as_bytes())
        .with_context(|| format!("falha ao salvar exportação em {}", dest.display()))?;
    Ok(messages.len())
}

pub fn export_chat_to_zip(
    storage: &AppStorage,
    chat_jid: &str,
    chat_name: &str,
    dest: &Path,
) -> Result<(usize, usize)> {
    let messages = storage.load_messages(chat_jid, EXPORT_MAX_MESSAGES)?;
    let transcript = format_chat_transcript(chat_name, &messages);

    if let Some(parent) = dest.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let file = File::create(dest)
        .with_context(|| format!("falha ao criar arquivo ZIP {}", dest.display()))?;
    let mut zip = ZipWriter::new(file);
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

    zip.start_file("conversa.txt", options)
        .context("falha ao escrever conversa.txt no ZIP")?;
    zip.write_all(transcript.as_bytes())
        .context("falha ao gravar conteúdo de conversa.txt no ZIP")?;

    let mut used_names: HashSet<String> = HashSet::new();
    let mut media_count = 0usize;

    for msg in &messages {
        if msg.is_deleted {
            continue;
        }
        let Some(ref media) = msg.media else {
            continue;
        };
        let Some(ref raw_path) = media.local_path else {
            continue;
        };
        let resolved = paths::resolve_stored_path(raw_path);
        if !resolved.is_file() {
            continue;
        }
        let base_name = media
            .file_name
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .and_then(|s| Path::new(s).file_name())
            .and_then(|n| n.to_str())
            .or_else(|| resolved.file_name().and_then(|n| n.to_str()))
            .unwrap_or("anexo.bin");
        let safe = sanitize_zip_filename(base_name);
        let unique = make_unique_name(&mut used_names, &safe);

        let Ok(bytes) = fs::read(&resolved) else {
            continue;
        };
        if zip.start_file(format!("midias/{unique}"), options).is_ok()
            && zip.write_all(&bytes).is_ok()
        {
            media_count += 1;
        }
    }

    zip.finish().context("falha ao finalizar arquivo ZIP")?;
    Ok((messages.len(), media_count))
}

fn sanitize_zip_filename(name: &str) -> String {
    let mut safe = String::with_capacity(name.len());
    for c in name.chars() {
        if c.is_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ') {
            safe.push(c);
        } else {
            safe.push('_');
        }
    }
    let trimmed = safe.trim().trim_matches('.');
    if trimmed.is_empty() {
        "anexo.bin".to_string()
    } else {
        trimmed.chars().take(100).collect()
    }
}

fn make_unique_name(used: &mut HashSet<String>, base: &str) -> String {
    if used.insert(base.to_string()) {
        return base.to_string();
    }
    let path = Path::new(base);
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("anexo");
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| format!(".{e}"))
        .unwrap_or_default();
    let mut counter = 2usize;
    loop {
        let candidate = format!("{stem}_{counter}{ext}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
        counter += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{ChatMediaKind, MediaDownloadState, MessageMediaInfo, MessageReceiptStatus};
    use crate::storage::StoredMediaRecord;
    use std::io::Read;
    use std::time::{SystemTime, UNIX_EPOCH};
    use zip::ZipArchive;

    fn make_temp_dir(tag: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("wa_rustlevin_exp_{tag}_{nanos}"));
        let _ = fs::create_dir_all(&dir);
        dir
    }

    fn sample_msg(id: &str, body: &str, from_me: bool, deleted: bool) -> ChatMessage {
        ChatMessage {
            id: id.into(),
            chat_jid: "5511999990000@s.whatsapp.net".into(),
            sender: if from_me { "me".into() } else { "5511999990000@s.whatsapp.net".into() },
            sender_name: if from_me { "Você".into() } else { "Maria".into() },
            body: body.into(),
            timestamp: 1_700_000_000,
            from_me,
            status: MessageReceiptStatus::Read,
            is_forwarded: false,
            is_deleted: deleted,
            is_edited: false,
            edited_at: None,
            reactions: Vec::new(),
            quoted_id: None,
            quoted_sender: None,
            quoted_body: None,
            media: None,
            is_starred: false,
            is_pinned: false,
            is_view_once: false,
            poll: None,
            contact_card: None,
            location: None,
        }
    }

    #[test]
    fn exports_chat_transcript_to_txt_with_formatting() -> Result<()> {
        let storage = AppStorage::open_in_memory()?;
        storage.insert_message(&sample_msg("m1", "Oi, tudo bem?", false, false))?;
        storage.insert_message(&sample_msg("m2", "Tudo ótimo!", true, false))?;
        storage.insert_message(&sample_msg("m3", "segredo", false, true))?;

        let dir = make_temp_dir("txt");
        let dest = dir.join("chat.txt");
        let count = export_chat_to_txt(&storage, "5511999990000@s.whatsapp.net", "Maria", &dest)?;
        assert_eq!(count, 3);

        let content = fs::read_to_string(&dest)?;
        assert!(content.contains("Maria: Oi, tudo bem?"));
        assert!(content.contains("Você: Tudo ótimo!"));
        assert!(content.contains("[Mensagem apagada]"));
        assert!(!content.contains("segredo"));

        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn exports_chat_and_local_media_to_valid_zip() -> Result<()> {
        let dir = make_temp_dir("zip");
        let media_file = dir.join("foto.jpg");
        fs::write(&media_file, b"fake-jpeg-bytes")?;

        let storage = AppStorage::open_in_memory()?;
        let mut msg = sample_msg("m1", "Olha essa foto", false, false);
        msg.media = Some(MessageMediaInfo {
            kind: ChatMediaKind::Image,
            mimetype: "image/jpeg".into(),
            file_length: Some(15),
            width: Some(10),
            height: Some(10),
            duration_secs: None,
            is_animated: false,
            is_gif: false,
            caption: Some("Olha essa foto".into()),
            thumb_path: None,
            local_path: Some(media_file.to_string_lossy().into_owned()),
            download_state: MediaDownloadState::Ready,
            file_name: Some("foto.jpg".into()),
            waveform: None,
        });
        storage.insert_message(&msg)?;
        storage.upsert_message_media(&StoredMediaRecord {
            chat_jid: msg.chat_jid.clone(),
            message_id: msg.id.clone(),
            kind: ChatMediaKind::Image,
            mimetype: "image/jpeg".into(),
            direct_path: None,
            media_key: None,
            file_sha256: None,
            file_enc_sha256: None,
            file_length: Some(15),
            width: Some(10),
            height: Some(10),
            duration_secs: None,
            is_animated: false,
            is_gif: false,
            caption: Some("Olha essa foto".into()),
            thumb_path: None,
            local_path: Some(media_file.to_string_lossy().into_owned()),
            download_error: None,
            file_name: Some("foto.jpg".into()),
            waveform: None,
        })?;

        let dest = dir.join("export.zip");
        let (msg_count, media_count) =
            export_chat_to_zip(&storage, &msg.chat_jid, "Maria", &dest)?;
        assert_eq!(msg_count, 1);
        assert_eq!(media_count, 1);

        let f = File::open(&dest)?;
        let mut archive = ZipArchive::new(f)?;
        let mut txt = String::new();
        archive.by_name("conversa.txt")?.read_to_string(&mut txt)?;
        assert!(txt.contains("Olha essa foto"));
        assert!(txt.contains("<anexado: foto.jpg>"));

        let mut img_bytes = Vec::new();
        archive
            .by_name("midias/foto.jpg")?
            .read_to_end(&mut img_bytes)?;
        assert_eq!(img_bytes, b"fake-jpeg-bytes");

        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }
}
