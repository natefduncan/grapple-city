//! Cars that drive around the street grid.
//!
//! Each car follows a polyline: a straight run down one street, then (at the next
//! intersection) a curved turn into the next street, chosen at random. Cars keep to
//! the right-hand lane and brake for whatever is ahead of them: other cars,
//! pedestrians in the road, or the player.
//!
//! Cars can be wrecked: ramming one hard knocks parts off (wheels, the cabin), and
//! enough damage breaks the whole car apart. A replacement drives in somewhere else
//! after a while.
//!
//! A car caught by the grappling hook breaks out of traffic for good and becomes a loose
//! body (see `Loose`): it rolls on its wheels, tumbles, and bounces off buildings. A
//! replacement joins the traffic elsewhere, and the loose car is cleared away once it
//! has sat still out of sight for a while.
//!
//! The cars are five models made in art/cars.blend (sedan, hatchback, pickup, van, sports
//! car) plus a taxi, in assets/cars/. Each part is its own glTF node, named <Car>_<Part>:
//! the Body gets the car's paint, Glass and Wheels can be knocked off, and the rest (trim,
//! lights) stays on until the car breaks up.
//!
//! In multiplayer, one game hosts the traffic (see world.rs): only it damages, wrecks and
//! replaces cars, and it streams every car's state to the others, who keep driving their
//! copies between updates (`mirror_cars`). Each car picks its turns from its own seeded
//! generator, so every game's copy makes the same choices.

use bevy::{
    gltf::{Gltf, GltfMesh, GltfNode},
    prelude::*,
};
use rand::{rngs::StdRng, Rng, SeedableRng};

use std::collections::HashMap;

use crate::{
    city::City,
    debris::{self, DebrisAssets, Mayhem, MeshParts},
    net::{NetEvent, Outbox, RemotePlayer},
    pedestrians::{PedState, Pedestrian},
    sound::{self, Sfx},
    streets::{ground_height, intersection, node_in_grid, push_sphere_out_of_aabb},
    tow::Kind,
    wire::{Reader, Writer},
    world::{self, hosting, Mirror, Shared, Shattered},
    Player, BLOCKS, GRAVITY, PLAYER_RADIUS,
};

/// Most cars that come or go in one frame when the density changes.
const KEEP_PER_FRAME: usize = 10;
const LANE_OFFSET: f32 = 3.0; // from the street centre line
const STOP_BACK: f32 = 8.0; // where a lane meets an intersection, from its centre
const TURN_SPEED: f32 = 7.0;
const APPROACH_SPEED: f32 = 10.0;
const ACCEL: f32 = 6.0;
const BRAKE: f32 = 20.0;
const LOOK_AHEAD: f32 = 18.0;
const SAFE_GAP: f32 = 3.0;
/// A typical car's half size (the towing code aims at this box); each car has its own.
pub const CAR_HALF: Vec3 = Vec3::new(1.0, 0.8, 2.2);
const CAR_HEALTH: f32 = 100.0;
/// Hitting a car slower than this does no damage.
const DENT_SPEED: f32 = 18.0;
const DAMAGE_PER_MS: f32 = 5.0;
/// A hit doing at least this much damage knocks a part off.
const PART_DAMAGE: f32 = 8.0;
const RESPAWN_DELAY: f32 = 6.0;
/// Loose cars: slowing along their wheels, and sideways (skidding).
const ROLL_DRAG: f32 = 0.35;
const SKID_DRAG: f32 = 5.0;
/// A loose car that's sat still this long, out of sight, is cleared away.
const CLEAR_AFTER: f32 = 40.0;
const CLEAR_DISTANCE: f32 = 70.0;

pub struct TrafficPlugin;

impl Plugin for TrafficPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<CarColliders>()
            .init_resource::<CarHits>()
            .init_resource::<CarRespawns>()
            .add_systems(Startup, load_cars)
            .add_systems(
                Update,
                (prepare_models, (respawn_cars, keep_cars).chain().run_if(hosting), mirror_cars, drive_cars, remote_rams.run_if(hosting))
                    .chain()
                    .before(crate::simulate),
            )
            .add_systems(Update, damage_cars.after(crate::simulate));
    }
}

/// Every knock-off-able part present (see `CarPart`).
const ALL_PARTS: u8 = u8::MAX;

#[derive(Component)]
pub struct Car {
    /// Shared by every game's copy of this car (see world.rs).
    id: u16,
    /// How many paths it's chosen so far (seeds the next choice).
    legs: u32,
    /// Index into MODELS.
    model: u8,
    /// Index into CarAssets::paints (taxis are always taxi yellow).
    paint: u8,
    /// Which `CarPart`s it still has, as bits.
    parts: u8,
    path: Vec<Vec3>,
    seg: usize,
    /// Distance travelled along the current segment.
    s: f32,
    /// Index of the first and last turn points in `path` (both 0 on straight paths).
    turn: (usize, usize),
    speed: f32,
    cruise: f32,
    /// The intersection at the end of the current path and the direction we arrive in.
    node: IVec2,
    dir: u8,
    stuck: f32,
    ghost: f32,
    health: f32,
    /// Set once the car has been yanked out of traffic.
    loose: Option<Loose>,
    /// Half the size of its collision box (which sits on the street).
    half: Vec3,
}

/// A car that's out of traffic, moving under physics rather than along its path.
struct Loose {
    vel: Vec3,
    /// Angular velocity (axis times rad/s).
    spin: Vec3,
    /// How long it's been sitting still.
    rest: f32,
    /// Whether a replacement has been sent into traffic yet.
    replaced: bool,
}

/// A piece that can be knocked off a car (glass, wheels, a sign; the body goes last): its
/// bit in `Car::parts`.
#[derive(Component)]
pub(crate) struct CarPart(u8);

/// Hits on cars this frame: (car, impact speed, the hitter's velocity).
#[derive(Resource, Default)]
pub struct CarHits(pub Vec<(Entity, f32, Vec3)>);

/// Countdowns to replacing wrecked cars.
#[derive(Resource, Default)]
pub(crate) struct CarRespawns(pub Vec<f32>);

