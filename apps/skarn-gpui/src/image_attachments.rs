//! Multimodal image ingestion, normalization, downscaling, and cached GPUI rendering.
//!
//! Handles:
//! - Clipboard `Image` entries (including Windows `CF_DIB` / `BMP` -> lossless `PNG`)
//! - `ExternalPaths` drag-and-drop / paste / file picker filtering (`.png`, `.jpg`, `.jpeg`, `.webp`, `.gif`)
//! - Crisp UI-preserving downscaling (`Lanczos3`, max 2048px longest edge) and 4 MB encoded cap
//! - One-time BGRA `RenderImage` conversion cached per attachment ID for 120 FPS transcript scrolling
//! - Safe `PreviewImageData` conversion for both the in-app lightbox and frameless `ImagePreviewWindow`

use std::io::{Cursor, Read};
use std::path::Path;
#[cfg(test)]
use std::path::PathBuf;
use std::sync::Arc;

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;
use gpui::{Image as GpuiImage, ImageFormat as GpuiImageFormat};
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader};
use skarn_protocol::{AttachmentDto, AttachmentKindDto, MessageImageAttachmentDto};
use uuid::Uuid;

use crate::image_preview_window::PreviewImageData;

/// Safe longest-edge cap preserving crisp UI text readability.
pub const MAX_IMAGE_EDGE_PX: u32 = 2048;
/// Safe encoded byte cap (4 MB, strictly inside `skarn_ai::MAX_IMAGE_BYTES` 5 MB).
pub const MAX_ENCODED_IMAGE_BYTES: usize = 4 * 1024 * 1024;
/// Maximum raw input bytes read from disk before decoding/downscaling.
pub const MAX_DISK_READ_BYTES: u64 = 25 * 1024 * 1024;
/// Maximum images attached to one user message.
pub const MAX_IMAGES_PER_MESSAGE: usize = skarn_ai::MAX_IMAGES_PER_MESSAGE;

/// Strictly allowlisted file extensions for drag-and-drop, Explorer paste, and file picker.
pub const SUPPORTED_IMAGE_EXTENSIONS: [&str; 5] = ["png", "jpg", "jpeg", "webp", "gif"];

/// Validated, normalized, and pre-decoded image attachment waiting in the composer tray.
#[derive(Clone)]
pub struct PendingImageAttachment {
    pub id: String,
    pub name: String,
    pub mime_type: String,
    pub width: u32,
    pub height: u32,
    pub byte_size: usize,
    pub encoded_bytes: Vec<u8>,
    pub data_base64: String,
    pub render_image: Arc<GpuiImage>,
}

impl PendingImageAttachment {
    /// Convert into wire `AttachmentDto` only when dispatching a request.
    pub fn to_attachment_dto(&self) -> AttachmentDto {
        AttachmentDto {
            path: None,
            kind: AttachmentKindDto::Image,
            selection: None,
            label: Some(self.name.clone()),
            mime_type: Some(self.mime_type.clone()),
            data_base64: Some(self.data_base64.clone()),
            name: Some(self.name.clone()),
            width: Some(self.width),
            height: Some(self.height),
        }
    }

    pub fn to_preview_data(&self) -> PreviewImageData {
        PreviewImageData {
            id: self.id.clone(),
            filename: self.name.clone(),
            mime_type: self.mime_type.clone(),
            width: self.width,
            height: self.height,
            byte_size: self.byte_size,
            encoded_bytes: self.encoded_bytes.clone(),
            render_image: Arc::clone(&self.render_image),
            decoded_image: None,
            source_path: None,
        }
    }
}

/// True when `path` carries one of the supported raster image extensions (case-insensitive).
pub fn is_supported_image_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .is_some_and(|ext| SUPPORTED_IMAGE_EXTENSIONS.contains(&ext.as_str()))
}

/// Partition arbitrary dropped/pasted paths into `(accepted_images, rejected_paths)`.
#[cfg(test)]
pub fn filter_supported_image_paths(paths: &[PathBuf]) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let mut accepted = Vec::new();
    let mut rejected = Vec::new();
    for path in paths {
        if is_supported_image_path(path) {
            accepted.push(path.clone());
        } else {
            rejected.push(path.clone());
        }
    }
    (accepted, rejected)
}

