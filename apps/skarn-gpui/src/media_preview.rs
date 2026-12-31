//! Shared in-Skarn media preview helpers for raster images and PDF documents.
//!
//! Strict zero-idle-overhead invariants:
//! - On app boot and whenever no PDF preview is actively visible (or any overlay
//!   modal/popover is open), zero WebView2 instances exist.
//! - On Windows (outside headless tests), [`PdfWebViewHost`] lazily embeds a
//!   locked-down child `wry::WebView` pointing strictly to the single canonicalized
//!   PDF file URL (no remote navigation, no directory browsing, no new windows,
//!   no devtools).
//! - On non-Windows or headless tests, PDF preview falls back cleanly to a
//!   Studio v3 document card with Open externally / Reveal / Copy path actions.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{
    div, img, prelude::*, px, AnyElement, Image as GpuiImage, ObjectFit, RenderImage, Window,
};
use image::{DynamicImage, Frame, ImageDecoder, ImageFormat, ImageReader};

use crate::image_attachments::{format_byte_size, gpui_format_for_mime, MAX_DISK_READ_BYTES};
use crate::image_preview_window::PreviewImageData;
use crate::runtime_bridge::format_file_size_bytes;
use crate::theme::{
    tabular_nums, StudioTheme, FONT_MONO, SPACE_1, SPACE_2, SPACE_3, TYPE_BADGE, TYPE_META,
};
use crate::ui::{
    context_menu::{open_file_externally, reveal_in_file_explorer},
    ButtonVariant, StudioButton, StudioEmptyState, StudioIcon,
};

/// Longest-edge cap for inline transcript artifact thumbnail cards.
/// Keeps a 3366x2409 image under ~0.75 MB of BGRA pixels instead of 32 MB.
pub const THUMBNAIL_MAX_EDGE_PX: u32 = 512;

/// Longest-edge cap for inspector preview pane and editor binary image tabs.
pub const PREVIEW_MAX_EDGE_PX: u32 = 2048;

/// Maximum cached transcript thumbnail cards before evicting LRU entries.
pub const TRANSCRIPT_THUMB_CACHE_CAPACITY: usize = 12;

/// Maximum cached preview/editor images before evicting LRU entries.
pub const PREVIEW_IMAGE_CACHE_CAPACITY: usize = 3;

/// Pre-decoded, bounded-resolution BGRA image payload for disk-backed previews
/// and transcript thumbnails. Holds zero full-resolution file bytes in RAM.
#[derive(Clone)]
pub struct DecodedMediaImage {
    pub id: String,
    pub filename: String,
    pub mime_type: String,
    /// Original oriented image width reported in UI labels.
    pub width: u32,
    /// Original oriented image height reported in UI labels.
    pub height: u32,
    /// Downscaled decoded buffer width stored in `render_image`.
    #[cfg_attr(not(test), allow(dead_code))]
    pub decoded_width: u32,
    /// Downscaled decoded buffer height stored in `render_image`.
    #[cfg_attr(not(test), allow(dead_code))]
    pub decoded_height: u32,
    /// Original on-disk file size in bytes.
    pub byte_size: usize,
    pub abs_path: PathBuf,
    pub render_image: Arc<RenderImage>,
}

impl DecodedMediaImage {
    pub fn metadata_label(&self) -> String {
        format!(
            "{} × {} · {}",
            self.width,
            self.height,
            format_byte_size(self.byte_size)
        )
    }

    pub fn to_preview_data(&self) -> PreviewImageData {
        let stable_id = self.id.bytes().fold(0u64, |acc, b| {
            acc.wrapping_mul(1099511628211).wrapping_add(u64::from(b))
        });
        PreviewImageData {
            id: self.id.clone(),
            filename: self.filename.clone(),
            mime_type: self.mime_type.clone(),
            width: self.width,
            height: self.height,
            byte_size: self.byte_size,
            encoded_bytes: Vec::new(),
            render_image: Arc::new(GpuiImage {
                format: gpui_format_for_mime(&self.mime_type),
                bytes: Vec::new(),
                id: stable_id,
            }),
            decoded_image: Some(Arc::clone(&self.render_image)),
            source_path: Some(self.abs_path.clone()),
        }
    }
}

