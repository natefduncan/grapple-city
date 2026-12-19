//! Birds: flocks wheeling over the city, steered by the boids rules.
//!
//! Each bird looks at its neighbours (found through a coarse grid) and steers to keep a
//! little apart from them (separation), fly the way they're flying (alignment) and stay
//! with them (cohesion). On top of that each belongs to one of a few flocks that drift
//! slowly round the city, and keeps away from buildings (it looks a few metres ahead),
//! the ground and the edge of the map.
//!
//! The model is made here: a small faceted body and two wings that flap. Birds can be
//! hooked (a hooked bird stops flying and dangles), and one that hits a player, or is
//! hit, bursts into feathers. New ones arrive at the edge of the map to keep the numbers
//! up.
//!
//! In multiplayer the host's birds are the real ones (as with cars and pedestrians, see
//! world.rs): it streams their positions a few at a time, decides which have been hit
//! (by anyone), and brings in replacements. Followers fly their copies in between and
//! ease them onto the host's positions.

use std::collections::HashMap;

use bevy::{asset::RenderAssetUsages, mesh::Indices, prelude::*, render::render_resource::PrimitiveTopology};
use rand::Rng;

use crate::{
    city::City,
    debris::{self, DebrisAssets},
    net::{NetEvent, Outbox, RemotePlayer},
    streets::{ground_height, push_sphere_out_of_aabb},
    tow::Grabbable,
    wire::{Reader, Writer},
    world::{Extras, GoneIn, Mirror, Shared, GONE_BIRD, TAG_BIRD},
    Player, BLOCKS, BLOCK_SIZE, GRAVITY, PLAYER_RADIUS,
};

const FLOCKS: usize = 6;
const MIN_SPEED: f32 = 9.0;
const MAX_SPEED: f32 = 17.0;
/// Steering limit, m/s².
const MAX_TURN: f32 = 22.0;
const NEIGHBOUR: f32 = 9.0;
const SEPARATION: f32 = 2.5;
/// Where they like to fly.
const ALTITUDE: (f32, f32) = (22.0, 110.0);
/// How far ahead a bird looks for buildings.
const LOOK_AHEAD: f32 = 7.0;
/// A bird this close to a player is hit.
const HIT: f32 = PLAYER_RADIUS + 0.5;
/// A hooked bird stops flying for this long after the rope last pulled.
const CAUGHT_FOR: f32 = 1.0;
/// The host sends this many birds per update, this often.
const SEND_EVERY: f32 = 0.1;
const SEND_BATCH: usize = 45;
/// The edge of the map, where new birds come in.
const EDGE: f32 = BLOCKS as f32 * BLOCK_SIZE * 0.5;

#[derive(Component)]
pub struct Bird {
    id: u16,
    flock: u8,
    flap: f32,
    caught: f32,
}

#[derive(Component)]
struct Wing(f32);

#[derive(Resource)]
struct BirdAssets {
    body: Handle<Mesh>,
    wing: Handle<Mesh>,
    colors: [Handle<StandardMaterial>; 3],
    feathers: [Handle<StandardMaterial>; 3],
}

/// Recently hit birds, so a follower's prediction isn't undone by an old host update.
#[derive(Resource, Default)]
struct RecentlyHit(HashMap<u16, f32>);

/// When the host last mentioned each bird.
#[derive(Resource, Default)]
struct Heard(HashMap<u16, f32>);

#[derive(Resource, Default)]
struct NextBird(u16);

pub struct BirdsPlugin;

impl Plugin for BirdsPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<RecentlyHit>()
            .init_resource::<Heard>()
            .init_resource::<NextBird>()
            .add_systems(Startup, setup_birds)
            .add_systems(
                Update,
                (mirror_birds, gone_birds, fly_birds, hit_birds, refill_birds, send_birds, flap)
                    .chain()
                    .after(crate::tow::apply)
                    .before(crate::pedestrians::collide),
            );
    }
}

