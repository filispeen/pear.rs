use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use image::{DynamicImage, ImageFormat};
use tracing::{debug, trace};
use uuid::Uuid;

use crate::error::{StorageError, StorageResult};

/// Результат збереження обкладинки в дисковому кеші.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedCover {
    pub path: PathBuf,
    pub bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// Домінантний акцентний RGB-колір для динамічної теми інтерфейсу.
    pub accent_rgb: [u8; 3],
}

/// Дисковий LRU-кеш обкладинок із валідацією, опціональним масштабуванням
/// та витягненням акцентного кольору.
#[derive(Debug, Clone)]
pub struct CoverCache {
    dir: PathBuf,
    max_bytes: u64,
    max_dimension: u32,
}

impl CoverCache {
    /// Створює дисковий кеш обкладинок у каталозі `dir` з обмеженням розміру `max_bytes`.
    pub fn new(dir: PathBuf, max_bytes: u64, max_dimension: u32) -> StorageResult<Self> {
        fs::create_dir_all(&dir)?;
        Ok(Self {
            dir,
            max_bytes: max_bytes.max(64 * 1024),
            max_dimension: max_dimension.clamp(64, 2_048),
        })
    }

    /// Каталог кешу на диску.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Детермінований ключ кешу для URL (64-бітний FNV-1a у hex).
    #[must_use]
    pub fn cache_key(url: &str) -> String {
        format!("{:016x}", fnv1a_64(url.as_bytes()))
    }

    /// Шлях до потенційного кешованого файлу обкладинки для `url`.
    #[must_use]
    pub fn entry_path(&self, url: &str) -> PathBuf {
        self.dir.join(format!("{}.png", Self::cache_key(url)))
    }

    /// Повертає шлях до обкладинки, якщо вона вже є в дисковому кеші.
    #[must_use]
    pub fn get_path(&self, url: &str) -> Option<PathBuf> {
        let path = self.entry_path(url);
        if path.is_file() { Some(path) } else { None }
    }

    /// Зчитує обкладинку з кешу, якщо вона присутня на диску.
    pub fn get(&self, url: &str) -> StorageResult<Option<Vec<u8>>> {
        let path = self.entry_path(url);
        if !path.is_file() {
            return Ok(None);
        }
        let data = fs::read(&path)?;
        trace!(path = %path.display(), bytes = data.len(), "обкладинку прочитано з кешу");
        Ok(Some(data))
    }

    /// Валідує, нормалізує (до `max_dimension`), зберігає обкладинку атомарно на диск,
    /// обчислює акцентний колір і застосовує LRU-обмеження розміру кешу.
    pub fn put(&self, url: &str, raw_bytes: &[u8]) -> StorageResult<CachedCover> {
        if raw_bytes.is_empty() {
            return Err(StorageError::InvalidData(
                "порожній буфер зображення обкладинки".to_owned(),
            ));
        }

        let decoded = image::load_from_memory(raw_bytes)?;
        let normalized = if decoded.width() > self.max_dimension || decoded.height() > self.max_dimension
        {
            decoded.thumbnail(self.max_dimension, self.max_dimension)
        } else {
            decoded
        };
        let width = normalized.width();
        let height = normalized.height();
        let accent_rgb = compute_accent_rgb(&normalized);

        let mut encoded = Cursor::new(Vec::new());
        normalized.write_to(&mut encoded, ImageFormat::Png)?;
        let bytes = encoded.into_inner();

        fs::create_dir_all(&self.dir)?;
        let final_path = self.entry_path(url);
        let tmp_path = self.dir.join(format!(".tmp-{}.png", Uuid::new_v4()));
        fs::write(&tmp_path, &bytes)?;
        if final_path.exists() {
            let _ = fs::remove_file(&final_path);
        }
        fs::rename(&tmp_path, &final_path)?;

        self.evict_if_needed(&final_path)?;
        debug!(
            path = %final_path.display(),
            width,
            height,
            bytes = bytes.len(),
            ?accent_rgb,
            "обкладинку збережено в дисковий кеш"
        );

        Ok(CachedCover {
            path: final_path,
            bytes,
            width,
            height,
            accent_rgb,
        })
    }

    /// Витягує домінантний акцентний RGB-колір із сирих байтів зображення (PNG/JPEG/WebP).
    pub fn extract_accent_rgb(raw_bytes: &[u8]) -> StorageResult<[u8; 3]> {
        let img = image::load_from_memory(raw_bytes)?;
        Ok(compute_accent_rgb(&img))
    }

    /// Повертає сумарний обсяг кешованих обкладинок у байтах.
    pub fn total_bytes(&self) -> StorageResult<u64> {
        let mut total = 0u64;
        for entry in self.list_cache_files()? {
            total = total.saturating_add(entry.size);
        }
        Ok(total)
    }

    /// Очищає всі файли в дисковому кеші обкладинок і повертає кількість видалених файлів.
    pub fn clear(&self) -> StorageResult<usize> {
        let files = self.list_cache_files()?;
        let mut removed = 0usize;
        for entry in files {
            if fs::remove_file(&entry.path).is_ok() {
                removed += 1;
            }
        }
        Ok(removed)
    }