/// Small bounded LRU cache returning evicted values so callers can explicitly
/// drop their `gpui::RenderImage` textures from the GPU atlas.
#[derive(Debug)]
pub struct BoundedMediaImageCache<V> {
    capacity: usize,
    entries: VecDeque<(String, V)>,
}

impl<V> BoundedMediaImageCache<V> {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            entries: VecDeque::with_capacity(capacity.max(1)),
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn contains_key(&self, key: &str) -> bool {
        self.entries.iter().any(|(k, _)| k == key)
    }

    /// Look up `key` and promote it to most-recently-used.
    pub fn get_touch(&mut self, key: &str) -> Option<&V> {
        let pos = self.entries.iter().position(|(k, _)| k == key)?;
        if pos + 1 != self.entries.len() {
            if let Some(entry) = self.entries.remove(pos) {
                self.entries.push_back(entry);
            }
        }
        self.entries.back().map(|(_, v)| v)
    }

    /// Insert `key -> value`, promoting it to MRU and returning any replaced or
    /// LRU-evicted values so callers can call `drop_image`.
    pub fn insert(&mut self, key: String, value: V) -> Vec<(String, V)> {
        let mut evicted = Vec::new();
        if let Some(pos) = self.entries.iter().position(|(k, _)| k == &key) {
            if let Some(old) = self.entries.remove(pos) {
                evicted.push(old);
            }
        }
        self.entries.push_back((key, value));
        while self.entries.len() > self.capacity {
            if let Some(oldest) = self.entries.pop_front() {
                evicted.push(oldest);
            }
        }
        evicted
    }

    /// Remove any entries whose key does not satisfy `keep`.
    pub fn retain_and_take_evicted(
        &mut self,
        mut keep: impl FnMut(&str) -> bool,
    ) -> Vec<(String, V)> {
        let mut kept = VecDeque::with_capacity(self.entries.len());
        let mut evicted = Vec::new();
        while let Some((k, v)) = self.entries.pop_front() {
            if keep(&k) {
                kept.push_back((k, v));
            } else {
                evicted.push((k, v));
            }
        }
        self.entries = kept;
        evicted
    }

    /// Drain all entries so callers can explicitly drop every `RenderImage`.
    pub fn clear(&mut self) -> Vec<(String, V)> {
        self.entries.drain(..).collect()
    }
}

/// Compute aspect-preserving target dimensions bounded to `max_edge` on the longest side.
pub fn bounded_dimensions(width: u32, height: u32, max_edge: u32) -> (u32, u32) {
    let longest = width.max(height);
    if longest == 0 || max_edge == 0 || longest <= max_edge {
        return (width, height);
    }
    let scale = max_edge as f64 / longest as f64;
    let new_w = ((width as f64 * scale).round() as u32).max(1).min(max_edge);
    let new_h = ((height as f64 * scale).round() as u32)
        .max(1)
        .min(max_edge);
    (new_w, new_h)
}

/// Drop an `Arc<RenderImage>` from all GPUI window atlases.
pub fn drop_render_image(image: Arc<RenderImage>, cx: &mut gpui::App) {
    cx.drop_image(image, None);
}

/// Drop an `Arc<RenderImage>` from a specific window atlas immediately.
pub fn drop_render_image_in_window(image: Arc<RenderImage>, window: &mut Window) {
    let _ = window.drop_image(image);
}

/// Supported inline raster image preview extensions (lowercase, without dot).
pub const IMAGE_PREVIEW_EXTENSIONS: [&str; 6] = ["png", "jpg", "jpeg", "webp", "gif", "bmp"];

/// True when `path` is a raster image that Skarn can render inline.
pub fn is_image_preview_path(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .is_some_and(|ext| IMAGE_PREVIEW_EXTENSIONS.contains(&ext.as_str()))
}

/// True when `path` is a PDF document.
pub fn is_pdf_path(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"))
}

fn mime_for_image_format(fmt: ImageFormat) -> &'static str {
    match fmt {
        ImageFormat::Png => "image/png",
        ImageFormat::Jpeg => "image/jpeg",
        ImageFormat::WebP => "image/webp",
        ImageFormat::Gif => "image/gif",
        ImageFormat::Bmp => "image/bmp",
        _ => "image/png",
    }
}

