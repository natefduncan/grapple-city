//! The weapon wheel, and every weapon on it besides the bazooka (that's weapons.rs).
//!
//! Hold Tab, move the mouse towards a weapon and let go of Tab to pick it. On a
//! controller, click R3, push the right stick towards a weapon and let the stick go.
//! 1-7 pick a weapon straight away, and the mouse wheel steps through them. F, the middle
//! mouse button or R1 uses whatever you're holding:
//!
//! - **Bazooka:** rockets (weapons.rs).
//! - **Grenades:** thrown in an arc. They bounce off walls and the street and go off
//!   after a couple of seconds, as big a blast as a rocket's.
//! - **Pistol:** one accurate shot each press.
//! - **Shotgun:** a spray of pellets: brutal up close, weak further off.
//! - **Machine gun:** hold to keep firing; not very accurate.
//! - **Sniper rifle:** slow to fire, but goes a long way dead straight, and splatters a
//!   person or wrecks a car in one shot.
//! - **Lightsaber:** swings at whatever's within reach. People come apart, cars are cut
//!   open, walls and trees lose a slice. It knocks police rockets that come close back
//!   the way they came.
//!
//! Bullets knock people down (three hits and they come apart), dent and wreck cars,
//! take out the police, and cost other players limbs. Every shot is shared
//! (`NetEvent::Shot`): each game draws it and works out what it hit among its own people,
//! cars and player, the same way every game applies a rocket's blast.

use std::{collections::HashMap, f32::consts::TAU};

use bevy::{
    ecs::system::SystemParam,
    input::mouse::{AccumulatedMouseMotion, AccumulatedMouseScroll},
    prelude::*,
};
use rand::{rngs::StdRng, Rng, SeedableRng};

use crate::{
    city::{ray_aabb, raycast, City},
    debris::{self, DebrisAssets},
    injury::{Impacts, Injuries, Surface},
    net::{NetEvent, Outbox, RemotePlayer},
    pedestrians::{KnockCount, Pedestrian},
    police::Cop,
    sound::{self, Sfx},
    streets::ground_height,
    traffic::{CarColliders, CarHits},
    weapons::{self, Blasts, Boom, Fx, FxAssets, Hunter, Launcher, Rocket, Shake},
    Grapple, MouseLook, Player, GRAVITY, PLAYER_RADIUS,
};

/// How long a lightsaber swing takes (s).
const SWING_TIME: f32 = 0.28;
/// How far the lightsaber reaches from your chest (m).
const SABER_REACH: f32 = 3.2;
/// Only things this far round from where you're looking get hit (cosine of the angle).
const SABER_CONE: f32 = 0.25;
/// How much building a lightsaber cut takes away (m).
const CUT_RADIUS: f32 = 1.0;
/// Police rockets this close to you are batted away while you hold the lightsaber.
const DEFLECT_RANGE: f32 = 4.5;
const GRENADE_THROW: f32 = 24.0;
const GRENADE_FUSE: f32 = 2.2;
const GRENADE_RADIUS: f32 = 0.15;
/// A grenade's own (gentler) gravity, so throws carry a fair way.
const GRENADE_GRAVITY: f32 = GRAVITY * 0.7;
/// Size of the wheel on screen (px).
const WHEEL_SIZE: f32 = 380.0;
const SLOT_RADIUS: f32 = 135.0;
const SLOT_SIZE: Vec2 = Vec2::new(120.0, 36.0);

pub struct ArsenalPlugin;

impl Plugin for ArsenalPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Armory>()
            .init_resource::<Wheel>()
            .init_resource::<ShotInbox>()
            .init_resource::<Cuts>()
            .add_systems(Startup, (setup_arsenal, build_wheel))
            .add_systems(Update, wheel_input.before(crate::camera_look))
            .add_systems(Update, (fire, deflect).chain().after(crate::grapple_input).before(crate::simulate))
            .add_systems(
                Update,
                (remote_shots.after(weapons::incoming).before(weapons::fly_rockets), fly_grenades.after(remote_shots).before(weapons::explode)),
            )
            .add_systems(Update, apply_cuts.after(weapons::explode).before(crate::city::refresh_lots))
            .add_systems(Update, (hold, show_wheel).after(crate::update_visuals))
            .add_systems(Update, fade_tracers)
            .add_systems(Update, debug_arsenal.after(crate::grapple_input).before(fire));
    }
}

// ---------- the weapons ----------

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Weapon {
    #[default]
    Bazooka,
    Grenade,
    Pistol,
    Shotgun,
    MachineGun,
    Sniper,
    Lightsaber,
}

/// How a gun's bullets behave.
struct Ballistics {
    /// Bullets a shot, spread up to `spread` radians from where you aim.
    pellets: u32,
    spread: f32,
    range: f32,
    /// How hard a hit is, as a crash speed (m/s): on people (see pedestrians.rs), cars
    /// (traffic.rs) and players (injury.rs).
    person: f32,
    car: f32,
    player: f32,
    /// How hard it shoves what it hits (m/s).
    push: f32,
    /// Hits get weaker with distance (the shotgun).
    falls_off: bool,
    tracer_width: f32,
    tracer_life: f32,
}

impl Weapon {
    pub const ALL: [Weapon; 7] = [
        Weapon::Bazooka,
        Weapon::Grenade,
        Weapon::Pistol,
        Weapon::Shotgun,
        Weapon::MachineGun,
        Weapon::Sniper,
        Weapon::Lightsaber,
    ];

    pub fn from_u8(n: u8) -> Option<Weapon> {
        Self::ALL.get(n as usize).copied()
    }