fn tri_mesh(tris: &[[Vec3; 3]]) -> Mesh {
    let mut pos = Vec::new();
    let mut nor = Vec::new();
    for t in tris {
        let n = (t[1] - t[0]).cross(t[2] - t[0]).normalize_or(Vec3::Y);
        for p in t {
            pos.push(p.to_array());
            nor.push(n.to_array());
        }
    }
    let n = pos.len() as u32;
    Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::default())
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, pos)
        .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, nor)
        .with_inserted_indices(Indices::U32((0..n).collect()))
}

fn setup_birds(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut next: ResMut<NextBird>,
    settings: Res<crate::settings::Settings>,
) {
    // Body: a stretched diamond with a little tail fan, facing -Z.
    let (nose, tail) = (Vec3::new(0.0, 0.02, -0.32), Vec3::new(0.0, 0.0, 0.22));
    let (top, bottom) = (Vec3::new(0.0, 0.09, -0.04), Vec3::new(0.0, -0.07, -0.02));
    let (left, right) = (Vec3::new(-0.08, 0.0, -0.04), Vec3::new(0.08, 0.0, -0.04));
    let (fan_l, fan_r) = (Vec3::new(-0.1, 0.01, 0.36), Vec3::new(0.1, 0.01, 0.36));
    let body = tri_mesh(&[
        [nose, right, top], [nose, top, left], [nose, bottom, right], [nose, left, bottom],
        [tail, top, right], [tail, left, top], [tail, right, bottom], [tail, bottom, left],
        [tail, fan_r, fan_l], [tail, fan_l, fan_r],
    ]);
    // A wing: a swept triangle out to the right (the left one is mirrored).
    let wing = tri_mesh(&[[Vec3::new(0.0, 0.0, -0.1), Vec3::new(0.5, 0.0, 0.08), Vec3::new(0.0, 0.0, 0.1)]]);
    let mat = |c: Color, materials: &mut Assets<StandardMaterial>| {
        materials.add(StandardMaterial { base_color: c, perceptual_roughness: 1.0, double_sided: true, cull_mode: None, ..default() })
    };
    let colors = [Color::srgb(0.32, 0.33, 0.36), Color::srgb(0.9, 0.9, 0.88), Color::srgb(0.18, 0.16, 0.15)];
    let assets = BirdAssets {
        body: meshes.add(body),
        wing: meshes.add(wing),
        colors: colors.map(|c| mat(c, &mut materials)),
        feathers: colors.map(|c| materials.add(c)),
    };
    let mut rng = rand::rng();
    let count = crate::density::count(crate::density::BIRDS, settings.density[crate::density::BIRDS]);
    for _ in 0..count {
        let id = next.0;
        next.0 += 1;
        let flock = rng.random_range(0..FLOCKS as u8);
        let at = flock_centre(flock, 0.0) + random_dir(&mut rng) * Vec3::new(30.0, 8.0, 30.0);
        spawn_bird(&mut commands, &assets, id, flock, at, random_dir(&mut rng).with_y(0.0) * MIN_SPEED);
    }
    commands.insert_resource(assets);
}

fn random_dir(rng: &mut impl Rng) -> Vec3 {
    Vec3::new(rng.random_range(-1.0..1.0), rng.random_range(-1.0..1.0), rng.random_range(-1.0..1.0)).normalize_or(Vec3::X)
}

fn spawn_bird(commands: &mut Commands, assets: &BirdAssets, id: u16, flock: u8, at: Vec3, vel: Vec3) {
    // Mostly grey, some gulls, the odd crow.
    let mat = assets.colors[match id % 7 {
        0 | 3 => 1,
        5 => 2,
        _ => 0,
    }]
    .clone();
    let mut g = Grabbable::new(0.08, 0.7);
    g.vel = vel;
    commands
        .spawn((
            Bird { id, flock, flap: id as f32 * 0.37, caught: 0.0 },
            g,
            Transform::from_translation(at).looking_to(vel.normalize_or(Vec3::X), Vec3::Y).with_scale(Vec3::splat(1.6)),
            Visibility::default(),
            Mesh3d(assets.body.clone()),
            MeshMaterial3d(mat.clone()),
        ))
        .with_children(|b| {
            for side in [1.0, -1.0] {
                b.spawn((
                    Wing(side),
                    Mesh3d(assets.wing.clone()),
                    MeshMaterial3d(mat.clone()),
                    Transform::from_xyz(0.04 * side, 0.03, 0.0).with_scale(Vec3::new(side, 1.0, 1.0)),
                ));
            }
        });
}

