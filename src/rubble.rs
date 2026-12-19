//! Rubble: the pieces a building breaks into when a blast brings part of it down.
//!
//! Each piece is a block of the building's own colour, from half a metre to a few metres
//! across (city.rs groups the fallen voxels into chunks). Pieces fall, bounce and come to
//! rest under simple physics; they can be hooked and swung (they're heavy: a big one
//! drags you), and a fast one is dangerous: it hurts you, knocks people flying, dents
//! and wrecks cars and planes, and flattens cops, in proportion to its speed and weight.
//!
//! In multiplayer every game works out the same fallen pieces from the same blast (the
//! damage is deterministic, see city.rs), and each piece's first push is seeded from the
//! blast, so they start out the same everywhere. After that each game moves its own.

use bevy::prelude::*;
use rand::{rngs::StdRng, Rng, SeedableRng};

use crate::{
    city::City,
    injury::{Impacts, Injuries, Surface},
    pedestrians::{KnockCount, Pedestrian},
    streets::{ground_height, push_sphere_out_of_aabb},
    tow::Grabbable,
    traffic::{CarColliders, CarHits},
    weapons::{Blasts, BLAST_RADIUS},
    Player, GRAVITY, PLAYER_RADIUS,
};

/// Seconds a piece stays before it's cleared away (shrinking at the end).
const LIFETIME: f32 = 90.0;
const SHRINK: f32 = 3.0;
const MAX_RUBBLE: usize = 450;
const BOUNCE: f32 = 0.25;
/// Slower than this a piece does no harm.
const HARM_SPEED: f32 = 9.0;
/// Weight (relative to the player's) per cubic metre.
const DENSITY: f32 = 1.4;

#[derive(Component)]
pub struct Rubble {
    spin: Vec3,
    radius: f32,
    age: f32,
    resting: bool,
}

/// Fast-moving rubble this frame, for others to dodge: (centre, radius, velocity, weight).
#[derive(Resource, Default)]
pub struct Hazards(pub Vec<(Vec3, f32, Vec3, f32)>);

pub struct RubblePlugin;

impl Plugin for RubblePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Hazards>()
            .add_systems(Update, blast_rubble.after(crate::weapons::fly_rockets).before(crate::weapons::explode))
            .add_systems(
                Update,
                (move_rubble, rubble_hits).chain().after(crate::tow::apply).before(crate::pedestrians::collide).after(crate::traffic::drive_cars),
            );
    }
}

/// A seeded random source for the pieces of the blast at `at` (the same in every game).
pub fn blast_rng(at: Vec3) -> StdRng {
    let bits = at.to_array().map(|v| (v * 16.0).round() as i32 as u32 as u64);
    StdRng::seed_from_u64(bits[0] << 42 ^ bits[1] << 21 ^ bits[2] ^ 0x5EED)
}

/// A falling piece of building, `size` metres across, flung out from the blast at `at`.
pub fn spawn_rubble(
    commands: &mut Commands,
    mesh: Handle<Mesh>,
    material: Handle<StandardMaterial>,
    centre: Vec3,
    size: f32,
    at: Vec3,
    rng: &mut impl Rng,
) {
    let away = (centre - at).normalize_or(Vec3::Y);
    let vel = away * rng.random_range(0.5..3.0) + Vec3::new(rng.random_range(-1.0..1.0), 0.0, rng.random_range(-1.0..1.0));
    let spin = Vec3::new(rng.random_range(-1.0..1.0), rng.random_range(-1.0..1.0), rng.random_range(-1.0..1.0)) * 2.0 / size.max(0.5);
    let mut g = Grabbable::new(DENSITY * size * size * size, size * 0.6);
    g.vel = vel;
    commands.spawn((
        Rubble { spin, radius: size * 0.45, age: 0.0, resting: false },
        g,
        Mesh3d(mesh),
        MeshMaterial3d(material),
        Transform::from_translation(centre).with_scale(Vec3::splat(size)),
    ));
}

/// Blasts throw nearby rubble about.
fn blast_rubble(blasts: Res<Blasts>, mut pieces: Query<(&mut Rubble, &mut Grabbable, &Transform)>) {
    for &at in &blasts.0 {
        for (mut r, mut g, tf) in &mut pieces {
            let d = tf.translation.distance(at);
            if d < BLAST_RADIUS {
                let f = 1.0 - d / BLAST_RADIUS;
                let k = 24.0 * f / g.mass.max(1.0).sqrt();
                g.vel += (tf.translation - at).normalize_or(Vec3::Y) * k;
                r.resting = false;
            }
        }
    }
}

