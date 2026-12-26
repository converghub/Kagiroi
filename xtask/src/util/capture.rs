use crate::env::env_utils::workspace_root;
use anyhow::{Context, Result, bail};
use image::ImageFormat;
use image::io::Reader as ImageReader;
use std::collections::HashSet;
use std::fs::{self, File};
use std::hash::{Hash, Hasher};
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug)]
pub struct ScreendumpSequence {
    pub png_prefix: PathBuf,
    pub frames: Vec<(PathBuf, PathBuf)>,
}

pub fn prepare_screendump_sequence_paths(
    requested_prefix: &Path,
    count: usize,
) -> Result<ScreendumpSequence> {
    if count == 0 {
        bail!("screendump-seq の枚数は 1 以上を指定してください");
    }

    let base_dir = requested_prefix
        .parent()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    let name = requested_prefix
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("frame");
    let mut base = name.to_string();
    if base.to_ascii_lowercase().ends_with(".png") {
        base.truncate(base.len().saturating_sub(4));
    }
    if base.is_empty() {
        base = "frame".to_string();
    }
    let png_prefix = base_dir.join(&base);
    if let Some(parent) = png_prefix.parent() {
        fs::create_dir_all(parent).with_context(|| {
            format!(
                "screendump PNG 出力先ディレクトリを作成できません: {}",
                parent.display()
            )
        })?;
    }

    let mut temp_dir = workspace_root();
    temp_dir.push("target");
    temp_dir.push("screendump");
    fs::create_dir_all(&temp_dir).with_context(|| {
        format!(
            "screendump の一時ディレクトリを作成できません: {}",
            temp_dir.display()
        )
    })?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_else(|_| Duration::from_secs(0))
        .as_micros();

    let mut frames = Vec::with_capacity(count);
    for idx in 0..count {
        let png_path = base_dir.join(format!("{}-{:03}.png", base, idx));
        let raw_path = temp_dir.join(format!("seq-{stamp}-{idx:03}.raw"));
        frames.push((png_path, raw_path));
    }

    Ok(ScreendumpSequence { png_prefix, frames })
}

pub fn convert_screendump_to_png(raw_path: &Path, png_path: &Path) -> Result<()> {
    let file = File::open(raw_path).with_context(|| {
        format!(
            "screendump 一時ファイルを開けません: {}",
            raw_path.display()
        )
    })?;
    let reader = BufReader::new(file);
    let img_reader = ImageReader::with_format(reader, ImageFormat::Pnm);
    let image = img_reader.decode().with_context(|| {
        format!(
            "screendump 一時ファイルのデコードに失敗しました: {}",
            raw_path.display()
        )
    })?;
    // 簡易診断: 先頭＆中央ピクセル、色種数(最大32、先頭1024画素サンプル)を出力
    let rgba = image.to_rgba8();
    let (w, h) = rgba.dimensions();
    let p0 = rgba.get_pixel(0, 0);
    let pc = rgba.get_pixel(w / 2, h / 2);
    let mut uniq: HashSet<[u8; 4]> = HashSet::new();
    for (idx, px) in rgba.pixels().take(1024).enumerate() {
        if uniq.len() > 32 {
            break;
        }
        if idx % 8 == 0 || uniq.is_empty() {
            uniq.insert(px.0);
        }
    }
    println!(
        "🖼️ screendump sample: size={}x{}, px0=0x{:02X}{:02X}{:02X}{:02X} center=0x{:02X}{:02X}{:02X}{:02X} uniq(sample)<=32 => {}",
        w,
        h,
        p0.0[0],
        p0.0[1],
        p0.0[2],
        p0.0[3],
        pc.0[0],
        pc.0[1],
        pc.0[2],
        pc.0[3],
        uniq.len()
    );
    if let Some(parent) = png_path.parent() {
        fs::create_dir_all(parent).with_context(|| {
            format!(
                "PNG の保存先ディレクトリを作成できません: {}",
                parent.display()
            )
        })?;
    }
    image
        .save_with_format(png_path, ImageFormat::Png)
        .with_context(|| format!("PNG の保存に失敗しました: {}", png_path.display()))?;
    Ok(())
}

#[derive(Clone, Copy, Debug)]
pub struct FbInfo {
    pub width: u32,
    pub height: u32,
    pub bpp: u32,
    pub stride: u32,
}

