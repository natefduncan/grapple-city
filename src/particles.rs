//! Particle effects, all simple unlit specks moved here:
//!
//! - ambient motes: dust drifting in the air round the camera, recycled as you move;
//! - wind streaks: thin lines rushing past when you're going fast;
//! - a puff of dust when you land hard;
//! - a puff of web where a hook strikes;
//! - leaves falling from the park trees near you.

use bevy::prelude::*;
use rand::Rng;

use crate::{foliage::TreeSpots, web2::Grapple2, Grapple, Player, GRAVITY, MAX_SPEED};

const MOTES: usize = 140;
/// Motes stay within this distance of the camera.
const MOTE_RANGE: f32 = 26.0;
/// Wind streaks start above this speed (m/s)...
const STREAK_FROM: f32 = 26.0;
/// ...and come this many a second at top speed.
const STREAK_RATE: f32 = 70.0;
/// Leaves fall from trees within this distance of the camera.
const LEAF_RANGE: f32 = 70.0;
const LEAVES_PER_TREE: f32 = 0.25;

#[derive(Component)]
struct Mote {
    phase: f32,
}

#[derive(Component)]
struct Particle {
    vel: Vec3,
    age: f32,
    life: f32,
    /// Fraction of gravity felt (negative floats up), and drag per second.
    gravity: f32,
    drag: f32,
    /// Side-to-side sway (leaves), m/s.
    sway: f32,
    size: Vec3,
}

#[derive(Resource)]
struct ParticleAssets {
    cube: Handle<Mesh>,
    mote: Handle<StandardMaterial>,
    streak: Handle<StandardMaterial>,
    dust: Handle<StandardMaterial>,
    web: Handle<StandardMaterial>,
    leaves: [Handle<StandardMaterial>; 3],
}

pub struct ParticlesPlugin;

impl Plugin for ParticlesPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, setup_particles)
            .add_systems(Update, (motes, streaks, landing_dust, hook_puffs, leaves, move_particles).after(crate::update_camera));
    }
}

fn setup_particles(mut commands: Commands, mut meshes: ResMut<Assets<Mesh>>, mut materials: ResMut<Assets<StandardMaterial>>) {
    let unlit = |c: Color, materials: &mut Assets<StandardMaterial>| {
        materials.add(StandardMaterial {
            base_color: c,
            unlit: true,
            alpha_mode: if c.alpha() < 1.0 { AlphaMode::Blend } else { AlphaMode::Opaque },
            ..default()
        })
    };
    let assets = ParticleAssets {
        cube: meshes.add(Cuboid::from_length(1.0)),
        mote: unlit(Color::srgba(1.0, 0.98, 0.9, 0.55), &mut materials),
        streak: unlit(Color::srgba(1.0, 1.0, 1.0, 0.35), &mut materials),
        dust: unlit(Color::srgba(0.62, 0.6, 0.56, 0.7), &mut materials),
        web: unlit(Color::srgb(0.95, 0.95, 0.92), &mut materials),
        leaves: [
            unlit(Color::srgb(0.25, 0.5, 0.15), &mut materials),
            unlit(Color::srgb(0.55, 0.55, 0.12), &mut materials),
            unlit(Color::srgb(0.6, 0.35, 0.1), &mut materials),
        ],
    };
    let mut rng = rand::rng();
    for _ in 0..MOTES {
        commands.spawn((
            Mote { phase: rng.random_range(0.0..100.0) },
            Mesh3d(assets.cube.clone()),
            MeshMaterial3d(assets.mote.clone()),
            Transform::from_translation(Vec3::new(0.0, -50.0, 0.0)).with_scale(Vec3::splat(0.05)),
            bevy::light::NotShadowCaster,
        ));
    }
    commands.insert_resource(assets);
}

fn random_in_ball(rng: &mut impl Rng, r: f32) -> Vec3 {
    loop {
        let v = Vec3::new(rng.random_range(-1.0..1.0), rng.random_range(-1.0..1.0), rng.random_range(-1.0..1.0));
        if v.length_squared() <= 1.0 {
            return v * r;
        }
    }
}

