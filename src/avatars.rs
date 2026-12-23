use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result};
use image::imageops::FilterType;
use image::{DynamicImage, RgbaImage};

#[allow(dead_code)]
pub const AVATAR_CACHE_DIR: &str = "avatars_cache";
const AVATAR_SIZE: u32 = 80;
const FULL_AVATAR_MAX_DIM: u32 = 1024;

/// Sanitiza um componente de nome de arquivo para conter apenas alfanuméricos ASCII e `_`.
pub fn sanitize_file_component(s: &str) -> String {
    s.chars()
        .take(64)
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}

/// Retorna o caminho do PNG em cache incluindo `picture_id` para invalidar automaticamente
/// o `image::Handle` do `iced` quando a foto mudar.
pub fn avatar_file_path(jid: &str, picture_id: &str) -> PathBuf {
    let safe_jid = sanitize_file_component(jid);
    let safe_pic_id = sanitize_file_component(picture_id);
    crate::paths::avatars_cache_dir().join(format!("{safe_jid}_{safe_pic_id}.png"))
}

/// Retorna o caminho da foto em alta resolução (sem máscara circular) para o visualizador lightbox.
pub fn full_avatar_file_path(jid: &str, picture_id: &str) -> PathBuf {
    let safe_jid = sanitize_file_component(jid);
    let safe_pic_id = sanitize_file_component(picture_id);
    crate::paths::avatars_cache_dir().join(format!("full_{safe_jid}_{safe_pic_id}.png"))
}

/// Procura uma foto em alta resolução já salva em cache para `jid`.
pub fn find_existing_full_avatar(jid: &str) -> Option<String> {
    let prefix = format!("full_{}_", sanitize_file_component(jid));
    let entries = fs::read_dir(crate::paths::avatars_cache_dir()).ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str.starts_with(&prefix) && name_str.ends_with(".png") {
            let path = entry.path();
            if path.exists() {
                return Some(path.to_string_lossy().to_string());
            }
        }
    }
    None
}

/// Recorta a imagem no centro em formato quadrado, redimensiona para `AVATAR_SIZE x AVATAR_SIZE`
/// e aplica uma máscara circular com antialiasing no canal alfa.
pub fn make_circular_avatar(img: DynamicImage, size: u32) -> RgbaImage {
    let width = img.width();
    let height = img.height();
    let side = width.min(height);
    let x_offset = (width - side) / 2;
    let y_offset = (height - side) / 2;

    let cropped = img.crop_imm(x_offset, y_offset, side, side);
    let resized = cropped.resize_exact(size, size, FilterType::Triangle);
    let mut rgba = resized.to_rgba8();

    let center = size as f32 / 2.0 - 0.5;
    let radius = center;

    for (x, y, pixel) in rgba.enumerate_pixels_mut() {
        let dx = x as f32 - center;
        let dy = y as f32 - center;
        let dist = (dx * dx + dy * dy).sqrt();

        if dist >= radius + 0.5 {
            pixel[3] = 0;
        } else if dist > radius - 0.5 {
            let coverage = (radius + 0.5 - dist).clamp(0.0, 1.0);
            pixel[3] = (pixel[3] as f32 * coverage).round() as u8;
        }
    }

    rgba
}

/// Decodifica bytes de imagem (JPEG/PNG/WebP), transforma em avatar circular PNG e salva em disco.
/// Remove versões antigas em cache para o mesmo JID e faz escrita atômica via arquivo `.tmp`.
pub fn save_circular_avatar(jid: &str, picture_id: &str, raw_bytes: &[u8]) -> Result<PathBuf> {
    fs::create_dir_all(crate::paths::avatars_cache_dir())
        .context("falha ao criar pasta avatars_cache")?;

    let decoded = image::load_from_memory(raw_bytes)
        .context("falha ao decodificar imagem de perfil")?;
    let circular = make_circular_avatar(decoded, AVATAR_SIZE);

    let final_path = avatar_file_path(jid, picture_id);
    let tmp_path = final_path.with_extension("png.tmp");

    circular
        .save_with_format(&tmp_path, image::ImageFormat::Png)
        .context("falha ao salvar PNG temporário de avatar")?;

    remove_cached_avatars_for_jid(jid);

    fs::rename(&tmp_path, &final_path).context("falha ao finalizar arquivo de avatar")?;
    Ok(final_path)
}