/// Compact human-readable byte size formatted for `CommitMono` `tnum` readouts.
pub fn format_byte_size(bytes: usize) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{} KB", ((bytes as f64) / 1024.0).round() as usize)
    } else {
        format!("{bytes} B")
    }
}

/// Map MIME type string to GPUI `ImageFormat` for clipboard writes.
pub fn gpui_format_for_mime(mime: &str) -> GpuiImageFormat {
    match mime.trim().to_ascii_lowercase().as_str() {
        "image/jpeg" | "image/jpg" => GpuiImageFormat::Jpeg,
        "image/webp" => GpuiImageFormat::Webp,
        "image/gif" => GpuiImageFormat::Gif,
        "image/bmp" => GpuiImageFormat::Bmp,
        _ => GpuiImageFormat::Png,
    }
}

/// Build a cached `Arc<gpui::Image>` keyed deterministically by attachment ID so GPUI
/// decodes and caches the `RenderImage` once across transcript scrolls.
pub fn make_gpui_image(id: &str, mime_type: &str, encoded_bytes: &[u8]) -> Arc<GpuiImage> {
    let stable_id = id.bytes().fold(0u64, |acc, b| {
        acc.wrapping_mul(1099511628211).wrapping_add(u64::from(b))
    });
    Arc::new(GpuiImage {
        format: gpui_format_for_mime(mime_type),
        bytes: encoded_bytes.to_vec(),
        id: stable_id,
    })
}

/// Wrap raw Windows `CF_DIB` bytes (BITMAPINFOHEADER + pixels, missing 14-byte `BM` header)
/// into a valid BMP buffer so the `image` crate can decode it cleanly.
pub fn wrap_dib_as_bmp(dib: &[u8]) -> Option<Vec<u8>> {
    if dib.len() < 40 {
        return None;
    }
    let header_size = u32::from_le_bytes([dib[0], dib[1], dib[2], dib[3]]);
    if header_size < 40 || (header_size as usize) > dib.len() {
        return None;
    }
    let bit_count = u16::from_le_bytes([dib[14], dib[15]]);
    let compression = u32::from_le_bytes([dib[16], dib[17], dib[18], dib[19]]);
    let colors_used = u32::from_le_bytes([dib[32], dib[33], dib[34], dib[35]]);
    let palette_entries = if colors_used > 0 {
        colors_used
    } else if bit_count <= 8 && bit_count > 0 {
        1u32 << bit_count
    } else if compression == 3 && header_size == 40 {
        // BI_BITFIELDS stores 3 DWORD masks immediately after BITMAPINFOHEADER.
        3
    } else {
        0
    };
    let pixel_offset = 14u32
        .checked_add(header_size)?
        .checked_add(palette_entries.checked_mul(4)?)?;
    let file_size = 14u32.checked_add(u32::try_from(dib.len()).ok()?)?;

    let mut bmp = Vec::with_capacity(14 + dib.len());
    bmp.extend_from_slice(b"BM");
    bmp.extend_from_slice(&file_size.to_le_bytes());
    bmp.extend_from_slice(&0u16.to_le_bytes());
    bmp.extend_from_slice(&0u16.to_le_bytes());
    bmp.extend_from_slice(&pixel_offset.to_le_bytes());
    bmp.extend_from_slice(dib);
    Some(bmp)
}

fn image_format_from_gpui(fmt: GpuiImageFormat) -> Option<ImageFormat> {
    match fmt {
        GpuiImageFormat::Png => Some(ImageFormat::Png),
        GpuiImageFormat::Jpeg => Some(ImageFormat::Jpeg),
        GpuiImageFormat::Webp => Some(ImageFormat::WebP),
        GpuiImageFormat::Gif => Some(ImageFormat::Gif),
        GpuiImageFormat::Bmp => Some(ImageFormat::Bmp),
        _ => None,
    }
}

fn image_format_from_path(path: &Path) -> Option<ImageFormat> {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("png") => Some(ImageFormat::Png),
        Some("jpg" | "jpeg") => Some(ImageFormat::Jpeg),
        Some("webp") => Some(ImageFormat::WebP),
        Some("gif") => Some(ImageFormat::Gif),
        Some("bmp") => Some(ImageFormat::Bmp),
        _ => None,
    }
}