fn spawn(commands: &mut Commands, assets: &ParticleAssets, mat: &Handle<StandardMaterial>, at: Vec3, p: Particle, facing: Option<Vec3>) {
    let mut tf = Transform::from_translation(at).with_scale(p.size);
    if let Some(dir) = facing {
        tf = tf.looking_to(dir, if dir.y.abs() > 0.95 { Vec3::X } else { Vec3::Y });
    }
    commands.spawn((Mesh3d(assets.cube.clone()), MeshMaterial3d(mat.clone()), tf, p, bevy::light::NotShadowCaster));
}

/// Dust in the air: drifts and bobs, and jumps back in front of the camera when left
/// behind.
fn motes(time: Res<Time>, camera: Single<&Transform, (With<Camera3d>, Without<Mote>)>, mut motes: Query<(&Mote, &mut Transform)>) {
    let dt = time.delta_secs();
    let t = time.elapsed_secs();
    let eye = camera.translation;
    let ahead = camera.forward().as_vec3();
    let mut rng = rand::rng();
    for (m, mut tf) in &mut motes {
        let off = tf.translation - eye;
        if off.length() > MOTE_RANGE {
            // Reappear somewhere ahead, so it isn't wasted behind you.
            let mut v = random_in_ball(&mut rng, MOTE_RANGE * 0.95);
            if v.dot(ahead) < 0.0 {
                v -= ahead * v.dot(ahead) * 2.0;
            }
            tf.translation = eye + v;
            continue;
        }
        let wobble = Vec3::new((t * 0.7 + m.phase).sin(), (t * 0.5 + m.phase * 1.3).sin() * 0.6, (t * 0.6 + m.phase * 0.7).cos());
        tf.translation += (Vec3::new(0.6, 0.0, 0.25) + wobble * 0.3) * dt;
    }
}

/// Streaks of wind going past when you're fast.
fn streaks(
    mut commands: Commands,
    time: Res<Time>,
    assets: Res<ParticleAssets>,
    player: Single<(&Player, &Transform)>,
    mut owed: Local<f32>,
) {
    let (p, tf) = *player;
    let speed = p.vel.length();
    if speed < STREAK_FROM {
        *owed = 0.0;
        return;
    }
    let k = ((speed - STREAK_FROM) / (MAX_SPEED - STREAK_FROM)).min(1.0);
    *owed += STREAK_RATE * k * time.delta_secs();
    let dir = p.vel / speed;
    let side = dir.cross(Vec3::Y).normalize_or(Vec3::X);
    let up = side.cross(dir);
    let mut rng = rand::rng();
    while *owed >= 1.0 {
        *owed -= 1.0;
        let a = rng.random_range(0.0..std::f32::consts::TAU);
        let r = rng.random_range(1.5..5.0);
        let at = tf.translation + dir * rng.random_range(6.0..22.0) + (side * a.cos() + up * a.sin()) * r;
        let len = 0.8 + speed * 0.04;
        let p = Particle {
            vel: Vec3::ZERO,
            age: 0.0,
            life: 0.35,
            gravity: 0.0,
            drag: 0.0,
            sway: 0.0,
            size: Vec3::new(0.025, 0.025, len),
        };
        spawn(&mut commands, &assets, &assets.streak, at, p, Some(dir));
    }
}

/// A ring of dust kicked up by a hard landing.
fn landing_dust(mut commands: Commands, assets: Res<ParticleAssets>, player: Single<(&Player, &Transform)>, mut was: Local<(bool, f32)>) {
    let (p, tf) = *player;
    let (was_grounded, fall) = *was;
    *was = (p.grounded, p.vel.y);
    if !(p.grounded && !was_grounded && fall < -12.0) {
        return;
    }
    let mut rng = rand::rng();
    let feet = tf.translation - Vec3::Y * (crate::PLAYER_RADIUS - 0.1);
    let n = ((-fall - 12.0) * 0.8).clamp(6.0, 24.0) as usize;
    for i in 0..n {
        let a = i as f32 / n as f32 * std::f32::consts::TAU + rng.random_range(-0.2..0.2);
        let out = Vec3::new(a.cos(), 0.0, a.sin());
        let s = rng.random_range(0.15..0.35);
        let p = Particle {
            vel: out * rng.random_range(3.0..7.0) + Vec3::Y * rng.random_range(0.5..2.0),
            age: 0.0,
            life: rng.random_range(0.5..0.9),
            gravity: -0.05,
            drag: 4.0,
            sway: 0.0,
            size: Vec3::splat(s),
        };
        spawn(&mut commands, &assets, &assets.dust, feet + out * 0.4, p, None);
    }
}

