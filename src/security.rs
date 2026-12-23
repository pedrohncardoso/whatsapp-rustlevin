use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::paths;

const APP_LOCK_FILE: &str = "app_lock.dpapi";
const PBKDF_ITERATIONS: u32 = 100_000;
const SALT_LEN: usize = 16;

#[derive(Debug, Serialize, Deserialize)]
struct AppLockRecord {
    version: u8,
    salt: [u8; SALT_LEN],
    hash: [u8; 32],
}

fn app_lock_path_in(dir: &Path) -> PathBuf {
    dir.join(APP_LOCK_FILE)
}

#[cfg(windows)]
pub fn dpapi_protect(plaintext: &[u8]) -> Result<Vec<u8>> {
    use std::ptr;
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData,
    };

    let input = CRYPT_INTEGER_BLOB {
        cbData: plaintext.len() as u32,
        pbData: plaintext.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: ptr::null_mut(),
    };

    unsafe {
        CryptProtectData(
            &input,
            windows::core::w!("WhatsAppRustlevin"),
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
        .context("falha ao proteger dados com Windows DPAPI")?;

        let bytes = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        let _ = LocalFree(HLOCAL(output.pbData.cast()));
        Ok(bytes)
    }
}

#[cfg(not(windows))]
pub fn dpapi_protect(plaintext: &[u8]) -> Result<Vec<u8>> {
    Ok(plaintext.to_vec())
}

#[cfg(windows)]
pub fn dpapi_unprotect(ciphertext: &[u8]) -> Result<Vec<u8>> {
    use std::ptr;
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptUnprotectData,
    };

    let input = CRYPT_INTEGER_BLOB {
        cbData: ciphertext.len() as u32,
        pbData: ciphertext.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: ptr::null_mut(),
    };

    unsafe {
        CryptUnprotectData(
            &input,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
        .context("falha ao descriptografar dados com Windows DPAPI")?;

        let bytes = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        let _ = LocalFree(HLOCAL(output.pbData.cast()));
        Ok(bytes)
    }
}

#[cfg(not(windows))]
pub fn dpapi_unprotect(ciphertext: &[u8]) -> Result<Vec<u8>> {
    Ok(ciphertext.to_vec())
}