fn image_format_from_mime(mime: &str) -> Option<ImageFormat> {
    match mime.trim().to_ascii_lowercase().as_str() {
        "image/png" => Some(ImageFormat::Png),
        "image/jpeg" | "image/jpg" => Some(ImageFormat::Jpeg),
        "image/webp" => Some(ImageFormat::WebP),
        "image/gif" => Some(ImageFormat::Gif),
        "image/bmp" => Some(ImageFormat::Bmp),
        _ => None,
    }
}

fn decode_dynamic_image(
    raw_bytes: &[u8],
    declared_format: Option<ImageFormat>,
) -> Result<(DynamicImage, ImageFormat), String> {
    if raw_bytes.is_empty() {
        return Err("Image data is empty.".to_string());
    }

    let try_decode =
        |bytes: &[u8], fmt: Option<ImageFormat>| -> Option<(DynamicImage, ImageFormat)> {
            let reader = match fmt {
                Some(f) => ImageReader::with_format(Cursor::new(bytes), f),
                None => ImageReader::new(Cursor::new(bytes))
                    .with_guessed_format()
                    .ok()?,
            };
            let detected = reader.format()?;
            let mut decoder = reader.into_decoder().ok()?;
            let orientation = decoder.orientation().ok();
            let mut img = DynamicImage::from_decoder(decoder).ok()?;
            if let Some(orient) = orientation {
                img.apply_orientation(orient);
            }
            Some((img, detected))
        };

    if let Some(decoded) = try_decode(raw_bytes, declared_format) {
        return Ok(decoded);
    }
    if declared_format.is_some() {
        if let Some(decoded) = try_decode(raw_bytes, None) {
            return Ok(decoded);
        }
    }
    if !raw_bytes.starts_with(b"BM") {
        if let Some(bmp_bytes) = wrap_dib_as_bmp(raw_bytes) {
            if let Some(decoded) = try_decode(&bmp_bytes, Some(ImageFormat::Bmp)) {
                return Ok(decoded);
            }
        }
    }
    Err("Could not decode image bytes (unsupported or corrupt image).".to_string())
}

fn encode_png(image: &DynamicImage) -> Result<Vec<u8>, String> {
    let mut out = Cursor::new(Vec::new());
    image
        .write_to(&mut out, ImageFormat::Png)
        .map_err(|err| format!("Failed to encode PNG: {err}"))?;
    Ok(out.into_inner())
}

fn encode_jpeg(image: &DynamicImage, quality: u8) -> Result<Vec<u8>, String> {
    let rgb = image.to_rgb8();
    let mut out = Vec::new();
    let mut encoder = JpegEncoder::new_with_quality(&mut out, quality);
    encoder
        .encode_image(&rgb)
        .map_err(|err| format!("Failed to encode JPEG: {err}"))?;
    Ok(out)
}

fn downscale_if_needed(image: DynamicImage, max_edge: u32) -> (DynamicImage, bool) {
    let w = image.width();
    let h = image.height();
    let longest = w.max(h);
    if longest <= max_edge || longest == 0 {
        return (image, false);
    }
    let scale = max_edge as f64 / longest as f64;
    let new_w = ((w as f64 * scale).round() as u32).max(1);
    let new_h = ((h as f64 * scale).round() as u32).max(1);
    (image.resize_exact(new_w, new_h, FilterType::Lanczos3), true)
}

fn normalized_name(name: String, target_ext: &str) -> String {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return format!("screenshot.{target_ext}");
    }
    let path = Path::new(trimmed);
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    if ext.as_deref() == Some("bmp") || ext.is_none() {
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("screenshot");
        return format!("{stem}.{target_ext}");
    }
    trimmed.to_string()
}

