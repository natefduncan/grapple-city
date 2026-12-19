//! People out and about on wheels and skis: motocross riders lapping the dirt track,
//! cyclists riding round the city blocks, skiers coming down the mountain and people
//! riding the chair lift up it.
//!
//! Where each one is comes from the shared world clock (`Shared::world_age`) alone, so
//! every game in a multiplayer session sees them in the same places without sending
//! anything. Each is a `Rider`: its feet (or wheels) at the origin, facing -Z, with the
//! person a child mesh (`RiderBody`) and their bike or skis another.
//!
//! They can be shot, sliced, blown up, run over and barged into: then the person comes
//! off and tumbles away (`Faller`), or comes apart if the hit was hard enough, and a bike
//! is left where it was for anyone to take (see vehicles.rs). Press G beside a rider to
//! pull them off and take their bike. A rider who comes off is back on their route a
//! while later. Knocking one off tells the other players (a world::Gone event), so they
//! see it too.

use std::f32::consts::{PI, TAU};

use bevy::prelude::*;
use rand::{rngs::StdRng, Rng, SeedableRng};

use crate::{
    city::{face_shade, CityMaterials, CityMesh},
    debris::{self, DebrisAssets, MeshParts},
    net::{NetEvent, Outbox},
    regions::{self, line_box, terrain_height, track_point},
    streets::{ground_height, intersection, node_in_grid},
    traffic::CarColliders,
    weapons::{Blasts, BLAST_RADIUS},
    world::{GoneIn, Shared, GONE_RIDER, GONE_RIDER_TAKEN},
    Player, BLOCKS, GRAVITY, PLAYER_RADIUS, STREET,
};

/// What a rider is doing (the top byte of their id).
pub(crate) const TRACK: u8 = 0;
pub(crate) const CITY: u8 = 1;
pub(crate) const SKI: u8 = 2;
pub(crate) const LIFT: u8 = 3;

const TRACK_RIDERS: usize = 6;
const CITY_RIDERS: usize = 14;
const SKIERS: usize = 10;

/// Bike models (see vehicles.rs: `Driven::model` for a bike).
pub(crate) const MOTO: u8 = 0;
pub(crate) const BICYCLE: u8 = 1;
/// Wheel radius of each bike model: the frame sits this far up off the ground.
const WHEEL: [f32; 2] = [0.58, 0.36];

/// Someone who comes off is back on their route this long after.
const RETURN_AFTER: f32 = 45.0;
/// A hit this hard (m/s) breaks them apart rather than knocking them off.
const SPLAT_SPEED: f32 = 30.0;
/// Something moving at least this fast relative to them knocks them off.
const BUMP_SPEED: f32 = 7.0;
/// How far a cyclist rides from the middle of the street (cars keep to 3 m).
const CYCLE_LANE: f32 = STREET * 0.5 - 2.2;
/// How big a target their body makes.
pub(crate) const BODY_RADIUS: f32 = 0.5;

pub(crate) const COLORS: [Vec3; 8] = [
    Vec3::new(0.84, 0.19, 0.10),
    Vec3::new(0.12, 0.36, 0.54),
    Vec3::new(0.85, 0.67, 0.16),
    Vec3::new(0.16, 0.65, 0.44),
    Vec3::new(0.55, 0.25, 0.70),
    Vec3::new(0.95, 0.45, 0.10),
    Vec3::new(0.90, 0.90, 0.88),
    Vec3::new(0.15, 0.15, 0.17),
];
const SKIN: Vec3 = Vec3::new(0.86, 0.66, 0.50);
const PANTS: Vec3 = Vec3::new(0.14, 0.15, 0.19);
const TIRE: Vec3 = Vec3::new(0.08, 0.08, 0.08);
const STEEL: Vec3 = Vec3::new(0.47, 0.49, 0.51);
const WHITE: Vec3 = Vec3::new(0.90, 0.91, 0.87);

/// How a person sits or stands, for their mesh.
#[derive(Clone, Copy)]
enum Pose {
    Moto,
    Bicycle,
    Ski,
    Seated,
}

const POSES: [Pose; 4] = [Pose::Moto, Pose::Bicycle, Pose::Ski, Pose::Seated];