/// (model file, how common it is, half its size: width, height, length)
const MODELS: [(&str, f32, Vec3); 6] = [
    ("cars/sedan.glb", 0.28, Vec3::new(0.92, 0.71, 2.30)),
    ("cars/taxi.glb", 0.18, Vec3::new(0.92, 0.71, 2.30)),
    ("cars/hatch.glb", 0.18, Vec3::new(0.90, 0.74, 2.00)),
    ("cars/pickup.glb", 0.12, Vec3::new(1.02, 0.89, 2.65)),
    ("cars/van.glb", 0.12, Vec3::new(1.02, 1.07, 2.50)),
    ("cars/sports.glb", 0.12, Vec3::new(0.97, 0.58, 2.25)),
];
/// MODELS index of the taxi, which is always taxi yellow.
const TAXI: usize = 1;

#[derive(Clone, Copy, PartialEq)]
enum PartKind {
    Body,
    Glass,
    Trim,
    Light,
    Tail,
    Wheel,
    Sign,
}

impl PartKind {
    /// From a node name like "Sedan_WheelFL".
    fn from_node(name: &str) -> Option<Self> {
        let part = name.split_once('_')?.1;
        [
            ("Body", PartKind::Body),
            ("Glass", PartKind::Glass),
            ("Trim", PartKind::Trim),
            ("Light", PartKind::Light),
            ("Tail", PartKind::Tail),
            ("Wheel", PartKind::Wheel),
            ("Sign", PartKind::Sign),
        ]
        .into_iter()
        .find_map(|(prefix, kind)| part.starts_with(prefix).then_some(kind))
    }

    /// Whether a hard knock can send this part flying (the body goes last, with the rest).
    fn detachable(self) -> bool {
        matches!(self, PartKind::Glass | PartKind::Wheel | PartKind::Sign)
    }
}

/// One car model's parts once its file has loaded, body first.
#[derive(Default)]
struct CarModel {
    parts: Vec<(PartKind, Handle<Mesh>, Transform)>,
}

#[derive(Resource)]
pub(crate) struct CarAssets {
    files: Vec<Handle<Gltf>>,
    /// Empty until every file has loaded.
    models: Vec<CarModel>,
    paints: Vec<Handle<StandardMaterial>>,
    taxi_paint: Handle<StandardMaterial>,
    glass: Handle<StandardMaterial>,
    trim: Handle<StandardMaterial>,
    light: Handle<StandardMaterial>,
    tail: Handle<StandardMaterial>,
    rubber: Handle<StandardMaterial>,
    sign: Handle<StandardMaterial>,
}

impl CarAssets {
    fn material(&self, kind: PartKind, paint: &Handle<StandardMaterial>) -> Handle<StandardMaterial> {
        match kind {
            PartKind::Body => paint.clone(),
            PartKind::Glass => self.glass.clone(),
            PartKind::Trim => self.trim.clone(),
            PartKind::Light => self.light.clone(),
            PartKind::Tail => self.tail.clone(),
            PartKind::Wheel => self.rubber.clone(),
            PartKind::Sign => self.sign.clone(),
        }
    }
}

/// Oriented boxes for every car, rebuilt each frame, used for collisions.
#[derive(Resource, Default)]
pub struct CarColliders(pub Vec<CarBox>);

#[derive(Clone, Copy)]
pub struct CarBox {
    pub center: Vec3,
    pub rot: Quat,
    pub half: Vec3,
    pub vel: Vec3,
    pub entity: Entity,
}

impl CarBox {
    /// Pushes a sphere out of the car. Returns the corrected centre and contact normal.
    pub fn push_sphere(&self, pos: Vec3, radius: f32) -> Option<(Vec3, Vec3)> {
        let inv = self.rot.inverse();
        let local = inv * (pos - self.center);
        let (p, n) =
            crate::streets::push_sphere_out_of_aabb(local, radius, -self.half, self.half)?;
        Some((self.center + self.rot * p, self.rot * n))
    }
}

fn dir_vec(d: u8) -> Vec3 {
    match d % 4 {
        0 => Vec3::X,
        1 => Vec3::Z,
        2 => Vec3::NEG_X,
        _ => Vec3::NEG_Z,
    }
}

fn dir_step(d: u8) -> IVec2 {
    match d % 4 {
        0 => IVec2::X,
        1 => IVec2::Y,
        2 => IVec2::NEG_X,
        _ => IVec2::NEG_Y,
    }
}

/// The right-hand side of a direction of travel (Y up).
fn right_of(f: Vec3) -> Vec3 {
    Vec3::new(-f.z, 0.0, f.x)
}

/// Where the right-hand lane heading in `d` meets intersection `node`:
/// `leaving` = the start of the lane out of it, otherwise the end of the lane into it.
fn lane_point(node: IVec2, d: u8, leaving: bool) -> Vec3 {
    let f = dir_vec(d);
    let back = if leaving { STOP_BACK } else { -STOP_BACK };
    intersection(node) + right_of(f) * LANE_OFFSET + f * back
}

impl Car {
    /// Builds the path through intersection `self.node` (arriving in `self.dir`) and on
    /// down the next street, choosing a random direction (the same one in every game).
    fn next_path(&mut self) {
        let rng = &mut world::decision_rng(1, self.id, self.legs);
        self.legs += 1;
        let d_in = self.dir;
        let options: Vec<(u8, f32)> = [(d_in, 0.5), ((d_in + 1) % 4, 0.25), ((d_in + 3) % 4, 0.25)]
            .into_iter()
            .filter(|(d, _)| node_in_grid(self.node + dir_step(*d)))
            .collect();
        let total: f32 = options.iter().map(|o| o.1).sum();
        let mut pick = rng.random_range(0.0..total);
        let mut d_out = options.last().map(|o| o.0).unwrap_or((d_in + 2) % 4);
        for (d, w) in &options {
            if pick < *w {
                d_out = *d;
                break;
            }
            pick -= w;
        }

        let start = lane_point(self.node, d_in, false);
        let exit = lane_point(self.node, d_out, true);
        let mut path = vec![start];
        if d_out == d_in {
            self.turn = (0, 0);
        } else {
            // Quadratic Bézier through the corner where the two lanes would meet.
            // (A U-turn only happens at a dead end; route it through the centre.)
            let n = intersection(self.node);
            let ctrl = if d_out == (d_in + 2) % 4 {
                n
            } else {
                n + right_of(dir_vec(d_in)) * LANE_OFFSET + right_of(dir_vec(d_out)) * LANE_OFFSET
            };
            let steps = 8;
            for i in 1..steps {
                let t = i as f32 / steps as f32;
                let a = start.lerp(ctrl, t);
                let b = ctrl.lerp(exit, t);
                path.push(a.lerp(b, t));
            }
            self.turn = (1, steps - 1);
        }
        path.push(exit);
        let next = self.node + dir_step(d_out);
        path.push(lane_point(next, d_out, false));

        self.path = path;
        self.seg = 0;
        self.node = next;
        self.dir = d_out;
    }

