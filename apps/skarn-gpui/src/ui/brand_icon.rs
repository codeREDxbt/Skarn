//! Authentic embedded full-color company & model-maker brand logos.
//!
//! All PNGs live under `apps/skarn-gpui/assets/brands/` (64×64 transparent PNGs
//! sourced from MIT-licensed `@lobehub/icons-static-png` v2.13.0, plus Skarn's
//! own app icon). Full-color marks are never monochrome-tinted; naturally
//! monochrome vendor marks ship official `dark` and `light` variants so they
//! remain crisp on Basalt Dark, Cordierite Galaxy, and Alabaster Daylight.
//!
//! Zero runtime disk I/O, zero runtime network/CDN fetches, and once-initialized
//! pre-decoded BGRA `Arc<gpui::RenderImage>` caching for instantaneous renders
//! (`ImageSource::Render`), skipping `AssetLogger<ImageDecoder>` and `200ms`
//! async loading flashes, with `0 idle` GPU draws at rest.

use std::sync::{Arc, OnceLock};

use gpui::{
    div, img, px, AnyElement, IntoElement, ObjectFit, ParentElement, RenderImage, Styled,
    StyledImage,
};
use skarn_protocol::PlaneKind;

/// Canonical compact brand-mark size (triggers, headers).
pub const BRAND_SM: f32 = 14.0;
/// Canonical standard brand-mark size (picker rows, Settings preset cards).
pub const BRAND_MD: f32 = 16.0;

/// Canonical brand mark identifiers for execution planes, BYOK providers, and
/// model builders.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum BrandId {
    Antigravity,
    Claude,
    Anthropic,
    OpenAi,
    Gemini,
    Google,
    Nvidia,
    OpenRouter,
    Ollama,
    DeepSeek,
    Meta,
    Qwen,
    Mistral,
    XAi,
    Groq,
    Cohere,
    Perplexity,
    Skarn,
}

impl BrandId {
    /// All supported `BrandId` variants (used by embedded-PNG decode tests).
    pub const ALL: [Self; 18] = [
        Self::Antigravity,
        Self::Claude,
        Self::Anthropic,
        Self::OpenAi,
        Self::Gemini,
        Self::Google,
        Self::Nvidia,
        Self::OpenRouter,
        Self::Ollama,
        Self::DeepSeek,
        Self::Meta,
        Self::Qwen,
        Self::Mistral,
        Self::XAi,
        Self::Groq,
        Self::Cohere,
        Self::Perplexity,
        Self::Skarn,
    ];

    const fn index(self) -> usize {
        self as usize
    }

    /// Human-readable brand name (for accessibility/debug labels).
    #[allow(dead_code)]
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Antigravity => "Antigravity",
            Self::Claude => "Claude",
            Self::Anthropic => "Anthropic",
            Self::OpenAi => "OpenAI",
            Self::Gemini => "Gemini",
            Self::Google => "Google",
            Self::Nvidia => "NVIDIA",
            Self::OpenRouter => "OpenRouter",
            Self::Ollama => "Ollama",
            Self::DeepSeek => "DeepSeek",
            Self::Meta => "Meta",
            Self::Qwen => "Qwen",
            Self::Mistral => "Mistral",
            Self::XAi => "xAI",
            Self::Groq => "Groq",
            Self::Cohere => "Cohere",
            Self::Perplexity => "Perplexity",
            Self::Skarn => "Skarn",
        }
    }
}