    pub fn name(self) -> &'static str {
        match self {
            Weapon::Bazooka => "Bazooka",
            Weapon::Grenade => "Grenades",
            Weapon::Pistol => "Pistol",
            Weapon::Shotgun => "Shotgun",
            Weapon::MachineGun => "Machine gun",
            Weapon::Sniper => "Sniper rifle",
            Weapon::Lightsaber => "Lightsaber",
        }
    }

    fn blurb(self) -> &'static str {
        match self {
            Weapon::Bazooka => "Rockets. Blows holes in buildings.",
            Weapon::Grenade => "Throw, bounce, boom.",
            Weapon::Pistol => "One shot a press.",
            Weapon::Shotgun => "Brutal up close.",
            Weapon::MachineGun => "Hold to fire.",
            Weapon::Sniper => "One shot, one splat.",
            Weapon::Lightsaber => "Cuts anything. Bats rockets back.",
        }
    }

    /// Seconds between uses. (The bazooka keeps its own, in weapons.rs.)
    fn cooldown(self) -> f32 {
        match self {
            Weapon::Bazooka => 0.0,
            Weapon::Grenade => 0.9,
            Weapon::Pistol => 0.2,
            Weapon::Shotgun => 0.85,
            Weapon::MachineGun => 0.075,
            Weapon::Sniper => 1.3,
            Weapon::Lightsaber => 0.35,
        }
    }

    /// Hold the trigger to keep firing.
    fn automatic(self) -> bool {
        self == Weapon::MachineGun
    }

    /// Infamy for each use (see police.rs); hurting people adds more on top.
    fn crime(self) -> f32 {
        match self {
            Weapon::Bazooka => crate::police::CRIME_ROCKET,
            Weapon::Grenade => 0.15,
            Weapon::MachineGun => 0.015,
            Weapon::Lightsaber => 0.0,
            _ => 0.05,
        }
    }

    /// How much a shot kicks the camera.
    fn recoil(self) -> f32 {
        match self {
            Weapon::Shotgun => 0.05,
            Weapon::Sniper => 0.06,
            Weapon::MachineGun => 0.008,
            Weapon::Pistol => 0.02,
            _ => 0.0,
        }
    }

    fn ballistics(self) -> Option<Ballistics> {
        let base = Ballistics {
            pellets: 1,
            spread: 0.006,
            range: 250.0,
            person: 20.0,
            car: 30.0,
            player: 31.0,
            push: 6.0,
            falls_off: false,
            tracer_width: 0.04,
            tracer_life: 0.06,
        };
        match self {
            Weapon::Pistol => Some(base),
            Weapon::Shotgun => Some(Ballistics {
                pellets: 9,
                spread: 0.07,
                range: 60.0,
                person: 13.0,
                car: 34.0,
                push: 7.0,
                falls_off: true,
                tracer_width: 0.025,
                ..base
            }),
            Weapon::MachineGun => Some(Ballistics { spread: 0.025, range: 200.0, person: 16.0, car: 26.0, push: 5.0, ..base }),
            Weapon::Sniper => Some(Ballistics {
                spread: 0.0,
                range: 1200.0,
                person: 60.0,
                car: 60.0,
                player: 60.0,
                push: 25.0,
                tracer_width: 0.07,
                tracer_life: 0.35,
                ..base
            }),
            _ => None,
        }
    }

    fn sound(self) -> Option<(Sfx, f32)> {
        match self {
            Weapon::Pistol => Some((Sfx::Pistol, 0.6)),
            Weapon::Shotgun => Some((Sfx::Shotgun, 0.8)),
            Weapon::MachineGun => Some((Sfx::MachineGun, 0.45)),
            Weapon::Sniper => Some((Sfx::Sniper, 0.9)),
            Weapon::Lightsaber => Some((Sfx::SaberSwing, 0.6)),
            Weapon::Grenade => Some((Sfx::GrappleFire, 0.4)),
            Weapon::Bazooka => None,
        }
    }
}

/// What the local player is holding.
#[derive(Resource, Default)]
pub struct Armory {
    pub weapon: Weapon,
    cooldown: f32,
    /// Seconds left of a lightsaber swing, and which way it goes (1 right to left, -1 back).
    swing: f32,
    side: f32,
    /// The lightsaber's hum, while it's out.
    hum: Option<Entity>,
    /// The autopilot test holds the trigger.
    auto_trigger: bool,
}

impl Armory {
    fn pick(&mut self, w: Weapon) {
        if w != self.weapon {
            self.weapon = w;
            self.cooldown = self.cooldown.max(0.2);
        }
    }
}

/// Shots fired in other games: (who, weapon, seed, from, direction or velocity).
#[derive(Resource, Default)]
pub struct ShotInbox(pub Vec<(u64, u8, u32, Vec3, Vec3)>);

/// Lightsaber cuts into buildings to make this frame.
#[derive(Resource, Default)]
struct Cuts(Vec<Vec3>);

#[derive(Component)]
pub(crate) struct Grenade {
    vel: Vec3,
    fuse: f32,
    /// Who threw it: None for us, otherwise a remote player's id.
    pub owner: Option<u64>,
    pub id: u32,
}

#[derive(Component)]
struct Tracer {
    age: f32,
    life: f32,
    width: f32,
}

/// The weapon in your hand, and its parts.
#[derive(Component)]
struct Held;

#[derive(Component)]
struct GunPart;

#[derive(Component)]
struct BladePart;

#[derive(Resource)]
struct ArmsAssets {
    cube: Handle<Mesh>,
    ball: Handle<Mesh>,
    tracer: Handle<StandardMaterial>,
    sniper_tracer: Handle<StandardMaterial>,
    gun: Handle<StandardMaterial>,
    olive: Handle<StandardMaterial>,
    grenade: Handle<StandardMaterial>,
    blade: Handle<StandardMaterial>,
    spark: Handle<StandardMaterial>,
    blood: Handle<StandardMaterial>,
}

fn setup_arsenal(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let unlit = |c: Color| StandardMaterial { base_color: c, unlit: true, ..default() };
    let assets = ArmsAssets {
        cube: meshes.add(Cuboid::from_length(1.0)),
        ball: meshes.add(Sphere::new(1.0).mesh().ico(1).unwrap()),
        tracer: materials.add(unlit(Color::srgb(1.0, 0.85, 0.45))),
        sniper_tracer: materials.add(unlit(Color::srgb(0.95, 0.97, 1.0))),
        gun: materials.add(Color::srgb(0.12, 0.12, 0.13)),
        olive: materials.add(Color::srgb(0.25, 0.30, 0.18)),
        grenade: materials.add(Color::srgb(0.22, 0.28, 0.16)),
        blade: materials.add(unlit(Color::srgb(0.55, 0.95, 1.0))),
        spark: materials.add(unlit(Color::srgb(1.0, 0.9, 0.5))),
        blood: materials.add(unlit(Color::srgb(0.6, 0.05, 0.05))),
    };
    let blade_mesh = meshes.add(Cylinder::new(0.04, 1.0));
    commands
        .spawn((Held, Transform::default(), Visibility::Hidden))
        .with_children(|h| {
            h.spawn((GunPart, Mesh3d(assets.cube.clone()), MeshMaterial3d(assets.gun.clone()), Transform::default()));
            // The cylinder is upright; lay it along the held direction (-Z).
            h.spawn((
                BladePart,
                Mesh3d(blade_mesh),
                MeshMaterial3d(assets.blade.clone()),
                Transform::from_xyz(0.0, 0.0, -0.8)
                    .with_rotation(Quat::from_rotation_x(std::f32::consts::FRAC_PI_2))
                    .with_scale(Vec3::new(1.0, 1.3, 1.0)),
                Visibility::Hidden,
            ));
        });
    commands.insert_resource(assets);
}