    fn seg_len(&self) -> f32 {
        self.path[self.seg].distance(self.path[self.seg + 1])
    }

    fn position(&self) -> Vec3 {
        let a = self.path[self.seg];
        let b = self.path[self.seg + 1];
        a.lerp(b, (self.s / a.distance(b).max(1e-4)).min(1.0))
    }

    fn heading(&self) -> Vec3 {
        (self.path[self.seg + 1] - self.path[self.seg]).normalize_or(Vec3::X)
    }

    pub(crate) fn velocity(&self) -> Vec3 {
        match &self.loose {
            Some(l) => l.vel,
            None => self.heading() * self.speed,
        }
    }

    /// Pulled by a grappling hook (see tow.rs): changes the car's velocity by `dv`,
    /// applied at `lever` from its middle (so it also turns), and takes it out of traffic.
    pub(crate) fn tow(&mut self, dv: Vec3, lever: Vec3) {
        let vel = self.velocity();
        let l = self.loose.get_or_insert(Loose { vel, spin: Vec3::ZERO, rest: 0.0, replaced: false });
        l.vel += dv;
        l.spin += lever.cross(dv) * 0.15;
        l.rest = 0.0;
    }

    fn in_turn(&self) -> bool {
        self.turn.1 > 0 && self.seg < self.turn.1 + 1
    }

    fn remaining(&self) -> f32 {
        let mut r = self.seg_len() - self.s;
        for i in self.seg + 1..self.path.len() - 1 {
            r += self.path[i].distance(self.path[i + 1]);
        }
        r
    }
}

fn load_cars(mut commands: Commands, server: Res<AssetServer>, mut materials: ResMut<Assets<StandardMaterial>>) {
    let mut mat = |c: Color, rough: f32, glow: f32| {
        materials.add(StandardMaterial {
            base_color: c,
            perceptual_roughness: rough,
            emissive: (c.to_linear() * glow).into(),
            ..default()
        })
    };
    let paints = [
        Color::srgb(0.75, 0.12, 0.10),
        Color::srgb(0.15, 0.25, 0.55),
        Color::srgb(0.85, 0.85, 0.85),
        Color::srgb(0.12, 0.12, 0.14),
        Color::srgb(0.25, 0.45, 0.30),
        Color::srgb(0.55, 0.55, 0.58),
        Color::srgb(0.90, 0.45, 0.10),
        Color::srgb(0.45, 0.70, 0.85),
    ]
    .map(|c| mat(c, 0.35, 0.0))
    .to_vec();
    let assets = CarAssets {
        files: MODELS.iter().map(|(file, ..)| server.load(*file)).collect(),
        models: Vec::new(),
        paints,
        taxi_paint: mat(Color::srgb(0.95, 0.78, 0.10), 0.35, 0.0),
        glass: mat(Color::srgb(0.12, 0.17, 0.22), 0.1, 0.0),
        trim: mat(Color::srgb(0.08, 0.08, 0.09), 0.7, 0.0),
        // Glow in nits (Bevy scales emissive by the camera exposure, about 1/1000): bright
        // enough to bloom.
        light: mat(Color::srgb(1.0, 0.95, 0.8), 0.3, 4000.0),
        tail: mat(Color::srgb(0.8, 0.05, 0.05), 0.3, 2500.0),
        rubber: mat(Color::srgb(0.04, 0.04, 0.04), 0.9, 0.0),
        sign: mat(Color::srgb(1.0, 0.85, 0.2), 0.4, 2000.0),
    };
    commands.insert_resource(assets);
}

/// Once every car file has loaded, pull out each model's parts, then fill the streets.
fn prepare_models(
    mut commands: Commands,
    mut assets: ResMut<CarAssets>,
    gltfs: Res<Assets<Gltf>>,
    nodes: Res<Assets<GltfNode>>,
    meshes: Res<Assets<GltfMesh>>,
    mut shared: ResMut<Shared>,
    density: Res<crate::density::Density>,
) {
    if !assets.models.is_empty() {
        return;
    }
    let mut models = Vec::new();
    for (i, file) in assets.files.iter().enumerate() {
        let Some(gltf) = gltfs.get(file) else {
            return; // still loading
        };
        let mut model = CarModel::default();
        for node in gltf.nodes.iter().filter_map(|n| nodes.get(n)) {
            let Some(kind) = PartKind::from_node(&node.name) else {
                warn!("cars: {}: don't know what {} is", MODELS[i].0, node.name);
                continue;
            };
            let Some(mesh) = node.mesh.as_ref().and_then(|m| meshes.get(m)).and_then(|m| m.primitives.first()) else {
                continue;
            };
            model.parts.push((kind, mesh.mesh.clone(), node.transform));
        }
        // The body first: damage_cars takes a car's first child for its paint.
        model.parts.sort_by_key(|(kind, ..)| *kind != PartKind::Body);
        models.push(model);
    }
    assets.models = models;

    let mut rng = StdRng::seed_from_u64(42);
    let centre = IVec2::splat(BLOCKS / 2);
    let count = density.count(crate::density::CARS);
    for id in 0..count as u16 {
        // Most cars start near the middle of the city, where the player is.
        let node = loop {
            let n = if rng.random_bool(0.7) {
                centre + IVec2::new(rng.random_range(-4..=4), rng.random_range(-4..=4))
            } else {
                IVec2::new(rng.random_range(0..=BLOCKS), rng.random_range(0..=BLOCKS))
            };
            if node_in_grid(n) {
                break n;
            }
        };
        spawn_car(&mut commands, &assets, &mut rng, node, id);
    }
    shared.next_car = shared.next_car.max(count as u16);
}

