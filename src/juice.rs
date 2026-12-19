//! Small touches that make things feel punchier (the camera shake from explosions and the
//! speed-widened field of view live in weapons.rs and `update_camera` in main.rs):
//!
//! - a dip of the camera when you land hard, springing back up;
//! - a white flash over the screen when an explosion goes off close by;
//! - a kick of the camera when you fire the bazooka (weapons.rs bumps `Juice::kick`).

use bevy::prelude::*;

use crate::Player;

/// Landing faster than this (m/s, downwards) dips the camera.
const DIP_FROM: f32 = 8.0;

#[derive(Resource, Default)]
pub struct Juice {
    /// How far the camera is dipped (metres), and how fast it's moving back.
    pub dip: f32,
    dip_vel: f32,
    /// Upward kick of the view (radians), decaying.
    pub kick: f32,
    /// White-out over the screen, 0..1, decaying.
    pub flash: f32,
}

#[derive(Component)]
struct FlashOverlay;

pub struct JuicePlugin;

impl Plugin for JuicePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Juice>()
            .add_systems(Startup, spawn_overlay.after(crate::setup_hud))
            .add_systems(Update, (watch_landings.after(crate::simulate).before(crate::update_camera), settle));
    }
}

fn spawn_overlay(mut commands: Commands) {
    commands.spawn((
        FlashOverlay,
        Node {
            position_type: PositionType::Absolute,
            width: Val::Percent(100.0),
            height: Val::Percent(100.0),
            ..default()
        },
        BackgroundColor(Color::NONE),
        GlobalZIndex(5),
        Pickable::IGNORE,
    ));
}

/// A hard landing pushes the camera down a little.
fn watch_landings(mut juice: ResMut<Juice>, player: Single<&Player>, mut was: Local<(bool, f32)>) {
    let p = *player;
    let (was_grounded, fall) = *was;
    if p.grounded && !was_grounded && -fall > DIP_FROM {
        juice.dip_vel -= ((-fall - DIP_FROM) * 0.12).min(4.0);
    }
    *was = (p.grounded, p.vel.y);
}

/// Springs the dip back, fades the flash and kick, and draws the flash.
fn settle(time: Res<Time>, mut juice: ResMut<Juice>, mut overlay: Single<&mut BackgroundColor, With<FlashOverlay>>) {
    let dt = time.delta_secs().min(0.05);
    // A stiff, well-damped spring back to zero.
    let accel = -juice.dip * 120.0 - juice.dip_vel * 16.0;
    juice.dip_vel += accel * dt;
    juice.dip = (juice.dip + juice.dip_vel * dt).clamp(-1.2, 0.3);
    juice.kick *= (1.0 - 9.0 * dt).max(0.0);
    juice.flash = (juice.flash - dt * 2.5).max(0.0);
    overlay.0 = Color::srgba(1.0, 0.97, 0.9, juice.flash * 0.6);
}
