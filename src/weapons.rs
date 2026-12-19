//! The bazooka: rockets, explosions, and what they do to everything nearby. (The other
//! weapons, and the wheel to choose between them, are in arsenal.rs.)
//!
//! With the bazooka picked, F, the middle mouse button or R1 fires a rocket at whatever is under the crosshair; it
//! works while swinging, and needs at least one arm. A rocket explodes when it hits a
//! building, the street, a car, a person or another player (or runs out of fuel). The
//! blast blows a hole in buildings (see city.rs), throws and hurts people, cars and
//! players nearby (including you: rocket jumps cost limbs), and scatters loose debris.
//!
//! Rockets and explosions are shared with other players (see net.rs). Each game flies
//! everyone's rockets for show, but only the shooter's game decides where one explodes,
//! so buildings take the same damage everywhere.

use std::collections::HashMap;

use bevy::prelude::*;
use rand::Rng;

use crate::{
    city::{ray_aabb, raycast, City},
    debris::{self, Debris, DebrisAssets},
    injury::{Impacts, Injuries, Surface},
    net::{DamageInbox, Inbox, NetEvent, Outbox, RemotePlayer},
    pedestrians::{KnockCount, Pedestrian},
    sound::{self, Sfx},
    streets::ground_height,
    traffic::{CarColliders, CarHits},
    CamRig, Grapple, MouseLook, Player, PLAYER_RADIUS,
};

const ROCKET_SPEED: f32 = 110.0;
const ROCKET_LIFE: f32 = 5.0;
const RELOAD: f32 = 0.8;
/// People, cars and players within this distance are thrown and hurt.
pub const BLAST_RADIUS: f32 = 14.0;
/// Buildings lose roughly this much around the blast.
pub const CARVE_RADIUS: f32 = 7.0;
/// Equivalent crash speed (m/s, see injury.rs) at the centre of a blast, falling off to
/// nothing at BLAST_RADIUS. Close enough kills you; a bit further costs a limb.
const BLAST_HIT: f32 = 65.0;
/// How hard a blast throws things at its centre (m/s).
const BLAST_PUSH: f32 = 32.0;
const SMOKE_EVERY: f32 = 0.03;
/// Blasts from other games' damage logs replayed per frame, so catching up on a lot of
/// damage doesn't stall the game.
const REPLAY_PER_FRAME: usize = 6;

pub struct WeaponsPlugin;

impl Plugin for WeaponsPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Launcher>()
            .add_message::<Boom>()
            .init_resource::<Blasts>()
            .init_resource::<BlastStats>()
            .init_resource::<Shake>()
            .add_systems(Startup, setup_weapons)
            .add_systems(Update, fire.after(crate::grapple_input).before(crate::simulate))
            .add_systems(Update, debug_bazooka.before(fire))
            .add_systems(
                Update,
                (incoming, fly_rockets, explode, replay_damage, crate::city::refresh_lots)
                    .chain()
                    .after(crate::simulate)
                    .before(crate::pedestrians::collide),
            )
            .add_systems(Update, animate_fx);
    }
}

/// The local player's launcher.
#[derive(Resource, Default)]
pub(crate) struct Launcher {
    reload: f32,
    next_rocket: u32,
}

impl Launcher {
    /// A new number for something we've fired (rockets and grenades share them).
    pub(crate) fn next_id(&mut self) -> u32 {
        self.next_rocket += 1;
        self.next_rocket
    }
}

/// A rocket fired by the police (see police.rs): it goes off when it passes close to
/// you, as well as when it hits something.
#[derive(Component)]
pub struct Hunter;

/// An explosion, for anything that wants to react: those happening now (`live`), and
/// old ones from other players' damage logs being caught up on quietly (see
/// `replay_damage`). `radius` is how far it carves into buildings.
#[derive(Message, Clone, Copy, Debug)]
pub struct Boom {
    pub at: Vec3,
    pub radius: f32,
    pub live: bool,
}

