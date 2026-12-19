//! Window and storefront textures for the buildings, painted in code at startup.
//!
//! Each texture is multiplied by the city mesh's vertex colours, so a white wall pixel
//! shows the building's own colour and baked shading. Mipmaps are built here too:
//! without them, rows of windows shimmer badly in the distance.

use bevy::{
    asset::RenderAssetUsages,
    image::{Image, ImageAddressMode, ImageFilterMode, ImageSampler, ImageSamplerDescriptor},
    prelude::*,
    render::render_resource::{Extent3d, TextureDimension, TextureFormat},
};
use rand::{rngs::StdRng, Rng, SeedableRng};

/// Width of one window bay, in metres.
pub const BAY: f32 = 3.0;
/// Height of one upper storey, in metres.
pub const FLOOR: f32 = 3.5;
/// Height of the shop storey at street level.
pub const GROUND_FLOOR: f32 = 4.5;
/// Width of one shopfront bay.
pub const SHOP_BAY: f32 = 6.0;
/// Bays (across) and floors (up) in one facade texture tile, so the pattern of lit and
/// dark windows only repeats every few windows.
pub const TILE: f32 = 4.0;
/// Shopfront bays across one storefront texture.
pub const SHOP_TILE: f32 = 2.0;

/// Pixels per window bay (and per floor) in the facade textures.
const PX: usize = 64;

/// Facade styles. Each gets its own texture and so its own part of the city mesh.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// Separate windows in a masonry wall.
    Punched,
    /// Long horizontal bands of glass.
    Ribbon,
    /// Almost all glass.
    Curtain,
}

impl Style {
    pub const ALL: [Style; 3] = [Style::Punched, Style::Ribbon, Style::Curtain];

    pub fn index(self) -> usize {
        self as usize
    }
}

/// An RGB image in linear colour, drawn into before encoding.
struct Canvas {
    w: usize,
    h: usize,
    px: Vec<Vec3>,
}

impl Canvas {
    fn new(w: usize, h: usize, fill: Vec3) -> Self {
        Self { w, h, px: vec![fill; w * h] }
    }

    /// Fills the rectangle [x0, x1) x [y0, y1) (y down), clipped to the canvas.
    fn rect(&mut self, x0: usize, y0: usize, x1: usize, y1: usize, color: impl Fn(usize, usize) -> Vec3) {
        for y in y0..y1.min(self.h) {
            for x in x0..x1.min(self.w) {
                self.px[y * self.w + x] = color(x, y);
            }
        }
    }

    fn fill(&mut self, x0: usize, y0: usize, x1: usize, y1: usize, color: Vec3) {
        self.rect(x0, y0, x1, y1, |_, _| color);
    }

    /// Encodes to an sRGB texture with a full box-filtered mip chain.
    fn into_image(self, repeat_v: bool) -> Image {
        let (mut w, mut h, mut level) = (self.w, self.h, self.px);
        let encode = |c: Vec3| {
            let c = Color::LinearRgba(LinearRgba::rgb(c.x, c.y, c.z)).to_srgba();
            [c.red, c.green, c.blue, 1.0].map(|v| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8)
        };
        let base: Vec<u8> = level.iter().flat_map(|&c| encode(c)).collect();
        let mut image = Image::new(
            Extent3d { width: w as u32, height: h as u32, depth_or_array_layers: 1 },
            TextureDimension::D2,
            base.clone(),
            TextureFormat::Rgba8UnormSrgb,
            RenderAssetUsages::RENDER_WORLD,
        );
        let mut data = base;
        let mut levels = 1;
        while w > 1 || h > 1 {
            let (nw, nh) = ((w / 2).max(1), (h / 2).max(1));
            let mut next = vec![Vec3::ZERO; nw * nh];
            for y in 0..nh {
                for x in 0..nw {
                    let mut sum = Vec3::ZERO;
                    for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                        let sx = (x * 2 + dx).min(w - 1);
                        let sy = (y * 2 + dy).min(h - 1);
                        sum += level[sy * w + sx];
                    }
                    next[y * nw + x] = sum * 0.25;
                }
            }
            data.extend(next.iter().flat_map(|&c| encode(c)));
            (w, h, level) = (nw, nh, next);
            levels += 1;
        }
        image.data = Some(data);
        image.texture_descriptor.mip_level_count = levels;
        image.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
            address_mode_u: ImageAddressMode::Repeat,
            address_mode_v: if repeat_v { ImageAddressMode::Repeat } else { ImageAddressMode::ClampToEdge },
            mag_filter: ImageFilterMode::Linear,
            min_filter: ImageFilterMode::Linear,
            mipmap_filter: ImageFilterMode::Linear,
            anisotropy_clamp: 8,
            ..default()
        });
        image
    }
}

/// A random window pane colour: mostly dark glass, some reflecting the sky, some with
/// the blinds down. `light` scales it for styles whose glass is tinted by the mesh.
fn pane(rng: &mut impl Rng, light: f32) -> (Vec3, f32) {
    let roll: f32 = rng.random();
    let glass = if roll < 0.15 {
        Vec3::new(0.32, 0.42, 0.52) // sky reflection
    } else if roll < 0.27 {
        Vec3::new(0.50, 0.46, 0.38) // blinds
    } else {
        Vec3::new(0.10, 0.13, 0.17) * rng.random_range(0.7..1.6)
    };
    // How far down the blinds come (only used for the blinds colour).
    let blinds = if (0.15..0.27).contains(&roll) { rng.random_range(0.3..1.0) } else { 0.0 };
    (glass * light, blinds)
}

