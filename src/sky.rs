//! Sky: an equirectangular panorama (2:1, the layout most downloadable skies come in)
//! at assets/sky.png, turned into a cubemap at startup and drawn behind the city.
//! The fog and background colour are taken from the sky just above the horizon, so
//! distant buildings fade into it. Without the file the game keeps its flat sky.
//!
//! The middle of the panorama faces the way the player looks at spawn (-Z).

use std::f32::consts::{PI, TAU};

use bevy::{
    asset::{LoadState, RenderAssetUsages},
    light::Skybox,
    prelude::*,
    render::render_resource::{Extent3d, TextureDimension, TextureFormat, TextureViewDescriptor, TextureViewDimension},
};

/// Path under assets/.
const SKY_PANORAMA: &str = "sky.png";
/// Skybox brightness in cd/m^2; about 1000 shows the image at its own brightness.
const SKY_BRIGHTNESS: f32 = 1000.0;
/// Fog colour is the average of the sky this far above the horizon (radians).
const HORIZON_SAMPLE: f32 = 0.05;

pub struct SkyPlugin;

impl Plugin for SkyPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, load_sky).add_systems(Update, build_sky);
    }
}

/// The panorama while it loads; `None` once it's been used (or failed).
#[derive(Resource)]
struct SkySource(Option<Handle<Image>>);

fn load_sky(mut commands: Commands, assets: Res<AssetServer>) {
    commands.insert_resource(SkySource(Some(assets.load(SKY_PANORAMA))));
}

fn build_sky(
    mut commands: Commands,
    mut source: ResMut<SkySource>,
    assets: Res<AssetServer>,
    mut images: ResMut<Assets<Image>>,
    mut clear: ResMut<ClearColor>,
    mut camera: Query<(Entity, &mut DistanceFog), With<Camera3d>>,
) {
    let Some(handle) = source.0.clone() else {
        return;
    };
    if let LoadState::Failed(err) = assets.load_state(&handle) {
        warn!("sky: couldn't load assets/{SKY_PANORAMA} ({err}); keeping the flat sky");
        source.0 = None;
        return;
    }
    let Some(image) = images.get(&handle) else {
        return;
    };
    let Ok((camera, mut fog)) = camera.single_mut() else {
        return;
    };
    // Dropping the handle lets the panorama itself be freed.
    source.0 = None;
    let Some(pano) = Panorama::from_image(image) else {
        warn!("sky: assets/{SKY_PANORAMA} isn't in a usable pixel format; keeping the flat sky");
        return;
    };

    let size = (pano.width / 4).clamp(16, 2048);
    let horizon = pano.horizon_color(HORIZON_SAMPLE);
    let cubemap = images.add(pano.to_cubemap(size));
    fog.color = horizon;
    clear.0 = horizon;
    commands.entity(camera).insert(Skybox {
        image: Some(cubemap),
        brightness: SKY_BRIGHTNESS,
        ..default()
    });
    info!("sky: assets/{SKY_PANORAMA} ({}x{}) -> {size}px cubemap", pano.width, pano.height);
}

/// An equirectangular image: longitude across, latitude down, 8-bit sRGB RGBA.
struct Panorama {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

impl Panorama {
    fn from_image(image: &Image) -> Option<Self> {
        let converted;
        let image = if image.texture_descriptor.format == TextureFormat::Rgba8UnormSrgb {
            image
        } else {
            converted = image.convert(TextureFormat::Rgba8UnormSrgb)?;
            &converted
        };
        let size = image.size();
        let rgba = image.data.clone()?;
        (size.x > 0 && size.y > 0 && rgba.len() == (size.x * size.y * 4) as usize).then_some(Self {
            width: size.x,
            height: size.y,
            rgba,
        })
    }

    fn pixel(&self, x: u32, y: u32) -> &[u8] {
        let i = ((y * self.width + x) * 4) as usize;
        &self.rgba[i..i + 4]
    }

    /// Bilinear sample in world direction `d` (normalised); wraps around in longitude.
    fn sample(&self, d: Vec3) -> [u8; 4] {
        let lon = d.x.atan2(-d.z); // 0 looking along -Z, positive towards +X
        let lat = d.y.clamp(-1.0, 1.0).asin();
        let u = (0.5 + lon / TAU) * self.width as f32 - 0.5;
        let v = ((0.5 - lat / PI) * self.height as f32 - 0.5).clamp(0.0, (self.height - 1) as f32);
        let (fx, fy) = (u - u.floor(), v - v.floor());
        let x0 = (u.floor() as i32).rem_euclid(self.width as i32) as u32;
        let x1 = (x0 + 1) % self.width;
        let y0 = v.floor() as u32;
        let y1 = (y0 + 1).min(self.height - 1);
        let (a, b, c, e) = (self.pixel(x0, y0), self.pixel(x1, y0), self.pixel(x0, y1), self.pixel(x1, y1));
        std::array::from_fn(|k| {
            let top = a[k] as f32 + (b[k] as f32 - a[k] as f32) * fx;
            let bottom = c[k] as f32 + (e[k] as f32 - c[k] as f32) * fx;
            (top + (bottom - top) * fy).round() as u8
        })
    }