/// Explosions to apply this frame.
#[derive(Resource, Default)]
pub struct Blasts(pub Vec<Vec3>);

/// Totals, for tests and curiosity.
#[derive(Resource, Default)]
pub struct BlastStats {
    pub blasts: u32,
    pub fallen: usize,
}

/// Camera shake, 0..1; decays on its own.
#[derive(Resource, Default)]
pub struct Shake(pub f32);

#[derive(Component)]
pub(crate) struct Rocket {
    pub vel: Vec3,
    age: f32,
    /// Who fired it: None for us, otherwise a remote player's id.
    owner: Option<u64>,
    id: u32,
    smoke: f32,
}

/// A short-lived ball of fire or smoke that swells and fades away.
#[derive(Component)]
pub(crate) struct Fx {
    age: f32,
    life: f32,
    /// Largest scale, and when (as a fraction of its life) it gets there.
    size: f32,
    peak: f32,
    drift: Vec3,
}

impl Fx {
    /// Lasts `life` seconds, swelling to `size` a fraction `peak` of the way through.
    pub(crate) fn new(life: f32, size: f32, peak: f32, drift: Vec3) -> Fx {
        Fx { age: 0.0, life, size, peak, drift }
    }
}

#[derive(Resource)]
pub(crate) struct FxAssets {
    rocket: Handle<Mesh>,
    ball: Handle<Mesh>,
    pub cube: Handle<Mesh>,
    rocket_mat: Handle<StandardMaterial>,
    flame: Handle<StandardMaterial>,
    fire: Handle<StandardMaterial>,
    pub smoke: Handle<StandardMaterial>,
    dark_smoke: Handle<StandardMaterial>,
}

fn setup_weapons(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let unlit = |c: Color| StandardMaterial { base_color: c, unlit: true, ..default() };
    commands.insert_resource(FxAssets {
        rocket: meshes.add(Capsule3d::new(0.12, 0.6)),
        ball: meshes.add(Sphere::new(1.0).mesh().ico(1).unwrap()),
        cube: meshes.add(Cuboid::from_length(1.0)),
        rocket_mat: materials.add(Color::srgb(0.25, 0.30, 0.18)),
        flame: materials.add(unlit(Color::srgb(1.0, 0.75, 0.3))),
        fire: materials.add(unlit(Color::srgb(1.0, 0.55, 0.15))),
        smoke: materials.add(unlit(Color::srgb(0.70, 0.70, 0.68))),
        dark_smoke: materials.add(unlit(Color::srgb(0.25, 0.24, 0.23))),
    });
}

fn spawn_rocket(commands: &mut Commands, fx: &FxAssets, from: Vec3, dir: Vec3, owner: Option<u64>, id: u32) -> Entity {
    let rocket = commands
        .spawn((
            Rocket { vel: dir * ROCKET_SPEED, age: 0.0, owner, id, smoke: 0.0 },
            Transform::from_translation(from).looking_to(dir, Vec3::Y),
            Visibility::default(),
        ))
        .with_children(|r| {
            // The capsule is upright; lay it along the flight direction (-Z).
            r.spawn((
                Mesh3d(fx.rocket.clone()),
                MeshMaterial3d(fx.rocket_mat.clone()),
                Transform::from_rotation(Quat::from_rotation_x(std::f32::consts::FRAC_PI_2)),
            ));
            r.spawn((
                Mesh3d(fx.ball.clone()),
                MeshMaterial3d(fx.flame.clone()),
                Transform::from_xyz(0.0, 0.0, 0.5).with_scale(Vec3::splat(0.2)),
            ));
        })
        .id();
    sound::attach_loop(commands, rocket, Sfx::RocketHiss, 0.3);
    rocket
}