/// Where flock `f` is heading at time `t`: each circles its own part of the city.
fn flock_centre(f: u8, t: f32) -> Vec3 {
    let a = f as f32 / FLOCKS as f32 * std::f32::consts::TAU;
    let home = Vec2::from_angle(a) * EDGE * 0.45;
    let wander = Vec2::from_angle(t * 0.03 + a * 2.0) * EDGE * 0.35;
    let h = 55.0 + 25.0 * (t * 0.05 + a).sin();
    Vec3::new(home.x + wander.x, h, home.y + wander.y)
}

fn fly_birds(time: Res<Time>, city: Res<City>, mut birds: Query<(&mut Bird, &mut Grabbable, &mut Transform)>) {
    let dt = time.delta_secs().min(0.05);
    let t = time.elapsed_secs();
    // Positions and velocities, and a grid to find neighbours by.
    let snap: Vec<(Vec3, Vec3)> = birds.iter().map(|(_, g, tf)| (tf.translation, g.vel)).collect();
    let cell = |p: Vec3| (p / NEIGHBOUR).floor().as_ivec3();
    let mut grid: HashMap<IVec3, Vec<usize>> = HashMap::new();
    for (i, (p, _)) in snap.iter().enumerate() {
        grid.entry(cell(*p)).or_default().push(i);
    }
    for (i, (mut bird, mut g, mut tf)) in birds.iter_mut().enumerate() {
        let (pos, vel) = snap[i];
        // Being pulled on a rope: no flying, just dangling.
        if g.tug != Vec3::ZERO {
            bird.caught = CAUGHT_FOR;
            g.tug = Vec3::ZERO;
        }
        if bird.caught > 0.0 {
            bird.caught -= dt;
            g.vel.y -= GRAVITY * dt;
            g.vel *= 1.0 - 0.5 * dt;
            let mut p = tf.translation + g.vel * dt;
            let floor = ground_height(p) + 0.2;
            if p.y < floor {
                p.y = floor;
                g.vel = Vec3::ZERO;
            }
            tf.translation = p;
            continue;
        }

        let (mut sep, mut align, mut centre, mut n) = (Vec3::ZERO, Vec3::ZERO, Vec3::ZERO, 0.0);
        let c = cell(pos);
        for dz in -1..=1 {
            for dy in -1..=1 {
                for dx in -1..=1 {
                    let Some(list) = grid.get(&(c + IVec3::new(dx, dy, dz))) else {
                        continue;
                    };
                    for &j in list {
                        if j == i {
                            continue;
                        }
                        let (q, w) = snap[j];
                        let d = pos.distance(q);
                        if d < NEIGHBOUR {
                            align += w;
                            centre += q;
                            n += 1.0;
                            if d < SEPARATION {
                                sep += (pos - q) / d.max(0.1);
                            }
                        }
                    }
                }
            }
        }
        let mut steer = Vec3::ZERO;
        if n > 0.0 {
            steer += sep * 9.0;
            steer += (align / n - vel) * 0.9;
            steer += (centre / n - pos) * 0.5;
        }
        // Follow the flock round the city.
        steer += (flock_centre(bird.flock, t) - pos).normalize_or_zero() * 2.5;
        // Keep up off the ground and below the clouds.
        if pos.y < ALTITUDE.0 {
            steer.y += (ALTITUDE.0 - pos.y) * 1.5;
        } else if pos.y > ALTITUDE.1 {
            steer.y -= (pos.y - ALTITUDE.1) * 1.5;
        }
        // Turn back at the edge of the map.
        for axis in [0, 2] {
            let over = pos[axis].abs() - EDGE;
            if over > 0.0 {
                steer[axis] -= pos[axis].signum() * over * 2.0;
            }
        }
        // Buildings: look ahead, and steer away from anything there.
        let ahead = pos + vel.normalize_or_zero() * LOOK_AHEAD;
        for probe in [pos, ahead] {
            for &(min, max) in city.boxes_near(probe) {
                if let Some((_, normal)) = push_sphere_out_of_aabb(probe, 3.0, min, max) {
                    steer += normal * 40.0 + Vec3::Y * 12.0;
                }
            }
        }

        let mut v = vel + steer.clamp_length_max(MAX_TURN) * dt;
        let speed = v.length().clamp(MIN_SPEED, MAX_SPEED);
        v = v.normalize_or(Vec3::X) * speed;
        let mut p = pos + v * dt;
        // Never actually inside a building.
        for &(min, max) in city.boxes_near(p) {
            if let Some((fixed, normal)) = push_sphere_out_of_aabb(p, 0.4, min, max) {
                p = fixed;
                v -= normal * v.dot(normal).min(0.0);
            }
        }
        g.vel = v;
        tf.translation = p;
        let bank = (v - vel).dot(v.cross(Vec3::Y).normalize_or_zero()) * 0.08;
        tf.rotation = tf.rotation.slerp(
            Transform::default().looking_to(v, Vec3::Y).rotation * Quat::from_rotation_z(bank.clamp(-0.8, 0.8)),
            (6.0 * dt).min(1.0),
        );
    }
}