    /// Average colour of the row `above` radians above the horizon.
    fn horizon_color(&self, above: f32) -> Color {
        let y = (((0.5 - above / PI) * self.height as f32) as u32).min(self.height - 1);
        let mut sum = [0u64; 3];
        for x in 0..self.width {
            let p = self.pixel(x, y);
            for k in 0..3 {
                sum[k] += p[k] as u64;
            }
        }
        let avg = |k: usize| (sum[k] / self.width as u64) as u8;
        Color::srgb_u8(avg(0), avg(1), avg(2))
    }

    /// Six `size`-pixel faces in a cube texture, one thread per face.
    fn to_cubemap(&self, size: u32) -> Image {
        let face_len = (size * size * 4) as usize;
        let mut data = vec![0u8; face_len * 6];
        std::thread::scope(|s| {
            for (face, out) in data.chunks_mut(face_len).enumerate() {
                s.spawn(move || {
                    for y in 0..size {
                        for x in 0..size {
                            let u = (x as f32 + 0.5) / size as f32 * 2.0 - 1.0;
                            let v = (y as f32 + 0.5) / size as f32 * 2.0 - 1.0;
                            let i = ((y * size + x) * 4) as usize;
                            out[i..i + 4].copy_from_slice(&self.sample(cube_dir(face, u, v)));
                        }
                    }
                });
            }
        });
        let mut image = Image::new(
            Extent3d {
                width: size,
                height: size,
                depth_or_array_layers: 6,
            },
            TextureDimension::D2,
            data,
            TextureFormat::Rgba8UnormSrgb,
            RenderAssetUsages::RENDER_WORLD,
        );
        image.texture_view_descriptor = Some(TextureViewDescriptor {
            dimension: Some(TextureViewDimension::Cube),
            ..default()
        });
        image
    }
}

/// World direction of texel (u, v), each in -1..1, on a cubemap face in wgpu's order
/// (+X, -X, +Y, -Y, +Z, -Z). Bevy's skybox shader looks cubemaps up with z negated
/// (they're left-handed), which is undone here.
fn cube_dir(face: usize, u: f32, v: f32) -> Vec3 {
    let c = match face {
        0 => Vec3::new(1.0, -v, -u),
        1 => Vec3::new(-1.0, -v, u),
        2 => Vec3::new(u, 1.0, v),
        3 => Vec3::new(u, -1.0, -v),
        4 => Vec3::new(u, -v, 1.0),
        _ => Vec3::new(-u, -v, -1.0),
    };
    Vec3::new(c.x, c.y, -c.z).normalize()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tiny panorama whose colour encodes which way each pixel faces.
    fn compass() -> Panorama {
        let (width, height) = (8, 4);
        let mut rgba = Vec::new();
        for y in 0..height {
            for x in 0..width {
                rgba.extend_from_slice(&[(x * 30) as u8, (y * 60) as u8, 0, 255]);
            }
        }
        Panorama { width, height, rgba }
    }

    #[test]
    fn face_centres_point_along_their_axes() {
        let axes = [Vec3::X, -Vec3::X, Vec3::Y, -Vec3::Y, -Vec3::Z, Vec3::Z];
        for (face, axis) in axes.into_iter().enumerate() {
            assert!(cube_dir(face, 0.0, 0.0).distance(axis) < 1e-6, "face {face}");
        }
    }

    #[test]
    fn panorama_centre_is_straight_ahead_and_top_is_up() {
        let p = compass();
        // Looking along -Z hits the middle column; straight up hits the top row.
        assert_eq!(p.sample(-Vec3::Z)[0], p.pixel(3, 0)[0] / 2 + p.pixel(4, 0)[0] / 2);
        assert!(p.sample(Vec3::Y)[1] < p.sample(-Vec3::Y)[1]);
        // Turning right (towards +X) moves right across the image.
        assert!(p.sample(Vec3::new(0.3, 0.0, -1.0).normalize())[0] > p.sample(-Vec3::Z)[0]);
    }
}