pub(crate) fn spawn_fx(commands: &mut Commands, mesh: &Handle<Mesh>, mat: &Handle<StandardMaterial>, at: Vec3, fx: Fx) {
    commands.spawn((Mesh3d(mesh.clone()), MeshMaterial3d(mat.clone()), Transform::from_translation(at).with_scale(Vec3::ZERO), fx));
}

/// Fires a rocket from `from` along `dir` and tells the other players.
/// Someone else in our game (the police) fires a rocket: everyone sees it, like ours.
/// Returns the rocket.
pub(crate) fn fire_npc(commands: &mut Commands, fx: &FxAssets, launcher: &mut Launcher, outbox: &mut Outbox, from: Vec3, dir: Vec3) -> Entity {
    launcher.next_rocket += 1;
    let e = spawn_rocket(commands, fx, from, dir, None, launcher.next_rocket);
    commands.entity(e).insert(Hunter);
    sound::play(commands, Sfx::RocketLaunch, Some(from), 0.6);
    outbox.0.push(NetEvent::Fire { rocket: launcher.next_rocket, from, dir });
    e
}

fn launch(commands: &mut Commands, fx: &FxAssets, launcher: &mut Launcher, outbox: &mut Outbox, from: Vec3, dir: Vec3) {
    launcher.next_rocket += 1;
    launcher.reload = RELOAD;
    spawn_rocket(commands, fx, from, dir, None, launcher.next_rocket);
    sound::play(commands, Sfx::RocketLaunch, None, 0.6);
    outbox.0.push(NetEvent::Fire { rocket: launcher.next_rocket, from, dir });
}

/// Where a rocket aimed along the camera's line of sight starts, and its direction.
pub(crate) fn aim_shot(city: &City, cam: &Transform, player_pos: Vec3) -> (Vec3, Vec3) {
    let (origin, fwd) = (cam.translation, cam.forward().as_vec3());
    let target = raycast(city, origin, fwd, 1500.0).map_or(origin + fwd * 1500.0, |t| origin + fwd * t);
    // From the shoulder, a little ahead so it clears your own body.
    let from = player_pos + Vec3::Y * 0.9 + cam.right().as_vec3() * 0.45 + fwd * 1.2;
    let dir = (target - from).normalize_or(fwd);
    (from, if dir.dot(fwd) > 0.0 { dir } else { fwd })
}

fn fire(
    mut commands: Commands,
    time: Res<Time>,
    keys: Res<ButtonInput<KeyCode>>,
    mouse: Res<ButtonInput<MouseButton>>,
    pad: Res<crate::pad::Pad>,
    look: Res<MouseLook>,
    city: Res<City>,
    fx: Res<FxAssets>,
    mut launcher: ResMut<Launcher>,
    mut outbox: ResMut<Outbox>,
    mut juice: ResMut<crate::juice::Juice>,
    mut shake: ResMut<Shake>,
    camera: Single<&Transform, With<Camera3d>>,
    player: Single<(&Transform, &Injuries), With<Player>>,
    (mut infamy, armory, wheel): (ResMut<crate::police::Infamy>, Res<crate::arsenal::Armory>, Res<crate::arsenal::Wheel>),
) {
    launcher.reload = (launcher.reload - time.delta_secs()).max(0.0);
    let (ptf, inj) = *player;
    let pressed = keys.just_pressed(KeyCode::KeyF)
        || (look.captured && mouse.just_pressed(MouseButton::Middle))
        || pad.attack;
    let holding = armory.weapon == crate::arsenal::Weapon::Bazooka && !wheel.open;
    // Firing takes at least one arm.
    if !pressed || !holding || launcher.reload > 0.0 || inj.is_dead() || inj.arms() == 0 {
        return;
    }
    let (from, dir) = aim_shot(&city, &camera, ptf.translation);
    // Recoil.
    juice.kick += 0.05;
    shake.0 = shake.0.max(0.25);
    launch(&mut commands, &fx, &mut launcher, &mut outbox, from, dir);
    infamy.crime(crate::police::CRIME_ROCKET);
}