#[cfg(windows)]
fn generate_random_salt() -> Result<[u8; SALT_LEN]> {
    use windows::Win32::Security::Cryptography::{
        BCRYPT_ALG_HANDLE, BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom,
    };
    let mut salt = [0u8; SALT_LEN];
    let status = unsafe {
        BCryptGenRandom(
            BCRYPT_ALG_HANDLE::default(),
            &mut salt,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    if status.is_err() {
        bail!("falha ao gerar sal criptográfico via BCryptGenRandom");
    }
    Ok(salt)
}

#[cfg(not(windows))]
fn generate_random_salt() -> Result<[u8; SALT_LEN]> {
    let mut hasher = Sha256::new();
    hasher.update(std::process::id().to_le_bytes());
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    hasher.update(now.as_nanos().to_le_bytes());
    let digest = hasher.finalize();
    let mut salt = [0u8; SALT_LEN];
    salt.copy_from_slice(&digest[..SALT_LEN]);
    Ok(salt)
}

/// Derivação iterada de chave via HMAC-SHA256 simplificado (PBKDF com 100.000 iterações).
fn derive_passcode_hash(passcode: &str, salt: &[u8; SALT_LEN]) -> [u8; 32] {
    let mut state = [0u8; 32];
    let mut h = Sha256::new();
    h.update(salt);
    h.update(passcode.as_bytes());
    state.copy_from_slice(&h.finalize());

    for round in 0..PBKDF_ITERATIONS {
        let mut h = Sha256::new();
        h.update(state);
        h.update(salt);
        h.update(passcode.as_bytes());
        h.update(round.to_le_bytes());
        state.copy_from_slice(&h.finalize());
    }
    state
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff: u8 = 0;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub fn is_app_lock_configured() -> bool {
    is_app_lock_configured_in(&paths::security_dir())
}

pub fn is_app_lock_configured_in(dir: &Path) -> bool {
    app_lock_path_in(dir).exists()
}

pub fn set_app_lock_passcode(passcode: &str) -> Result<()> {
    set_app_lock_passcode_in(&paths::security_dir(), passcode)
}

pub fn set_app_lock_passcode_in(dir: &Path, passcode: &str) -> Result<()> {
    if passcode.chars().count() < 4 {
        bail!("A senha deve ter pelo menos 4 caracteres.");
    }
    fs::create_dir_all(dir).context("falha ao criar diretório de segurança")?;
    let salt = generate_random_salt()?;
    let hash = derive_passcode_hash(passcode, &salt);
    let record = AppLockRecord {
        version: 1,
        salt,
        hash,
    };
    let json = serde_json::to_vec(&record).context("falha ao serializar credencial")?;
    let sealed = dpapi_protect(&json)?;
    let path = app_lock_path_in(dir);
    let tmp = path.with_extension("dpapi.tmp");
    fs::write(&tmp, sealed).context("falha ao gravar arquivo de bloqueio")?;
    fs::rename(&tmp, &path).context("falha ao finalizar arquivo de bloqueio")?;
    Ok(())
}

pub fn verify_app_lock_passcode(passcode: &str) -> bool {
    verify_app_lock_passcode_in(&paths::security_dir(), passcode)
}

pub fn verify_app_lock_passcode_in(dir: &Path, passcode: &str) -> bool {
    let path = app_lock_path_in(dir);
    let Ok(sealed) = fs::read(path) else {
        return false;
    };
    let Ok(json) = dpapi_unprotect(&sealed) else {
        return false;
    };
    let Ok(record) = serde_json::from_slice::<AppLockRecord>(&json) else {
        return false;
    };
    let candidate = derive_passcode_hash(passcode, &record.salt);
    constant_time_eq(&candidate, &record.hash)
}

pub fn clear_app_lock_passcode() -> Result<()> {
    clear_app_lock_passcode_in(&paths::security_dir())
}

pub fn clear_app_lock_passcode_in(dir: &Path) -> Result<()> {
    let path = app_lock_path_in(dir);
    if path.exists() {
        fs::remove_file(path).context("falha ao remover arquivo de bloqueio")?;
    }
    Ok(())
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
        let dir = std::env::temp_dir().join(format!("wa_rustlevin_sec_{tag}_{nanos}"));
        let _ = fs::create_dir_all(&dir);
        dir
    }

    #[test]
    fn dpapi_round_trip_protects_and_unprotects_bytes() -> Result<()> {
        let secret = b"whatsapp-rustlevin-dpapi-test-secret";
        let protected = dpapi_protect(secret)?;
        assert_ne!(protected.as_slice(), secret);
        let restored = dpapi_unprotect(&protected)?;
        assert_eq!(restored.as_slice(), secret);
        Ok(())
    }

    #[test]
    fn app_lock_set_verify_wrong_and_clear_in_tempdir() -> Result<()> {
        let dir = make_temp_dir("applock");
        assert!(!is_app_lock_configured_in(&dir));
        assert!(set_app_lock_passcode_in(&dir, "123").is_err());

        set_app_lock_passcode_in(&dir, "senha-segura-99")?;
        assert!(is_app_lock_configured_in(&dir));
        assert!(verify_app_lock_passcode_in(&dir, "senha-segura-99"));
        assert!(!verify_app_lock_passcode_in(&dir, "senha-errada"));
        assert!(!verify_app_lock_passcode_in(&dir, ""));

        clear_app_lock_passcode_in(&dir)?;
        assert!(!is_app_lock_configured_in(&dir));
        assert!(!verify_app_lock_passcode_in(&dir, "senha-segura-99"));

        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn constant_time_eq_compares_slices_correctly() {
        assert!(constant_time_eq(b"abcd", b"abcd"));
        assert!(!constant_time_eq(b"abcd", b"abce"));
        assert!(!constant_time_eq(b"abc", b"abcd"));
    }
}