/// Core normalization & compression pipeline:
/// - Losslessly converts `BMP` / `CF_DIB` captures to `image/png`.
/// - Downscales images with longest edge > `max_edge_px` using `Lanczos3`.
/// - Ensures encoded payload stays <= `max_encoded_bytes` while preferring crisp PNG for UI captures.
pub fn normalize_image_bytes(
    raw_bytes: &[u8],
    declared_format: Option<ImageFormat>,
    filename: String,
    max_edge_px: u32,
    max_encoded_bytes: usize,
) -> Result<PendingImageAttachment, String> {
    let (decoded, detected_format) = decode_dynamic_image(raw_bytes, declared_format)?;
    let (mut working, was_resized) = downscale_if_needed(decoded, max_edge_px);

    let (mime_type, encoded_bytes, ext): (&'static str, Vec<u8>, &'static str) = if !was_resized
        && raw_bytes.len() <= max_encoded_bytes
        && matches!(
            detected_format,
            ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP | ImageFormat::Gif
        ) {
        match detected_format {
            ImageFormat::Png => ("image/png", raw_bytes.to_vec(), "png"),
            ImageFormat::Jpeg => ("image/jpeg", raw_bytes.to_vec(), "jpg"),
            ImageFormat::WebP => ("image/webp", raw_bytes.to_vec(), "webp"),
            ImageFormat::Gif => ("image/gif", raw_bytes.to_vec(), "gif"),
            _ => unreachable!(),
        }
    } else if detected_format == ImageFormat::Jpeg {
        let mut best = None;
        for quality in [90u8, 80, 70, 60] {
            let bytes = encode_jpeg(&working, quality)?;
            if bytes.len() <= max_encoded_bytes {
                best = Some(bytes);
                break;
            }
        }
        if let Some(bytes) = best {
            ("image/jpeg", bytes, "jpg")
        } else {
            let (smaller, _) = downscale_if_needed(working.clone(), (max_edge_px * 3) / 4);
            working = smaller;
            let bytes = encode_jpeg(&working, 72)?;
            if bytes.len() > max_encoded_bytes {
                return Err(
                    "Image remains over the 4 MB vision payload limit after resizing.".to_string(),
                );
            }
            ("image/jpeg", bytes, "jpg")
        }
    } else {
        // Lossless PNG first (essential for BMP / CF_DIB and crisp UI screenshots).
        let png = encode_png(&working)?;
        if png.len() <= max_encoded_bytes {
            ("image/png", png, "png")
        } else {
            // Fall back to high-quality JPEG or tighter downscale if PNG is still > 4 MB.
            let mut found: Option<(&'static str, Vec<u8>, &'static str)> = None;
            for quality in [88u8, 78, 68, 58] {
                let jpg = encode_jpeg(&working, quality)?;
                if jpg.len() <= max_encoded_bytes {
                    found = Some(("image/jpeg", jpg, "jpg"));
                    break;
                }
            }
            if found.is_none() {
                let (smaller, _) = downscale_if_needed(working.clone(), (max_edge_px * 3) / 4);
                working = smaller;
                let png_small = encode_png(&working)?;
                if png_small.len() <= max_encoded_bytes {
                    found = Some(("image/png", png_small, "png"));
                } else {
                    let jpg_small = encode_jpeg(&working, 72)?;
                    if jpg_small.len() <= max_encoded_bytes {
                        found = Some(("image/jpeg", jpg_small, "jpg"));
                    }
                }
            }
            found.ok_or_else(|| {
                "Image remains over the 4 MB vision payload limit after compression.".to_string()
            })?
        }
    };

    let width = working.width();
    let height = working.height();
    let byte_size = encoded_bytes.len();
    let data_base64 = BASE64.encode(&encoded_bytes);
    let id = format!("img-{}", Uuid::new_v4());
    let render_image = make_gpui_image(&id, mime_type, &encoded_bytes);
    let name = normalized_name(filename, ext);

    Ok(PendingImageAttachment {
        id,
        name,
        mime_type: mime_type.to_string(),
        width,
        height,
        byte_size,
        encoded_bytes,
        data_base64,
        render_image,
    })
}