/// Rockets fired, and explosions decided, by other players.
pub(crate) fn incoming(
    mut commands: Commands,
    fx: Res<FxAssets>,
    mut inbox: ResMut<Inbox>,
    mut blasts: ResMut<Blasts>,
    mut shattered: ResMut<crate::world::Shattered>,
    mut gone: ResMut<crate::world::GoneIn>,
    rockets: Query<(Entity, &Rocket)>,
    grenades: Query<(Entity, &crate::arsenal::Grenade)>,
    mut shots: ResMut<crate::arsenal::ShotInbox>,
) {
    for (peer, ev) in inbox.0.drain(..) {
        match ev {
            NetEvent::Fire { rocket, from, dir } => {
                spawn_rocket(&mut commands, &fx, from, dir, Some(peer), rocket);
                sound::play(&mut commands, Sfx::RocketLaunch, Some(from), 0.6);
            }
            NetEvent::Explode { rocket, at } => {
                if let Some((e, _)) = rockets.iter().find(|(_, r)| r.owner == Some(peer) && r.id == rocket) {
                    commands.entity(e).try_despawn();
                }
                if let Some((e, _)) = grenades.iter().find(|(_, g)| g.owner == Some(peer) && g.id == rocket) {
                    commands.entity(e).try_despawn();
                }
                blasts.0.push(at);
            }
            // The host's wrecks and splatters (see world.rs).
            NetEvent::Wrecked { car, fling } => shattered.0.push((crate::tow::Kind::Car, car, fling)),
            NetEvent::Splatted { ped, vel } => shattered.0.push((crate::tow::Kind::Person, ped, vel)),
            NetEvent::Gone { what, id, vel } => gone.0.push((what, id, vel)),
            // Guns, grenades and lightsabers (see arsenal.rs).
            NetEvent::Shot { weapon, seed, from, dir } => shots.0.push((peer, weapon, seed, from, dir)),
        }
    }
}

/// Closest approach of the segment `from + dir * t` (t in 0..len) to `p`: (t, distance).
pub(crate) fn segment_closest(from: Vec3, dir: Vec3, len: f32, p: Vec3) -> (f32, f32) {
    let t = (p - from).dot(dir).clamp(0.0, len);
    (t, (from + dir * t).distance(p))
}