fn move_rubble(mut commands: Commands, time: Res<Time>, city: Res<City>, mut pieces: Query<(Entity, &mut Rubble, &mut Grabbable, &mut Transform)>) {
    let dt = time.delta_secs().min(0.05);
    for (e, mut r, mut g, mut tf) in &mut pieces {
        r.age += dt;
        if r.age > LIFETIME {
            commands.entity(e).despawn();
            continue;
        }
        if r.age > LIFETIME - SHRINK {
            let size = r.radius / 0.45;
            tf.scale = Vec3::splat(size * (LIFETIME - r.age) / SHRINK);
        }
        // A rope wakes it up.
        if g.tug != Vec3::ZERO {
            r.resting = false;
            g.tug = Vec3::ZERO;
        }
        if r.resting {
            continue;
        }
        g.vel.y -= GRAVITY * dt;
        let mut pos = tf.translation + g.vel * dt;
        for &(min, max) in city.boxes_near(pos) {
            if let Some((fixed, n)) = push_sphere_out_of_aabb(pos, r.radius, min, max) {
                pos = fixed;
                let into = g.vel.dot(n);
                if into < 0.0 {
                    g.vel -= n * into * (1.0 + BOUNCE);
                    g.vel *= 0.75;
                    r.spin *= 0.7;
                }
            }
        }
        let floor = ground_height(pos) + r.radius;
        let mut grounded = false;
        if pos.y <= floor {
            pos.y = floor;
            grounded = true;
            g.vel.y = if g.vel.y < -3.0 { -g.vel.y * BOUNCE } else { 0.0 };
            let friction = (1.0 - 6.0 * dt).max(0.0);
            g.vel.x *= friction;
            g.vel.z *= friction;
            r.spin *= friction;
        }
        tf.translation = pos;
        tf.rotation = (Quat::from_scaled_axis(r.spin * dt) * tf.rotation).normalize();
        if grounded && g.vel.length_squared() < 0.1 {
            r.resting = true;
            g.vel = Vec3::ZERO;
        }
    }
    // Keep the count bounded: the oldest go first.
    let count = pieces.iter().count();
    if count > MAX_RUBBLE {
        let mut by_age: Vec<(f32, Entity)> = pieces.iter().map(|(e, r, ..)| (r.age, e)).collect();
        by_age.sort_by(|a, b| b.0.total_cmp(&a.0));
        for (_, e) in by_age.into_iter().take(count - MAX_RUBBLE) {
            commands.entity(e).try_despawn();
        }
    }
}

/// Fast rubble hitting you, people and vehicles.
#[allow(clippy::too_many_arguments)]
fn rubble_hits(
    mut hazards: ResMut<Hazards>,
    mut impacts: ResMut<Impacts>,
    mut car_hits: ResMut<CarHits>,
    mut knocked: ResMut<KnockCount>,
    cars: Res<CarColliders>,
    mut player: Single<(&mut Player, &Transform, &Injuries)>,
    mut peds: Query<(&mut Pedestrian, &Transform), Without<Player>>,
    mut pieces: Query<(&Rubble, &mut Grabbable, &Transform), (Without<Player>, Without<Pedestrian>)>,
) {
    hazards.0.clear();
    let (ref mut p, ptf, inj) = *player;
    for (r, mut g, tf) in &mut pieces {
        if r.resting || g.vel.length() < HARM_SPEED {
            continue;
        }
        let (c, vel) = (tf.translation, g.vel);
        // How hard it hits: speed, more for heavier pieces (a pebble just stings).
        let weight = (g.mass / (g.mass + 1.0)).max(0.05);
        hazards.0.push((c, r.radius, vel, g.mass));
        // You.
        if !inj.is_dead() && c.distance(ptf.translation) < r.radius + PLAYER_RADIUS {
            let rel = (vel - p.vel).length();
            if rel > HARM_SPEED {
                impacts.record(rel * weight * 1.3, Surface::Wall);
                let shove = (vel - p.vel) * weight * 0.5;
                p.vel += shove;
                g.vel *= 0.5;
            }
        }
        // People.
        for (mut ped, ptf) in &mut peds {
            if ptf.translation.distance(c) < r.radius + 0.5 {
                let rel = (vel - ped.velocity()).length();
                if rel > HARM_SPEED && ped.knock(vel * 0.8 + Vec3::Y * 3.0, rel * weight * 1.5) {
                    knocked.0 += 1;
                }
            }
        }
        // Cars and planes (their owners decide the damage).
        for car in &cars.0 {
            if car.push_sphere(c, r.radius).is_some() {
                let rel = (vel - car.vel).length();
                if rel > HARM_SPEED {
                    car_hits.0.push((car.entity, rel * weight * 1.2, vel * weight));
                    g.vel *= 0.6;
                }
            }
        }
    }
}
