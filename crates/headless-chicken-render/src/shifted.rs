//! Drawing one strip of a picture without scrolling the page.
//!
//! Scrolling would do for ordinary content, but boxes with `position: fixed`
//! stay where they are on the screen, so each strip would get its own copy.

use std::any::Any;
use std::sync::Arc;

use anyrender::{
    AntiAliasing, BoxShadowKind, Filter, Glyph, GlyphPixelSnap, MaskMode, NonUniformRoundedRect,
    NormalizedCoord, PaintRef, PaintScene, RegisterResourceError, RenderContext, ResourceId,
};
use kurbo::{Affine, Rect, Shape, Stroke, Vec2};
use peniko::{BlendMode, Color, Fill, FontData, StyleRef};

/// Moves everything up by `top` pixels, and leaves out shapes that end up
/// outside of a strip `height` pixels high.
pub(crate) struct Shifted<'s, S> {
    scene: &'s mut S,
    shift: Affine,
    height: f64,
}

impl<'s, S: PaintScene> Shifted<'s, S> {
    pub(crate) fn new(scene: &'s mut S, top: u32, height: u32) -> Self {
        Self {
            scene,
            shift: Affine::translate((0.0, -f64::from(top))),
            height: f64::from(height),
        }
    }

    fn misses(&self, transform: Affine, bounds: Rect, margin: f64) -> bool {
        let bounds = transform.transform_rect_bbox(bounds.inflate(margin, margin));
        bounds.y1 < 0.0 || bounds.y0 > self.height
    }
}

impl<S: PaintScene> RenderContext for Shifted<'_, S> {
    fn try_register_custom_resource(
        &mut self,
        resource: Box<dyn Any>,
    ) -> Result<ResourceId, RegisterResourceError> {
        self.scene.try_register_custom_resource(resource)
    }

    fn unregister_resource(&mut self, id: ResourceId) {
        self.scene.unregister_resource(id);
    }
}

impl<S: PaintScene> PaintScene for Shifted<'_, S> {
    fn reset(&mut self) {
        self.scene.reset();
    }

    fn push_layer(
        &mut self,
        fill: Fill,
        blend: impl Into<BlendMode>,
        alpha: f32,
        transform: Affine,
        clip: &impl Shape,
        filter: Option<Arc<Filter>>,
        backdrop_filter: Option<Arc<Filter>>,
    ) {
        self.scene.push_layer(
            fill,
            blend,
            alpha,
            self.shift * transform,
            clip,
            filter,
            backdrop_filter,
        );
    }

    fn push_clip_layer(&mut self, fill: Fill, transform: Affine, clip: &impl Shape) {
        self.scene
            .push_clip_layer(fill, self.shift * transform, clip);
    }

    fn push_mask_layer(
        &mut self,
        fill: Fill,
        mode: MaskMode,
        transform: Affine,
        clip: &impl Shape,
    ) {
        self.scene
            .push_mask_layer(fill, mode, self.shift * transform, clip);
    }

    fn pop_layer(&mut self) {
        self.scene.pop_layer();
    }

    fn stroke<'a>(
        &mut self,
        style: &Stroke,
        transform: Affine,
        brush: impl Into<PaintRef<'a>>,
        brush_transform: Option<Affine>,
        shape: &impl Shape,
        anti_aliasing: AntiAliasing,
    ) {
        let transform = self.shift * transform;
        let margin = style.width * style.miter_limit.max(1.0);
        if !self.misses(transform, shape.bounding_box(), margin) {
            self.scene.stroke(
                style,
                transform,
                brush,
                brush_transform,
                shape,
                anti_aliasing,
            );
        }
    }

    fn fill<'a>(
        &mut self,
        style: Fill,
        transform: Affine,
        brush: impl Into<PaintRef<'a>>,
        brush_transform: Option<Affine>,
        shape: &impl Shape,
        anti_aliasing: AntiAliasing,
    ) {
        let transform = self.shift * transform;
        if !self.misses(transform, shape.bounding_box(), 1.0) {
            self.scene.fill(
                style,
                transform,
                brush,
                brush_transform,
                shape,
                anti_aliasing,
            );
        }
    }

    fn draw_glyphs<'a, 's: 'a>(
        &'s mut self,
        font: &'a FontData,
        font_size: f32,
        pixel_snap: GlyphPixelSnap,
        normalized_coords: &'a [NormalizedCoord],
        embolden: Vec2,
        style: impl Into<StyleRef<'a>>,
        brush: impl Into<PaintRef<'a>>,
        brush_alpha: f32,
        transform: Affine,
        glyph_transform: Option<Affine>,
        glyphs: impl Iterator<Item = Glyph> + Clone,
        anti_aliasing: AntiAliasing,
    ) {
        let transform = self.shift * transform;
        let bounds = glyphs
            .clone()
            .map(|glyph| {
                let (x, y) = (f64::from(glyph.x), f64::from(glyph.y));
                Rect::new(x, y, x, y)
            })
            .reduce(|all, one| all.union(one));
        // Glyphs can be drawn well outside of their line.
        let margin = f64::from(font_size) * 4.0;
        if bounds.is_some_and(|bounds| !self.misses(transform, bounds, margin)) {
            self.scene.draw_glyphs(
                font,
                font_size,
                pixel_snap,
                normalized_coords,
                embolden,
                style,
                brush,
                brush_alpha,
                transform,
                glyph_transform,
                glyphs,
                anti_aliasing,
            );
        }
    }

    fn draw_box_shadow(
        &mut self,
        transform: Affine,
        box_shape: &NonUniformRoundedRect,
        offset: Vec2,
        spread: f64,
        std_dev: f64,
        color: Color,
        kind: BoxShadowKind,
    ) {
        self.scene.draw_box_shadow(
            self.shift * transform,
            box_shape,
            offset,
            spread,
            std_dev,
            color,
            kind,
        );
    }
}