impl Pose {
    /// Where their hips sit relative to the rider's origin (the ground under them, or
    /// for the lift the cable).
    fn hips(self) -> Vec3 {
        match self {
            Pose::Moto => Vec3::new(0.0, WHEEL[0] + 0.57, 0.25),
            Pose::Bicycle => Vec3::new(0.0, WHEEL[1] + 0.65, 0.25),
            Pose::Ski => Vec3::new(0.0, 0.85, 0.0),
            Pose::Seated => Vec3::new(0.0, -3.68, 0.3),
        }
    }

    /// (neck, hands, knees, feet) relative to the hips; hands, knees and feet for the
    /// right side (x mirrored for the left).
    fn joints(self) -> (Vec3, Vec3, Vec3, Vec3) {
        match self {
            Pose::Moto => (Vec3::new(0.0, 0.55, -0.35), Vec3::new(0.45, 0.11, -0.74), Vec3::new(0.3, -0.12, -0.4), Vec3::new(0.3, -0.75, -0.12)),
            Pose::Bicycle => (Vec3::new(0.0, 0.6, -0.25), Vec3::new(0.28, 0.07, -0.75), Vec3::new(0.15, 0.05, -0.45), Vec3::new(0.15, -0.6, -0.25)),
            Pose::Ski => (Vec3::new(0.0, 0.58, -0.18), Vec3::new(0.4, 0.05, -0.4), Vec3::new(0.15, -0.38, -0.25), Vec3::new(0.15, -0.85, 0.0)),
            Pose::Seated => (Vec3::new(0.0, 0.65, 0.05), Vec3::new(0.3, 0.12, -0.25), Vec3::new(0.15, 0.06, -0.45), Vec3::new(0.15, -0.5, -0.5)),
        }
    }
}

/// Someone on a bike, skis or the lift.
#[derive(Component)]
pub(crate) struct Rider {
    pub kind: u8,
    pub index: u8,
    /// Seconds until they're back (0: they're here).
    absent: f32,
}

impl Rider {
    pub(crate) fn id(&self) -> u16 {
        (self.kind as u16) << 8 | self.index as u16
    }

    /// Their bike model, if they're on one.
    pub(crate) fn bike(&self) -> Option<u8> {
        match self.kind {
            TRACK => Some(MOTO),
            CITY => Some(BICYCLE),
            _ => None,
        }
    }

    pub(crate) fn paint(&self) -> u8 {
        (self.index as usize * 3 + self.kind as usize) as u8 % COLORS.len() as u8
    }

    fn pose(&self) -> Pose {
        match self.kind {
            TRACK => Pose::Moto,
            CITY => Pose::Bicycle,
            SKI => Pose::Ski,
            _ => Pose::Seated,
        }
    }
}

/// The person on a `Rider`.
#[derive(Component)]
struct RiderBody;

/// Everyone who can be hit this frame: (rider, where their body is, how fast they're going).
#[derive(Resource, Default)]
pub(crate) struct RiderSpots(pub Vec<(Entity, Vec3, Vec3)>);

/// Cyclists on the street, for the traffic to brake for.
#[derive(Resource, Default)]
pub(crate) struct RoadUsers(pub Vec<Vec3>);

/// A rider hit by something: who, how hard they're thrown, whether we did it, and whether
/// we're taking their bike (then no bike is left behind: see vehicles.rs).
#[derive(Clone, Copy)]
pub(crate) struct RiderHit {
    pub rider: Entity,
    pub fling: Vec3,
    pub ours: bool,
    pub stolen: bool,
}

#[derive(Resource, Default)]
pub(crate) struct RiderHits(pub Vec<RiderHit>);

/// Someone who came off, tumbling: velocity, spin and how long they've been down.
#[derive(Component)]
struct Faller {
    vel: Vec3,
    spin: Vec3,
    age: f32,
}

/// The meshes: people by pose and colour, and bikes and skis by colour.
#[derive(Resource)]
pub(crate) struct RiderAssets {
    people: Vec<[Handle<Mesh>; COLORS.len()]>,
    bikes: Vec<[Handle<Mesh>; COLORS.len()]>,
    skis: [Handle<Mesh>; COLORS.len()],
    material: Handle<StandardMaterial>,
}

pub struct RidersPlugin;