/// Embedded raw PNG bytes for `brand` and theme polarity (`is_dark`).
pub const fn brand_png_bytes(brand: BrandId, is_dark: bool) -> &'static [u8] {
    match brand {
        BrandId::Antigravity => include_bytes!("../../assets/brands/antigravity.png"),
        BrandId::Claude => include_bytes!("../../assets/brands/claude.png"),
        BrandId::Gemini => include_bytes!("../../assets/brands/gemini.png"),
        BrandId::Google => include_bytes!("../../assets/brands/google.png"),
        BrandId::Nvidia => include_bytes!("../../assets/brands/nvidia.png"),
        BrandId::DeepSeek => include_bytes!("../../assets/brands/deepseek.png"),
        BrandId::Meta => include_bytes!("../../assets/brands/meta.png"),
        BrandId::Qwen => include_bytes!("../../assets/brands/qwen.png"),
        BrandId::Mistral => include_bytes!("../../assets/brands/mistral.png"),
        BrandId::Cohere => include_bytes!("../../assets/brands/cohere.png"),
        BrandId::Perplexity => include_bytes!("../../assets/brands/perplexity.png"),
        BrandId::Skarn => include_bytes!("../../assets/brands/skarn.png"),
        BrandId::Anthropic => {
            if is_dark {
                include_bytes!("../../assets/brands/anthropic-dark.png")
            } else {
                include_bytes!("../../assets/brands/anthropic-light.png")
            }
        }
        BrandId::OpenAi => {
            if is_dark {
                include_bytes!("../../assets/brands/openai-dark.png")
            } else {
                include_bytes!("../../assets/brands/openai-light.png")
            }
        }
        BrandId::Ollama => {
            if is_dark {
                include_bytes!("../../assets/brands/ollama-dark.png")
            } else {
                include_bytes!("../../assets/brands/ollama-light.png")
            }
        }
        BrandId::OpenRouter => {
            if is_dark {
                include_bytes!("../../assets/brands/openrouter-dark.png")
            } else {
                include_bytes!("../../assets/brands/openrouter-light.png")
            }
        }
        BrandId::XAi => {
            if is_dark {
                include_bytes!("../../assets/brands/xai-dark.png")
            } else {
                include_bytes!("../../assets/brands/xai-light.png")
            }
        }
        BrandId::Groq => {
            if is_dark {
                include_bytes!("../../assets/brands/groq-dark.png")
            } else {
                include_bytes!("../../assets/brands/groq-light.png")
            }
        }
    }
}

/// Decode embedded PNG bytes into a BGRA `gpui::RenderImage` matching GPUI's
/// native `decode_static_image_from_decoder` channel order (RGBA -> BGRA).
fn decode_brand_render_image(bytes: &[u8]) -> Arc<RenderImage> {
    let mut rgba = image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
        .expect("embedded brand PNG must decode cleanly")
        .into_rgba8();
    for pixel in rgba.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    Arc::new(RenderImage::new(vec![image::Frame::new(rgba)]))
}

/// Return the once-initialized pre-decoded BGRA `Arc<gpui::RenderImage>` for `(brand, is_dark)`.
/// Passing `Arc<RenderImage>` to `gpui::img(...)` hits `ImageSource::Render` directly,
/// bypassing GPUI's async `ImageDecoder` asset cache and `LOADING_DELAY` spawn.
pub fn brand_render_image(brand: BrandId, is_dark: bool) -> Arc<RenderImage> {
    const COUNT: usize = BrandId::ALL.len();
    static DARK_CACHE: [OnceLock<Arc<RenderImage>>; COUNT] = [const { OnceLock::new() }; COUNT];
    static LIGHT_CACHE: [OnceLock<Arc<RenderImage>>; COUNT] = [const { OnceLock::new() }; COUNT];

    let slot = if is_dark {
        &DARK_CACHE[brand.index()]
    } else {
        &LIGHT_CACHE[brand.index()]
    };
    Arc::clone(slot.get_or_init(|| decode_brand_render_image(brand_png_bytes(brand, is_dark))))
}

/// Resolve the brand mark for a Skarn execution plane.
pub const fn brand_for_plane(kind: PlaneKind) -> BrandId {
    match kind {
        PlaneKind::AntigravityAcp => BrandId::Antigravity,
        PlaneKind::ClaudeAgentCli => BrandId::Claude,
        PlaneKind::CodexAppServer => BrandId::OpenAi,
        PlaneKind::GeminiCliAcp => BrandId::Gemini,
        PlaneKind::NativeSkarn | PlaneKind::CustomAcp | PlaneKind::Unknown => BrandId::Skarn,
        _ => BrandId::Skarn,
    }
}