fn pick_model(rng: &mut impl Rng) -> usize {
    let total: f32 = MODELS.iter().map(|m| m.1).sum();
    let mut roll = rng.random_range(0.0..total);
    for (i, m) in MODELS.iter().enumerate() {
        if roll < m.1 {
            return i;
        }
        roll -= m.1;
    }
    0
}

/// Spawns a car somewhere along a random street leaving intersection `node`.
fn spawn_car(commands: &mut Commands, assets: &CarAssets, rng: &mut impl Rng, node: IVec2, id: u16) {
    let dir = loop {
        let d = rng.random_range(0..4u8);
        if node_in_grid(node + dir_step(d)) {
            break d;
        }
    };
    let next = node + dir_step(dir);
    let model = pick_model(rng);
    let mut car = Car {
        id,
        legs: 0,
        model: model as u8,
        paint: rng.random_range(0..assets.paints.len()) as u8,
        parts: ALL_PARTS,
        path: vec![lane_point(node, dir, true), lane_point(next, dir, false)],
        seg: 0,
        s: 0.0,
        turn: (0, 0),
        speed: 0.0,
        cruise: rng.random_range(11.0..17.0),
        node: next,
        dir,
        stuck: 0.0,
        ghost: 0.0,
        health: CAR_HEALTH,
        loose: None,
        half: MODELS[model].2,
    };
    car.s = rng.random_range(0.0..car.seg_len());
    car.speed = car.cruise;
    let tf = Transform::from_translation(car.position()).looking_to(car.heading(), Vec3::Y);
    spawn_car_entity(commands, assets, car, tf);
}

/// Spawns `car`: its model, painted, with whichever parts it still has.
fn spawn_car_entity(commands: &mut Commands, assets: &CarAssets, car: Car, tf: Transform) {
    let model = car.model as usize % MODELS.len();
    let paint = if model == TAXI {
        assets.taxi_paint.clone()
    } else {
        assets.paints[car.paint as usize % assets.paints.len()].clone()
    };
    let have = car.parts;
    commands.spawn((tf, Visibility::default(), car)).with_children(|c| {
        // The models face -Z, like a Transform::looking_to, and sit on the street. Each
        // part that can come off gets the next bit of Car::parts, in the model's order.
        let mut bit = 0u8;
        for (kind, mesh, at) in &assets.models[model].parts {
            if kind.detachable() {
                let this = bit;
                bit += 1;
                if this < 8 && have & 1 << this == 0 {
                    continue; // already knocked off
                }
                c.spawn((CarPart(this), Mesh3d(mesh.clone()), MeshMaterial3d(assets.material(*kind, &paint)), *at));
            } else {
                c.spawn((Mesh3d(mesh.clone()), MeshMaterial3d(assets.material(*kind, &paint)), *at));
            }
        }
    });
}

/// The sound of a part being knocked off a car.
fn crunch(commands: &mut Commands, parts: &MeshParts, part: Entity) {
    if let Ok((_, _, at, _, _)) = parts.get(part) {
        sound::play(commands, Sfx::CarCrunch, Some(at.translation()), 0.7);
    }
}

/// Breaks a car up into flying pieces (it's despawned).
fn wreck(
    commands: &mut Commands,
    parts: &MeshParts,
    children: &Query<&Children>,
    assets: &DebrisAssets,
    e: Entity,
    fling: Vec3,
    rng: &mut impl Rng,
) {
    // Shards of paint from the body (always the car's first child).
    let body = children.get(e).ok().and_then(|c| c.first().copied());
    if let Some((_, paint, at, _, _)) = body.and_then(|b| parts.get(b).ok()) {
        debris::burst(commands, assets, Some(paint.0.clone()), at.translation(), fling, 14, 10.0, rng);
        sound::play(commands, Sfx::Wreck, Some(at.translation()), 0.9);
    }
    debris::shatter(commands, parts, children, e, fling, 9.0, 0.4, rng);
    commands.entity(e).despawn();
}

// ---------- the network ----------

/// Writes everything about a car another game needs to carry on simulating it.
pub(crate) fn write_car(car: &Car, tf: &Transform, w: &mut Writer) {
    w.u16(car.id);
    w.u32(car.legs);
    w.u8(car.model);
    w.u8(car.paint);
    w.u8(car.parts);
    w.vec3(tf.translation);
    w.quat(tf.rotation);
    w.u8(car.path.len() as u8);
    car.path.iter().for_each(|&p| w.vec3(p));
    w.u8(car.seg as u8);
    w.f32(car.s);
    w.u8(car.turn.0 as u8);
    w.u8(car.turn.1 as u8);
    w.f32(car.speed);
    w.f32(car.cruise);
    w.u16(car.node.x as u16);
    w.u16(car.node.y as u16);
    w.u8(car.dir);
    w.f32(car.stuck);
    w.f32(car.ghost);
    w.f32(car.health);
    match &car.loose {
        Some(l) => {
            w.u8(1 | (l.replaced as u8) << 1);
            w.vec3(l.vel);
            w.vec3(l.spin);
            w.f32(l.rest);
        }
        None => w.u8(0),
    }
}

/// Reads what `write_car` wrote: the car, and where it is.
pub(crate) fn read_car(bytes: &[u8]) -> Option<(Car, Transform)> {
    let mut r = Reader(bytes);
    let id = r.u16()?;
    let legs = r.u32()?;
    let model = r.u8()? % MODELS.len() as u8;
    let paint = r.u8()?;
    let parts = r.u8()?;
    let pos = r.vec3()?;
    let rot = r.quat()?;
    let n = r.u8()? as usize;
    if !(2..=16).contains(&n) {
        return None;
    }
    let path = (0..n).map(|_| r.vec3()).collect::<Option<Vec<_>>>()?;
    let seg = r.u8()? as usize;
    let s = r.f32()?;
    let turn = (r.u8()? as usize, r.u8()? as usize);
    if seg + 1 >= n || turn.1 >= n {
        return None;
    }
    let speed = r.f32()?;
    let cruise = r.f32()?;
    let node = IVec2::new(r.u16()? as i16 as i32, r.u16()? as i16 as i32);
    let dir = r.u8()? % 4;
    let stuck = r.f32()?;
    let ghost = r.f32()?;
    let health = r.f32()?;
    let flags = r.u8()?;
    let loose = if flags & 1 != 0 {
        Some(Loose { vel: r.vec3()?, spin: r.vec3()?, rest: r.f32()?, replaced: flags & 2 != 0 })
    } else {
        None
    };
    let car = Car {
        id, legs, model, paint, parts, path, seg, s, turn, speed, cruise, node, dir, stuck, ghost, health, loose,
        half: MODELS[model as usize].2,
    };
    Some((car, Transform::from_translation(pos).with_rotation(rot)))
}