/// Glass with a reflection that brightens towards the top of the pane. Rows of the
/// pane below the blinds show dark glass instead.
fn glass_px(c: Vec3, blinds: f32, frac: f32) -> Vec3 {
    let c = if blinds > 0.0 && frac > blinds { Vec3::new(0.11, 0.14, 0.18) } else { c };
    c * (1.25 - 0.45 * frac)
}

/// The window texture for `style`: TILE x TILE bays, wall pixels white.
pub fn facade_image(style: Style) -> Image {
    let n = TILE as usize;
    let mut rng = StdRng::seed_from_u64(31 + style.index() as u64);
    let wall = Vec3::ONE;
    let mut c = Canvas::new(PX * n, PX * n, wall);
    for fy in 0..n {
        for bx in 0..n {
            let (x0, y0) = (bx * PX, fy * PX);
            match style {
                Style::Punched => {
                    let (g, blinds) = pane(&mut rng, 1.0);
                    let (wx0, wx1, wy0, wy1) = (x0 + 16, x0 + 48, y0 + 14, y0 + 50);
                    c.fill(wx0 - 2, wy0 - 4, wx1 + 2, wy0, Vec3::splat(0.82)); // lintel
                    c.fill(wx0 - 2, wy0, wx1 + 2, wy1, Vec3::splat(0.30)); // frame
                    c.rect(wx0, wy0 + 2, wx1, wy1 - 2, |_, y| {
                        glass_px(g, blinds, (y - wy0) as f32 / (wy1 - wy0) as f32)
                    });
                    c.fill(x0 + 31, wy0 + 2, x0 + 33, wy1 - 2, Vec3::splat(0.30)); // mullion
                    c.fill(wx0 - 4, wy1, wx1 + 4, wy1 + 3, Vec3::ONE); // sill
                    c.fill(wx0 - 4, wy1 + 3, wx1 + 4, wy1 + 5, Vec3::splat(0.72)); // its shadow
                }
                Style::Ribbon => {
                    let (g, blinds) = pane(&mut rng, 1.0);
                    let (wy0, wy1) = (y0 + 16, y0 + 50);
                    c.fill(x0, wy0 - 2, x0 + PX, wy0, Vec3::splat(0.55));
                    c.rect(x0, wy0, x0 + PX, wy1, |_, y| {
                        glass_px(g, blinds, (y - wy0) as f32 / (wy1 - wy0) as f32)
                    });
                    for mx in [x0, x0 + PX / 2] {
                        c.fill(mx, wy0, mx + 2, wy1, Vec3::splat(0.40));
                    }
                    c.fill(x0, wy1, x0 + PX, wy1 + 3, Vec3::splat(0.85));
                }
                Style::Curtain => {
                    // Lighter glass: these facades are tinted blue-grey by the mesh.
                    let (g, blinds) = pane(&mut rng, 2.2);
                    c.rect(x0, y0, x0 + PX, y0 + PX, |_, y| {
                        glass_px(g, blinds, (y - y0) as f32 / PX as f32)
                    });
                    // Spandrel hiding the floor slab, then the mullion grid.
                    c.fill(x0, y0 + 52, x0 + PX, y0 + PX, g * 0.55);
                    c.fill(x0, y0, x0 + PX, y0 + 2, Vec3::splat(0.75));
                    c.fill(x0, y0 + 52, x0 + PX, y0 + 54, Vec3::splat(0.75));
                    c.fill(x0, y0, x0 + 3, y0 + PX, Vec3::splat(0.75));
                }
            }
        }
    }
    c.into_image(true)
}

/// The shopfront texture: SHOP_TILE bays across, the whole ground floor tall. Top of
/// the image is the top of the ground floor.
pub fn shop_image() -> Image {
    let (bw, h) = (128, 128);
    let mut rng = StdRng::seed_from_u64(77);
    let mut c = Canvas::new(bw * SHOP_TILE as usize, h, Vec3::ONE);
    let signs = [
        Vec3::new(0.10, 0.25, 0.14),
        Vec3::new(0.35, 0.07, 0.06),
        Vec3::new(0.07, 0.10, 0.25),
        Vec3::new(0.05, 0.05, 0.05),
        Vec3::new(0.75, 0.68, 0.50),
    ];
    for b in 0..SHOP_TILE as usize {
        let x0 = b * bw;
        let sign = signs[rng.random_range(0..signs.len())];
        c.fill(x0 + 6, 4, x0 + bw - 6, 26, sign);
        c.fill(x0 + 6, 26, x0 + bw - 6, 29, Vec3::splat(0.25));
        // Shop window, warm interior behind a reflection.
        let (gy0, gy1) = (32, 116);
        c.fill(x0 + 8, gy0, x0 + bw - 8, h - 4, Vec3::splat(0.22)); // frame
        let interior = Vec3::new(0.20, 0.16, 0.11) * rng.random_range(0.8..1.4);
        c.rect(x0 + 11, gy0 + 3, x0 + bw - 11, gy1, |_, y| {
            glass_px(interior, 0.0, (y - gy0) as f32 / (gy1 - gy0) as f32)
        });
        c.fill(x0 + 62, gy0 + 3, x0 + 66, gy1, Vec3::splat(0.22));
        c.fill(x0 + 11, gy1, x0 + bw - 11, h - 4, Vec3::splat(0.30)); // kick plate
        if b == 1 {
            // A door.
            c.fill(x0 + 76, 40, x0 + 110, h - 4, Vec3::splat(0.18));
            c.rect(x0 + 80, 46, x0 + 106, h - 30, |_, y| {
                glass_px(Vec3::new(0.12, 0.10, 0.08), 0.0, (y - 46) as f32 / 60.0)
            });
        }
        c.fill(x0, h - 4, x0 + bw, h, Vec3::splat(0.6)); // step
    }
    c.into_image(false)
}