impl Plugin for RidersPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<RiderSpots>()
            .init_resource::<RoadUsers>()
            .init_resource::<RiderHits>()
            .add_systems(Startup, setup_riders.after(crate::city::setup_city))
            .add_systems(Update, move_riders.before(crate::traffic::drive_cars).before(crate::simulate))
            .add_systems(
                Update,
                (heard_gone, knock_riders, tumble)
                    .chain()
                    .after(crate::weapons::explode)
                    .after(crate::simulate)
                    .before(crate::traffic::damage_cars),
            );
    }
}

fn setup_riders(mut commands: Commands, mut meshes: ResMut<Assets<Mesh>>, mats: Res<CityMaterials>) {
    let mut make = |m: CityMesh| meshes.add(m.into_mesh());
    let people = POSES.iter().map(|&pose| COLORS.map(|c| make(person_mesh(pose, c)))).collect();
    let bikes = vec![COLORS.map(|c| make(moto_mesh(c))), COLORS.map(|c| make(bicycle_mesh(c)))];
    let skis = COLORS.map(|c| make(skis_mesh(c)));
    let assets = RiderAssets { people, bikes, skis, material: mats.plain() };

    let mut spawn = |kind: u8, index: usize| {
        let rider = Rider { kind, index: index as u8, absent: 0.0 };
        let tf = place(kind, index, 0.0);
        let e = commands.spawn((tf, Visibility::default())).id();
        dress_rider(&mut commands, &assets, e, &rider);
        commands.entity(e).insert(rider);
    };
    for i in 0..TRACK_RIDERS {
        spawn(TRACK, i);
    }
    for i in 0..CITY_RIDERS {
        spawn(CITY, i);
    }
    for i in 0..SKIERS {
        spawn(SKI, i);
    }
    for i in (0..regions::LIFT_CHAIRS).filter(|i| i % 3 != 2) {
        spawn(LIFT, i);
    }
    commands.insert_resource(assets);
}

/// Hangs the rider's person and bike (or skis) under `e`.
fn dress_rider(commands: &mut Commands, assets: &RiderAssets, e: Entity, rider: &Rider) {
    let paint = rider.paint() as usize;
    let pose = rider.pose();
    let mat = assets.material.clone();
    commands.entity(e).with_children(|c| {
        c.spawn((
            RiderBody,
            Mesh3d(assets.people[pose as usize][paint].clone()),
            MeshMaterial3d(mat.clone()),
            Transform::from_translation(pose.hips()),
        ));
        if let Some(model) = rider.bike() {
            c.spawn((Mesh3d(assets.bikes[model as usize][paint].clone()), MeshMaterial3d(mat.clone()), Transform::from_xyz(0.0, WHEEL[model as usize], 0.0)));
        } else if rider.kind == SKI {
            c.spawn((Mesh3d(assets.skis[paint].clone()), MeshMaterial3d(mat), Transform::default()));
        }
    });
}

/// Dresses `parent` as a bike of this model and paint (origin on the ground, facing -Z),
/// with someone on it if `rider`; returns the person, if any.
pub(crate) fn bike_visual(commands: &mut Commands, assets: &RiderAssets, parent: Entity, model: u8, paint: u8, rider: bool) -> Option<Entity> {
    let model = model.min(BICYCLE) as usize;
    let paint = paint as usize % COLORS.len();
    let pose = if model == MOTO as usize { Pose::Moto } else { Pose::Bicycle };
    let mat = assets.material.clone();
    let mut person = None;
    commands.entity(parent).with_children(|c| {
        c.spawn((Mesh3d(assets.bikes[model][paint].clone()), MeshMaterial3d(mat.clone()), Transform::from_xyz(0.0, WHEEL[model], 0.0)));
        if rider {
            person = Some(
                c.spawn((Mesh3d(assets.people[pose as usize][paint].clone()), MeshMaterial3d(mat), Transform::from_translation(pose.hips())))
                    .id(),
            );
        }
    });
    person
}

// ---------- where everyone is ----------