impl Car {
    pub(crate) fn id(&self) -> u16 {
        self.id
    }

    /// For test logs.
    pub(crate) fn debug(&self) -> String {
        format!(
            "path {} seg {} s {} turn {:?} speed {} node {} dir {} stuck {} ghost {} health {} loose {}",
            self.path.len(), self.seg, self.s, self.turn, self.speed, self.node, self.dir, self.stuck, self.ghost, self.health,
            self.loose.is_some()
        )
    }

    /// Flying, rolling loose, or just knocked about: worth keeping others up to date on.
    pub(crate) fn lively(&self) -> bool {
        self.loose.is_some()
    }
}

/// Followers: take on the host's cars (see world.rs). Cars it's told us about are set to
/// its state, ones it hasn't heard of appear, ones it's wrecked break up, and ones it
/// hasn't mentioned in a while (it doesn't have them) are dropped.
#[allow(clippy::too_many_arguments)]
fn mirror_cars(
    mut commands: Commands,
    time: Res<Time>,
    mut shared: ResMut<Shared>,
    mut mirror: ResMut<Mirror>,
    mut shattered: ResMut<Shattered>,
    assets: Res<CarAssets>,
    mut cars: Query<(Entity, &mut Car, &mut Transform)>,
    detachable: Query<(Entity, &CarPart, &ChildOf)>,
    (parts, children, debris_assets): (MeshParts, Query<&Children>, Res<DebrisAssets>),
    mut mayhem: ResMut<Mayhem>,
) {
    if shared.host {
        mirror.cars.clear();
        mirror.car_roster.clear();
        shattered.0.retain(|s| s.0 != Kind::Car);
        return;
    }
    if assets.models.is_empty() {
        return; // our car models haven't loaded yet: catch up once they have
    }
    let now = time.elapsed_secs();
    for id in mirror.car_roster.drain(..) {
        shared.heard_cars.insert(id, now);
    }
    let mut rng = rand::rng();
    let mut by_id: HashMap<u16, Entity> = cars.iter().map(|(e, c, _)| (c.id, e)).collect();

    for (_, id, fling) in shattered.0.iter().filter(|s| s.0 == Kind::Car) {
        if let Some(e) = by_id.remove(id) {
            wreck(&mut commands, &parts, &children, &debris_assets, e, *fling, &mut rng);
            mayhem.wrecked += 1;
        }
        shared.heard_cars.remove(id);
    }
    shattered.0.retain(|s| s.0 != Kind::Car);

    // The newest word on each car (several packets can arrive in one frame).
    let mut latest: HashMap<u16, (Car, Transform)> = HashMap::new();
    for bytes in mirror.cars.drain(..) {
        if let Some((car, tf)) = read_car(&bytes) {
            latest.insert(car.id, (car, tf));
        }
    }
    for (id, (car, tf)) in latest {
        shared.heard_cars.insert(id, now);
        shared.next_car = shared.next_car.max(id.wrapping_add(1));
        match by_id.get(&id).and_then(|&e| cars.get_mut(e).ok()) {
            Some((e, mut here, mut here_tf)) if here.paint == car.paint && here.model == car.model => {
                // Parts it's lost since we last heard come off.
                let lost = here.parts & !car.parts;
                if lost != 0 {
                    for (part, bit, _) in detachable.iter().filter(|(_, b, p)| p.parent() == e && lost & 1 << b.0 != 0) {
                        let fling = car.velocity() + Vec3::Y * 5.0;
                        crunch(&mut commands, &parts, part);
                        debris::break_off(&mut commands, &parts, part, fling, 5.0, 0.35, &mut rng);
                        commands.entity(part).despawn();
                        let _ = bit;
                    }
                }
                shared.record_drift(here_tf.translation.distance(tf.translation));
                *here = car;
                *here_tf = tf;
            }
            other => {
                if let Some((e, ..)) = other {
                    commands.entity(e).despawn();
                }
                spawn_car_entity(&mut commands, &assets, car, tf);
            }
        }
    }

    for (e, car, _) in &cars {
        if shared.forgotten(shared.heard_cars.get(&car.id), now) {
            commands.entity(e).despawn();
        }
    }
}

/// The host: other players ramming cars (they deal with their own bumps and bruises).
fn remote_rams(
    time: Res<Time>,
    remotes: Query<(Entity, &RemotePlayer, &Transform)>,
    colliders: Res<CarColliders>,
    mut hits: ResMut<CarHits>,
    mut recent: Local<HashMap<(Entity, Entity), f32>>,
) {
    let now = time.elapsed_secs();
    recent.retain(|_, t| now - *t < 0.5);
    for (who, r, tf) in &remotes {
        let vel = r.velocity();
        for car in &colliders.0 {
            let Some((_, normal)) = car.push_sphere(tf.translation, PLAYER_RADIUS) else {
                continue;
            };
            let into = (vel - car.vel).dot(normal);
            if into < 0.0 && !recent.contains_key(&(who, car.entity)) {
                recent.insert((who, car.entity), now);
                hits.0.push((car.entity, -into, vel));
            }
        }
    }
}