// ---------- firing ----------

/// Everything a shot can hit, and the means to hurt it.
#[derive(SystemParam)]
#[allow(clippy::type_complexity)]
pub(crate) struct Targets<'w, 's> {
    city: Res<'w, City>,
    cars: Res<'w, CarColliders>,
    riding: Res<'w, crate::vehicles::Riding>,
    car_hits: ResMut<'w, CarHits>,
    knocked: ResMut<'w, KnockCount>,
    struck: ResMut<'w, crate::police::Struck>,
    impacts: ResMut<'w, Impacts>,
    cuts: ResMut<'w, Cuts>,
    peds: Query<'w, 's, (Entity, &'static mut Pedestrian, &'static Transform), Without<Player>>,
    cops: Query<'w, 's, &'static Transform, (With<Cop>, Without<Player>, Without<Pedestrian>)>,
    remotes: Query<'w, 's, &'static Transform, (With<RemotePlayer>, Without<Player>, Without<Pedestrian>, Without<Cop>)>,
    player: Single<'w, 's, (&'static mut Player, &'static Transform, &'static Injuries)>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Target {
    Nothing,
    Wall,
    Ground,
    Person(Entity),
    Car(Entity),
    Cop(Vec3),
    /// Another player: they work out their own injuries.
    Them,
    /// Us, shot by someone else.
    Me,
}

impl Target {
    fn is_flesh(self) -> bool {
        matches!(self, Target::Person(_) | Target::Cop(_) | Target::Them | Target::Me)
    }
}


impl Targets<'_, '_> {
    /// The first thing along a ray, and how far away it is. `owner` is whoever fired it:
    /// None for us.
    fn trace(&self, from: Vec3, dir: Vec3, range: f32, owner: Option<u64>) -> (f32, Target) {
        let mut best = (range, Target::Nothing);
        let take = |best: &mut (f32, Target), t: f32, what: Target| {
            if t < best.0 {
                *best = (t, what);
            }
        };
        // Something round, `r` across, centred on `p`.
        let sphere = |best: &mut (f32, Target), p: Vec3, r: f32, what: Target| {
            let (t, d) = weapons::segment_closest(from, dir, best.0, p);
            if d < r {
                take(best, t, what);
            }
        };
        if let Some(t) = raycast(&self.city, from, dir, range) {
            take(&mut best, t, Target::Wall);
        }
        if dir.y < -1e-3 {
            // The street isn't quite flat (craters), so look twice.
            let t = (from.y - ground_height(from)) / -dir.y;
            let t = (from.y - ground_height(from + dir * t)) / -dir.y;
            if t >= 0.0 {
                take(&mut best, t, Target::Ground);
            }
        }
        for car in &self.cars.0 {
            if owner.is_none() && self.riding.entity() == Some(car.entity) {
                continue;
            }
            let inv = car.rot.inverse();
            if let Some(t) = ray_aabb(inv * (from - car.center), inv * dir, -car.half, car.half) {
                take(&mut best, t, Target::Car(car.entity));
            }
        }
        for (e, _, tf) in &self.peds {
            sphere(&mut best, tf.translation, 0.5, Target::Person(e));
        }
        if owner.is_none() {
            for tf in &self.cops {
                let c = tf.translation + Vec3::Y * 0.9;
                sphere(&mut best, c, 0.55, Target::Cop(c));
            }
            for tf in &self.remotes {
                sphere(&mut best, tf.translation, PLAYER_RADIUS, Target::Them);
            }
        } else {
            let (_, ptf, inj) = &*self.player;
            if !inj.is_dead() {
                sphere(&mut best, ptf.translation, PLAYER_RADIUS, Target::Me);
            }
        }
        best
    }