/// Where rider `index` of `kind` is at world time `t`.
fn place(kind: u8, index: usize, t: f32) -> Transform {
    let at = |t: f32| position(kind, index, t);
    let p = at(t);
    match kind {
        LIFT => Transform::from_translation(p),
        _ => {
            let dt = if kind == TRACK { 0.05 } else { 0.25 };
            let dir = (at(t + dt) - at(t - dt)).with_y(0.0).normalize_or(Vec3::NEG_Z);
            let tf = Transform::from_translation(p).looking_to(dir, Vec3::Y);
            if kind == SKI {
                // Lean into the turns.
                let side = (at(t + 0.5) - p).with_y(0.0).normalize_or(dir).cross(dir).y;
                tf.with_rotation(tf.rotation * Quat::from_rotation_z(side.clamp(-1.0, 1.0) * 0.5))
            } else {
                tf
            }
        }
    }
}

fn position(kind: u8, index: usize, t: f32) -> Vec3 {
    match kind {
        TRACK => track_position(index, t),
        CITY => city_position(index, t),
        SKI => ski_position(index, t),
        _ => regions::lift_transform(regions::lift_phase(index), t).translation,
    }
}

fn track_position(index: usize, t: f32) -> Vec3 {
    let i = index as f32;
    let angle = t * (0.13 + i * 0.006) + i * TAU / TRACK_RIDERS as f32;
    let center = track_point(angle);
    let side = (track_point(angle + 0.01) - center).normalize().perp();
    let p = center + side * (-4.0 + i * 8.0 / (TRACK_RIDERS - 1) as f32);
    let mut air: f32 = 0.0;
    for (crest, height) in [(0.2, 2.0), (1.55, 3.0), (3.0, 1.5), (4.6, 2.6), (5.1, 1.1)] {
        let after = (angle - crest).rem_euclid(TAU);
        if after < 0.26 {
            air = air.max((after / 0.26 * PI).sin() * height);
        }
    }
    Vec3::new(p.x, terrain_height(p) + air, p.y)
}

/// A cyclist's loop round a few blocks: its corners (keeping the blocks on their
/// right, in the right-hand cycle lane), speed (m/s) and where they start along it.
fn city_loop(index: usize) -> ([Vec3; 4], f32, f32) {
    let mut rng = StdRng::seed_from_u64(9100 + index as u64);
    let (w, h) = (rng.random_range(1..=3), rng.random_range(1..=3));
    let a = IVec2::new(rng.random_range(0..=BLOCKS - w), rng.random_range(0..=BLOCKS - h));
    debug_assert!(node_in_grid(a) && node_in_grid(a + IVec2::new(w, h)));
    let d = CYCLE_LANE;
    let corners = [
        intersection(a) + Vec3::new(d, 0.0, d),
        intersection(a + IVec2::new(w, 0)) + Vec3::new(-d, 0.0, d),
        intersection(a + IVec2::new(w, h)) + Vec3::new(-d, 0.0, -d),
        intersection(a + IVec2::new(0, h)) + Vec3::new(d, 0.0, -d),
    ];
    (corners, rng.random_range(5.0..7.5), rng.random_range(0.0..1000.0))
}

fn city_position(index: usize, t: f32) -> Vec3 {
    let (c, speed, start) = city_loop(index);
    let lengths = [0, 1, 2, 3].map(|i| c[i].distance(c[(i + 1) % 4]));
    let mut s = (start + t * speed).rem_euclid(lengths.iter().sum());
    for i in 0..4 {
        if s < lengths[i] {
            let p = c[i].lerp(c[(i + 1) % 4], s / lengths[i]);
            return p.with_y(ground_height(p));
        }
        s -= lengths[i];
    }
    c[0]
}

/// Down the main run, swinging from side to side; then back up to the top.
fn ski_position(index: usize, t: f32) -> Vec3 {
    let i = index as f32;
    let duration = 34.0 + (index % 4) as f32 * 4.0;
    let u = ((t + i * 7.3) / duration).fract();
    let top = regions::LIFT_TOP.y + 14.0;
    let bottom = regions::LIFT_BASE.y - 12.0;
    let z = top + (bottom - top) * u;
    let run = regions::LIFT_BASE.x + (z - regions::LIFT_BASE.y) * 0.2687 + 24.0;
    let x = run + (z * (0.04 + (index % 3) as f32 * 0.006) + i * 1.7).sin() * (8.0 + (index % 2) as f32 * 4.0);
    let p = Vec2::new(x, z);
    Vec3::new(x, terrain_height(p), z)
}

