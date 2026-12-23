use std::fs;
use std::path::{Path, PathBuf};

const APP_DIR_NAME: &str = "whatsapp-rustlevin";
const SESSION_DB_FILE: &str = "whatsapp_session.db";
const MESSAGES_DB_FILE: &str = "zap_messages.db";
const AVATARS_DIR_NAME: &str = "avatars_cache";
const MEDIA_DIR_NAME: &str = "media_cache";
const SECURITY_DIR_NAME: &str = "security";

/// Retorna o diretório base persistente do aplicativo (`%APPDATA%\whatsapp-rustlevin` no Windows).
/// Pode ser sobrescrito via `WHATSAPP_RUSTLEVIN_DATA_DIR` (útil em testes isolados).
pub fn data_dir() -> PathBuf {
    if let Ok(custom) = std::env::var("WHATSAPP_RUSTLEVIN_DATA_DIR") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            let dir = PathBuf::from(trimmed);
            let _ = fs::create_dir_all(&dir);
            return dir;
        }
    }

    let base = std::env::var_os("APPDATA")
        .or_else(|| std::env::var_os("LOCALAPPDATA"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));

    let dir = base.join(APP_DIR_NAME);
    let _ = fs::create_dir_all(&dir);
    dir
}

pub fn session_db_path() -> PathBuf {
    data_dir().join(SESSION_DB_FILE)
}

pub fn messages_db_path() -> PathBuf {
    data_dir().join(MESSAGES_DB_FILE)
}

pub fn avatars_cache_dir() -> PathBuf {
    data_dir().join(AVATARS_DIR_NAME)
}

pub fn media_cache_dir() -> PathBuf {
    data_dir().join(MEDIA_DIR_NAME)
}

pub fn security_dir() -> PathBuf {
    data_dir().join(SECURITY_DIR_NAME)
}

/// Resolve um caminho salvo no banco: se já for absoluto ou existir no disco, mantém;
/// se for um caminho relativo legado (`avatars_cache/...` ou `media_cache/...`),
/// resolve dentro de `data_dir()`.
#[allow(dead_code)]
pub fn resolve_stored_path(raw: &str) -> PathBuf {
    resolve_stored_path_in(&data_dir(), raw)
}

pub fn resolve_stored_path_in(base: &Path, raw: &str) -> PathBuf {
    let p = Path::new(raw);
    if p.is_absolute() || p.exists() {
        return p.to_path_buf();
    }
    let normalized = raw.replace('\\', "/");
    if normalized.starts_with("avatars_cache/")
        || normalized.starts_with("media_cache/")
        || normalized == "avatars_cache"
        || normalized == "media_cache"
    {
        return base.join(normalized);
    }
    p.to_path_buf()
}

/// Migra bancos SQLite e caches legados do diretório de trabalho atual (`cwd`)
/// para `%APPDATA%\whatsapp-rustlevin` na primeira execução, sem apagar os originais.
pub fn migrate_legacy_data_if_needed() {
    let Ok(cwd) = std::env::current_dir() else {
        return;
    };
    let dst = data_dir();
    if migrate_legacy_data_in(&cwd, &dst) {
        tracing::info!("Dados legados copiados com segurança para {}", dst.display());
    }
}

pub fn migrate_legacy_data_in(src: &Path, dst: &Path) -> bool {
    if paths_equivalent(src, dst) {
        return false;
    }

    let dst_session = dst.join(SESSION_DB_FILE);
    let dst_messages = dst.join(MESSAGES_DB_FILE);
    if dst_session.exists() || dst_messages.exists() {
        return false;
    }

    let src_session = src.join(SESSION_DB_FILE);
    let src_messages = src.join(MESSAGES_DB_FILE);
    if !src_session.exists() && !src_messages.exists() {
        return false;
    }

    if fs::create_dir_all(dst).is_err() {
        return false;
    }

    let db_files = [
        SESSION_DB_FILE,
        "whatsapp_session.db-wal",
        "whatsapp_session.db-shm",
        MESSAGES_DB_FILE,
        "zap_messages.db-wal",
        "zap_messages.db-shm",
    ];
    for name in db_files {
        let from = src.join(name);
        if from.exists() {
            let _ = fs::copy(&from, dst.join(name));
        }
    }

    for folder in [AVATARS_DIR_NAME, MEDIA_DIR_NAME] {
        let from_dir = src.join(folder);
        if from_dir.is_dir() {
            copy_dir_recursive(&from_dir, &dst.join(folder));
        }
    }

    true
}

fn paths_equivalent(a: &Path, b: &Path) -> bool {
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => a == b,
    }
}

fn copy_dir_recursive(src: &Path, dst: &Path) {
    if fs::create_dir_all(dst).is_err() {
        return;
    }
    let Ok(entries) = fs::read_dir(src) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if ft.is_dir() {
            copy_dir_recursive(&from, &to);
        } else if ft.is_file() && !to.exists() {
            let _ = fs::copy(&from, &to);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("wa_rustlevin_paths_{tag}_{nanos}"));
        let _ = fs::create_dir_all(&dir);
        dir
    }

    #[test]
    fn resolve_stored_path_maps_legacy_relative_caches() {
        let base = make_temp_dir("resolve");
        assert_eq!(
            resolve_stored_path_in(&base, "avatars_cache/alice_1.png"),
            base.join("avatars_cache/alice_1.png")
        );
        assert_eq!(
            resolve_stored_path_in(&base, "media_cache\\images\\img.jpg"),
            base.join("media_cache/images/img.jpg")
        );
        let abs = base.join("custom/file.bin");
        assert_eq!(
            resolve_stored_path_in(&base, &abs.to_string_lossy()),
            abs
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn migrate_legacy_data_copies_dbs_and_caches_without_deleting_source() {
        let src = make_temp_dir("src");
        let dst = make_temp_dir("dst");

        fs::write(src.join(MESSAGES_DB_FILE), b"msgs").unwrap();
        fs::write(src.join(SESSION_DB_FILE), b"sess").unwrap();
        fs::create_dir_all(src.join("media_cache/images")).unwrap();
        fs::write(src.join("media_cache/images/a.jpg"), b"jpgdata").unwrap();
        fs::create_dir_all(src.join("avatars_cache")).unwrap();
        fs::write(src.join("avatars_cache/u.png"), b"pngdata").unwrap();

        assert!(migrate_legacy_data_in(&src, &dst));
        assert!(dst.join(MESSAGES_DB_FILE).exists());
        assert!(dst.join(SESSION_DB_FILE).exists());
        assert_eq!(
            fs::read(dst.join("media_cache/images/a.jpg")).unwrap(),
            b"jpgdata"
        );
        assert_eq!(fs::read(dst.join("avatars_cache/u.png")).unwrap(), b"pngdata");
        // Originais preservados
        assert!(src.join(MESSAGES_DB_FILE).exists());
        // Segunda execução é no-op idempotente
        assert!(!migrate_legacy_data_in(&src, &dst));

        let _ = fs::remove_dir_all(&src);
        let _ = fs::remove_dir_all(&dst);
    }
}