/// Applies this frame's hits: dents knock parts off, and a car out of health breaks up.
#[allow(clippy::too_many_arguments)]
pub(crate) fn damage_cars(
    mut commands: Commands,
    shared: Res<Shared>,
    mut hits: ResMut<CarHits>,
    mut cars: Query<&mut Car>,
    detachable: Query<(Entity, &CarPart, &ChildOf)>,
    parts: MeshParts,
    children: Query<&Children>,
    assets: Res<DebrisAssets>,
    mut mayhem: ResMut<Mayhem>,
    mut respawns: ResMut<CarRespawns>,
    mut outbox: ResMut<Outbox>,
) {
    // Only the host damages cars (see world.rs); it sees the same hits.
    if hits.0.is_empty() || !shared.host {
        hits.0.clear();
        return;
    }
    // Several physics substeps can hit the same car in one frame: keep the hardest.
    let mut worst: Vec<(Entity, f32, Vec3)> = Vec::new();
    for &(e, impact, vel) in &hits.0 {
        match worst.iter_mut().find(|w| w.0 == e) {
            Some(w) if impact > w.1 => *w = (e, impact, vel),
            Some(_) => {}
            None => worst.push((e, impact, vel)),
        }
    }
    hits.0.clear();

    let mut rng = rand::rng();
    for (e, impact, hitter_vel) in worst {
        if impact < DENT_SPEED {
            continue;
        }
        let Ok(mut car) = cars.get_mut(e) else {
            continue;
        };
        if car.health <= 0.0 {
            continue; // already wrecked this frame
        }
        let damage = (impact - DENT_SPEED) * DAMAGE_PER_MS;
        car.health -= damage;
        let car_vel = car.velocity();
        car.speed *= 0.3; // jolted

        if car.health <= 0.0 {
            let fling = car_vel + hitter_vel * 0.4 + Vec3::Y * 7.0;
            wreck(&mut commands, &parts, &children, &assets, e, fling, &mut rng);
            outbox.0.push(NetEvent::Wrecked { car: car.id, fling });
            mayhem.wrecked += 1;
            // A loose car was already replaced when it left traffic.
            if !car.loose.as_ref().is_some_and(|l| l.replaced) {
                respawns.0.push(RESPAWN_DELAY);
            }
        } else if damage >= PART_DAMAGE {
            let loose: Vec<(Entity, u8)> =
                detachable.iter().filter(|(_, _, p)| p.parent() == e).map(|(c, b, _)| (c, b.0)).collect();
            if !loose.is_empty() {
                let (part, bit) = loose[rng.random_range(0..loose.len())];
                let fling = car_vel + hitter_vel * 0.5 + Vec3::Y * 5.0;
                crunch(&mut commands, &parts, part);
                debris::break_off(&mut commands, &parts, part, fling, 5.0, 0.35, &mut rng);
                commands.entity(part).despawn();
                car.parts &= !(1 << bit);
            }
        }
    }
}

/// Brings in replacements for wrecked cars, away from the player.
fn respawn_cars(
    mut commands: Commands,
    mut shared: ResMut<Shared>,
    time: Res<Time>,
    mut respawns: ResMut<CarRespawns>,
    assets: Res<CarAssets>,
    player: Single<&Transform, With<Player>>,
) {
    if assets.models.is_empty() {
        return; // the first cars haven't even arrived yet
    }
    let dt = time.delta_secs();
    let mut rng = rand::rng();
    let here = crate::streets::block_at(player.translation);
    respawns.0.retain_mut(|t| {
        *t -= dt;
        if *t > 0.0 {
            return true;
        }
        let node = loop {
            let n = IVec2::new(rng.random_range(0..=BLOCKS), rng.random_range(0..=BLOCKS));
            if (n - here).abs().max_element() >= 4 {
                break n;
            }
        };
        let id = shared.new_car_id();
        spawn_car(&mut commands, &assets, &mut rng, node, id);
        false
    });
}

/// The host: adds or removes cars when the density changes (see density.rs). Cars on
/// their way in as replacements count, and are the first to be called off; then the
/// cars driving furthest from any player go. Loose cars aren't traffic, and don't count.
fn keep_cars(
    mut commands: Commands,
    density: Res<crate::density::Density>,
    mut shared: ResMut<Shared>,
    mut respawns: ResMut<CarRespawns>,
    assets: Res<CarAssets>,
    cars: Query<(Entity, &Car, &Transform)>,
    player: Single<&Transform, (With<Player>, Without<Car>)>,
    remotes: Query<&Transform, (With<RemotePlayer>, Without<Car>, Without<Player>)>,
) {
    if assets.models.is_empty() {
        return;
    }
    let want = density.count(crate::density::CARS);
    let driving = cars.iter().filter(|(_, c, _)| c.loose.is_none()).count();
    let have = driving + respawns.0.len();
    if have < want {
        let mut rng = rand::rng();
        for _ in 0..(want - have).min(KEEP_PER_FRAME) {
            let node = loop {
                let n = IVec2::new(rng.random_range(0..=BLOCKS), rng.random_range(0..=BLOCKS));
                if node_in_grid(n) {
                    break n;
                }
            };
            let id = shared.new_car_id();
            spawn_car(&mut commands, &assets, &mut rng, node, id);
        }
    } else if have > want {
        let mut extra = have - want;
        let called_off = extra.min(respawns.0.len());
        let keep = respawns.0.len() - called_off;
        respawns.0.truncate(keep);
        extra -= called_off;
        let players: Vec<Vec3> = std::iter::once(player.translation).chain(remotes.iter().map(|t| t.translation)).collect();
        let nearest = |p: Vec3| players.iter().map(|q| q.distance_squared(p)).fold(f32::MAX, f32::min);
        let mut by_distance: Vec<(f32, Entity)> = cars
            .iter()
            .filter(|(_, c, _)| c.loose.is_none())
            .map(|(e, _, tf)| (nearest(tf.translation), e))
            .collect();
        by_distance.sort_by(|a, b| b.0.total_cmp(&a.0));
        for (_, e) in by_distance.into_iter().take(extra.min(KEEP_PER_FRAME)) {
            commands.entity(e).despawn();
        }
    }
}