/// Normalize a GPUI clipboard `Image` entry (e.g. Windows screenshot or BMP paste).
pub fn from_clipboard_image(img: &GpuiImage) -> Result<PendingImageAttachment, String> {
    let declared = image_format_from_gpui(img.format);
    let ext = match img.format {
        GpuiImageFormat::Bmp => "bmp",
        GpuiImageFormat::Jpeg => "jpg",
        GpuiImageFormat::Webp => "webp",
        GpuiImageFormat::Gif => "gif",
        _ => "png",
    };
    normalize_image_bytes(
        &img.bytes,
        declared,
        format!("pasted-image.{ext}"),
        MAX_IMAGE_EDGE_PX,
        MAX_ENCODED_IMAGE_BYTES,
    )
}

/// Limit reads even if the file grows after the metadata check.
pub(crate) fn read_bounded_image(path: &Path) -> Result<Vec<u8>, String> {
    let file = std::fs::File::open(path)
        .map_err(|err| format!("Could not read '{}': {err}", path.display()))?;
    let mut bytes = Vec::new();
    file.take(MAX_DISK_READ_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|err| format!("Could not read '{}': {err}", path.display()))?;
    if bytes.len() as u64 > MAX_DISK_READ_BYTES {
        return Err(format!(
            "Image '{}' exceeds the 25 MB input limit.",
            path.display()
        ));
    }
    Ok(bytes)
}

