// Added by Proscenium: see the README of the vendored gpui-mobile.

//! The platform's text system: `gpui_wgpu::CosmicTextSystem`, with GPUI's sans-serif
//! family `.ZedSans` standing for the system UI font when it is not installed.
//!
//! GPUI resolves a family that is not installed to the first installed family of its
//! fallback stack (`.ZedMono`, `.ZedSans`, Helvetica, Segoe UI, Ubuntu, Adwaita Sans,
//! Cantarell, Noto Sans, DejaVu Sans, Arial), and panics when none is. Android 16 (API 36)
//! has none of them: Roboto is its only Latin UI family. `.ZedSans` is IBM Plex Sans,
//! which GPUI does not bundle; here it falls back to the system UI font, so a missing
//! family resolves to Roboto rather than panicking.

use std::borrow::Cow;
use std::sync::Arc;

use gpui::{
    Bounds, DevicePixels, Font, FontId, FontMetrics, FontRun, GlyphId, Hsla, LineLayout,
    MissingGlyphSink, Pixels, PlatformTextSystem, RenderGlyphParams, Size, TextRenderingMode,
};
use gpui_wgpu::CosmicTextSystem;

/// GPUI's virtual family for the platform's UI font.
const SYSTEM_UI_FONT: &str = ".SystemUIFont";

/// GPUI's own sans-serif family, in its fallback stack.
const GPUI_SANS: &str = ".ZedSans";

pub struct AndroidTextSystem(CosmicTextSystem);

impl AndroidTextSystem {
    /// A text system whose `.SystemUIFont` is `system_font`.
    pub fn new(system_font: &str) -> Self {
        Self(CosmicTextSystem::new(system_font))
    }
}

impl PlatformTextSystem for AndroidTextSystem {
    fn add_fonts(&self, fonts: Vec<Cow<'static, [u8]>>) -> anyhow::Result<()> {
        self.0.add_fonts(fonts)
    }

    fn set_missing_glyph_sink(&self, sink: Option<Arc<dyn MissingGlyphSink>>) {
        self.0.set_missing_glyph_sink(sink)
    }

    fn all_font_names(&self) -> Vec<String> {
        self.0.all_font_names()
    }

    fn font_id(&self, descriptor: &Font) -> anyhow::Result<FontId> {
        let font_id = self.0.font_id(descriptor);
        if font_id.is_err() && descriptor.family == GPUI_SANS {
            let system = Font {
                family: SYSTEM_UI_FONT.into(),
                ..descriptor.clone()
            };
            return self.0.font_id(&system);
        }
        font_id
    }

    fn prewarm_fonts(&self, font_ids: &[FontId]) {
        self.0.prewarm_fonts(font_ids)
    }

    fn font_metrics(&self, font_id: FontId) -> FontMetrics {
        self.0.font_metrics(font_id)
    }

    fn typographic_bounds(
        &self,
        font_id: FontId,
        glyph_id: GlyphId,
    ) -> anyhow::Result<Bounds<f32>> {
        self.0.typographic_bounds(font_id, glyph_id)
    }

    fn advance(&self, font_id: FontId, glyph_id: GlyphId) -> anyhow::Result<Size<f32>> {
        self.0.advance(font_id, glyph_id)
    }

    fn glyph_for_char(&self, font_id: FontId, ch: char) -> Option<GlyphId> {
        self.0.glyph_for_char(font_id, ch)
    }

    fn glyph_raster_bounds(
        &self,
        params: &RenderGlyphParams,
    ) -> anyhow::Result<Bounds<DevicePixels>> {
        self.0.glyph_raster_bounds(params)
    }

    fn rasterize_glyph(
        &self,
        params: &RenderGlyphParams,
        raster_bounds: Bounds<DevicePixels>,
    ) -> anyhow::Result<(Size<DevicePixels>, Vec<u8>)> {
        self.0.rasterize_glyph(params, raster_bounds)
    }

    fn layout_line(&self, text: &str, font_size: Pixels, runs: &[FontRun]) -> LineLayout {
        self.0.layout_line(text, font_size, runs)
    }

    fn recommended_rendering_mode(&self, font_id: FontId, font_size: Pixels) -> TextRenderingMode {
        self.0.recommended_rendering_mode(font_id, font_size)
    }

    fn glyph_dilation_for_color(&self, color: Hsla) -> u8 {
        self.0.glyph_dilation_for_color(color)
    }
}