/// Where the person on a rider is (their middle).
fn body_centre(rider: &Rider, tf: &Transform) -> Vec3 {
    tf.transform_point(rider.pose().hips() + Vec3::Y * 0.3)
}

/// Moves everyone along; brings back those who came off a while ago.
fn move_riders(
    time: Res<Time>,
    shared: Res<Shared>,
    mut spots: ResMut<RiderSpots>,
    mut road: ResMut<RoadUsers>,
    mut riders: Query<(Entity, &mut Rider, &mut Transform, &mut Visibility)>,
) {
    let t = shared.world_age;
    let dt = time.delta_secs();
    spots.0.clear();
    road.0.clear();
    for (e, mut rider, mut tf, mut vis) in &mut riders {
        if rider.absent > 0.0 {
            rider.absent -= dt;
            if rider.absent > 0.0 {
                continue;
            }
            *vis = Visibility::Inherited;
        }
        // Lift riders only ride up; the chairs come down empty.
        if rider.kind == LIFT {
            let up = regions::lift_going_up(regions::lift_phase(rider.index as usize), t);
            let want = if up { Visibility::Inherited } else { Visibility::Hidden };
            if *vis != want {
                *vis = want;
            }
            if !up {
                continue;
            }
        }
        let next = place(rider.kind, rider.index as usize, t);
        let vel = (position(rider.kind, rider.index as usize, t + 0.05) - position(rider.kind, rider.index as usize, t - 0.05)) / 0.1;
        *tf = next;
        spots.0.push((e, body_centre(&rider, &tf), vel));
        if rider.kind == CITY {
            road.0.push(tf.translation);
        }
    }
}

// ---------- coming off ----------

/// Other players' riders who came off.
fn heard_gone(mut gone: ResMut<GoneIn>, riders: Query<(Entity, &Rider)>, mut hits: ResMut<RiderHits>) {
    gone.0.retain(|&(what, id, vel)| {
        if what != GONE_RIDER && what != GONE_RIDER_TAKEN {
            return true;
        }
        if let Some((e, _)) = riders.iter().find(|(_, r)| r.id() == id) {
            // (`stolen`: they took the bike, so none is left behind.)
            hits.0.push(RiderHit { rider: e, fling: vel, ours: false, stolen: what == GONE_RIDER_TAKEN });
        }
        false
    });
}