pub(crate) fn fly_rockets(
    mut commands: Commands,
    time: Res<Time>,
    city: Res<City>,
    cars: Res<CarColliders>,
    fx: Res<FxAssets>,
    mut blasts: ResMut<Blasts>,
    mut outbox: ResMut<Outbox>,
    mut rockets: Query<(Entity, &mut Rocket, &mut Transform, Has<Hunter>)>,
    peds: Query<&Transform, (With<Pedestrian>, Without<Rocket>)>,
    remotes: Query<&Transform, (With<RemotePlayer>, Without<Rocket>, Without<Pedestrian>)>,
    riding: Res<crate::vehicles::Riding>,
    trees: Res<crate::foliage::TreeSpots>,
    player: Single<&Transform, (With<Player>, Without<Rocket>, Without<Pedestrian>, Without<RemotePlayer>)>,
) {
    let dt = time.delta_secs().min(0.1);
    let mut rng = rand::rng();
    for (e, mut r, mut tf, hunter) in &mut rockets {
        r.age += dt;
        let from = tf.translation;
        let step = r.vel * dt;
        let (len, dir) = (step.length(), r.vel.normalize());

        // The earliest thing along this frame's path.
        let mut hit = raycast(&city, from, dir, len);
        let mut consider = |t: f32| hit = Some(hit.map_or(t, |h: f32| h.min(t)));
        let end = from + step;
        let floor = ground_height(end);
        if end.y <= floor && dir.y < 0.0 {
            consider(((from.y - floor) / -dir.y).clamp(0.0, len));
        }
        for car in &cars.0 {
            // (Not the vehicle we fired from.)
            if r.owner.is_none() && riding.entity() == Some(car.entity) {
                continue;
            }
            let inv = car.rot.inverse();
            if let Some(t) = ray_aabb(inv * (from - car.center), inv * dir, -car.half, car.half) {
                if t <= len {
                    consider(t);
                }
            }
        }
        for p in &peds {
            let (t, d) = segment_closest(from, dir, len, p.translation);
            if d < 0.6 {
                consider(t);
            }
        }
        for (centre, radius) in trees.canopies_near(from + step * 0.5, len * 0.5) {
            let (t, d) = segment_closest(from, dir, len, centre);
            if d < radius {
                consider(t);
            }
        }
        if hunter {
            let (t, d) = segment_closest(from, dir, len, player.translation);
            if d < PLAYER_RADIUS + 0.8 {
                consider(t);
            }
        }
        if r.owner.is_none() {
            for p in &remotes {
                let (t, d) = segment_closest(from, dir, len, p.translation);
                if d < PLAYER_RADIUS {
                    consider(t);
                }
            }
        }

        let done = match hit {
            Some(t) => Some(from + dir * t),
            None if r.age > ROCKET_LIFE => Some(end),
            None => None,
        };
        if let Some(at) = done {
            commands.entity(e).despawn();
            // Other players' rockets explode when their game says so (see `incoming`).
            if r.owner.is_none() {
                blasts.0.push(at);
                outbox.0.push(NetEvent::Explode { rocket: r.id, at });
            }
            continue;
        }
        tf.translation = end;

        // A trail of smoke puffs behind it.
        r.smoke += dt;
        while r.smoke > SMOKE_EVERY {
            r.smoke -= SMOKE_EVERY;
            let at = from + step * rng.random_range(0.0..1.0) - dir * 0.6;
            let drift = Vec3::new(rng.random_range(-0.5..0.5), 0.8, rng.random_range(-0.5..0.5));
            spawn_fx(&mut commands, &fx.ball, &fx.smoke, at, Fx { age: 0.0, life: 0.9, size: 0.45, peak: 0.25, drift });
        }
    }
}