pub(crate) fn drive_cars(
    mut commands: Commands,
    time: Res<Time>,
    city: Res<City>,
    mut cars: Query<(Entity, &mut Car, &mut Transform)>,
    peds: Query<(&Transform, &Pedestrian), Without<Car>>,
    player: Single<&Transform, (With<Player>, Without<Car>, Without<Pedestrian>)>,
    mut colliders: ResMut<CarColliders>,
    mut hits: ResMut<CarHits>,
    mut respawns: ResMut<CarRespawns>,
    shared: Res<Shared>,
    cyclists: Res<crate::riders::RoadUsers>,
) {
    let dt = time.delta_secs().min(0.1);

    // Snapshot of everything a car might need to brake for: (position, half length, is_car).
    let mut obstacles: Vec<(Vec3, f32, bool)> = cars
        .iter()
        .map(|(_, c, tf)| (if c.loose.is_some() { tf.translation } else { c.position() }, c.half.z, true))
        .collect();
    for (tf, ped) in &peds {
        if !matches!(ped.state, PedState::Knocked { .. }) || tf.translation.y < 2.0 {
            obstacles.push((tf.translation, 0.4, false));
        }
    }
    if player.translation.y < 4.0 {
        obstacles.push((player.translation, 0.9, false));
    }
    obstacles.extend(cyclists.0.iter().map(|&p| (p, 1.0, false)));

    colliders.0.clear();
    for (entity, mut car, mut tf) in &mut cars {
        let half = car.half;
        if let Some(l) = &mut car.loose {
            // (Replacing and clearing away cars is the host's job.)
            if !l.replaced && shared.host {
                l.replaced = true;
                respawns.0.push(RESPAWN_DELAY);
            }
            roll(l, &mut tf, half, dt, &city, |impact, vel| hits.0.push((entity, impact, vel)));
            if shared.host && l.rest > CLEAR_AFTER && tf.translation.distance(player.translation) > CLEAR_DISTANCE {
                commands.entity(entity).despawn();
                continue;
            }
            colliders.0.push(CarBox {
                center: tf.translation + tf.rotation * Vec3::Y * half.y,
                rot: tf.rotation,
                half,
                vel: l.vel,
                entity,
            });
            continue;
        }
        let pos = car.position();
        let fwd = car.heading();

        // Speed limit from the road layout.
        let mut limit = car.cruise;
        if car.in_turn() {
            limit = limit.min(TURN_SPEED);
        } else if car.remaining() < 15.0 {
            limit = limit.min(APPROACH_SPEED);
        }

        // Brake for anything in our lane ahead.
        let mut blocked = false;
        for &(o, half_len, is_car) in &obstacles {
            if is_car && car.ghost > 0.0 {
                continue;
            }
            let rel = o - pos;
            let ahead = rel.x * fwd.x + rel.z * fwd.z;
            if ahead <= 0.1 || ahead > LOOK_AHEAD {
                continue;
            }
            let lateral = (Vec2::new(rel.x, rel.z) - Vec2::new(fwd.x, fwd.z) * ahead).length();
            if lateral > 1.9 {
                continue;
            }
            let gap = ahead - half.z - half_len;
            let allowed = ((gap - SAFE_GAP) / (LOOK_AHEAD - SAFE_GAP) * car.cruise).max(0.0);
            if allowed < limit {
                limit = allowed;
                blocked = true;
            }
        }

        // Give up waiting after a while (e.g. two cars nose to nose in an intersection).
        if blocked && car.speed < 0.3 {
            car.stuck += dt;
            if car.stuck > 4.0 {
                car.ghost = 2.0;
                car.stuck = 0.0;
            }
        } else {
            car.stuck = 0.0;
        }
        car.ghost = (car.ghost - dt).max(0.0);

        car.speed = if car.speed < limit {
            (car.speed + ACCEL * dt).min(limit)
        } else {
            (car.speed - BRAKE * dt).max(limit)
        };

        // Advance along the path, moving on to the next street at its end.
        car.s += car.speed * dt;
        loop {
            let len = car.seg_len();
            if car.s < len {
                break;
            }
            car.s -= len;
            if car.seg + 2 < car.path.len() {
                car.seg += 1;
            } else {
                car.next_path();
            }
        }

        let new_pos = car.position();
        let heading = car.heading();
        tf.translation = new_pos;
        let target = Transform::default().looking_to(heading, Vec3::Y).rotation;
        tf.rotation = tf.rotation.slerp(target, (10.0 * dt).min(1.0));

        colliders.0.push(CarBox {
            center: new_pos + Vec3::Y * half.y,
            rot: tf.rotation,
            half,
            vel: heading * car.speed,
            entity,
        });
    }
}