/// Load and normalize an image file from disk (rejecting unsupported extensions and huge files).
pub fn from_file_path(path: &Path) -> Result<PendingImageAttachment, String> {
    if !is_supported_image_path(path) {
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
        return Err(format!(
            "Unsupported file '{name}'. Use .png, .jpg, .jpeg, .webp, or .gif."
        ));
    }
    let meta = std::fs::metadata(path)
        .map_err(|err| format!("Could not read '{}': {err}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("'{}' is not a file.", path.display()));
    }
    if meta.len() > MAX_DISK_READ_BYTES {
        return Err(format!(
            "Image '{}' exceeds the 25 MB input limit.",
            path.display()
        ));
    }
    let bytes = read_bounded_image(path)?;
    let filename = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("image.png")
        .to_string();
    let declared = image_format_from_path(path);
    normalize_image_bytes(
        &bytes,
        declared,
        filename,
        MAX_IMAGE_EDGE_PX,
        MAX_ENCODED_IMAGE_BYTES,
    )
}

/// Decode raw bytes from a `data:image/...;base64,...` preview URL.
pub fn decode_data_url_bytes(data_url: &str) -> Result<Vec<u8>, String> {
    let trimmed = data_url.trim();
    let b64 = if let Some(rest) = trimmed.strip_prefix("data:") {
        rest.split_once(',')
            .map(|(_, data)| data)
            .ok_or_else(|| "Malformed image data URL.".to_string())?
    } else {
        trimmed
    };
    let cleaned: String = b64.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    BASE64
        .decode(cleaned)
        .map_err(|err| format!("Invalid base64 image payload: {err}"))
}

/// Decode a persisted `MessageImageAttachmentDto` into `PreviewImageData` for
/// transcript thumbnails, lightbox preview, and frameless pop-out windows.
pub fn preview_from_message_dto(
    dto: &MessageImageAttachmentDto,
) -> Result<PreviewImageData, String> {
    let bytes = decode_data_url_bytes(&dto.preview_data_url)?;
    let declared = image_format_from_mime(&dto.mime_type);
    let (decoded, _) = decode_dynamic_image(&bytes, declared)?;
    let width = dto.width.unwrap_or_else(|| decoded.width());
    let height = dto.height.unwrap_or_else(|| decoded.height());
    let filename = dto
        .name
        .clone()
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| format!("{}.png", dto.id));
    let render_image = make_gpui_image(&dto.id, &dto.mime_type, &bytes);
    Ok(PreviewImageData {
        id: dto.id.clone(),
        filename,
        mime_type: dto.mime_type.clone(),
        width,
        height,
        byte_size: if dto.size_bytes > 0 {
            dto.size_bytes
        } else {
            bytes.len()
        },
        encoded_bytes: bytes,
        render_image,
        decoded_image: None,
        source_path: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageBuffer, Rgba};

    fn make_solid_image(w: u32, h: u32) -> DynamicImage {
        let img: ImageBuffer<Rgba<u8>, Vec<u8>> = ImageBuffer::from_fn(w, h, |x, y| {
            Rgba([(x % 255) as u8, (y % 255) as u8, 128, 255])
        });
        DynamicImage::ImageRgba8(img)
    }

    fn encode_bmp(img: &DynamicImage) -> Vec<u8> {
        let mut cursor = Cursor::new(Vec::new());
        img.write_to(&mut cursor, ImageFormat::Bmp)
            .expect("encode bmp");
        cursor.into_inner()
    }

    #[test]
    fn bmp_and_cf_dib_normalize_losslessly_to_png() {
        let src = make_solid_image(64, 48);
        let bmp_bytes = encode_bmp(&src);
        assert!(bmp_bytes.starts_with(b"BM"));

        let normalized = normalize_image_bytes(
            &bmp_bytes,
            Some(ImageFormat::Bmp),
            "capture.bmp".into(),
            MAX_IMAGE_EDGE_PX,
            MAX_ENCODED_IMAGE_BYTES,
        )
        .expect("normalize bmp");

        assert_eq!(normalized.mime_type, "image/png");
        assert!(normalized.name.ends_with(".png"));
        assert!(normalized.encoded_bytes.starts_with(b"\x89PNG"));
        assert_eq!(normalized.width, 64);
        assert_eq!(normalized.height, 48);

        // Strip 14-byte BMP file header to simulate raw Windows CF_DIB payload.
        let raw_dib = &bmp_bytes[14..];
        let dib_normalized = normalize_image_bytes(
            raw_dib,
            None,
            "clipboard".into(),
            MAX_IMAGE_EDGE_PX,
            MAX_ENCODED_IMAGE_BYTES,
        )
        .expect("normalize raw CF_DIB");
        assert_eq!(dib_normalized.mime_type, "image/png");
        assert_eq!(dib_normalized.width, 64);
        assert_eq!(dib_normalized.height, 48);
    }

    #[test]
    fn oversized_image_downscales_to_safe_bounds() {
        let huge = make_solid_image(3200, 1600);
        let mut png_bytes = Cursor::new(Vec::new());
        huge.write_to(&mut png_bytes, ImageFormat::Png)
            .expect("encode huge png");

        let processed = normalize_image_bytes(
            &png_bytes.into_inner(),
            Some(ImageFormat::Png),
            "desktop.png".into(),
            MAX_IMAGE_EDGE_PX,
            MAX_ENCODED_IMAGE_BYTES,
        )
        .expect("downscale huge image");

        assert!(
            processed.width.max(processed.height) <= MAX_IMAGE_EDGE_PX,
            "got {}x{}",
            processed.width,
            processed.height
        );
        assert_eq!(processed.width, 2048);
        assert_eq!(processed.height, 1024);
        assert!(processed.byte_size <= MAX_ENCODED_IMAGE_BYTES);
    }

    #[test]
    fn external_paths_filter_accepts_images_and_rejects_other_files() {
        let paths = vec![
            PathBuf::from("a/screen.png"),
            PathBuf::from("b/photo.JPG"),
            PathBuf::from("c/diagram.webp"),
            PathBuf::from("d/anim.gif"),
            PathBuf::from("e/installer.exe"),
            PathBuf::from("f/notes.txt"),
            PathBuf::from("g/noext"),
        ];
        let (accepted, rejected) = filter_supported_image_paths(&paths);
        assert_eq!(accepted.len(), 4);
        assert_eq!(rejected.len(), 3);
        assert!(accepted.iter().any(|p| p.ends_with("screen.png")));
        assert!(accepted.iter().any(|p| p.ends_with("photo.JPG")));
        assert!(accepted.iter().any(|p| p.ends_with("diagram.webp")));
        assert!(accepted.iter().any(|p| p.ends_with("anim.gif")));
        assert!(rejected.iter().any(|p| p.ends_with("installer.exe")));
        assert!(rejected.iter().any(|p| p.ends_with("notes.txt")));
    }

    #[test]
    fn format_byte_size_formats_cleanly() {
        assert_eq!(format_byte_size(512), "512 B");
        assert_eq!(format_byte_size(10 * 1024), "10 KB");
        assert_eq!(format_byte_size(3 * 1024 * 1024 / 2), "1.5 MB");
    }
}