/// A burst of web where either hook strikes.
fn hook_puffs(mut commands: Commands, assets: Res<ParticleAssets>, g1: Res<Grapple>, g2: Res<Grapple2>, mut was: Local<[bool; 2]>) {
    let mut rng = rand::rng();
    for (i, g) in [&*g1, &g2.0].into_iter().enumerate() {
        let attached = matches!(g, Grapple::Attached { .. });
        if let (Grapple::Attached { anchor, .. }, false) = (g, was[i]) {
            for _ in 0..8 {
                let p = Particle {
                    vel: random_in_ball(&mut rng, 5.0),
                    age: 0.0,
                    life: rng.random_range(0.25..0.5),
                    gravity: 0.3,
                    drag: 6.0,
                    sway: 0.0,
                    size: Vec3::splat(rng.random_range(0.06..0.12)),
                };
                spawn(&mut commands, &assets, &assets.web, *anchor, p, None);
            }
        }
        was[i] = attached;
    }
}

/// Now and then a leaf comes off a nearby tree and flutters down.
fn leaves(
    mut commands: Commands,
    time: Res<Time>,
    assets: Res<ParticleAssets>,
    trees: Res<TreeSpots>,
    camera: Single<&Transform, With<Camera3d>>,
) {
    let mut rng = rand::rng();
    let chance = LEAVES_PER_TREE * time.delta_secs();
    for &(base, h) in &trees.0 {
        // (Not from broken ones.)
        if h <= 0.0 || base.distance_squared(camera.translation) > LEAF_RANGE * LEAF_RANGE || !rng.random_bool(chance.min(1.0) as f64) {
            continue;
        }
        let at = base + Vec3::Y * h * 0.7 + random_in_ball(&mut rng, h * 0.3);
        let p = Particle {
            vel: Vec3::new(rng.random_range(-0.5..0.5), -1.0, rng.random_range(-0.5..0.5)),
            age: 0.0,
            life: 6.0,
            gravity: 0.0,
            drag: 0.0,
            sway: rng.random_range(0.6..1.2),
            size: Vec3::new(0.18, 0.02, 0.12),
        };
        let mat = &assets.leaves[rng.random_range(0..3)];
        spawn(&mut commands, &assets, mat, at, p, None);
    }
}

fn move_particles(mut commands: Commands, time: Res<Time>, mut parts: Query<(Entity, &mut Particle, &mut Transform)>) {
    let dt = time.delta_secs().min(0.05);
    let t = time.elapsed_secs();
    for (e, mut p, mut tf) in &mut parts {
        p.age += dt;
        if p.age >= p.life {
            commands.entity(e).despawn();
            continue;
        }
        p.vel.y -= GRAVITY * p.gravity * dt;
        let drag = (1.0 - p.drag * dt).max(0.0);
        p.vel *= drag;
        let mut step = p.vel * dt;
        if p.sway > 0.0 {
            // Fluttering: a lazy figure of eight, tipping as it goes.
            let ph = t * 2.3 + e.index_u32() as f32;
            step += Vec3::new(ph.sin(), 0.0, (ph * 0.5).cos()) * p.sway * dt;
            tf.rotation = Quat::from_euler(EulerRot::XYZ, ph.sin() * 0.8, ph * 0.3, (ph * 0.7).cos() * 0.8);
            if tf.translation.y + step.y < crate::streets::ground_height(tf.translation) + 0.03 {
                step = Vec3::ZERO;
                p.sway = 0.0;
                p.life = p.life.min(p.age + 2.0);
            }
        }
        tf.translation += step;
        // Shrink away at the end.
        let left = ((p.life - p.age) / (p.life * 0.3)).min(1.0);
        tf.scale = p.size * left;
    }
}