fn format_from_extension(path: &Path) -> Option<ImageFormat> {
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

/// Decode a local workspace image file directly into a bounded BGRA `RenderImage`
/// on a background thread. Original oriented `(width, height)` metadata is read
/// before downscaling, and the full-resolution `DynamicImage` and raw file bytes
/// are dropped immediately after constructing the resized `RenderImage`.
pub fn load_decoded_image_from_path(
    abs_path: &Path,
    id_seed: &str,
    max_edge: u32,
) -> Result<DecodedMediaImage, String> {
    let meta = std::fs::metadata(abs_path)
        .map_err(|err| format!("Could not read '{}': {err}", abs_path.display()))?;
    if !meta.is_file() {
        return Err(format!("'{}' is not a regular file.", abs_path.display()));
    }
    if meta.len() > MAX_DISK_READ_BYTES {
        return Err(format!(
            "Image exceeds the 25 MB preview limit ({}).",
            format_file_size_bytes(meta.len())
        ));
    }
    let byte_size = meta.len() as usize;
    let bytes = std::fs::read(abs_path)
        .map_err(|err| format!("Could not read '{}': {err}", abs_path.display()))?;
    if bytes.is_empty() {
        return Err("Image file is empty.".to_string());
    }
    let declared = format_from_extension(abs_path);
    let reader = match declared {
        Some(fmt) => ImageReader::with_format(std::io::Cursor::new(&bytes), fmt),
        None => ImageReader::new(std::io::Cursor::new(&bytes))
            .with_guessed_format()
            .map_err(|err| format!("Unsupported image format: {err}"))?,
    };
    let detected = reader
        .format()
        .or(declared)
        .ok_or_else(|| "Unsupported image format.".to_string())?;
    let mut decoder = reader
        .into_decoder()
        .map_err(|err| format!("Could not decode image: {err}"))?;
    let orientation = decoder.orientation().ok();
    let (mut width, mut height) = decoder.dimensions();
    if matches!(
        orientation,
        Some(
            image::metadata::Orientation::Rotate90
                | image::metadata::Orientation::Rotate270
                | image::metadata::Orientation::Rotate90FlipH
                | image::metadata::Orientation::Rotate270FlipH
        )
    ) {
        std::mem::swap(&mut width, &mut height);
    }
    if width == 0 || height == 0 {
        return Err("Image has zero dimensions.".to_string());
    }
    let mut decoded = DynamicImage::from_decoder(decoder)
        .map_err(|err| format!("Could not decode image pixels: {err}"))?;
    // Release compressed file bytes immediately before resizing/BGRA conversion.
    drop(bytes);
    if let Some(orient) = orientation {
        decoded.apply_orientation(orient);
    }

    let (target_w, target_h) = bounded_dimensions(decoded.width(), decoded.height(), max_edge);
    let resized = if decoded.width() > target_w || decoded.height() > target_h {
        let scaled = if max_edge <= THUMBNAIL_MAX_EDGE_PX {
            decoded.thumbnail(target_w, target_h)
        } else {
            decoded.resize(target_w, target_h, image::imageops::FilterType::Triangle)
        };
        drop(decoded);
        scaled
    } else {
        decoded
    };

    let mut rgba = resized.into_rgba8();
    let decoded_width = rgba.width();
    let decoded_height = rgba.height();
    for pixel in rgba.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    let render_image = Arc::new(RenderImage::new([Frame::new(rgba)]));

    let mime_type = mime_for_image_format(detected).to_string();
    let filename = abs_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("image")
        .to_string();
    Ok(DecodedMediaImage {
        id: id_seed.to_string(),
        filename,
        mime_type,
        width,
        height,
        decoded_width,
        decoded_height,
        byte_size,
        abs_path: abs_path.to_path_buf(),
        render_image,
    })
}

/// Convert a canonical PDF path into a strict normalized `file:///` URL (fragment stripped).
#[cfg_attr(not(all(windows, not(test))), allow(dead_code))]
pub fn canonical_pdf_url(abs_pdf_path: &Path) -> Result<String, String> {
    let clean = skarn_fs::strip_verbatim_path(abs_pdf_path);
    let mut url = url::Url::from_file_path(&clean)
        .map_err(|()| format!("Could not build file URL for '{}'.", clean.display()))?;
    url.set_fragment(None);
    Ok(url.to_string())
}

/// Check whether a WebView2 navigation target still refers strictly to `allowed_url`
/// (ignoring `#page=...` / `#zoom=...` PDF viewer fragments).
#[cfg_attr(not(all(windows, not(test))), allow(dead_code))]
pub fn is_same_pdf_navigation(target: &str, allowed_url: &str) -> bool {
    let Ok(mut parsed) = url::Url::parse(target) else {
        return false;
    };
    if parsed.scheme() != "file" {
        return false;
    }
    parsed.set_fragment(None);
    parsed.as_str() == allowed_url
}

/// Lazy embedded PDF viewer backed by child WebView2 on Windows.
/// Never created on boot; dropped immediately when hidden or occluded.
#[cfg(all(windows, not(test)))]
pub struct PdfWebViewHost {
    webview: wry::WebView,
    pub abs_path: PathBuf,
}

#[cfg(all(windows, not(test)))]
impl PdfWebViewHost {
    pub fn create(
        window: &Window,
        abs_pdf_path: &Path,
        bounds_xywh: (f32, f32, f32, f32),
    ) -> Result<Self, String> {
        use wry::dpi::{LogicalPosition, LogicalSize};
        use wry::{Rect, WebViewBuilder};

        let pdf_url = canonical_pdf_url(abs_pdf_path)?;
        let allowed_url = pdf_url.clone();
        let rect = Rect {
            position: LogicalPosition::new(bounds_xywh.0 as f64, bounds_xywh.1 as f64).into(),
            size: LogicalSize::new(bounds_xywh.2 as f64, bounds_xywh.3 as f64).into(),
        };

        let webview = WebViewBuilder::new()
            .with_url(&pdf_url)
            .with_bounds(rect)
            .with_devtools(false)
            .with_navigation_handler(move |target| is_same_pdf_navigation(&target, &allowed_url))
            .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny)
            .build_as_child(window)
            .map_err(|e| format!("Embedded PDF viewer failed to initialize: {e}"))?;

        Ok(Self {
            webview,
            abs_path: abs_pdf_path.to_path_buf(),
        })
    }

    pub fn set_bounds(&self, bounds_xywh: (f32, f32, f32, f32)) {
        use wry::dpi::{LogicalPosition, LogicalSize};
        use wry::Rect;
        let _ = self.webview.set_bounds(Rect {
            position: LogicalPosition::new(bounds_xywh.0 as f64, bounds_xywh.1 as f64).into(),
            size: LogicalSize::new(bounds_xywh.2 as f64, bounds_xywh.3 as f64).into(),
        });
    }
}