/// Decodifica bytes de imagem em alta resolução, reduzindo apenas se exceder `FULL_AVATAR_MAX_DIM`
/// (preservando proporção e sem máscara circular), e salva em disco de forma atômica.
pub fn save_full_avatar(jid: &str, picture_id: &str, raw_bytes: &[u8]) -> Result<PathBuf> {
    fs::create_dir_all(crate::paths::avatars_cache_dir())
        .context("falha ao criar pasta avatars_cache")?;

    let decoded = image::load_from_memory(raw_bytes)
        .context("falha ao decodificar foto de perfil em alta resolução")?;
    let processed = if decoded.width() > FULL_AVATAR_MAX_DIM || decoded.height() > FULL_AVATAR_MAX_DIM {
        decoded.resize(FULL_AVATAR_MAX_DIM, FULL_AVATAR_MAX_DIM, FilterType::Lanczos3)
    } else {
        decoded
    };

    let final_path = full_avatar_file_path(jid, picture_id);
    let tmp_path = final_path.with_extension("png.tmp");

    processed
        .save_with_format(&tmp_path, image::ImageFormat::Png)
        .context("falha ao salvar PNG temporário de foto cheia")?;

    remove_full_avatars_for_jid(jid);

    fs::rename(&tmp_path, &final_path).context("falha ao finalizar arquivo de foto cheia")?;
    Ok(final_path)
}

/// Remove todos os arquivos de avatar circular em cache associados a `jid` (melhor esforço).
pub fn remove_cached_avatars_for_jid(jid: &str) {
    let prefix = format!("{}_", sanitize_file_component(jid));
    let Ok(entries) = fs::read_dir(crate::paths::avatars_cache_dir()) else {
        return;
    };

    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if !name_str.starts_with("full_") && name_str.starts_with(&prefix) && name_str.ends_with(".png") {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Remove todas as fotos em alta resolução em cache associadas a `jid` (melhor esforço).
pub fn remove_full_avatars_for_jid(jid: &str) {
    let prefix = format!("full_{}_", sanitize_file_component(jid));
    let Ok(entries) = fs::read_dir(crate::paths::avatars_cache_dir()) else {
        return;
    };

    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str.starts_with(&prefix) && name_str.ends_with(".png") {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Limpa todo o cache local de avatares (usado no logout).
pub fn clear_avatar_cache() {
    let _ = fs::remove_dir_all(crate::paths::avatars_cache_dir());
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageFormat, Rgba};
    use std::io::Cursor;

    #[test]
    fn creates_circular_avatar_with_transparent_corners() -> Result<()> {
        let src = RgbaImage::from_pixel(16, 16, Rgba([220, 40, 30, 255]));
        let mut png_bytes = Vec::new();
        DynamicImage::ImageRgba8(src).write_to(&mut Cursor::new(&mut png_bytes), ImageFormat::Png)?;

        let decoded = image::load_from_memory(&png_bytes)?;
        let circular = make_circular_avatar(decoded, AVATAR_SIZE);

        assert_eq!(circular.width(), AVATAR_SIZE);
        assert_eq!(circular.height(), AVATAR_SIZE);

        // Canto deve ser totalmente transparente
        assert_eq!(circular.get_pixel(0, 0)[3], 0);
        // Centro deve ser opaco e vermelho
        let center = circular.get_pixel(AVATAR_SIZE / 2, AVATAR_SIZE / 2);
        assert_eq!(center[3], 255);
        assert_eq!(center[0], 220);
        assert_eq!(center[1], 40);
        assert_eq!(center[2], 30);
        Ok(())
    }

    #[test]
    fn sanitizes_avatar_file_path() {
        let base = crate::paths::avatars_cache_dir();
        let path = avatar_file_path("108203144659156@lid", "123456:78/ab");
        assert_eq!(path, base.join("108203144659156_lid_123456_78_ab.png"));
        let full = full_avatar_file_path("108203144659156@lid", "123456:78/ab");
        assert_eq!(
            full,
            base.join("full_108203144659156_lid_123456_78_ab.png")
        );
    }

    #[test]
    fn saves_full_avatar_preserving_aspect_ratio_without_mask() -> Result<()> {
        let src = RgbaImage::from_pixel(32, 16, Rgba([40, 120, 220, 255]));
        let mut png_bytes = Vec::new();
        DynamicImage::ImageRgba8(src).write_to(&mut Cursor::new(&mut png_bytes), ImageFormat::Png)?;

        let test_jid = "unit_test_full_avatar_xyz@s.whatsapp.net";
        let path = save_full_avatar(test_jid, "pic1", &png_bytes)?;
        let saved = image::open(&path)?.to_rgba8();
        assert_eq!(saved.width(), 32);
        assert_eq!(saved.height(), 16);
        assert_eq!(saved.get_pixel(0, 0)[3], 255);
        assert_eq!(find_existing_full_avatar(test_jid), Some(path.to_string_lossy().to_string()));
        remove_full_avatars_for_jid(test_jid);
        assert_eq!(find_existing_full_avatar(test_jid), None);
        Ok(())
    }
}