pub(crate) fn explode(
    mut commands: Commands,
    mut blasts: ResMut<Blasts>,
    mut stats: ResMut<BlastStats>,
    mut city: ResMut<City>,
    mut grapple: ResMut<Grapple>,
    mut grapple2: ResMut<crate::web2::Grapple2>,
    (mut impacts, mut car_hits, mut knocked, mut shake, mut juice): (ResMut<Impacts>, ResMut<CarHits>, ResMut<KnockCount>, ResMut<Shake>, ResMut<crate::juice::Juice>),
    (cars, fx, debris_assets): (Res<CarColliders>, Res<FxAssets>, Res<DebrisAssets>),
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut booms: MessageWriter<Boom>,
    mut rubble: Local<HashMap<[u8; 3], Handle<StandardMaterial>>>,
    player: Single<(&mut Player, &Transform, &Injuries)>,
    mut peds: Query<(&mut Pedestrian, &Transform), Without<Player>>,
    mut pieces: Query<(&mut Debris, &Transform), (Without<Player>, Without<Pedestrian>)>,
    camera: Single<&Transform, (With<Camera3d>, Without<Player>, Without<Pedestrian>, Without<Debris>)>,
) {
    if blasts.0.is_empty() {
        return;
    }
    let mut rng = rand::rng();
    let (mut p, ptf, inj) = player.into_inner();
    let mut material = |c: Vec3, materials: &mut Assets<StandardMaterial>| {
        let key = (c.clamp(Vec3::ZERO, Vec3::ONE) * 255.0).as_uvec3().to_array().map(|v| v as u8);
        rubble.entry(key).or_insert_with(|| materials.add(Color::linear_rgb(c.x, c.y, c.z))).clone()
    };
    for at in blasts.0.drain(..) {
        stats.blasts += 1;
        // How hard something `d` metres away gets hit, 0..1.
        let falloff = |d: f32| (1.0 - d / BLAST_RADIUS).max(0.0);
        let away = |p: Vec3| (p - at).normalize_or(Vec3::Y);

        // Fireball and smoke.
        spawn_fx(&mut commands, &fx.ball, &fx.fire, at, Fx { age: 0.0, life: 0.5, size: 6.4, peak: 0.25, drift: Vec3::ZERO });
        for _ in 0..12 {
            let off = Vec3::new(rng.random_range(-3.0..3.0), rng.random_range(-1.0..3.0), rng.random_range(-3.0..3.0));
            let drift = off * 0.6 + Vec3::Y * rng.random_range(1.0..3.0);
            let mat = if rng.random_bool(0.5) { &fx.smoke } else { &fx.dark_smoke };
            let size = rng.random_range(2.4..4.8);
            spawn_fx(&mut commands, &fx.ball, mat, at + off, Fx { age: 0.0, life: rng.random_range(1.2..2.2), size, peak: 0.2, drift });
        }
        sound::play(&mut commands, Sfx::Explosion, Some(at), 1.0);
        let cam_d = camera.translation.distance(at);
        shake.0 = shake.0.max((1.0 - cam_d / 160.0).clamp(0.0, 1.0));
        juice.flash = juice.flash.max((1.0 - cam_d / 45.0).clamp(0.0, 1.0));

        // Buildings.
        let damage = city.blast(at, CARVE_RADIUS);
        booms.write(Boom { at, radius: CARVE_RADIUS, live: true });
        crate::ground::dig(at, CARVE_RADIUS);
        if let Some(c) = damage.material {
            let m = material(c, &mut materials);
            debris::burst(&mut commands, &debris_assets, Some(m), at, Vec3::ZERO, 24, 14.0, &mut rng);
        }
        stats.fallen += damage.fallen.len();
        if !damage.fallen.is_empty() {
            let loud = 0.4 + (damage.fallen.len() as f32 / 200.0).min(0.6);
            sound::play(&mut commands, Sfx::Crumble, Some(at), loud);
        }
        // The pieces that fell: real rubble, pushed the same way in every game.
        let mut seeded = crate::rubble::blast_rng(at);
        for (centre, size, color) in damage.fallen {
            let m = material(color, &mut materials);
            crate::rubble::spawn_rubble(&mut commands, fx.cube.clone(), m, centre, size, at, &mut seeded);
        }

        // A hook in something that's gone comes loose. (A hook in a person or a car comes
        // loose when they're destroyed: tow.rs.)
        loosen(&mut grapple, &city);
        loosen(&mut grapple2.0, &city);

        // You.
        let d = ptf.translation.distance(at);
        if !inj.is_dead() && falloff(d) > 0.0 {
            let f = falloff(d);
            p.vel += away(ptf.translation) * BLAST_PUSH * f + Vec3::Y * BLAST_PUSH * 0.35 * f;
            p.grounded = false;
            impacts.record(BLAST_HIT * f, Surface::Wall);
        }

        // People.
        for (mut ped, tf) in &mut peds {
            let f = falloff(tf.translation.distance(at));
            if f > 0.0 {
                let vel = away(tf.translation) * BLAST_PUSH * 1.2 * f + Vec3::Y * (6.0 + 10.0 * f);
                if ped.knock(vel, BLAST_HIT * f) {
                    knocked.0 += 1;
                }
            }
        }

        // Cars.
        for car in &cars.0 {
            let inv = car.rot.inverse();
            let local = inv * (at - car.center);
            let d = local.clamp(-car.half, car.half).distance(local);
            let f = falloff(d);
            if f > 0.0 {
                car_hits.0.push((car.entity, BLAST_HIT * f, away(car.center) * BLAST_PUSH * f));
            }
        }

        // Loose debris.
        for (mut piece, tf) in &mut pieces {
            let f = falloff(tf.translation.distance(at));
            if f > 0.0 {
                piece.kick(away(tf.translation) * BLAST_PUSH * f + Vec3::Y * 5.0 * f);
            }
        }
    }
}