#[cfg(not(all(windows, not(test))))]
pub struct PdfWebViewHost {
    #[allow(dead_code)]
    pub abs_path: PathBuf,
}

#[cfg(not(all(windows, not(test))))]
impl PdfWebViewHost {
    pub fn create(
        _window: &Window,
        _abs_pdf_path: &Path,
        _bounds_xywh: (f32, f32, f32, f32),
    ) -> Result<Self, String> {
        Err("Embedded PDF preview is available on Windows desktop builds.".to_string())
    }

    #[allow(dead_code)]
    pub fn set_bounds(&self, _bounds_xywh: (f32, f32, f32, f32)) {}
}

/// Shared inline raster image viewer surface used by `FilePreviewPaneView` and `EditorWindow`.
pub fn render_inline_image_surface(
    id_prefix: &str,
    data: &DecodedMediaImage,
    abs_path: PathBuf,
    t: StudioTheme,
    on_popout: impl Fn(&mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    let meta_text = format!(
        "{}×{} px · {}",
        data.width,
        data.height,
        format_file_size_bytes(data.byte_size as u64)
    );
    let abs_reveal = abs_path.clone();
    let abs_ext = abs_path;

    div()
        .id(gpui::SharedString::from(format!("{id_prefix}-img-root")))
        .flex_1()
        .min_h_0()
        .min_w_0()
        .size_full()
        .flex()
        .flex_col()
        .bg(t.well)
        .child(
            div()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .p(px(SPACE_3))
                .flex()
                .items_center()
                .justify_center()
                .overflow_hidden()
                .child(
                    img(Arc::clone(&data.render_image))
                        .max_w_full()
                        .max_h_full()
                        .object_fit(ObjectFit::Contain),
                ),
        )
        .child(
            div()
                .w_full()
                .flex_shrink_0()
                .px(px(SPACE_3))
                .py(px(SPACE_2))
                .border_t_1()
                .border_color(t.grid_minor)
                .bg(t.surface)
                .flex()
                .items_center()
                .justify_between()
                .gap(px(SPACE_2))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_family(FONT_MONO)
                        .font_features(tabular_nums())
                        .text_size(px(TYPE_META))
                        .text_color(t.ink_muted)
                        .child(meta_text),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(SPACE_1))
                        .child(
                            StudioButton::new(
                                gpui::SharedString::from(format!("{id_prefix}-img-popout")),
                                "Pop out",
                                t,
                                ButtonVariant::Hairline,
                                Some(StudioIcon::Maximize2),
                                false,
                            )
                            .h(px(22.0))
                            .px(px(SPACE_2))
                            .text_size(px(TYPE_BADGE))
                            .on_click(move |_, window, cx| on_popout(window, cx)),
                        )
                        .child(
                            StudioButton::new(
                                gpui::SharedString::from(format!("{id_prefix}-img-reveal")),
                                "Reveal",
                                t,
                                ButtonVariant::Ghost,
                                Some(StudioIcon::Folder),
                                false,
                            )
                            .h(px(22.0))
                            .px(px(SPACE_2))
                            .text_size(px(TYPE_BADGE))
                            .on_click(move |_, _, _| reveal_in_file_explorer(&abs_reveal)),
                        )
                        .child(
                            StudioButton::new(
                                gpui::SharedString::from(format!("{id_prefix}-img-external")),
                                "Open externally",
                                t,
                                ButtonVariant::Ghost,
                                Some(StudioIcon::PopOut),
                                false,
                            )
                            .h(px(22.0))
                            .px(px(SPACE_2))
                            .text_size(px(TYPE_BADGE))
                            .on_click(move |_, _, _| open_file_externally(&abs_ext)),
                        ),
                ),
        )
        .into_any_element()
}