pub fn parse_fb_info_from_serial(serial_path: &Path) -> Option<FbInfo> {
    fn extract_num(hay: &str, key: &str) -> Option<u32> {
        hay.find(key).and_then(|start| {
            let mut idx = start + key.len();
            while idx < hay.len() && !hay.as_bytes()[idx].is_ascii_digit() {
                idx += 1;
            }
            let mut end = idx;
            while end < hay.len() && hay.as_bytes()[end].is_ascii_digit() {
                end += 1;
            }
            if end > idx {
                hay[idx..end].trim().parse::<u32>().ok()
            } else {
                None
            }
        })
    }
    fn extract_num_eq(hay: &str, key: &str) -> Option<u32> {
        hay.find(key).and_then(|start| {
            let mut idx = start + key.len();
            while idx < hay.len()
                && (hay.as_bytes()[idx] == b' '
                    || hay.as_bytes()[idx] == b'='
                    || hay.as_bytes()[idx] == b':')
            {
                idx += 1;
            }
            let mut end = idx;
            while end < hay.len() && hay.as_bytes()[end].is_ascii_digit() {
                end += 1;
            }
            if end > idx {
                hay[idx..end].trim().parse::<u32>().ok()
            } else {
                None
            }
        })
    }

    let contents = std::fs::read_to_string(serial_path).ok()?;
    for line in contents.lines() {
        if line.contains("Framebuffer info:") {
            let w = extract_num(line, "width:")?;
            let h = extract_num(line, "height:")?;
            let bpp = extract_num(line, "bytes_per_pixel:")?;
            let stride = extract_num(line, "stride:")?;
            return Some(FbInfo {
                width: w,
                height: h,
                bpp,
                stride,
            });
        } else if let Some(pos) = line.find("Framebuffer detected:") {
            let slice = &line[pos..];
            if let Some(res_part) = slice.split_whitespace().nth(2) {
                if let Some((w, h)) = res_part.split_once('x') {
                    if let (Ok(wv), Ok(hv)) = (w.parse::<u32>(), h.parse::<u32>()) {
                        return Some(FbInfo {
                            width: wv,
                            height: hv,
                            bpp: 4,
                            stride: wv,
                        });
                    }
                }
            }
        } else if line.contains("[DISPLAYOS][FB] fb_info") {
            let w = extract_num_eq(line, "width")?;
            let h = extract_num_eq(line, "height")?;
            let pitch_bytes = extract_num_eq(line, "pitch")?;
            let bpp_bits = extract_num_eq(line, "bpp")?;
            let bpp_bytes = (bpp_bits / 8).max(1);
            let stride = (pitch_bytes / bpp_bytes).max(w);
            return Some(FbInfo {
                width: w,
                height: h,
                bpp: bpp_bytes,
                stride,
            });
        }
    }
    None
}

pub fn convert_fb_raw_to_png(raw_path: &Path, png_path: &Path, fb: FbInfo) -> Result<()> {
    let raw = std::fs::read(raw_path)
        .with_context(|| format!("pmemsave raw を読み込めません: {}", raw_path.display()))?;
    let bpp = fb.bpp.max(1) as usize;
    let stride_bytes = (fb.stride as usize).saturating_mul(bpp);
    let expected = stride_bytes.saturating_mul(fb.height as usize);
    if raw.len() < expected {
        bail!(
            "pmemsave raw サイズが不足しています ({} bytes, expected at least {})",
            raw.len(),
            expected
        );
    }
    let mut buf = Vec::with_capacity((fb.width as usize) * (fb.height as usize) * 4);
    for y in 0..fb.height as usize {
        let row = &raw[y * stride_bytes..y * stride_bytes + stride_bytes];
        for x in 0..fb.width as usize {
            let idx = x * bpp;
            let b = row.get(idx).copied().unwrap_or(0);
            let g = row.get(idx + 1).copied().unwrap_or(0);
            let r = row.get(idx + 2).copied().unwrap_or(0);
            let a = row.get(idx + 3).copied().unwrap_or(0xFF);
            buf.extend_from_slice(&[r, g, b, a]);
        }
    }
    let img = image::RgbaImage::from_raw(fb.width, fb.height, buf)
        .ok_or_else(|| anyhow::anyhow!("raw→PNG 変換用のバッファ生成に失敗しました"))?;
    if let Some(parent) = png_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    img.save(png_path).with_context(|| {
        format!(
            "pmemsave PNG への保存に失敗しました: {}",
            png_path.display()
        )
    })?;
    println!(
        "🖼️ pmemsave raw を PNG に変換しました -> {} ({}x{} bpp={})",
        png_path.display(),
        fb.width,
        fb.height,
        fb.bpp
    );
    Ok(())
}

fn hash_bytes(bytes: &[u8]) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

pub fn count_unique_files(paths: &[PathBuf]) -> usize {
    let mut hashes: HashSet<u64> = HashSet::new();
    for path in paths {
        if let Ok(bytes) = fs::read(path) {
            hashes.insert(hash_bytes(&bytes));
        }
    }
    hashes.len()
}