    fn evict_if_needed(&self, pinned: &Path) -> StorageResult<()> {
        let mut files = self.list_cache_files()?;
        let mut total: u64 = files.iter().map(|f| f.size).sum();
        if total <= self.max_bytes {
            return Ok(());
        }

        // Сортуємо від найстаріших до найновіших (LRU за часом модифікації).
        files.sort_by_key(|f| f.modified);
        for entry in files {
            if total <= self.max_bytes {
                break;
            }
            if entry.path == pinned {
                continue;
            }
            if fs::remove_file(&entry.path).is_ok() {
                total = total.saturating_sub(entry.size);
            }
        }
        Ok(())
    }

    fn list_cache_files(&self) -> StorageResult<Vec<CacheFileEntry>> {
        if !self.dir.exists() {
            return Ok(Vec::new());
        }
        let mut entries = Vec::new();
        for item in fs::read_dir(&self.dir)? {
            let item = item?;
            let path = item.path();
            if path.extension().and_then(|e| e.to_str()) != Some("png") {
                continue;
            }
            if let Ok(meta) = item.metadata()
                && meta.is_file()
            {
                let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                entries.push(CacheFileEntry {
                    path,
                    size: meta.len(),
                    modified,
                });
            }
        }
        Ok(entries)
    }
}

struct CacheFileEntry {
    path: PathBuf,
    size: u64,
    modified: SystemTime,
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// Обирає виразний акцентний RGB-колір обкладинки (віддає перевагу насиченим середнім тонам).
fn compute_accent_rgb(img: &DynamicImage) -> [u8; 3] {
    let small = img.thumbnail(32, 32).to_rgb8();
    let mut weighted_r = 0.0_f64;
    let mut weighted_g = 0.0_f64;
    let mut weighted_b = 0.0_f64;
    let mut weight_sum = 0.0_f64;

    let mut fallback_r = 0u64;
    let mut fallback_g = 0u64;
    let mut fallback_b = 0u64;
    let mut count = 0u64;

    for pixel in small.pixels() {
        let [r, g, b] = pixel.0;
        fallback_r += u64::from(r);
        fallback_g += u64::from(g);
        fallback_b += u64::from(b);
        count += 1;

        let rf = f64::from(r) / 255.0;
        let gf = f64::from(g) / 255.0;
        let bf = f64::from(b) / 255.0;
        let max_c = rf.max(gf).max(bf);
        let min_c = rf.min(gf).min(bf);
        let delta = max_c - min_c;
        let sat = if max_c > 1e-4 { delta / max_c } else { 0.0 };
        let luma = 0.2126 * rf + 0.7152 * gf + 0.0722 * bf;

        if sat >= 0.2 && (0.15..=0.88).contains(&luma) {
            let w = sat * sat;
            weighted_r += f64::from(r) * w;
            weighted_g += f64::from(g) * w;
            weighted_b += f64::from(b) * w;
            weight_sum += w;
        }
    }

    if weight_sum > 0.0 {
        [
            (weighted_r / weight_sum).round().clamp(0.0, 255.0) as u8,
            (weighted_g / weight_sum).round().clamp(0.0, 255.0) as u8,
            (weighted_b / weight_sum).round().clamp(0.0, 255.0) as u8,
        ]
    } else if let (Some(r), Some(g), Some(b)) = (
        fallback_r.checked_div(count),
        fallback_g.checked_div(count),
        fallback_b.checked_div(count),
    ) {
        [r as u8, g as u8, b as u8]
    } else {
        [255, 0, 51]
    }
}

#[cfg(test)]
mod tests {
    use image::{ImageBuffer, Rgb};

    use super::*;

    fn make_solid_png(width: u32, height: u32, rgb: [u8; 3]) -> StorageResult<Vec<u8>> {
        let img = ImageBuffer::from_pixel(width, height, Rgb(rgb));
        let mut buf = Cursor::new(Vec::new());
        DynamicImage::ImageRgb8(img).write_to(&mut buf, ImageFormat::Png)?;
        Ok(buf.into_inner())
    }

    #[test]
    fn cover_cache_normalizes_extracts_accent_and_reads_back() -> StorageResult<()> {
        let dir = std::env::temp_dir().join(format!("pear-covers-test-{}", Uuid::new_v4()));
        let cache = CoverCache::new(dir.clone(), 4 * 1024 * 1024, 128)?;

        let raw = make_solid_png(300, 300, [40, 180, 240])?;
        let saved = cache.put("https://lh3.googleusercontent.com/cover-a", &raw)?;
        assert_eq!(saved.width, 128);
        assert_eq!(saved.height, 128);
        assert_eq!(saved.accent_rgb, [40, 180, 240]);
        assert!(saved.path.is_file());

        let fetched = cache.get("https://lh3.googleusercontent.com/cover-a")?;
        assert_eq!(fetched.as_deref(), Some(saved.bytes.as_slice()));
        assert!(cache.total_bytes()? > 0);
        assert_eq!(cache.clear()?, 1);
        assert_eq!(cache.total_bytes()?, 0);

        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn cover_cache_rejects_corrupted_bytes() -> StorageResult<()> {
        let dir = std::env::temp_dir().join(format!("pear-covers-bad-{}", Uuid::new_v4()));
        let cache = CoverCache::new(dir.clone(), 1024 * 1024, 256)?;
        let res = cache.put("https://example.com/bad.jpg", b"not-an-image");
        assert!(matches!(res, Err(StorageError::Image(_))));
        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }
}