/// Flaps the wings: hard when climbing or slow, a lazy glide when fast and level.
fn flap(time: Res<Time>, mut birds: Query<(&mut Bird, &Grabbable, &Children)>, mut wings: Query<(&Wing, &mut Transform)>) {
    let dt = time.delta_secs();
    for (mut bird, g, children) in &mut birds {
        let effort = if bird.caught > 0.0 { 1.0 } else { (0.4 + g.vel.y * 0.15 + (MAX_SPEED - g.vel.length()) * 0.08).clamp(0.15, 1.0) };
        bird.flap += dt * (10.0 + 8.0 * effort);
        let angle = bird.flap.sin() * 0.9 * effort;
        for c in children.iter() {
            if let Ok((w, mut tf)) = wings.get_mut(c) {
                tf.rotation = Quat::from_rotation_z(angle * w.0);
            }
        }
    }
}

fn burst(commands: &mut Commands, assets: &BirdAssets, debris_assets: &DebrisAssets, at: Vec3, vel: Vec3, which: usize) {
    let mut rng = rand::rng();
    debris::burst(commands, debris_assets, Some(assets.feathers[which].clone()), at, vel * 0.5, 10, 5.0, &mut rng);
    debris::burst(commands, debris_assets, None, at, vel * 0.5, 4, 4.0, &mut rng);
    crate::sound::play(commands, crate::sound::Sfx::Splat, Some(at), 0.4);
}

fn colour_of(id: u16) -> usize {
    match id % 7 {
        0 | 3 => 1,
        5 => 2,
        _ => 0,
    }
}

/// Birds that meet a player (or a player meets them) are done for. Our own player we
/// check everywhere (followers predict it); others only on the host, which tells everyone.
#[allow(clippy::too_many_arguments)]
fn hit_birds(
    mut commands: Commands,
    time: Res<Time>,
    shared: Res<Shared>,
    assets: Res<BirdAssets>,
    debris_assets: Res<DebrisAssets>,
    mut recent: ResMut<RecentlyHit>,
    mut outbox: ResMut<Outbox>,
    mut mayhem: ResMut<debris::Mayhem>,
    player: Single<(&Transform, &Player)>,
    remotes: Query<(&Transform, &RemotePlayer)>,
    birds: Query<(Entity, &Bird, &Grabbable, &Transform), Without<Player>>,
) {
    let now = time.elapsed_secs();
    recent.0.retain(|_, t| now - *t < 3.0);
    let (ptf, p) = *player;
    for (e, bird, g, tf) in &birds {
        let mine = tf.translation.distance(ptf.translation) < HIT;
        let theirs = if shared.host {
            remotes.iter().find(|(rtf, _)| rtf.translation.distance(tf.translation) < HIT).map(|(_, r)| r.velocity())
        } else {
            None
        };
        let hitter = if mine { Some(p.vel) } else { theirs };
        let Some(hv) = hitter else {
            continue;
        };
        let vel = g.vel * 0.3 + hv * 0.7;
        burst(&mut commands, &assets, &debris_assets, tf.translation, vel, colour_of(bird.id));
        commands.entity(e).despawn();
        recent.0.insert(bird.id, now);
        if mine {
            mayhem.birds += 1;
        }
        if shared.host {
            outbox.0.push(NetEvent::Gone { what: GONE_BIRD, id: bird.id, vel });
        }
    }
}