/// Blasts, traffic and the player knock riders off; so do this frame's `RiderHits`
/// (bullets, the lightsaber, someone taking their bike).
#[allow(clippy::too_many_arguments)]
fn knock_riders(
    mut commands: Commands,
    mut hits: ResMut<RiderHits>,
    spots: Res<RiderSpots>,
    blasts: Res<Blasts>,
    (cars, traffic): (Res<CarColliders>, Query<&crate::traffic::Car>),
    riding: Res<crate::vehicles::Riding>,
    player: Single<(&Player, &Transform)>,
    mut outbox: ResMut<Outbox>,
    mut knocked: ResMut<crate::pedestrians::KnockCount>,
    mut infamy: ResMut<crate::police::Infamy>,
    mut riders: Query<(&mut Rider, &Transform, &mut Visibility, &Children)>,
    bodies: Query<(&Mesh3d, &MeshMaterial3d<StandardMaterial>, &GlobalTransform), With<RiderBody>>,
    bikes: crate::vehicles::BikeMaker,
    (parts, children, debris_assets): (MeshParts, Query<&Children>, Res<DebrisAssets>),
) {
    let (p, ptf) = *player;
    let mut all: Vec<RiderHit> = hits.0.drain(..).collect();
    for &(e, centre, vel) in &spots.0 {
        let mut fling = None;
        for &at in &blasts.0 {
            let d = at.distance(centre);
            if d < BLAST_RADIUS {
                let k = 1.0 - d / BLAST_RADIUS;
                fling = Some((centre - at).normalize_or(Vec3::Y) * (12.0 + 30.0 * k) + Vec3::Y * 8.0);
            }
        }
        for car in &cars.0 {
            let rel = car.vel - vel;
            // (Traffic can't see a cyclist coming across a junction in time: it would
            // mow them down all day. Cars out of traffic, and ours, still do.)
            if traffic.get(car.entity).is_ok_and(|c| !c.lively()) {
                continue;
            }
            if car.vel.length() > 5.0 && rel.length() > BUMP_SPEED && car.push_sphere(centre, BODY_RADIUS).is_some() {
                fling = Some(car.vel * 1.1 + Vec3::Y * 5.0);
            }
        }
        let mut ours = false;
        if riding.0.is_none() && centre.distance(ptf.translation) < PLAYER_RADIUS + BODY_RADIUS && (p.vel - vel).length() > BUMP_SPEED + 3.0 {
            fling = Some(vel * 0.5 + p.vel * 0.8 + Vec3::Y * 4.0);
            ours = true;
        }
        if let Some(fling) = fling {
            all.push(RiderHit { rider: e, fling, ours, stolen: false });
        }
    }
    let mut rng = rand::rng();
    for hit in all {
        let Ok((mut rider, tf, mut vis, kids)) = riders.get_mut(hit.rider) else {
            continue;
        };
        if rider.absent > 0.0 {
            continue; // already off
        }
        rider.absent = RETURN_AFTER;
        *vis = Visibility::Hidden;
        let what = if hit.stolen { GONE_RIDER_TAKEN } else { GONE_RIDER };
        // (Hits other players caused reach us from them, or happen here too.)
        if hit.ours {
            outbox.0.push(NetEvent::Gone { what, id: rider.id(), vel: hit.fling });
            knocked.0 += 1;
            infamy.crime(crate::police::CRIME_KNOCK);
        }
        let vel = spots.0.iter().find(|s| s.0 == hit.rider).map_or(Vec3::ZERO, |s| s.2);
        info!("rider {} came off{}", rider.id(), if hit.stolen { " (bike taken)" } else { "" });
        // The bike carries on a little, riderless.
        if let (Some(model), false) = (rider.bike(), hit.stolen) {
            bikes.spawn(&mut commands, *tf, vel * 0.7, model, rider.paint());
        }
        let Some((body, (mesh, mat, at))) = kids.iter().find_map(|c| bodies.get(c).ok().map(|b| (c, b))) else {
            continue;
        };
        let at = at.compute_transform();
        let fling = hit.fling + vel * 0.6;
        if fling.length() > SPLAT_SPEED {
            // (The body is only hidden: it's back when they are.)
            debris::shatter(&mut commands, &parts, &children, body, fling, 6.0, 0.25, &mut rng);
            debris::burst(&mut commands, &debris_assets, None, at.translation, fling * 0.5, 12, 5.0, &mut rng);
            crate::sound::play(&mut commands, crate::sound::Sfx::Splat, Some(at.translation), 0.7);
        } else {
            let axis = fling.with_y(0.0).normalize_or(Vec3::X).cross(Vec3::NEG_Y);
            commands.spawn((mesh.clone(), mat.clone(), at, Faller { vel: fling, spin: axis * rng.random_range(4.0..8.0), age: 0.0 }));
            crate::sound::play(&mut commands, crate::sound::Sfx::Knock, Some(at.translation), 0.7);
        }
    }
}