/// Shared fallback/info card for PDFs or binary assets with both Reveal and Open externally.
pub fn render_binary_or_pdf_card(
    id_prefix: &str,
    file_name: String,
    file_type: &str,
    size_bytes: u64,
    abs_path: Option<PathBuf>,
    subtitle_override: Option<String>,
    t: StudioTheme,
) -> AnyElement {
    let detail = subtitle_override
        .unwrap_or_else(|| format!("{file_type} · {}", format_file_size_bytes(size_bytes)));
    let actions = abs_path.map(|abs| {
        let abs_reveal = abs.clone();
        let abs_ext = abs;
        div()
            .flex()
            .items_center()
            .gap(px(SPACE_2))
            .child(
                StudioButton::new(
                    gpui::SharedString::from(format!("{id_prefix}-open-external")),
                    "Open externally",
                    t,
                    ButtonVariant::Hairline,
                    Some(StudioIcon::PopOut),
                    false,
                )
                .on_click(move |_, _, _| open_file_externally(&abs_ext)),
            )
            .child(
                StudioButton::new(
                    gpui::SharedString::from(format!("{id_prefix}-reveal")),
                    "Reveal in folder",
                    t,
                    ButtonVariant::Ghost,
                    Some(StudioIcon::Folder),
                    false,
                )
                .on_click(move |_, _, _| reveal_in_file_explorer(&abs_reveal)),
            )
            .into_any_element()
    });
    div()
        .id(gpui::SharedString::from(format!("{id_prefix}-card")))
        .flex_1()
        .min_h_0()
        .w_full()
        .size_full()
        .bg(t.well)
        .child(StudioEmptyState::render(
            t,
            StudioIcon::File,
            file_name,
            detail,
            actions,
        ))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_image_and_pdf_extensions_case_insensitively() {
        assert!(is_image_preview_path("out/render.PNG"));
        assert!(is_image_preview_path("assets/photo.jpeg"));
        assert!(is_image_preview_path("a/b/c.webp"));
        assert!(is_image_preview_path("a/b/c.bmp"));
        assert!(!is_image_preview_path("docs/guide.pdf"));
        assert!(is_pdf_path(
            "01_sample_project/Draft Edition/Quarterly Report 2027 - Notes.PDF"
        ));
        assert!(!is_pdf_path("src/main.rs"));
    }

    #[test]
    fn pdf_navigation_guard_pins_exact_file_and_allows_fragments() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pdf = dir.path().join("Quarterly Report 2027.pdf");
        std::fs::write(&pdf, b"%PDF-1.7\n").expect("write pdf");
        let allowed = canonical_pdf_url(&pdf).expect("pdf url");
        assert!(is_same_pdf_navigation(&allowed, &allowed));
        assert!(is_same_pdf_navigation(
            &format!("{allowed}#page=2&zoom=125"),
            &allowed
        ));
        assert!(!is_same_pdf_navigation(
            "https://example.com/evil.pdf",
            &allowed
        ));
        let other = dir.path().join("other.pdf");
        let other_url = canonical_pdf_url(&other).expect("other url");
        assert!(!is_same_pdf_navigation(&other_url, &allowed));
    }

    #[test]
    fn loads_preview_image_from_temp_png_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("sample.png");
        let img = image::RgbaImage::from_pixel(12, 8, image::Rgba([20, 120, 220, 255]));
        img.save(&path).expect("save png");

        let loaded =
            load_decoded_image_from_path(&path, "sample-1", PREVIEW_MAX_EDGE_PX).expect("decode");
        assert_eq!(loaded.width, 12);
        assert_eq!(loaded.height, 8);
        assert_eq!(loaded.decoded_width, 12);
        assert_eq!(loaded.decoded_height, 8);
        assert_eq!(loaded.mime_type, "image/png");
        assert_eq!(loaded.filename, "sample.png");
    }

    #[test]
    fn oversized_images_downscale_for_thumbnails_and_previews_while_preserving_original_dimensions()
    {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("poster.png");
        let img = image::RgbaImage::from_pixel(3200, 2400, image::Rgba([40, 100, 200, 255]));
        img.save(&path).expect("save large png");

        let thumb = load_decoded_image_from_path(&path, "thumb-1", THUMBNAIL_MAX_EDGE_PX)
            .expect("decode thumb");
        assert_eq!(thumb.width, 3200);
        assert_eq!(thumb.height, 2400);
        assert!(thumb.decoded_width.max(thumb.decoded_height) <= THUMBNAIL_MAX_EDGE_PX);
        assert_eq!(thumb.decoded_width, 512);
        assert_eq!(thumb.decoded_height, 384);
        assert_eq!(
            thumb.render_image.size(0).width.0 as u32,
            thumb.decoded_width
        );
        assert_eq!(
            thumb.render_image.size(0).height.0 as u32,
            thumb.decoded_height
        );

        let preview = load_decoded_image_from_path(&path, "preview-1", PREVIEW_MAX_EDGE_PX)
            .expect("decode preview");
        assert_eq!(preview.width, 3200);
        assert_eq!(preview.height, 2400);
        assert!(preview.decoded_width.max(preview.decoded_height) <= PREVIEW_MAX_EDGE_PX);
        assert_eq!(preview.decoded_width, 2048);
        assert_eq!(preview.decoded_height, 1536);
        assert_eq!(preview.to_preview_data().encoded_bytes.len(), 0);
        assert!(preview.to_preview_data().decoded_image.is_some());
    }

    #[test]
    fn bounded_lru_cache_caps_entries_and_evicts_oldest_first() {
        let mut cache = BoundedMediaImageCache::new(3);
        assert!(cache.insert("a".into(), 1).is_empty());
        assert!(cache.insert("b".into(), 2).is_empty());
        assert!(cache.insert("c".into(), 3).is_empty());
        assert_eq!(cache.len(), 3);

        // Touch "a" so "b" becomes the least recently used entry.
        assert_eq!(cache.get_touch("a"), Some(&1));

        let evicted = cache.insert("d".into(), 4);
        assert_eq!(evicted, vec![("b".into(), 2)]);
        assert_eq!(cache.len(), 3);
        assert!(cache.contains_key("a"));
        assert!(!cache.contains_key("b"));
        assert!(cache.contains_key("c"));
        assert!(cache.contains_key("d"));

        let evicted_retain = cache.retain_and_take_evicted(|k| k == "d");
        assert_eq!(evicted_retain.len(), 2);
        assert_eq!(cache.len(), 1);
        assert_eq!(cache.clear(), vec![("d".into(), 4)]);
        assert!(cache.is_empty());
    }
}