/// Followers: birds the host says were hit.
fn gone_birds(
    mut commands: Commands,
    time: Res<Time>,
    assets: Res<BirdAssets>,
    debris_assets: Res<DebrisAssets>,
    mut gone: ResMut<GoneIn>,
    mut recent: ResMut<RecentlyHit>,
    birds: Query<(Entity, &Bird, &Transform)>,
) {
    let now = time.elapsed_secs();
    gone.0.retain(|&(what, id, vel)| {
        if what != GONE_BIRD {
            return true;
        }
        if let Some((e, b, tf)) = birds.iter().find(|(_, b, _)| b.id == id) {
            burst(&mut commands, &assets, &debris_assets, tf.translation, vel, colour_of(b.id));
            commands.entity(e).despawn();
        }
        recent.0.insert(id, now);
        false
    });
}

/// The host keeps the numbers to the density (see density.rs), bringing new birds in at
/// the edge of the map, or sending the ones furthest out away. (Followers drop those
/// when the host stops mentioning them.)
fn refill_birds(
    mut commands: Commands,
    shared: Res<Shared>,
    density: Res<crate::density::Density>,
    assets: Res<BirdAssets>,
    mut next: ResMut<NextBird>,
    birds: Query<(Entity, &Transform, &Grabbable), With<Bird>>,
) {
    if !shared.host {
        return;
    }
    let want = density.count(crate::density::BIRDS);
    let have = birds.iter().count();
    if have > want {
        // Not one that's hooked or being held.
        let mut far: Vec<(f32, Entity)> =
            birds.iter().filter(|(_, _, g)| g.tug == Vec3::ZERO).map(|(e, tf, _)| (-tf.translation.length(), e)).collect();
        far.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (_, e) in far.into_iter().take(have - want) {
            commands.entity(e).despawn();
        }
        return;
    }
    let mut rng = rand::rng();
    for _ in have..want {
        let id = next.0;
        next.0 = next.0.wrapping_add(1);
        let a = rng.random_range(0.0..std::f32::consts::TAU);
        let at = Vec3::new(a.cos() * EDGE * 1.1, rng.random_range(40.0..90.0), a.sin() * EDGE * 1.1);
        let vel = -at.with_y(0.0).normalize() * MIN_SPEED;
        spawn_bird(&mut commands, &assets, id, rng.random_range(0..FLOCKS as u8), at, vel);
    }
}

/// Record: kind 0, id u16, flock u8, position 3xf32, velocity 3xi16 (cm/s).
fn write_bird(b: &Bird, g: &Grabbable, tf: &Transform, w: &mut Writer) {
    w.u8(0);
    w.u16(b.id);
    w.u8(b.flock);
    w.vec3(tf.translation);
    for v in g.vel.to_array() {
        w.u16(((v * 100.0).clamp(-32000.0, 32000.0) as i16) as u16);
    }
}

fn read_bird(bytes: &[u8]) -> Option<(u16, u8, Vec3, Vec3)> {
    let mut r = Reader(bytes);
    if r.u8()? != 0 {
        return None;
    }
    let id = r.u16()?;
    let flock = r.u8()? % FLOCKS as u8;
    let pos = r.vec3()?;
    let vel = Vec3::new(r.u16()? as i16 as f32, r.u16()? as i16 as f32, r.u16()? as i16 as f32) / 100.0;
    pos.is_finite().then_some((id, flock, pos, vel))
}

