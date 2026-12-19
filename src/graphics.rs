//! Camera effects set from the pause menu: screen-space ambient occlusion (SSAO).
//!
//! SSAO darkens creases and corners where light would have trouble reaching, using the
//! depth and normals of what's on screen. Bevy only applies it to the ambient part of
//! lit surfaces, so while it's on the city is drawn lit (see shadows.rs).

use bevy::{
    core_pipeline::prepass::{DepthPrepass, NormalPrepass},
    pbr::{ScreenSpaceAmbientOcclusion, ScreenSpaceAmbientOcclusionQualityLevel},
    prelude::*,
};

use crate::settings::{Level, Settings};

pub struct GraphicsPlugin;

impl Plugin for GraphicsPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Update, apply_ssao);
    }
}

/// Whether we're on a software renderer, which can't afford the fancier effects.
pub fn software(adapter: &Option<Res<bevy::render::renderer::RenderAdapterInfo>>) -> bool {
    adapter.as_ref().is_some_and(|a| format!("{:?}", a.device_type) == "Cpu")
}

fn apply_ssao(
    mut commands: Commands,
    mut settings: ResMut<Settings>,
    adapter: Option<Res<bevy::render::renderer::RenderAdapterInfo>>,
    camera: Single<Entity, With<Camera3d>>,
    mut applied: Local<Option<Level>>,
) {
    if applied.is_none() && !settings.ssao_saved && software(&adapter) {
        settings.ssao = Level::Off;
    }
    if *applied == Some(settings.ssao) {
        return;
    }
    *applied = Some(settings.ssao);
    info!("ssao: {}", settings.ssao.name());
    let quality_level = match settings.ssao {
        Level::Off => {
            commands.entity(*camera).remove::<(ScreenSpaceAmbientOcclusion, DepthPrepass, NormalPrepass)>();
            return;
        }
        Level::Low => ScreenSpaceAmbientOcclusionQualityLevel::Low,
        Level::Medium => ScreenSpaceAmbientOcclusionQualityLevel::Medium,
        Level::High => ScreenSpaceAmbientOcclusionQualityLevel::High,
    };
    commands.entity(*camera).insert(ScreenSpaceAmbientOcclusion {
        quality_level,
        // Wider than Bevy's default (0.73 m): the city is big and blocky.
        radius: 1.5,
        ..default()
    });
}