fn animate_fx(mut commands: Commands, time: Res<Time>, mut shake: ResMut<Shake>, mut fx: Query<(Entity, &mut Fx, &mut Transform)>) {
    let dt = time.delta_secs();
    shake.0 = (shake.0 - dt * 2.0).max(0.0);
    for (e, mut f, mut tf) in &mut fx {
        f.age += dt;
        let u = f.age / f.life;
        if u >= 1.0 {
            commands.entity(e).despawn();
            continue;
        }
        let k = if u < f.peak { (u / f.peak).sqrt() } else { 1.0 - ((u - f.peak) / (1.0 - f.peak)).powi(2) };
        tf.scale = Vec3::splat(f.size * k);
        tf.translation += f.drift * dt;
    }
}

/// With GRAPPLE_AUTOPILOT=<dir> GRAPPLE_AUTOPILOT_TEST=bazooka: stand across the street
/// from a building, fire rockets into it, then blast all the way round its base so it
/// comes down. Logs what happened and saves screenshots.
#[allow(clippy::too_many_arguments)]
fn debug_bazooka(
    mut commands: Commands,
    time: Res<Time>,
    city: Res<City>,
    fx: Res<FxAssets>,
    stats: Res<BlastStats>,
    mut rig: ResMut<CamRig>,
    mut launcher: ResMut<Launcher>,
    mut outbox: ResMut<Outbox>,
    mut blasts: ResMut<Blasts>,
    mut player: Single<(&mut Player, &mut Transform)>,
    mut target: Local<Option<(Vec3, Vec3)>>,
    mut stage: Local<u32>,
    mut exit: MessageWriter<AppExit>,
) {
    let Ok(dir) = std::env::var("GRAPPLE_AUTOPILOT") else {
        return;
    };
    if std::env::var("GRAPPLE_AUTOPILOT_TEST").as_deref() != Ok("bazooka") {
        return;
    }
    let shot = |commands: &mut Commands, name: &str| {
        commands
            .spawn(bevy::render::view::screenshot::Screenshot::primary_window())
            .observe(bevy::render::view::screenshot::save_to_disk(format!("{dir}/shot_{name}.png")));
    };
    let t = time.elapsed_secs();
    let (ref mut p, ref mut tf) = *player;
    match *stage {
        0 if t > 1.0 => {
            // A mid-height building with its +x face on a street, near the middle.
            let lot_edge = |min: Vec3, max: Vec3| {
                crate::streets::lot_min(crate::streets::block_at((min + max) * 0.5)).x + crate::streets::LOT - max.x
            };
            *target = city
                .boxes
                .iter()
                .filter(|(min, max)| min.y == 0.0 && (25.0..60.0).contains(&max.y) && lot_edge(*min, *max).abs() < 0.01)
                .min_by(|a, b| a.0.length().total_cmp(&b.0.length()))
                .copied();
            let Some((min, max)) = *target else {
                info!("bazooka test: no suitable building");
                *stage = 9;
                return;
            };
            info!("bazooka test: target {min} .. {max}, {} boxes in the city", city.boxes.len());
            // In the middle of the street, a way down it, looking back at the building.
            tf.translation = Vec3::new(max.x + 22.0, 1.2, max.z + 6.0);
            p.vel = Vec3::ZERO;
            let look = Vec3::new(max.x, 0.0, (min.z + max.z) * 0.5) - tf.translation;
            rig.yaw = (-look.x).atan2(-look.z);
            rig.pitch = 0.45;
            *stage = 1;
        }
        1 if t > 2.0 => {
            shot(&mut commands, "before");
            *stage = 2;
        }
        2..=4 if t > 1.5 + *stage as f32 => {
            let (min, max) = target.unwrap();
            let k = *stage as f32 - 1.0;
            let aim = Vec3::new(max.x, 4.0 + k * 3.0, min.z + (max.z - min.z) * (0.25 * k));
            let from = tf.translation + Vec3::Y * 0.9 + (aim - tf.translation).normalize() * 1.2;
            launch(&mut commands, &fx, &mut launcher, &mut outbox, from, (aim - from).normalize());
            *stage += 1;
        }
        5 if t > 7.0 => {
            info!("bazooka test: {} blasts, {} boxes in the city", stats.blasts, city.boxes.len());
            shot(&mut commands, "bazooka");
            *stage = 11;
        }
        // A beat later, so the screenshot shows the holes and not the collapse.
        11 if t > 7.5 => {
            // Take out the whole ground floor.
            let (min, max) = target.unwrap();
            let mut s = 0.0;
            while s <= 1.0 {
                for p in [
                    Vec3::new(min.x + (max.x - min.x) * s, 2.5, min.z),
                    Vec3::new(min.x + (max.x - min.x) * s, 2.5, max.z),
                    Vec3::new(min.x, 2.5, min.z + (max.z - min.z) * s),
                    Vec3::new(max.x, 2.5, min.z + (max.z - min.z) * s),
                ] {
                    blasts.0.push(p);
                }
                s += 0.1;
            }
            *stage = 6;
        }
        6 if t > 8.0 => {
            info!("bazooka test: after the ground floor went, {} pieces fell, {} boxes", stats.fallen, city.boxes.len());
            shot(&mut commands, "collapse");
            *stage = 7;
        }
        7 if t > 11.0 => {
            shot(&mut commands, "rubble");
            *stage = 8;
        }
        // GRAPPLE_AUTOPILOT_LINGER=<seconds> stays open longer, to show the damage to a
        // game that joins late (see net.rs, test "net_late").
        8 if t > 12.0 + std::env::var("GRAPPLE_AUTOPILOT_LINGER").ok().and_then(|s| s.parse::<f32>().ok()).unwrap_or(0.0) => {
            info!("bazooka test: damage log {} blasts, digest {:016x}", city.damage.len(), city.damage.digest());
            exit.write(AppExit::Success);
            *stage = 10;
        }
        9 => {
            exit.write(AppExit::Success);
            *stage = 10;
        }
        _ => {}
    }
}