    /// Hits `target` going along `dir`: `hit` is the crash speed it takes for people, `car`
    /// for cars and `player` for us; `push` how hard it shoves them.
    #[allow(clippy::too_many_arguments)]
    fn strike(&mut self, target: Target, dir: Vec3, hit: f32, car: f32, player: f32, push: f32, owner: Option<u64>) {
        match target {
            Target::Person(e) => {
                if let Ok((_, mut ped, _)) = self.peds.get_mut(e) {
                    let vel = dir * push + Vec3::Y * (2.0 + push * 0.3);
                    if ped.knock(vel, hit) && owner.is_none() {
                        self.knocked.0 += 1;
                    }
                }
            }
            Target::Car(e) => self.car_hits.0.push((e, car, dir * push * 2.0)),
            Target::Cop(c) => self.struck.0.push((c, dir * push * 1.5 + Vec3::Y * 5.0)),
            Target::Me => {
                let (p, _, inj) = &mut *self.player;
                if !inj.is_dead() {
                    self.impacts.record(player, Surface::Wall);
                    p.vel += dir * push * 0.4;
                }
            }
            Target::Nothing | Target::Wall | Target::Ground | Target::Them => {}
        }
    }
}

/// A gun goes off: works out what each bullet hits, hurts it, and draws the tracers.
/// Every game runs this for every shot, so the spread comes from `seed`.
#[allow(clippy::too_many_arguments)]
fn resolve_gun(
    commands: &mut Commands,
    fx: &FxAssets,
    arms: &ArmsAssets,
    t: &mut Targets,
    w: Weapon,
    seed: u32,
    from: Vec3,
    dir: Vec3,
    owner: Option<u64>,
) {
    let Some(b) = w.ballistics() else {
        return;
    };
    let mut rng = StdRng::seed_from_u64(seed as u64);
    let (u, v) = dir.any_orthonormal_pair();
    for _ in 0..b.pellets {
        let (a, r) = (rng.random_range(0.0..TAU), b.spread * rng.random::<f32>().sqrt());
        let d = (dir + (u * a.cos() + v * a.sin()) * r).normalize();
        let (dist, target) = t.trace(from, d, b.range, owner);
        let k = if b.falls_off { (1.0 - dist / b.range).clamp(0.3, 1.0) } else { 1.0 };
        t.strike(target, d, b.person * k, b.car * k, b.player, b.push * k, owner);
        let end = from + d * dist;
        let mat = if w == Weapon::Sniper { &arms.sniper_tracer } else { &arms.tracer };
        spawn_tracer(commands, arms, mat, from, end, b.tracer_width, b.tracer_life);
        if target != Target::Nothing {
            let (mat, size) = if target.is_flesh() { (&arms.blood, 0.35) } else { (&fx.smoke, 0.4) };
            let drift = -d * 1.5 + Vec3::Y * 0.5;
            weapons::spawn_fx(commands, &arms.ball, mat, end - d * 0.1, Fx::new(0.35, size, 0.2, drift));
            if matches!(target, Target::Car(_)) {
                weapons::spawn_fx(commands, &arms.ball, &arms.spark, end - d * 0.1, Fx::new(0.12, 0.25, 0.2, Vec3::ZERO));
            }
        }
    }
    // Muzzle flash.
    weapons::spawn_fx(commands, &arms.ball, &arms.spark, from + dir * 0.3, Fx::new(0.06, 0.3, 0.3, Vec3::ZERO));
    if let Some((sfx, vol)) = w.sound() {
        sound::play(commands, sfx, owner.map(|_| from), vol);
    }
}

/// A lightsaber swing from `from` (the chest) towards `dir`: slices people, cars, police,
/// players, and buildings and trees within reach.
fn resolve_saber(commands: &mut Commands, arms: &ArmsAssets, t: &mut Targets, from: Vec3, dir: Vec3, side: f32, owner: Option<u64>) {
    let within = |p: Vec3, extra: f32| {
        let v = p - from;
        v.length() < SABER_REACH + extra && v.normalize_or_zero().dot(dir) > SABER_CONE
    };
    let mut hit_any = false;
    let people: Vec<Entity> = t.peds.iter().filter(|(_, _, tf)| within(tf.translation, 0.4)).map(|(e, _, _)| e).collect();
    for e in people {
        t.strike(Target::Person(e), dir, 45.0, 0.0, 0.0, 9.0, owner);
        hit_any = true;
    }
    let cars: Vec<Entity> = t
        .cars
        .0
        .iter()
        .filter(|car| {
            let inv = car.rot.inverse();
            let local = inv * (from - car.center);
            let near = car.rot * local.clamp(-car.half, car.half) + car.center;
            within(near, 0.0) || near.distance(from) < 1.0
        })
        .filter(|car| owner.is_some() || t.riding.entity() != Some(car.entity))
        .map(|car| car.entity)
        .collect();
    for e in cars {
        t.strike(Target::Car(e), dir, 0.0, 55.0, 0.0, 6.0, owner);
        hit_any = true;
    }
    if owner.is_none() {
        let cops: Vec<Vec3> = t.cops.iter().map(|tf| tf.translation + Vec3::Y * 0.9).filter(|&c| within(c, 0.4)).collect();
        for c in cops {
            t.strike(Target::Cop(c), dir, 0.0, 0.0, 0.0, 10.0, owner);
            hit_any = true;
        }
    } else {
        let me = t.player.1.translation;
        if within(me, PLAYER_RADIUS) {
            // Costs a limb, not your life.
            t.strike(Target::Me, dir, 0.0, 0.0, crate::injury::LIMB_SPEED + 5.0, 8.0, owner);
            hit_any = true;
        }
    }
    // Buildings: a few cuts along the arc.
    let flat = Vec3::new(dir.x, dir.y.clamp(-0.4, 0.4), dir.z).normalize_or(Vec3::NEG_Z);
    for k in -2..=2 {
        let p = from + Quat::from_rotation_y(k as f32 * 0.35) * flat * (SABER_REACH - 0.8);
        if t.city.solid_near(p, CUT_RADIUS * 0.8) {
            t.cuts.0.push(p);
            hit_any = true;
        }
    }
    // The blade's trail.
    for i in 0..9 {
        let a = side * (1.1 - i as f32 * 0.275);
        let p = from + Quat::from_rotation_y(a) * flat * 1.8;
        weapons::spawn_fx(commands, &arms.ball, &arms.blade, p, Fx::new(0.18, 0.18, 0.1, Vec3::ZERO));
    }
    let at = owner.map(|_| from);
    sound::play(commands, Sfx::SaberSwing, at, 0.6);
    if hit_any {
        sound::play(commands, Sfx::SaberHit, Some(from + dir * 2.0), 0.7);
    }
}

fn spawn_tracer(commands: &mut Commands, arms: &ArmsAssets, mat: &Handle<StandardMaterial>, from: Vec3, to: Vec3, width: f32, life: f32) {
    let span = to - from;
    let len = span.length();
    if len < 0.5 {
        return;
    }
    commands.spawn((
        Mesh3d(arms.cube.clone()),
        MeshMaterial3d(mat.clone()),
        Transform {
            translation: from + span * 0.5,
            rotation: Quat::from_rotation_arc(Vec3::Z, span / len),
            scale: Vec3::new(width, width, len),
        },
        Tracer { age: 0.0, life, width },
    ));
}

fn fade_tracers(mut commands: Commands, time: Res<Time>, mut tracers: Query<(Entity, &mut Tracer, &mut Transform)>) {
    for (e, mut tr, mut tf) in &mut tracers {
        tr.age += time.delta_secs();
        let u = tr.age / tr.life;
        if u >= 1.0 {
            commands.entity(e).try_despawn();
            continue;
        }
        let w = tr.width * (1.0 - u);
        tf.scale.x = w;
        tf.scale.y = w;
    }
}

fn spawn_grenade(commands: &mut Commands, arms: &ArmsAssets, from: Vec3, vel: Vec3, owner: Option<u64>, id: u32) {
    commands.spawn((
        Grenade { vel, fuse: GRENADE_FUSE, owner, id },
        Mesh3d(arms.ball.clone()),
        MeshMaterial3d(arms.grenade.clone()),
        Transform::from_translation(from).with_scale(Vec3::splat(GRENADE_RADIUS)),
    ));
}

/// Uses whatever you're holding (the bazooka fires in weapons.rs).
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn fire(
    mut commands: Commands,
    time: Res<Time>,
    (keys, mouse, pad, look, wheel): (
        Res<ButtonInput<KeyCode>>,
        Res<ButtonInput<MouseButton>>,
        Res<crate::pad::Pad>,
        Res<MouseLook>,
        Res<Wheel>,
    ),
    (fx, arms): (Res<FxAssets>, Res<ArmsAssets>),
    mut armory: ResMut<Armory>,
    mut launcher: ResMut<Launcher>,
    mut outbox: ResMut<Outbox>,
    mut juice: ResMut<crate::juice::Juice>,
    mut shake: ResMut<Shake>,
    mut infamy: ResMut<crate::police::Infamy>,
    camera: Single<&Transform, With<Camera3d>>,
    mut targets: Targets,
) {
    let dt = time.delta_secs();
    armory.cooldown = (armory.cooldown - dt).max(0.0);
    armory.swing = (armory.swing - dt).max(0.0);
    let w = armory.weapon;
    let held = keys.pressed(KeyCode::KeyF) || (look.captured && mouse.pressed(MouseButton::Middle)) || pad.attack_held || armory.auto_trigger;
    let pressed = keys.just_pressed(KeyCode::KeyF) || (look.captured && mouse.just_pressed(MouseButton::Middle)) || pad.attack || armory.auto_trigger;
    let want = if w.automatic() { held } else { pressed };
    let (ppos, pvel, dead, arms_left) = {
        let (p, tf, inj) = &*targets.player;
        (tf.translation, p.vel, inj.is_dead(), inj.arms())
    };
    if !want || wheel.open || w == Weapon::Bazooka || armory.cooldown > 0.0 || dead || arms_left == 0 {
        return;
    }
    armory.cooldown = w.cooldown();
    infamy.crime(w.crime());
    juice.kick += w.recoil();
    shake.0 = shake.0.max(w.recoil() * 4.0);
    let (from, dir) = weapons::aim_shot(&targets.city, &camera, ppos);
    let mut rng = rand::rng();
    match w {
        Weapon::Grenade => {
            let id = launcher.next_id();
            // A little above where you aim, so it lands about there, carried along by you.
            let vel = (dir + Vec3::Y * 0.2).normalize() * GRENADE_THROW + pvel * 0.5;
            spawn_grenade(&mut commands, &arms, from, vel, None, id);
            sound::play(&mut commands, Sfx::GrappleFire, None, 0.4);
            outbox.0.push(NetEvent::Shot { weapon: w as u8, seed: id, from, dir: vel });
        }
        Weapon::Lightsaber => {
            armory.side = if armory.side > 0.0 { -1.0 } else { 1.0 };
            armory.swing = SWING_TIME;
            let chest = ppos + Vec3::Y * 0.3;
            let fwd = camera.forward().as_vec3();
            resolve_saber(&mut commands, &arms, &mut targets, chest, fwd, armory.side, None);
            outbox.0.push(NetEvent::Shot { weapon: w as u8, seed: (armory.side > 0.0) as u32, from: chest, dir: fwd });
        }
        _ => {
            let seed = rng.random::<u32>() & 0xFF_FFFF;
            resolve_gun(&mut commands, &fx, &arms, &mut targets, w, seed, from, dir, None);
            outbox.0.push(NetEvent::Shot { weapon: w as u8, seed, from, dir });
        }
    }
}

/// Shots fired by other players.
fn remote_shots(mut commands: Commands, mut inbox: ResMut<ShotInbox>, fx: Res<FxAssets>, arms: Res<ArmsAssets>, mut targets: Targets) {
    for (peer, weapon, seed, from, dir) in inbox.0.drain(..) {
        let Some(w) = Weapon::from_u8(weapon) else {
            continue;
        };
        match w {
            Weapon::Bazooka => {}
            Weapon::Grenade => {
                spawn_grenade(&mut commands, &arms, from, dir, Some(peer), seed);
                sound::play(&mut commands, Sfx::GrappleFire, Some(from), 0.4);
            }
            Weapon::Lightsaber => {
                let side = if seed == 1 { 1.0 } else { -1.0 };
                resolve_saber(&mut commands, &arms, &mut targets, from, dir.normalize_or(Vec3::NEG_Z), side, Some(peer));
            }
            _ => resolve_gun(&mut commands, &fx, &arms, &mut targets, w, seed, from, dir.normalize_or(Vec3::NEG_Z), Some(peer)),
        }
    }
}

/// The first building face along a ray within `max`: (distance, outward normal).
fn hit_wall(city: &City, from: Vec3, dir: Vec3, max: f32) -> Option<(f32, Vec3)> {
    let (t, min, maxb) = city
        .boxes_near(from + dir * max * 0.5)
        .filter_map(|&(lo, hi)| ray_aabb(from, dir, lo, hi).filter(|&t| t <= max).map(|t| (t, lo, hi)))
        .min_by(|a, b| a.0.total_cmp(&b.0))?;
    let (c, h) = ((min + maxb) * 0.5, ((maxb - min) * 0.5).max(Vec3::splat(1e-3)));
    let d = (from + dir * t - c) / h;
    let a = d.abs();
    let n = if a.x >= a.y && a.x >= a.z {
        Vec3::X * d.x.signum()
    } else if a.y >= a.z {
        Vec3::Y * d.y.signum()
    } else {
        Vec3::Z * d.z.signum()
    };
    Some((t, n))
}

fn fly_grenades(
    mut commands: Commands,
    time: Res<Time>,
    city: Res<City>,
    mut blasts: ResMut<Blasts>,
    mut outbox: ResMut<Outbox>,
    mut grenades: Query<(Entity, &mut Grenade, &mut Transform)>,
) {
    let dt = time.delta_secs().min(0.1);
    for (e, mut g, mut tf) in &mut grenades {
        g.fuse -= dt;
        if g.fuse <= 0.0 {
            commands.entity(e).try_despawn();
            // Other players' grenades go off when their game says so (weapons::incoming).
            if g.owner.is_none() {
                blasts.0.push(tf.translation);
                outbox.0.push(NetEvent::Explode { rocket: g.id, at: tf.translation });
            }
            continue;
        }
        g.vel.y -= GRENADE_GRAVITY * dt;
        let from = tf.translation;
        let step = g.vel * dt;
        let (len, dir) = (step.length(), step.normalize_or_zero());
        let mut bounced = 0.0f32;
        if len > 1e-4 {
            if let Some((t, n)) = hit_wall(&city, from, dir, len + GRENADE_RADIUS) {
                tf.translation = from + dir * (t - GRENADE_RADIUS).max(0.0) + n * 0.02;
                bounced = -g.vel.dot(n);
                g.vel = g.vel.reflect(n) * 0.45;
            } else {
                tf.translation = from + step;
            }
        }
        let floor = ground_height(tf.translation) + GRENADE_RADIUS;
        if tf.translation.y < floor {
            tf.translation.y = floor;
            if g.vel.y < 0.0 {
                bounced = bounced.max(-g.vel.y);
                g.vel.y *= -0.4;
                g.vel.x *= 0.7;
                g.vel.z *= 0.7;
            }
        }
        if bounced > 3.0 {
            sound::play(&mut commands, Sfx::Clink, Some(tf.translation), (bounced / 15.0).min(0.7));
        }
        let spin = Quat::from_axis_angle(g.vel.cross(Vec3::Y).normalize_or(Vec3::X), -g.vel.length() * dt * 3.0);
        tf.rotation = spin * tf.rotation;
    }
}

/// With the lightsaber out, police rockets that come close are batted back.
#[allow(clippy::type_complexity)]
fn deflect(
    mut commands: Commands,
    mut armory: ResMut<Armory>,
    player: Single<(&Transform, &Injuries), With<Player>>,
    mut rockets: Query<(Entity, &mut Rocket, &mut Transform), (With<Hunter>, Without<Player>)>,
) {
    let (ptf, inj) = *player;
    if armory.weapon != Weapon::Lightsaber || inj.is_dead() || inj.arms() == 0 {
        return;
    }
    for (e, mut r, mut tf) in &mut rockets {
        let to_me = ptf.translation - tf.translation;
        if to_me.length() > DEFLECT_RANGE || r.vel.dot(to_me) <= 0.0 {
            continue;
        }
        r.vel = -r.vel + Vec3::Y * 4.0;
        tf.look_to(r.vel, Vec3::Y);
        commands.entity(e).try_remove::<Hunter>();
        armory.side = if armory.side > 0.0 { -1.0 } else { 1.0 };
        armory.swing = SWING_TIME;
        sound::play(&mut commands, Sfx::Clink, Some(tf.translation), 0.8);
        sound::play(&mut commands, Sfx::SaberHit, Some(tf.translation), 0.6);
    }
}

/// Lightsaber cuts: little holes in buildings (and trees: see foliage.rs), shared like
/// blasts are.
#[allow(clippy::too_many_arguments)]
fn apply_cuts(
    mut commands: Commands,
    mut cuts: ResMut<Cuts>,
    mut city: ResMut<City>,
    mut grapple: ResMut<Grapple>,
    mut grapple2: ResMut<crate::web2::Grapple2>,
    mut booms: MessageWriter<Boom>,
    (fx, debris_assets): (Res<FxAssets>, Res<DebrisAssets>),
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut rubble: Local<HashMap<[u8; 3], Handle<StandardMaterial>>>,
) {
    if cuts.0.is_empty() {
        return;
    }
    let mut rng = rand::rng();
    let mut material = |c: Vec3, materials: &mut Assets<StandardMaterial>| {
        let key = (c.clamp(Vec3::ZERO, Vec3::ONE) * 255.0).as_uvec3().to_array().map(|v| v as u8);
        rubble.entry(key).or_insert_with(|| materials.add(Color::linear_rgb(c.x, c.y, c.z))).clone()
    };
    for at in cuts.0.drain(..) {
        let damage = city.blast(at, CUT_RADIUS);
        booms.write(Boom { at, radius: CUT_RADIUS, live: true });
        if let Some(c) = damage.material {
            let m = material(c, &mut materials);
            debris::burst(&mut commands, &debris_assets, Some(m), at, Vec3::ZERO, 6, 5.0, &mut rng);
        }
        let mut seeded = crate::rubble::blast_rng(at);
        for (centre, size, color) in damage.fallen {
            let m = material(color, &mut materials);
            crate::rubble::spawn_rubble(&mut commands, fx.cube.clone(), m, centre, size, at, &mut seeded);
        }
    }
    weapons::loosen(&mut grapple, &city);
    weapons::loosen(&mut grapple2.0, &city);
}

/// Puts the weapon in your right hand, and swings the lightsaber.
#[allow(clippy::type_complexity, clippy::too_many_arguments)]
fn hold(
    mut commands: Commands,
    mut armory: ResMut<Armory>,
    arms: Res<ArmsAssets>,
    hand: Res<crate::RightHand>,
    player: Single<&Injuries, With<Player>>,
    camera: Single<&Transform, (With<Camera3d>, Without<Held>, Without<GunPart>, Without<BladePart>)>,
    held: Single<(Entity, &mut Transform, &mut Visibility), With<Held>>,
    mut gun: Single<(&mut Transform, &mut MeshMaterial3d<StandardMaterial>, &mut Visibility), (With<GunPart>, Without<Held>)>,
    mut blade: Single<&mut Visibility, (With<BladePart>, Without<Held>, Without<GunPart>)>,
) {
    let (held_e, mut htf, mut hvis) = held.into_inner();
    let w = armory.weapon;
    let saber_out = w == Weapon::Lightsaber && !player.is_dead() && player.arms() > 0;
    // The hum comes and goes with the blade.
    match (saber_out, armory.hum) {
        (true, None) => {
            let hum = commands.spawn((Transform::default(), Visibility::default(), ChildOf(held_e))).id();
            sound::attach_loop(&mut commands, hum, Sfx::SaberHum, 0.25);
            sound::play(&mut commands, Sfx::SaberSwing, None, 0.4);
            armory.hum = Some(hum);
        }
        (false, Some(hum)) => {
            commands.entity(hum).try_despawn();
            armory.hum = None;
        }
        _ => {}
    }
    if player.is_dead() || player.arms() == 0 {
        *hvis = Visibility::Hidden;
        return;
    }
    *hvis = Visibility::Visible;
    let fwd = camera.forward().as_vec3();
    htf.translation = hand.0;
    let flat = Vec3::new(fwd.x, 0.0, fwd.z).normalize_or(Vec3::NEG_Z);
    let point = if w == Weapon::Lightsaber {
        if armory.swing > 0.0 {
            // Sweep across in front, from one side to the other.
            let u = 1.0 - armory.swing / SWING_TIME;
            let e = u * u * (3.0 - 2.0 * u);
            let a = armory.side * (1.4 - 2.8 * e);
            (Quat::from_rotation_y(a) * flat - Vec3::Y * 0.15).normalize()
        } else {
            // Held up, ready.
            (flat * 0.45 + Vec3::Y).normalize()
        }
    } else {
        fwd
    };
    htf.look_to(point, if point.y.abs() > 0.95 { flat } else { Vec3::Y });
    // (size, offset along the aim, material)
    let (size, along, up, mat) = match w {
        Weapon::Bazooka => (Vec3::new(0.18, 0.18, 1.2), 0.1, 0.12, &arms.olive),
        Weapon::Grenade => (Vec3::splat(0.0), 0.0, 0.0, &arms.grenade),
        Weapon::Pistol => (Vec3::new(0.06, 0.12, 0.28), 0.1, 0.0, &arms.gun),
        Weapon::Shotgun => (Vec3::new(0.09, 0.12, 0.95), 0.3, 0.0, &arms.gun),
        Weapon::MachineGun => (Vec3::new(0.1, 0.18, 0.85), 0.3, 0.0, &arms.gun),
        Weapon::Sniper => (Vec3::new(0.07, 0.12, 1.35), 0.45, 0.0, &arms.gun),
        Weapon::Lightsaber => (Vec3::new(0.06, 0.06, 0.28), 0.0, 0.0, &arms.gun),
    };
    let (gtf, gmat, gvis) = &mut *gun;
    gtf.scale = size;
    gtf.translation = Vec3::new(0.0, up, -along);
    if gmat.0 != *mat {
        gmat.0 = mat.clone();
    }
    // A grenade in hand, once you have one ready.
    let show_grenade = w == Weapon::Grenade && armory.cooldown == 0.0;
    if show_grenade {
        gtf.scale = Vec3::splat(0.18);
    }
    **gvis = if size != Vec3::ZERO || show_grenade { Visibility::Inherited } else { Visibility::Hidden };
    **blade = if saber_out { Visibility::Inherited } else { Visibility::Hidden };
}

/// With GRAPPLE_AUTOPILOT=<dir> GRAPPLE_AUTOPILOT_TEST=arsenal: stand near someone, then
/// use every weapon but the bazooka on them in turn (re-aiming at the nearest person or
/// car each time), saving <dir>/shot_arsenal_<n>.png and logging what got hurt.
#[allow(clippy::too_many_arguments)]
fn debug_arsenal(
    mut commands: Commands,
    time: Res<Time>,
    mut armory: ResMut<Armory>,
    mut rig: ResMut<crate::CamRig>,
    knocked: Res<KnockCount>,
    mayhem: Res<crate::debris::Mayhem>,
    cuts: Query<(), With<Tracer>>,
    grenades: Query<(), With<Grenade>>,
    peds: Query<&Transform, (With<Pedestrian>, Without<Player>)>,
    cars: Res<CarColliders>,
    city: Res<City>,
    mut player: Single<(&mut Player, &mut Transform, &mut Injuries)>,
    mut stage: Local<u32>,
    mut exit: MessageWriter<AppExit>,
) {
    let Ok(dir) = std::env::var("GRAPPLE_AUTOPILOT") else {
        return;
    };
    if std::env::var("GRAPPLE_AUTOPILOT_TEST").as_deref() != Ok("arsenal") {
        return;
    }
    let t = time.elapsed_secs();
    let (ref mut p, ref mut tf, ref mut inj) = *player;
    // Keep us alive through our own grenades.
    inj.shield(1.0);
    armory.auto_trigger = false;
    const START: f32 = 3.0;
    const EACH: f32 = 2.5;
    let n = Weapon::ALL.len() as u32 - 1;
    if t < START {
        return;
    }
    let i = ((t - START) / EACH) as u32;
    let into = (t - START) % EACH;
    if i >= n {
        if *stage <= n {
            info!("arsenal test: done: {} knocked down, {} splatted, {} cars wrecked, {} boxes", knocked.0, mayhem.splattered, mayhem.wrecked, city.boxes.len());
            exit.write(AppExit::Success);
            *stage = n + 1;
        }
        return;
    }
    let w = Weapon::ALL[i as usize + 1];
    if *stage != i + 1 {
        *stage = i + 1;
        armory.pick(w);
        // Somewhere to aim: the nearest person, or failing that a car.
        let target = peds
            .iter()
            .map(|p| p.translation)
            // Standing up.
            .filter(|p| p.y > 0.8)
            .chain(cars.0.iter().map(|c| c.center))
            .min_by(|a, b| a.distance_squared(tf.translation).total_cmp(&b.distance_squared(tf.translation)));
        if let Some(at) = target {
            let back = if w == Weapon::Lightsaber { 2.0 } else { 9.0 };
            let flat = Vec3::new(tf.translation.x - at.x, 0.0, tf.translation.z - at.z).normalize_or(Vec3::X);
            tf.translation = at.with_y(1.2) + flat * back;
            p.vel = Vec3::ZERO;
            rig.yaw = flat.x.atan2(flat.z);
            rig.pitch = if w == Weapon::Lightsaber { -0.05 } else { -0.12 };
            info!("arsenal test: {} at {at} from {:.1} m", w.name(), at.distance(tf.translation));
        }
    }
    armory.auto_trigger = (0.5..1.0).contains(&into);
    if (1.05..1.05 + time.delta_secs()).contains(&into) {
        info!(
            "arsenal test: after {}: {} knocked down, {} splatted, {} cars wrecked, {} tracers, {} grenades",
            w.name(),
            knocked.0,
            mayhem.splattered,
            mayhem.wrecked,
            cuts.iter().count(),
            grenades.iter().count()
        );
        commands
            .spawn(bevy::render::view::screenshot::Screenshot::primary_window())
            .observe(bevy::render::view::screenshot::save_to_disk(format!("{dir}/shot_arsenal_{}.png", i + 1)));
    }
}

// ---------- the wheel ----------

/// The weapon wheel: whether it's showing, and which weapon is under the pointer.
#[derive(Resource, Default)]
pub struct Wheel {
    pub open: bool,
    /// Opened from a controller (R3), so the right stick chooses.
    by_pad: bool,
    pointer: Vec2,
    hover: Option<usize>,
}

#[derive(Component)]
struct WheelRoot;

#[derive(Component)]
struct WheelSlot(usize);

#[derive(Component)]
struct WheelCaption;

#[derive(Component)]
struct WeaponLabel;

/// Which slot is in direction `v` (screen space: x right, y down) from the middle.
fn slot_towards(v: Vec2) -> usize {
    let step = TAU / Weapon::ALL.len() as f32;
    let angle = v.x.atan2(-v.y);
    ((angle / step).round() as i32).rem_euclid(Weapon::ALL.len() as i32) as usize
}

/// Where slot `i` sits, from the middle of the wheel (px, y down). The first is at the top.
fn slot_offset(i: usize) -> Vec2 {
    let a = i as f32 * TAU / Weapon::ALL.len() as f32;
    Vec2::new(a.sin(), -a.cos()) * SLOT_RADIUS
}

#[allow(clippy::too_many_arguments)]
fn wheel_input(
    keys: Res<ButtonInput<KeyCode>>,
    motion: Res<AccumulatedMouseMotion>,
    scroll: Res<AccumulatedMouseScroll>,
    pad: Res<crate::pad::Pad>,
    menu: Res<crate::menu::Menu>,
    look: Res<MouseLook>,
    mut wheel: ResMut<Wheel>,
    mut armory: ResMut<Armory>,
    mut scrolled: Local<f32>,
) {
    let n = Weapon::ALL.len();
    if menu.open {
        wheel.open = false;
        return;
    }
    let current = Weapon::ALL.iter().position(|&w| w == armory.weapon).unwrap_or(0);
    if !wheel.open && (keys.just_pressed(KeyCode::Tab) || pad.wheel) {
        *wheel = Wheel { open: true, by_pad: pad.wheel, pointer: Vec2::ZERO, hover: None };
        return;
    }
    if wheel.open {
        let mut choose = false;
        if wheel.by_pad {
            // Right stick: up is up.
            let stick = Vec2::new(pad.look.x, -pad.look.y);
            if stick.length() > 0.5 {
                wheel.hover = Some(slot_towards(stick));
            } else if stick.length() < 0.2 && wheel.hover.is_some() {
                choose = true;
            }
            choose |= pad.wheel;
        } else {
            wheel.pointer = (wheel.pointer + motion.delta).clamp_length_max(SLOT_RADIUS);
            if wheel.pointer.length() > 30.0 {
                wheel.hover = Some(slot_towards(wheel.pointer));
            }
            choose = !keys.pressed(KeyCode::Tab);
        }
        if choose {
            if let Some(i) = wheel.hover {
                armory.pick(Weapon::ALL[i]);
            }
            wheel.open = false;
        }
    }
    // Number keys.
    let digits = [
        KeyCode::Digit1,
        KeyCode::Digit2,
        KeyCode::Digit3,
        KeyCode::Digit4,
        KeyCode::Digit5,
        KeyCode::Digit6,
        KeyCode::Digit7,
    ];
    for (i, k) in digits.iter().enumerate() {
        if keys.just_pressed(*k) {
            armory.pick(Weapon::ALL[i]);
            wheel.open = false;
        }
    }
    // The mouse wheel steps through them.
    if look.captured && !wheel.open {
        *scrolled += scroll.delta.y.clamp(-1.0, 1.0);
        if scrolled.abs() >= 1.0 {
            let step = if *scrolled > 0.0 { n - 1 } else { 1 };
            armory.pick(Weapon::ALL[(current + step) % n]);
            *scrolled = 0.0;
        }
    } else {
        *scrolled = 0.0;
    }
}

fn build_wheel(mut commands: Commands) {
    let font = |px: f32| TextFont { font_size: FontSize::Px(px), ..default() };
    commands.spawn((
        WeaponLabel,
        Text::new(""),
        font(20.0),
        Node {
            position_type: PositionType::Absolute,
            bottom: Val::Px(10.0),
            right: Val::Px(12.0),
            ..default()
        },
    ));
    commands
        .spawn((
            WheelRoot,
            Node {
                position_type: PositionType::Absolute,
                width: Val::Percent(100.0),
                height: Val::Percent(100.0),
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                ..default()
            },
            GlobalZIndex(5),
            Visibility::Hidden,
        ))
        .with_children(|root| {
            root.spawn((
                Node {
                    width: Val::Px(WHEEL_SIZE),
                    height: Val::Px(WHEEL_SIZE),
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                    border_radius: BorderRadius::MAX,
                    ..default()
                },
                BackgroundColor(Color::srgba(0.04, 0.06, 0.09, 0.6)),
            ))
            .with_children(|disc| {
                disc.spawn((
                    WheelCaption,
                    Text::new(""),
                    font(14.0),
                    Node { max_width: Val::Px(150.0), ..default() },
                ));
                for (i, w) in Weapon::ALL.iter().enumerate() {
                    let at = Vec2::splat(WHEEL_SIZE * 0.5) + slot_offset(i) - SLOT_SIZE * 0.5;
                    disc.spawn((
                        WheelSlot(i),
                        Node {
                            position_type: PositionType::Absolute,
                            left: Val::Px(at.x),
                            top: Val::Px(at.y),
                            width: Val::Px(SLOT_SIZE.x),
                            height: Val::Px(SLOT_SIZE.y),
                            justify_content: JustifyContent::Center,
                            align_items: AlignItems::Center,
                            border_radius: BorderRadius::all(Val::Px(8.0)),
                            ..default()
                        },
                        BackgroundColor(Color::NONE),
                    ))
                    .with_children(|slot| {
                        slot.spawn((Text::new(format!("{} {}", i + 1, w.name())), font(14.0)));
                    });
                }
            });
        });
}

#[allow(clippy::type_complexity)]
fn show_wheel(
    wheel: Res<Wheel>,
    armory: Res<Armory>,
    mut root: Single<&mut Visibility, With<WheelRoot>>,
    mut slots: Query<(&WheelSlot, &mut BackgroundColor)>,
    mut caption: Single<&mut Text, (With<WheelCaption>, Without<WeaponLabel>)>,
    mut label: Single<&mut Text, (With<WeaponLabel>, Without<WheelCaption>)>,
) {
    let w = armory.weapon;
    let want = format!("[{}] {}", Weapon::ALL.iter().position(|&x| x == w).unwrap_or(0) + 1, w.name());
    if label.0 != want {
        label.0 = want;
    }
    **root = if wheel.open { Visibility::Visible } else { Visibility::Hidden };
    if !wheel.open {
        return;
    }
    for (slot, mut bg) in &mut slots {
        let it = Weapon::ALL[slot.0];
        bg.0 = if wheel.hover == Some(slot.0) {
            Color::srgba(0.95, 0.75, 0.25, 0.9)
        } else if it == w {
            Color::srgba(0.3, 0.5, 0.65, 0.8)
        } else {
            Color::srgba(0.12, 0.15, 0.2, 0.8)
        };
    }
    let shown = wheel.hover.map_or(w, |i| Weapon::ALL[i]);
    let text = format!("{}\n{}", shown.name(), shown.blurb());
    if caption.0 != text {
        caption.0 = text;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wheel_slots_point_the_right_way() {
        for i in 0..Weapon::ALL.len() {
            assert_eq!(slot_towards(slot_offset(i)), i);
        }
        assert_eq!(slot_towards(Vec2::new(0.0, -1.0)), 0, "up is the first slot");
    }

    #[test]
    fn weapons_round_trip_as_numbers() {
        for w in Weapon::ALL {
            assert_eq!(Weapon::from_u8(w as u8), Some(w));
        }
        assert_eq!(Weapon::from_u8(Weapon::ALL.len() as u8), None);
    }

    #[test]
    fn sniper_wrecks_and_splatters_pistol_does_not() {
        let s = Weapon::Sniper.ballistics().unwrap();
        let p = Weapon::Pistol.ballistics().unwrap();
        assert!(s.person >= 30.0 && p.person < 30.0);
        assert!(s.player >= crate::injury::DEATH_SPEED && p.player >= crate::injury::LIMB_SPEED);
    }
}