/// Those who came off: fly, land, tumble to a stop, and after a while are cleared away.
/// Landing too hard breaks them apart.
fn tumble(
    mut commands: Commands,
    time: Res<Time>,
    mut fallers: Query<(Entity, &mut Faller, &mut Transform)>,
    parts: MeshParts,
    children: Query<&Children>,
    debris_assets: Res<DebrisAssets>,
) {
    let dt = time.delta_secs().min(0.05);
    let mut rng = rand::rng();
    for (e, mut f, mut tf) in &mut fallers {
        f.age += dt;
        f.vel.y -= GRAVITY * dt;
        let mut pos = tf.translation + f.vel * dt;
        let floor = ground_height(pos) + 0.25;
        if pos.y < floor {
            pos.y = floor;
            if f.vel.length() > SPLAT_SPEED || f.age > 0.05 && -f.vel.y > SPLAT_SPEED * 0.8 {
                debris::shatter(&mut commands, &parts, &children, e, f.vel.with_y(0.0) + Vec3::Y * 4.0, 6.0, 0.25, &mut rng);
                debris::burst(&mut commands, &debris_assets, None, pos, Vec3::Y * 3.0, 12, 5.0, &mut rng);
                crate::sound::play(&mut commands, crate::sound::Sfx::Splat, Some(pos), 0.7);
                commands.entity(e).despawn();
                continue;
            }
            f.vel.y = (-f.vel.y * 0.3).max(0.0);
            let flat = f.vel.with_y(0.0) * (1.0 - 4.0 * dt).max(0.0);
            f.vel = flat + Vec3::Y * f.vel.y;
            f.spin *= (1.0 - 5.0 * dt).max(0.0);
            // Come to rest lying down.
            let fwd = (tf.rotation * Vec3::NEG_Z).with_y(0.0).normalize_or(Vec3::NEG_Z);
            let lying = Transform::default().looking_to(Vec3::Y, fwd).rotation;
            tf.rotation = tf.rotation.slerp(lying, (3.0 * dt).min(1.0));
        }
        tf.rotation = (Quat::from_scaled_axis(f.spin * dt) * tf.rotation).normalize();
        tf.translation = pos;
        if f.age > 12.0 {
            commands.entity(e).despawn();
        }
    }
}

// ---------- the meshes ----------

fn tri(m: &mut CityMesh, a: Vec3, b: Vec3, c: Vec3, color: Vec3) {
    regions::triangle(m, a, b, c, color);
}

fn centred_box(m: &mut CityMesh, c: Vec3, half: Vec3, color: Vec3) {
    m.cuboid(c - half, c + half, color);
}

/// A blocky person in `color`, hips at the origin, facing -Z.
fn person_mesh(pose: Pose, color: Vec3) -> CityMesh {
    let mut m = CityMesh::default();
    let (neck, hand, knee, foot) = pose.joints();
    let helmet = match pose {
        Pose::Moto => WHITE,
        Pose::Ski => color * 0.6,
        _ => color,
    };
    // Body and head.
    line_box(&mut m, Vec3::ZERO, neck, 0.46, color);
    centred_box(&mut m, neck + Vec3::new(0.0, 0.2, -0.02), Vec3::splat(0.18), SKIN);
    centred_box(&mut m, neck + Vec3::new(0.0, 0.3, 0.0), Vec3::new(0.21, 0.13, 0.21), helmet);
    if matches!(pose, Pose::Moto | Pose::Ski) {
        // Goggles.
        centred_box(&mut m, neck + Vec3::new(0.0, 0.22, -0.19), Vec3::new(0.16, 0.05, 0.02), Vec3::new(0.1, 0.2, 0.35));
    }
    for s in [-1.0, 1.0] {
        let mirror = |v: Vec3| Vec3::new(v.x * s, v.y, v.z);
        let shoulder = neck + Vec3::new(0.24 * s, -0.08, 0.0);
        let hip = Vec3::new(0.13 * s, 0.0, 0.0);
        line_box(&mut m, shoulder, mirror(hand), 0.14, color);
        centred_box(&mut m, mirror(hand), Vec3::splat(0.07), if matches!(pose, Pose::Moto) { TIRE } else { SKIN });
        line_box(&mut m, hip, mirror(knee), 0.19, PANTS);
        line_box(&mut m, mirror(knee), mirror(foot), 0.16, PANTS);
        centred_box(&mut m, mirror(foot) + Vec3::new(0.0, 0.03, -0.07), Vec3::new(0.08, 0.06, 0.14), TIRE);
    }
    m
}

/// Two wheels of radius `r`, `base` apart, `width` wide, centred on the origin.
fn wheels(m: &mut CityMesh, r: f32, base: f32, width: f32) {
    for z in [-base, base] {
        for i in 0..12 {
            let a = TAU * i as f32 / 12.0;
            let b = TAU * (i + 1) as f32 / 12.0;
            let p = |r: f32, angle: f32, x: f32| Vec3::new(x, angle.cos() * r, z + angle.sin() * r);
            let n = Vec3::new(0.0, a.cos(), a.sin());
            m.quad([p(r, a, -width), p(r, b, -width), p(r, b, width), p(r, a, width)], n, [TIRE * face_shade(n); 4]);
            tri(m, p(r, a, -width), p(r * 0.15, a, -width), p(r, b, -width), STEEL);
            tri(m, p(r, b, width), p(r * 0.15, a, width), p(r, a, width), STEEL);
        }
    }
}