/// Applies damage other players' games have and ours doesn't (see net.rs): quietly, with
/// no explosion, as it happened a while ago. A few a frame.
fn replay_damage(
    mut city: ResMut<City>,
    mut inbox: ResMut<DamageInbox>,
    mut grapple: ResMut<Grapple>,
    mut grapple2: ResMut<crate::web2::Grapple2>,
    mut booms: MessageWriter<Boom>,
) {
    if inbox.0.is_empty() {
        return;
    }
    let mut done = 0;
    let mut applied = false;
    while done < REPLAY_PER_FRAME {
        let Some((at, radius)) = inbox.0.pop() else {
            break;
        };
        if city.damage.contains(at, radius) {
            continue;
        }
        city.blast(at, radius);
        crate::ground::dig(at, radius);
        booms.write(Boom { at, radius, live: false });
        applied = true;
        done += 1;
    }
    if applied {
        loosen(&mut grapple, &city);
        loosen(&mut grapple2.0, &city);
    }
}

/// Lets go of a hook that was in a piece of building that's no longer there.
pub(crate) fn loosen(grapple: &mut Grapple, city: &City) {
    let hooked = match *grapple {
        Grapple::Attached { anchor, body: None, .. } => Some(anchor),
        Grapple::Flying { target, body: None, .. } => Some(target),
        _ => None,
    };
    if hooked.is_some_and(|h| !city.solid_near(h, 0.3)) {
        *grapple = Grapple::Idle;
    }
}