/// Resolve the brand mark for a BYOK / Skarn Native provider id.
pub fn brand_for_provider(provider_id: &str) -> BrandId {
    match provider_id.trim().to_ascii_lowercase().as_str() {
        "anthropic" => BrandId::Anthropic,
        "claude" => BrandId::Claude,
        "openai" | "codex" => BrandId::OpenAi,
        "google" => BrandId::Google,
        "gemini" => BrandId::Gemini,
        "nvidia" | "nvidia-nim" | "nvidia_nim" | "nim" => BrandId::Nvidia,
        "openrouter" => BrandId::OpenRouter,
        "ollama" | "local" => BrandId::Ollama,
        "deepseek" | "deepseek-ai" => BrandId::DeepSeek,
        "meta" | "meta-llama" => BrandId::Meta,
        "qwen" | "alibaba" => BrandId::Qwen,
        "mistral" | "mistralai" => BrandId::Mistral,
        "xai" | "x-ai" => BrandId::XAi,
        "groq" => BrandId::Groq,
        "cohere" => BrandId::Cohere,
        "perplexity" => BrandId::Perplexity,
        "antigravity" => BrandId::Antigravity,
        _ => BrandId::Skarn,
    }
}

fn is_openai_reasoning_series(leaf: &str) -> bool {
    for prefix in ["o1", "o3", "o4"] {
        if let Some(rest) = leaf.strip_prefix(prefix) {
            if rest.is_empty()
                || rest.starts_with('-')
                || rest.starts_with('_')
                || rest.starts_with('.')
            {
                return true;
            }
        }
    }
    false
}

/// Resolve the **model-builder** brand logo for a model ID so multi-model
/// planes & aggregators (`Antigravity`, `NVIDIA NIM`, `OpenRouter`) display
/// each model's true creator mark.
pub fn brand_for_model(model_id: &str, fallback_provider: Option<&str>) -> BrandId {
    let lower = model_id.trim().to_ascii_lowercase();
    let leaf = lower.rsplit_once('/').map(|(_, l)| l).unwrap_or(&lower);
    let org = lower.split_once('/').map(|(o, _)| o).unwrap_or("");

    // 1. Identify the model-builder directly from the model family leaf.
    if leaf.starts_with("claude") || leaf.contains("-claude") {
        return BrandId::Claude;
    }
    if leaf.starts_with("gemini") || leaf.contains("-gemini") || leaf.starts_with("gemma") {
        return BrandId::Gemini;
    }
    if leaf.starts_with("gpt")
        || leaf.starts_with("codex")
        || leaf.starts_with("chatgpt")
        || is_openai_reasoning_series(leaf)
    {
        return BrandId::OpenAi;
    }
    if leaf.starts_with("nemotron") || leaf.contains("nemotron") {
        return BrandId::Nvidia;
    }
    if leaf.starts_with("deepseek") {
        return BrandId::DeepSeek;
    }
    if leaf.starts_with("qwen") || leaf.starts_with("qwq") {
        return BrandId::Qwen;
    }
    if leaf.starts_with("mistral")
        || leaf.starts_with("codestral")
        || leaf.starts_with("devstral")
        || leaf.starts_with("mixtral")
        || leaf.starts_with("pixtral")
        || leaf.starts_with("magistral")
    {
        return BrandId::Mistral;
    }
    if leaf.starts_with("grok") {
        return BrandId::XAi;
    }
    if leaf.starts_with("llama") || leaf.starts_with("meta-llama") {
        return BrandId::Meta;
    }
    if leaf.starts_with("command-") || leaf.starts_with("command_") || leaf == "command" {
        return BrandId::Cohere;
    }
    if leaf.starts_with("sonar") || leaf.starts_with("perplexity") {
        return BrandId::Perplexity;
    }

    // 2. Inspect any explicit `org/` prefix (handling nested `openrouter/org/model` too).
    let segments: Vec<&str> = lower.split('/').collect();
    if segments.len() >= 2 {
        for seg in segments.iter().take(segments.len() - 1).rev() {
            match *seg {
                "anthropic" | "claude" => return BrandId::Claude,
                "google" => return BrandId::Gemini,
                "openai" | "codex" => return BrandId::OpenAi,
                "nvidia" | "nvidia-nim" | "nim" => return BrandId::Nvidia,
                "meta" | "meta-llama" => return BrandId::Meta,
                "deepseek" | "deepseek-ai" => return BrandId::DeepSeek,
                "qwen" => return BrandId::Qwen,
                "mistral" | "mistralai" => return BrandId::Mistral,
                "x-ai" | "xai" => return BrandId::XAi,
                "cohere" => return BrandId::Cohere,
                "perplexity" => return BrandId::Perplexity,
                "groq" => return BrandId::Groq,
                "ollama" => return BrandId::Ollama,
                _ => {}
            }
        }
    }
    let _ = org;

    // 3. Fall back to the owning provider mark, or Skarn.
    fallback_provider
        .map(brand_for_provider)
        .unwrap_or(BrandId::Skarn)
}

