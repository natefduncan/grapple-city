//! Realtime sun shadows, with a quality setting in the pause menu.
//!
//! Bevy draws shadows from a directional light with cascaded shadow maps: the view is
//! split into a few distance bands, each with its own shadow map, so nearby shadows are
//! sharp and far ones still exist. The quality picks the map size, the number of
//! cascades and how far out shadows reach.
//!
//! The city is normally drawn unlit, with its lighting baked into vertex colours (cheap,
//! see city.rs), and unlit surfaces can't receive shadows. With shadows on, the city's
//! materials switch to lit, and the sun and ambient light are rebalanced so it looks about
//! the same as before, except with shadows on it. The same goes while SSAO is on (see
//! graphics.rs), which also only shows on lit surfaces.

use bevy::{
    light::{CascadeShadowConfigBuilder, DirectionalLightShadowMap},
    prelude::*,
};

use crate::{city::CityMaterials, settings::Settings};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum ShadowQuality {
    Off,
    Low,
    #[default]
    Medium,
    High,
}

impl ShadowQuality {
    pub const ALL: [ShadowQuality; 4] = [ShadowQuality::Off, ShadowQuality::Low, ShadowQuality::Medium, ShadowQuality::High];

    pub fn name(self) -> &'static str {
        match self {
            ShadowQuality::Off => "Off",
            ShadowQuality::Low => "Low",
            ShadowQuality::Medium => "Medium",
            ShadowQuality::High => "High",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|q| q.name().eq_ignore_ascii_case(name))
    }

    /// One step up or down the list. Past the end it stops, or wraps round if `wrap`.
    pub fn step(self, dir: i32, wrap: bool) -> Self {
        let n = Self::ALL.len() as i32;
        let i = Self::ALL.iter().position(|&q| q == self).unwrap_or(0) as i32 + dir;
        let i = if wrap { i.rem_euclid(n) } else { i.clamp(0, n - 1) };
        Self::ALL[i as usize]
    }

    /// (shadow map size, cascades, how far shadows reach, end of the first cascade)
    fn params(self) -> Option<(usize, usize, f32, f32)> {
        match self {
            ShadowQuality::Off => None,
            ShadowQuality::Low => Some((1024, 1, 60.0, 60.0)),
            ShadowQuality::Medium => Some((2048, 2, 140.0, 25.0)),
            ShadowQuality::High => Some((4096, 4, 260.0, 15.0)),
        }
    }
}

/// The sun (spawned in city.rs).
#[derive(Component)]
pub struct Sun;

/// Where the sun shines from: high in the sky, behind +X and +Z, matching the fake sun
/// baked into the city's colours (city.rs `face_shade`: the +X side is the brightest).
pub fn sun_transform() -> Transform {
    Transform::from_xyz(0.0, 0.0, 0.0).looking_to(Vec3::new(-0.7, -1.0, -0.42), Vec3::Y)
}

/// Light levels: (sun illuminance in lux, ambient brightness, city brightness).
/// Unlit, the city shows its colours as they are; lit, it gets ambient + sun, so its
/// base colour is scaled down until sunlit roofs come out about as bright as before, and
/// shadowed ones at roughly the darker sides' level.
const UNLIT_LIGHT: (f32, f32, f32) = (9000.0, 400.0, 1.0);
const LIT_LIGHT: (f32, f32, f32) = (5200.0, 1500.0, 0.42);

pub struct ShadowsPlugin;

impl Plugin for ShadowsPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Update, apply_shadows);
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_shadows(
    mut commands: Commands,
    mut settings: ResMut<Settings>,
    adapter: Option<Res<bevy::render::renderer::RenderAdapterInfo>>,
    sun: Single<(Entity, &mut DirectionalLight), With<Sun>>,
    mut shadow_map: ResMut<DirectionalLightShadowMap>,
    mut ambient: ResMut<GlobalAmbientLight>,
    city: Option<Res<CityMaterials>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut applied: Local<Option<(ShadowQuality, bool)>>,
) {
    let Some(city) = city else {
        return;
    };
    if applied.is_none() && !settings.shadows_saved {
        // Software renderers (e.g. under WSL) can't afford shadows: start them off there,
        // unless the player chose otherwise.
        if adapter.is_some_and(|a| format!("{:?}", a.device_type) == "Cpu") {
            settings.shadows = ShadowQuality::Off;
        }
    }
    let quality = settings.shadows;
    // SSAO only shows on lit surfaces, so it needs the city lit too.
    let lit = quality != ShadowQuality::Off || settings.ssao != ShadowQuality::Off;
    if *applied == Some((quality, lit)) {
        return;
    }
    *applied = Some((quality, lit));
    info!("shadows: {}", quality.name());

    let (entity, mut light) = sun.into_inner();
    let params = quality.params();
    let (sun_lux, ambient_brightness, city_brightness) = if lit { LIT_LIGHT } else { UNLIT_LIGHT };
    light.illuminance = sun_lux;
    light.shadow_maps_enabled = params.is_some();
    ambient.brightness = ambient_brightness;
    if let Some((size, cascades, reach, first)) = params {
        shadow_map.size = size;
        commands.entity(entity).insert(
            CascadeShadowConfigBuilder {
                num_cascades: cascades,
                minimum_distance: 0.1,
                maximum_distance: reach,
                first_cascade_far_bound: first,
                overlap_proportion: 0.2,
                ..default()
            }
            .build(),
        );
    }
    for handle in city.all() {
        if let Some(mut m) = materials.get_mut(handle) {
            m.unlit = !lit;
            m.base_color = Color::linear_rgb(city_brightness, city_brightness, city_brightness);
            m.perceptual_roughness = 1.0;
            m.reflectance = 0.0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_and_names() {
        assert_eq!(ShadowQuality::Off.step(-1, false), ShadowQuality::Off);
        assert_eq!(ShadowQuality::High.step(1, true), ShadowQuality::Off);
        assert_eq!(ShadowQuality::Low.step(1, false), ShadowQuality::Medium);
        for q in ShadowQuality::ALL {
            assert_eq!(ShadowQuality::from_name(q.name()), Some(q));
            if let Some((size, cascades, reach, first)) = q.params() {
                assert!(size.is_power_of_two() && cascades > 0 && first <= reach);
            }
        }
    }
}