/// A dirt bike, wheel centres at the origin, facing -Z.
fn moto_mesh(color: Vec3) -> CityMesh {
    let mut m = CityMesh::default();
    wheels(&mut m, 0.58, 1.0, 0.16);
    m.cuboid(Vec3::new(-0.30, -0.23, -0.65), Vec3::new(0.30, 0.30, 0.8), color);
    m.cuboid(Vec3::new(-0.24, 0.30, 0.05), Vec3::new(0.24, 0.42, 0.75), Vec3::splat(0.12));
    line_box(&mut m, Vec3::new(0.0, -0.58, -1.0), Vec3::new(0.0, 0.67, -0.5), 0.12, STEEL);
    m.cuboid(Vec3::new(-0.5, 0.62, -0.55), Vec3::new(0.5, 0.74, -0.43), Vec3::splat(0.15));
    m
}

/// A town bike, wheel centres at the origin, facing -Z.
fn bicycle_mesh(color: Vec3) -> CityMesh {
    let mut m = CityMesh::default();
    wheels(&mut m, 0.36, 0.55, 0.04);
    let (rear, front) = (Vec3::new(0.0, 0.0, 0.55), Vec3::new(0.0, 0.0, -0.55));
    let (bracket, seat, head) = (Vec3::new(0.0, -0.02, 0.05), Vec3::new(0.0, 0.5, 0.2), Vec3::new(0.0, 0.55, -0.42));
    for (a, b) in [(rear, seat), (rear, bracket), (bracket, seat), (bracket, head), (seat, head), (head, front)] {
        line_box(&mut m, a, b, 0.06, color);
    }
    line_box(&mut m, head, head + Vec3::new(0.0, 0.17, -0.05), 0.05, STEEL);
    m.cuboid(Vec3::new(-0.3, 0.69, -0.5), Vec3::new(0.3, 0.73, -0.46), STEEL);
    m.cuboid(Vec3::new(-0.09, 0.55, 0.1), Vec3::new(0.09, 0.6, 0.33), TIRE);
    m
}

/// Skis and poles for someone standing at the origin, facing -Z.
fn skis_mesh(color: Vec3) -> CityMesh {
    let mut m = CityMesh::default();
    for s in [-1.0, 1.0] {
        m.cuboid(Vec3::new(0.15 * s - 0.05, 0.0, -0.9), Vec3::new(0.15 * s + 0.05, 0.04, 0.85), color);
        m.cuboid(Vec3::new(0.15 * s - 0.05, 0.02, -1.0), Vec3::new(0.15 * s + 0.05, 0.1, -0.9), color);
        let hand = Vec3::new(0.4 * s, 0.9, -0.4);
        line_box(&mut m, hand, Vec3::new(0.5 * s, 0.05, 0.05), 0.04, STEEL);
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cyclists_ride_on_the_street_not_through_lots() {
        for i in 0..CITY_RIDERS {
            for step in 0..400 {
                let p = city_position(i, step as f32 * 0.5);
                let near_street = |v: f32| {
                    let edge = BLOCKS as f32 * crate::BLOCK_SIZE * 0.5;
                    let k = ((v + edge) / crate::BLOCK_SIZE).round() * crate::BLOCK_SIZE - edge;
                    (v - k).abs() <= STREET * 0.5
                };
                assert!(near_street(p.x) || near_street(p.z), "cyclist {i} off the street at {p}");
                assert!(crate::regions::in_city(p.xz()));
            }
        }
    }

    #[test]
    fn skiers_stay_on_the_mountain() {
        for i in 0..SKIERS {
            for step in 0..200 {
                let p = ski_position(i, step as f32 * 0.37);
                assert!(p.y > 0.0 && p.is_finite(), "skier {i} at {p}");
            }
        }
    }

    #[test]
    fn ids_are_unique() {
        let mut ids = std::collections::HashSet::new();
        for kind in [TRACK, CITY, SKI, LIFT] {
            for index in 0..20u8 {
                assert!(ids.insert(Rider { kind, index, absent: 0.0 }.id()));
            }
        }
    }
}