/// Render an authentic full-color company logo at `size_px × size_px` using
/// `ObjectFit::Contain` with zero monochrome tinting.
pub fn render_brand_icon(brand: BrandId, size_px: f32, is_dark: bool) -> AnyElement {
    div()
        .w(px(size_px))
        .h(px(size_px))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .child(
            img(brand_render_image(brand, is_dark))
                .w(px(size_px))
                .h(px(size_px))
                .object_fit(ObjectFit::Contain),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_embedded_brand_pngs_decode_as_valid_rgba_in_both_themes() {
        for brand in BrandId::ALL {
            for is_dark in [true, false] {
                let bytes = brand_png_bytes(brand, is_dark);
                assert!(
                    bytes.len() > 8 && &bytes[..8] == b"\x89PNG\r\n\x1a\n",
                    "{brand:?} (is_dark={is_dark}) missing PNG signature"
                );
                let decoded = image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
                    .unwrap_or_else(|err| {
                        panic!("{brand:?} (is_dark={is_dark}) failed to decode: {err}")
                    });
                let rgba = decoded.to_rgba8();
                assert!(
                    rgba.width() > 0 && rgba.height() > 0,
                    "{brand:?} (is_dark={is_dark}) has zero dimensions"
                );
                assert!(
                    rgba.pixels().any(|p| p.0[3] > 0),
                    "{brand:?} (is_dark={is_dark}) is completely transparent"
                );
                // Ensure RenderImage cache initialization is stable and returns the same Arc allocation.
                let a = brand_render_image(brand, is_dark);
                let b = brand_render_image(brand, is_dark);
                assert!(Arc::ptr_eq(&a, &b));
                assert_eq!(a.frame_count(), 1);
                let size = a.size(0);
                assert!(size.width.0 > 0 && size.height.0 > 0);
            }
        }
    }

    #[test]
    fn brand_for_model_maps_exact_model_makers() {
        assert_eq!(brand_for_model("claude-sonnet-4-6", None), BrandId::Claude);
        assert_eq!(brand_for_model("gemini-2.5-pro", None), BrandId::Gemini);
        assert_eq!(brand_for_model("gpt-5.4", None), BrandId::OpenAi);
        assert_eq!(brand_for_model("o3-mini", None), BrandId::OpenAi);
        assert_eq!(brand_for_model("o1-preview", None), BrandId::OpenAi);
        assert_eq!(brand_for_model("o4-mini", None), BrandId::OpenAi);
        assert_eq!(brand_for_model("codex-mini", None), BrandId::OpenAi);
        assert_eq!(brand_for_model("meta/llama-3.3-70b", None), BrandId::Meta);
        assert_eq!(brand_for_model("deepseek-r1", None), BrandId::DeepSeek);
        assert_eq!(brand_for_model("qwen2.5-coder", None), BrandId::Qwen);
        assert_eq!(brand_for_model("mistral-large", None), BrandId::Mistral);
        assert_eq!(brand_for_model("codestral-latest", None), BrandId::Mistral);
        assert_eq!(brand_for_model("devstral-small", None), BrandId::Mistral);
        assert_eq!(brand_for_model("grok-3", None), BrandId::XAi);
        assert_eq!(brand_for_model("nvidia/nemotron", None), BrandId::Nvidia);
        assert_eq!(
            brand_for_model("nvidia/llama-3.1-nemotron-70b", Some("openrouter")),
            BrandId::Nvidia
        );
        // Aggregator nested prefix:
        assert_eq!(
            brand_for_model("openrouter/anthropic/claude-opus-4", Some("openrouter")),
            BrandId::Claude
        );
        // Fallback to provider for custom/unrecognized model names:
        assert_eq!(
            brand_for_model("my-custom-finetune", Some("ollama")),
            BrandId::Ollama
        );
        assert_eq!(brand_for_model("unknown-model", None), BrandId::Skarn);
    }

    #[test]
    fn brand_for_plane_and_provider_follow_original_mark_rules() {
        assert_eq!(
            brand_for_plane(PlaneKind::AntigravityAcp),
            BrandId::Antigravity
        );
        assert_eq!(brand_for_plane(PlaneKind::ClaudeAgentCli), BrandId::Claude);
        assert_eq!(brand_for_plane(PlaneKind::CodexAppServer), BrandId::OpenAi);
        assert_eq!(brand_for_plane(PlaneKind::GeminiCliAcp), BrandId::Gemini);
        assert_eq!(brand_for_plane(PlaneKind::NativeSkarn), BrandId::Skarn);

        assert_eq!(brand_for_provider("anthropic"), BrandId::Anthropic);
        assert_eq!(brand_for_provider("openai"), BrandId::OpenAi);
        assert_eq!(brand_for_provider("google"), BrandId::Google);
        assert_eq!(brand_for_provider("gemini"), BrandId::Gemini);
        assert_eq!(brand_for_provider("nvidia"), BrandId::Nvidia);
        assert_eq!(brand_for_provider("openrouter"), BrandId::OpenRouter);
        assert_eq!(brand_for_provider("ollama"), BrandId::Ollama);
        assert_eq!(brand_for_provider("xai"), BrandId::XAi);
        assert_eq!(brand_for_provider("groq"), BrandId::Groq);
        assert_eq!(brand_for_provider("cohere"), BrandId::Cohere);
        assert_eq!(brand_for_provider("perplexity"), BrandId::Perplexity);
    }

    #[test]
    fn monochrome_brand_pairs_use_white_on_dark_and_black_on_light() {
        let monochrome_pairs = [
            BrandId::Anthropic,
            BrandId::Groq,
            BrandId::Ollama,
            BrandId::OpenAi,
            BrandId::OpenRouter,
            BrandId::XAi,
        ];
        for brand in monochrome_pairs {
            let dark_img = image::load_from_memory_with_format(
                brand_png_bytes(brand, true),
                image::ImageFormat::Png,
            )
            .expect("decode dark PNG")
            .to_rgba8();
            let light_img = image::load_from_memory_with_format(
                brand_png_bytes(brand, false),
                image::ImageFormat::Png,
            )
            .expect("decode light PNG")
            .to_rgba8();
            let avg_lum = |img: &image::RgbaImage| -> f32 {
                let (sum, count) =
                    img.pixels()
                        .filter(|p| p.0[3] > 40)
                        .fold((0f32, 0f32), |(s, c), p| {
                            let lum = 0.299 * f32::from(p.0[0])
                                + 0.587 * f32::from(p.0[1])
                                + 0.114 * f32::from(p.0[2]);
                            (s + lum, c + 1.0)
                        });
                sum / count.max(1.0)
            };
            let dark_lum = avg_lum(&dark_img);
            let light_lum = avg_lum(&light_img);
            assert!(
                dark_lum > 200.0,
                "{brand:?} dark variant must be bright white for dark themes, got lum={dark_lum}"
            );
            assert!(
                light_lum < 55.0,
                "{brand:?} light variant must be dark black for light themes, got lum={light_lum}"
            );
        }
    }
}