/// One step of physics for a loose car: falling, bouncing off buildings and the street,
/// and rolling on its wheels. `hit` is told about hard knocks (impact speed, velocity).
fn roll(l: &mut Loose, tf: &mut Transform, half: Vec3, dt: f32, city: &City, mut hit: impl FnMut(f32, Vec3)) {
    l.vel.y -= GRAVITY * dt;
    let mut pos = tf.translation + l.vel * dt;

    // Against buildings, as three balls along the length of the car.
    let fwd = tf.rotation * Vec3::NEG_Z;
    let up = tf.rotation * Vec3::Y;
    for k in [-1.2, 0.0, 1.2] {
        let c = pos + up * half.y + fwd * k;
        for &(min, max) in city.boxes_near(c) {
            let c = pos + up * half.y + fwd * k;
            if let Some((fixed, n)) = push_sphere_out_of_aabb(c, 1.0, min, max) {
                pos += fixed - c;
                let into = l.vel.dot(n);
                if into < 0.0 {
                    if -into > DENT_SPEED {
                        hit(-into, l.vel);
                    }
                    l.vel -= n * into * 1.3;
                    l.spin += n.cross(fwd) * into * 0.1;
                }
            }
        }
    }

    // The street.
    let floor = ground_height(pos);
    let grounded = pos.y <= floor;
    if grounded {
        pos.y = floor;
        if -l.vel.y > DENT_SPEED {
            hit(-l.vel.y, l.vel);
        }
        l.vel.y = if l.vel.y < -6.0 { -l.vel.y * 0.25 } else { 0.0 };

        // Wheels roll freely along the car and grip sideways.
        let flat_fwd = Vec3::new(fwd.x, 0.0, fwd.z).normalize_or(Vec3::NEG_Z);
        let along = l.vel.dot(flat_fwd);
        let side = Vec3::new(l.vel.x, 0.0, l.vel.z) - flat_fwd * along;
        let along = along * (1.0 - ROLL_DRAG * dt).max(0.0);
        let side = side * (1.0 - SKID_DRAG * dt).max(0.0);
        l.vel = flat_fwd * along + side + Vec3::Y * l.vel.y;
        l.spin *= (1.0 - 8.0 * dt).max(0.0);

        // Settle back onto the wheels, nose turning to follow where it's dragged.
        let flat_vel = Vec3::new(l.vel.x, 0.0, l.vel.z);
        let face = if flat_vel.length() > 2.0 {
            let v = flat_vel.normalize();
            if v.dot(flat_fwd) >= 0.0 { v } else { -v }
        } else {
            flat_fwd
        };
        let upright = Transform::default().looking_to(face, Vec3::Y).rotation;
        tf.rotation = tf.rotation.slerp(upright, (4.0 * dt).min(1.0));
    } else {
        tf.rotation = (Quat::from_scaled_axis(l.spin * dt) * tf.rotation).normalize();
    }

    let still = grounded && l.vel.length() < 0.5;
    l.rest = if still { l.rest + dt } else { 0.0 };
    tf.translation = pos;
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn car_record_round_trip() {
        let mut car = Car {
            id: 4242,
            legs: 17,
            model: 3,
            paint: 3,
            parts: 0b1_0101,
            path: vec![Vec3::new(1.0, 0.0, 2.0), Vec3::new(3.0, 0.0, 4.0), Vec3::new(5.0, 0.0, 9.0)],
            seg: 1,
            s: 2.5,
            turn: (1, 2),
            speed: 12.0,
            cruise: 14.0,
            node: IVec2::new(-1, 13),
            dir: 3,
            stuck: 0.5,
            ghost: 1.0,
            health: 42.0,
            loose: None,
            half: MODELS[3].2,
        };
        let tf = Transform::from_xyz(5.0, 0.2, -7.0).with_rotation(Quat::from_rotation_y(0.7));
        // Driving, then loose.
        for _ in 0..2 {
            let mut w = Writer::default();
            write_car(&car, &tf, &mut w);
            let (back, back_tf) = read_car(&w.0).expect("reads back");
            assert_eq!((back.id, back.legs, back.model, back.paint, back.parts), (car.id, car.legs, car.model, car.paint, car.parts));
            assert_eq!(back.half, car.half);
            assert_eq!((back.path.clone(), back.seg, back.s, back.turn), (car.path.clone(), car.seg, car.s, car.turn));
            assert_eq!((back.speed, back.cruise, back.node, back.dir), (car.speed, car.cruise, car.node, car.dir));
            assert_eq!((back.stuck, back.ghost, back.health), (car.stuck, car.ghost, car.health));
            assert_eq!(back.loose.as_ref().map(|l| (l.vel, l.spin, l.rest, l.replaced)), car.loose.as_ref().map(|l| (l.vel, l.spin, l.rest, l.replaced)));
            assert_eq!(back_tf.translation, tf.translation);
            assert!(back_tf.rotation.angle_between(tf.rotation) < 1e-5);
            car.loose = Some(Loose { vel: Vec3::new(1.0, 2.0, 3.0), spin: Vec3::Y, rest: 0.25, replaced: true });
        }
        // Garbage and truncation are refused.
        let mut w = Writer::default();
        write_car(&car, &tf, &mut w);
        assert!(read_car(&w.0[..w.0.len() - 1]).is_none());
        assert!(read_car(b"nope").is_none());
    }

    #[test]
    fn every_game_picks_the_same_turns() {
        let make = || Car {
            id: 9, legs: 0, model: 0, paint: 0, parts: ALL_PARTS, half: MODELS[0].2,
            path: vec![lane_point(IVec2::new(6, 6), 0, true), lane_point(IVec2::new(7, 6), 0, false)],
            seg: 0, s: 0.0, turn: (0, 0), speed: 0.0, cruise: 12.0, node: IVec2::new(7, 6), dir: 0,
            stuck: 0.0, ghost: 0.0, health: CAR_HEALTH, loose: None,
        };
        let (mut a, mut b) = (make(), make());
        for _ in 0..20 {
            a.next_path();
            b.next_path();
            assert_eq!((a.node, a.dir, a.path.clone()), (b.node, b.dir, b.path.clone()));
        }
    }
}

// ---------- stealing (see vehicles.rs) ----------

/// What a stolen car needs to keep: (id, model, paint, half size). Also sends a
/// replacement into traffic (if we're the host: otherwise the host does when it hears).
pub(crate) fn take_car(car: &Car, respawns: &mut CarRespawns, host: bool) -> (u16, u8, u8, Vec3) {
    if host && !car.loose.as_ref().is_some_and(|l| l.replaced) {
        respawns.0.push(RESPAWN_DELAY);
    }
    (car.id, car.model, car.paint, car.half)
}

/// The host: someone else took car `id`.
pub(crate) fn car_taken(commands: &mut Commands, cars: &Query<(Entity, &Car)>, respawns: &mut CarRespawns, host: bool, id: u16) {
    if let Some((e, car)) = cars.iter().find(|(_, c)| c.id == id) {
        take_car(car, respawns, host);
        commands.entity(e).despawn();
    }
}

/// Dresses `parent` as a car of this model and paint (for other players' stolen cars).
pub(crate) fn car_visual(commands: &mut Commands, assets: &CarAssets, parent: Entity, model: u8, paint: u8) -> bool {
    if assets.models.is_empty() {
        return false;
    }
    let model = model as usize % MODELS.len();
    let paint = if model == TAXI { assets.taxi_paint.clone() } else { assets.paints[paint as usize % assets.paints.len()].clone() };
    commands.entity(parent).with_children(|c| {
        for (kind, mesh, at) in &assets.models[model].parts {
            c.spawn((Mesh3d(mesh.clone()), MeshMaterial3d(assets.material(*kind, &paint)), *at));
        }
    });
    true
}

/// The sound and shards of a stolen car being wrecked (it's despawned).
pub(crate) fn wreck_stolen(commands: &mut Commands, parts: &MeshParts, children: &Query<&Children>, assets: &DebrisAssets, e: Entity, fling: Vec3) {
    wreck(commands, parts, children, assets, e, fling, &mut rand::rng());
}