/// The host: a batch of birds at a time, cycling through them all.
fn send_birds(
    time: Res<Time>,
    shared: Res<Shared>,
    mut extras: ResMut<Extras>,
    birds: Query<(&Bird, &Grabbable, &Transform)>,
    mut timer: Local<f32>,
    mut cursor: Local<usize>,
) {
    *timer -= time.delta_secs();
    if !shared.host || *timer > 0.0 {
        return;
    }
    *timer = SEND_EVERY;
    let all: Vec<_> = birds.iter().collect();
    if all.is_empty() {
        return;
    }
    for k in 0..SEND_BATCH.min(all.len()) {
        let (b, g, tf) = all[(*cursor + k) % all.len()];
        let mut w = Writer::default();
        write_bird(b, g, tf, &mut w);
        extras.0.push((TAG_BIRD, w.0));
    }
    *cursor = (*cursor + SEND_BATCH) % all.len();
}

/// Followers: ease our birds onto the host's, add ones we haven't got, and drop ones
/// it hasn't mentioned for a while.
#[allow(clippy::too_many_arguments)]
fn mirror_birds(
    mut commands: Commands,
    time: Res<Time>,
    shared: Res<Shared>,
    assets: Res<BirdAssets>,
    mut mirror: ResMut<Mirror>,
    mut heard: ResMut<Heard>,
    recent: Res<RecentlyHit>,
    mut birds: Query<(Entity, &mut Bird, &mut Grabbable, &mut Transform)>,
    mut was_host: Local<bool>,
) {
    let now = time.elapsed_secs();
    let mut records = Vec::new();
    mirror.extra.retain(|(tag, bytes)| {
        if *tag != TAG_BIRD {
            return true;
        }
        records.extend(read_bird(bytes));
        false
    });
    if shared.host {
        *was_host = true;
        heard.0.clear();
        return;
    }
    if *was_host {
        // We've just started following: the host's birds replace ours.
        *was_host = false;
        for (e, ..) in &birds {
            commands.entity(e).despawn();
        }
        return;
    }
    let by_id: HashMap<u16, Entity> = birds.iter().map(|(e, b, ..)| (b.id, e)).collect();
    for (id, flock, pos, vel) in records {
        if recent.0.contains_key(&id) {
            continue;
        }
        heard.0.insert(id, now);
        match by_id.get(&id).and_then(|&e| birds.get_mut(e).ok()) {
            Some((_, mut b, mut g, mut tf)) => {
                b.flock = flock;
                if b.caught <= 0.0 {
                    let off = pos - tf.translation;
                    tf.translation += if off.length() > 8.0 { off } else { off * 0.5 };
                    g.vel = vel;
                }
            }
            None => spawn_bird(&mut commands, &assets, id, flock, pos, vel),
        }
    }
    for (e, b, ..) in &birds {
        if shared.forgotten(heard.0.get(&b.id), now) {
            commands.entity(e).despawn();
            heard.0.remove(&b.id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bird_record_round_trip() {
        let b = Bird { id: 513, flock: 4, flap: 0.0, caught: 0.0 };
        let mut g = Grabbable::new(0.1, 0.7);
        g.vel = Vec3::new(12.5, -3.25, 0.5);
        let tf = Transform::from_xyz(10.0, 60.0, -30.0);
        let mut w = Writer::default();
        write_bird(&b, &g, &tf, &mut w);
        let (id, flock, pos, vel) = read_bird(&w.0).unwrap();
        assert_eq!((id, flock, pos), (513, 4, tf.translation));
        assert!(vel.distance(g.vel) < 0.02);
    }

    #[test]
    fn flocks_circle_inside_the_map() {
        for f in 0..FLOCKS as u8 {
            for t in [0.0, 100.0, 1000.0] {
                let c = flock_centre(f, t);
                assert!(c.x.abs() < EDGE && c.z.abs() < EDGE && c.y > ALTITUDE.0 && c.y < ALTITUDE.1, "{c}");
            }
        }
    }
}
