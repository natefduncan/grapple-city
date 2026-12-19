//! What's inside the buildings: offices full of desks, chairs, monitors, partitions,
//! plants and filing cabinets, shops at street level with shelves and a counter, and
//! the people (animals in shirts, like the pedestrians) working there.
//!
//! A building is a closed box until a blast opens it (see city.rs), so nothing inside
//! exists until then. The first time a blast reaches a building, the storeys near it
//! are furnished and staffed; later blasts furnish more storeys as they reach them. A
//! storey's furniture is built from a seed (its lot, building and storey), so it's the
//! same in every game, and blasts that happened before it was furnished (from the
//! city's damage log) have already blown away their share. Each storey's furniture is
//! one vertex-coloured mesh, drawn with the city's own material (so lit or unlit with
//! it: see shadows.rs), and redrawn when some of it goes.
//!
//! Furniture caught in a blast flies off as debris; furniture whose floor is blown out
//! from under it falls. People caught in a blast are thrown about or splattered. Everyone
//! else in a building that's been hit panics: after a moment (longer the further they
//! are from the blast) they drop everything and run for the stairwell in the middle of
//! the building, take the stairs down, burst out of the nearest side and run off down
//! the street. Anyone running over a hole in the floor falls through it; a long fall
//! splatters them, a short one leaves them dazed for a bit before they carry on.
//! Floors furnished a while after the first blast are empty: everyone's already left.
//!
//! People are local to each game: everyone sees the same furniture and the same
//! buildings, but each game runs its own office workers.

use std::collections::HashMap;

use bevy::prelude::*;
use rand::{rngs::StdRng, Rng, SeedableRng};

use crate::{
    city::{face_shade, BuildingPlan, CityMaterials, CityMesh, FloorPlan},
    debris::{self, DebrisAssets, Mayhem, MeshParts},
    pedestrians::{spawn_critter, Critter, PedAssets, CLIP_DAZED, CLIP_FLAIL, CLIP_WALK, CRITTER_STAND},
    sound::{self, Sfx},
    streets::{ground_height, push_sphere_out_of_aabb},
    weapons::{Boom, BLAST_RADIUS},
    City, Player, GRAVITY, PLAYER_RADIUS,
};

/// Storeys whose floor is within this height of a blast get furnished.
const REACH: f32 = 16.0;
/// A building counts as hit by a blast this much beyond the blast's carving radius.
const HIT_REACH: f32 = 2.0;
/// The most people on one storey, and in the whole city.
const PER_FLOOR: usize = 10;
const MAX_WORKERS: usize = 300;
/// Storeys furnished this long after a building was first hit are empty: they've left.
const EVACUATE_FOR: f32 = 90.0;
/// The most pieces of furniture debris from one blast (the rest just goes).
const DEBRIS_PER_BLAST: usize = 90;
/// Running speed range (m/s), and down the stairs.
const RUN: (f32, f32) = (3.4, 5.4);
const STAIRS_SPEED: f32 = 5.0;
/// Panic sets in this long after the blast, plus this per metre away from it.
const PANIC_DELAY: f32 = 0.3;
const PANIC_PER_METRE: f32 = 0.08;
/// Landing faster than this (m/s) splatters them.
const SPLAT_SPEED: f32 = 17.0;
/// Hit by a blast this hard (0..1 of full strength) splatters them.
const SPLAT_BLAST: f32 = 0.6;
const BLAST_PUSH: f32 = 30.0;
/// The player knocks them over going faster than this, and splatters them over SPLAT_SPEED * 2.
const KNOCK_SPEED: f32 = 6.0;
const RADIUS: f32 = 0.35;
const LIE_HEIGHT: f32 = 0.3;
const LIE_TIME: f32 = 2.5;
/// Out in the street, they run for this long, then they're gone.
const FLEE_TIME: f32 = 14.0;
/// The stairwell and lifts in the middle of each building: this wide each way.
const CORE: f32 = 3.2;

pub struct InteriorsPlugin;

impl Plugin for InteriorsPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Interiors>()
            .add_systems(Startup, setup)
            .add_systems(Update, debug_interiors.before(crate::simulate))
            .add_systems(
                Update,
                (on_booms, redraw, (run_workers, bump_workers).chain()).chain().after(crate::simulate),
            );
    }
}

// ---------- furniture ----------

/// A box of furniture, in world space.
#[derive(Clone, Copy, Debug)]
struct Block {
    min: Vec3,
    max: Vec3,
    color: Vec3,
}

/// One piece of furniture: the boxes it's made of, and where it stands.
#[derive(Debug)]
struct Item {
    blocks: Vec<Block>,
    /// The middle of its footprint, on the floor (or on the ceiling, if it hangs).
    foot: Vec3,
    hangs: bool,
}

impl Item {
    fn new(blocks: Vec<Block>, hangs: bool) -> Self {
        let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
        for b in &blocks {
            lo = lo.min(b.min);
            hi = hi.max(b.max);
        }
        let mid = (lo + hi) * 0.5;
        Item { blocks, foot: mid.with_y(if hangs { hi.y } else { lo.y }), hangs }
    }

    fn reaches(&self, at: Vec3, radius: f32) -> bool {
        self.blocks.iter().any(|b| at.clamp(b.min, b.max).distance_squared(at) < radius * radius)
    }

    /// Still held up by the floor under it (or the ceiling over it).
    fn supported(&self, city: &City) -> bool {
        city.solid_at(self.foot + if self.hangs { Vec3::Y * 0.25 } else { Vec3::NEG_Y * 0.25 })
    }
}

/// One storey of a building.
#[derive(Default)]
struct Storey {
    furnished: bool,
    items: Vec<Item>,
    mesh: Option<Entity>,
    dirty: bool,
}

/// A building's inside.
struct Inside {
    plan: BuildingPlan,
    /// The middle of the stairwell, and the door onto it.
    core: Vec2,
    door: Vec2,
    storeys: Vec<Storey>,
    /// When a live blast first hit it.
    alarm: Option<f32>,
}

impl Inside {
    fn new(plan: BuildingPlan) -> Self {
        let lo = plan.min.xz();
        let hi = plan.max.xz();
        let core = (lo + hi) * 0.5;
        let door = core + Vec2::new(0.0, CORE * 0.5 + 0.7);
        let storeys = plan.floors.iter().map(|_| Storey::default()).collect();
        Inside { plan, core, door, storeys, alarm: None }
    }

    fn contains(&self, p: Vec3) -> bool {
        p.cmpge(self.plan.min - Vec3::Y).all() && p.cmple(self.plan.max).all()
    }

    /// The storey `y` is on (the highest whose floor is below it).
    fn storey_at(&self, y: f32) -> Option<usize> {
        self.plan.floors.iter().rposition(|f| f.y <= y + 0.3)
    }
}

/// Every building whose lot has been opened up, by (lot, building).
#[derive(Resource, Default)]
struct Interiors {
    buildings: HashMap<(usize, usize), Inside>,
}

impl Interiors {
    /// Learns a lot's buildings, if we haven't yet.
    fn learn(&mut self, city: &City, lot: usize) {
        if self.buildings.keys().any(|k| k.0 == lot) {
            return;
        }
        for plan in city.plans(lot) {
            self.buildings.insert((plan.lot, plan.building), Inside::new(plan));
        }
    }

    /// The building on the ground under `p` in lot `lot` (where the stairs come out).
    fn base_under(&self, lot: usize, p: Vec2) -> Option<&Inside> {
        self.buildings
            .iter()
            .filter(|(k, b)| k.0 == lot && b.plan.min.y < 1.0)
            .map(|(_, b)| b)
            .find(|b| p.cmpge(b.plan.min.xz()).all() && p.cmple(b.plan.max.xz()).all())
    }
}

#[derive(Resource)]
struct InteriorAssets {
    cube: Handle<Mesh>,
    /// Debris materials, by colour.
    materials: HashMap<[u8; 3], Handle<StandardMaterial>>,
}

fn setup(mut commands: Commands, mut meshes: ResMut<Assets<Mesh>>) {
    commands.insert_resource(InteriorAssets { cube: meshes.add(Cuboid::from_length(1.0)), materials: HashMap::new() });
}

/// The furniture of one storey, the same in every game, and where people sit or stand:
/// (where their feet are, which way they face).
fn furnish(plan: &BuildingPlan, inside: &Inside, storey: usize) -> (Vec<Item>, Vec<(Vec3, Vec3)>) {
    let floor = &plan.floors[storey];
    let seed = (plan.lot as u64) << 40 ^ (plan.building as u64) << 24 ^ storey as u64 ^ 0x5EED_0FF1CE;
    let mut rng = StdRng::seed_from_u64(seed);
    let mut items = Vec::new();
    let mut spots = Vec::new();
    let (lo, hi, y, top) = (floor.min, floor.max, floor.y, floor.ceiling);
    let bx = |min: Vec3, max: Vec3, color: Vec3| Block { min, max, color };
    let at = |x: f32, dy: f32, z: f32| Vec3::new(x, y + dy, z);

    // Carpet (or a shop floor), in tiles, so it can be holed.
    let carpet = if floor.shop {
        Vec3::new(0.78, 0.76, 0.72)
    } else {
        [Vec3::new(0.36, 0.40, 0.48), Vec3::new(0.55, 0.50, 0.42), Vec3::new(0.30, 0.30, 0.32), Vec3::new(0.40, 0.46, 0.40)]
            [rng.random_range(0..4)]
    };
    const TILE: f32 = 2.0;
    let mut tx = lo.x;
    while tx < hi.x - 0.05 {
        let mut tz = lo.y;
        while tz < hi.y - 0.05 {
            let shade = if ((tx / TILE) as i32 + (tz / TILE) as i32) % 2 == 0 { 1.0 } else { 0.94 };
            let (x1, z1) = ((tx + TILE).min(hi.x), (tz + TILE).min(hi.y));
            items.push(Item::new(vec![bx(at(tx, 0.0, tz), at(x1, 0.02, z1), carpet * shade)], false));
            tz += TILE;
        }
        tx += TILE;
    }

    // The stairwell and lifts.
    let core = inside.core;
    let half = CORE * 0.5;
    let concrete = Vec3::new(0.62, 0.61, 0.58);
    let doors = Vec3::new(0.35, 0.37, 0.40);
    let fits_core = hi.x - lo.x > CORE + 3.0 && hi.y - lo.y > CORE + 3.0;
    if fits_core {
        items.push(Item::new(
            vec![
                bx(at(core.x - half, 0.0, core.y - half), Vec3::new(core.x + half, top, core.y + half), concrete),
                bx(at(core.x - 1.1, 0.0, core.y + half), at(core.x - 0.1, 2.1, core.y + half + 0.05), doors),
                bx(at(core.x + 0.1, 0.0, core.y + half), at(core.x + 1.1, 2.1, core.y + half + 0.05), doors),
            ],
            false,
        ));
    }
    let clear_of_core = |x0: f32, z0: f32, x1: f32, z1: f32| {
        let pad = half + 1.2;
        !fits_core || x1 < core.x - pad || x0 > core.x + pad || z1 < core.y - pad || z0 > core.y + pad + 1.0
    };

    if floor.shop {
        shop(&mut items, &mut spots, floor, &clear_of_core, &mut rng);
        return (items, spots);
    }

    // Desk pods: two desks back to back with a partition between, chairs either side.
    let wood = [Vec3::new(0.62, 0.48, 0.32), Vec3::new(0.86, 0.85, 0.80), Vec3::new(0.45, 0.33, 0.22)][rng.random_range(0..3)];
    let seat = [Vec3::new(0.15, 0.25, 0.55), Vec3::new(0.60, 0.15, 0.12), Vec3::new(0.18, 0.18, 0.20), Vec3::new(0.20, 0.45, 0.30)]
        [rng.random_range(0..4)];
    let metal = Vec3::new(0.55, 0.56, 0.58);
    let screen = Vec3::new(0.07, 0.08, 0.10);
    let fabric = Vec3::new(0.46, 0.50, 0.56);
    let light = Vec3::splat(2.1); // bright from below (see face_shade), so it blooms

    // Leave a corner for a meeting table on big floors.
    let meeting = (hi.x - lo.x > 18.0 && hi.y - lo.y > 14.0).then(|| (Vec2::new(hi.x - 6.5, hi.y - 5.0), Vec2::new(hi.x - 0.8, hi.y - 0.8)));
    let clear_of_meeting = |x0: f32, z0: f32, x1: f32, z1: f32| {
        meeting.is_none_or(|(m0, m1)| x1 < m0.x || x0 > m1.x || z1 < m0.y || z0 > m1.y)
    };

    let desk = |items: &mut Vec<Item>, x: f32, z0: f32, screen_far: bool| {
        let z1 = z0 + 0.8;
        let (mz0, mz1) = if screen_far { (z1 - 0.2, z1 - 0.16) } else { (z0 + 0.16, z0 + 0.2) };
        items.push(Item::new(
            vec![
                bx(at(x, 0.72, z0), at(x + 1.6, 0.77, z1), wood),
                bx(at(x, 0.0, z0 + 0.05), at(x + 0.05, 0.72, z1 - 0.05), metal),
                bx(at(x + 1.55, 0.0, z0 + 0.05), at(x + 1.6, 0.72, z1 - 0.05), metal),
                bx(at(x + 0.5, 0.85, mz0), at(x + 1.1, 1.2, mz1), screen),
                bx(at(x + 0.77, 0.77, mz0 - 0.03), at(x + 0.83, 0.85, mz1 + 0.03), screen),
            ],
            false,
        ));
    };
    // A chair at (cx, cz), its back towards `back` (-1 or +1 along z).
    let chair = |items: &mut Vec<Item>, cx: f32, cz: f32, back: f32| {
        let bz = cz + back * 0.25;
        let (bz0, bz1) = if back < 0.0 { (bz, bz + 0.06) } else { (bz - 0.06, bz) };
        items.push(Item::new(
            vec![
                bx(at(cx - 0.25, 0.42, cz - 0.25), at(cx + 0.25, 0.5, cz + 0.25), seat),
                bx(at(cx - 0.25, 0.5, bz0), at(cx + 0.25, 1.05, bz1), seat),
                bx(at(cx - 0.03, 0.0, cz - 0.03), at(cx + 0.03, 0.42, cz + 0.03), metal),
            ],
            false,
        ));
    };
    let mut x = lo.x + 1.4;
    while x + 1.6 <= hi.x - 1.0 {
        let mut z = lo.y + 1.6;
        while z + 1.8 <= hi.y - 1.2 {
            let (x1, z1) = (x + 1.6, z + 1.8);
            if clear_of_core(x, z - 0.8, x1, z1 + 0.8) && clear_of_meeting(x, z - 0.8, x1, z1 + 0.8) {
                desk(&mut items, x, z, true);
                desk(&mut items, x, z + 1.0, false);
                items.push(Item::new(vec![bx(at(x - 0.05, 0.0, z + 0.85), at(x1 + 0.05, 1.15, z + 0.95), fabric)], false));
                let cx = x + 0.8;
                // Now and then a chair's been wheeled off somewhere.
                if rng.random_bool(0.9) {
                    chair(&mut items, cx + rng.random_range(-0.15..0.15), z - 0.5, -1.0);
                }
                if rng.random_bool(0.9) {
                    chair(&mut items, cx + rng.random_range(-0.15..0.15), z1 + 0.5, 1.0);
                }
                spots.push((at(cx, 0.0, z - 0.55), Vec3::Z));
                spots.push((at(cx, 0.0, z1 + 0.55), Vec3::NEG_Z));
                let (lx, lz) = (cx, z + 0.9);
                items.push(Item::new(vec![bx(Vec3::new(lx - 0.6, top - 0.04, lz - 0.3), Vec3::new(lx + 0.6, top, lz + 0.3), light)], true));
            }
            z += 4.2;
        }
        x += 3.0;
    }

    if let Some((m0, m1)) = meeting {
        let c = (m0 + m1) * 0.5;
        items.push(Item::new(
            vec![
                bx(at(c.x - 1.8, 0.72, c.y - 0.7), at(c.x + 1.8, 0.78, c.y + 0.7), wood),
                bx(at(c.x - 1.4, 0.0, c.y - 0.2), at(c.x + 1.4, 0.72, c.y + 0.2), metal),
            ],
            false,
        ));
        for i in 0..3 {
            let cx = c.x - 1.2 + i as f32 * 1.2;
            chair(&mut items, cx, c.y - 1.15, -1.0);
            chair(&mut items, cx, c.y + 1.15, 1.0);
            spots.push((at(cx, 0.0, c.y - 1.2), Vec3::Z));
        }
        items.push(Item::new(vec![bx(Vec3::new(c.x - 1.0, top - 0.04, c.y - 0.4), Vec3::new(c.x + 1.0, top, c.y + 0.4), light)], true));
    }

    // Filing cabinets along one wall, plants in the corners, a water cooler by the lifts.
    let grey = Vec3::new(0.50, 0.52, 0.54);
    let mut cz = lo.y + 1.5;
    while cz + 0.6 < hi.y - 1.5 {
        if rng.random_bool(0.6) && clear_of_meeting(lo.x, cz, lo.x + 0.6, cz + 0.6) {
            items.push(Item::new(vec![bx(at(lo.x + 0.05, 0.0, cz), at(lo.x + 0.6, 1.3, cz + 0.55), grey)], false));
        }
        cz += 0.7;
    }
    let pot = Vec3::new(0.62, 0.32, 0.20);
    let leaves = Vec3::new(0.18, 0.45, 0.16);
    for (px, pz) in [(lo.x + 0.4, lo.y + 0.4), (hi.x - 0.4, lo.y + 0.4), (lo.x + 0.4, hi.y - 0.4), (hi.x - 0.4, hi.y - 0.4)] {
        if clear_of_meeting(px - 0.3, pz - 0.3, px + 0.3, pz + 0.3) {
            let h = rng.random_range(0.9..1.5);
            items.push(Item::new(
                vec![
                    bx(at(px - 0.2, 0.0, pz - 0.2), at(px + 0.2, 0.45, pz + 0.2), pot),
                    bx(at(px - 0.3, 0.45, pz - 0.3), at(px + 0.3, h, pz + 0.3), leaves),
                ],
                false,
            ));
        }
    }
    if fits_core {
        let (wx, wz) = (core.x + half + 0.5, core.y + half + 0.3);
        items.push(Item::new(
            vec![
                bx(at(wx - 0.17, 0.0, wz - 0.17), at(wx + 0.17, 1.0, wz + 0.17), Vec3::new(0.9, 0.9, 0.88)),
                bx(at(wx - 0.14, 1.0, wz - 0.14), at(wx + 0.14, 1.4, wz + 0.14), Vec3::new(0.45, 0.65, 0.95)),
            ],
            false,
        ));
    }
    (items, spots)
}

/// A shop: shelves of goods, a counter by the front, a shopkeeper and a few customers.
fn shop(
    items: &mut Vec<Item>,
    spots: &mut Vec<(Vec3, Vec3)>,
    floor: &FloorPlan,
    clear_of_core: &impl Fn(f32, f32, f32, f32) -> bool,
    rng: &mut StdRng,
) {
    let (lo, hi, y) = (floor.min, floor.max, floor.y);
    let at = |x: f32, dy: f32, z: f32| Vec3::new(x, y + dy, z);
    let bx = |min: Vec3, max: Vec3, color: Vec3| Block { min, max, color };
    let frame = Vec3::new(0.70, 0.70, 0.72);
    let goods = [
        Vec3::new(0.85, 0.25, 0.20),
        Vec3::new(0.95, 0.75, 0.20),
        Vec3::new(0.25, 0.55, 0.85),
        Vec3::new(0.30, 0.70, 0.35),
        Vec3::new(0.90, 0.90, 0.88),
        Vec3::new(0.60, 0.35, 0.65),
    ];
    // The counter, just inside the front, with a till on it.
    let (cx, cz) = (lo.x + 1.5, lo.y + 1.5);
    items.push(Item::new(
        vec![
            bx(at(cx, 0.0, cz), at(cx + 2.6, 1.0, cz + 0.8), Vec3::new(0.50, 0.36, 0.24)),
            bx(at(cx + 0.3, 1.0, cz + 0.2), at(cx + 0.8, 1.25, cz + 0.6), Vec3::new(0.12, 0.12, 0.14)),
        ],
        false,
    ));
    spots.push((at(cx + 1.3, 0.0, cz + 1.4), Vec3::NEG_Z));
    // Rows of shelving behind it.
    let mut z = lo.y + 4.0;
    while z + 0.6 < hi.y - 1.0 {
        let mut x = lo.x + 1.2;
        while x + 2.0 < hi.x - 1.0 {
            let len = (hi.x - 1.0 - x).min(4.0);
            if clear_of_core(x, z, x + len, z + 0.6) {
                let mut blocks = vec![bx(at(x, 0.0, z + 0.2), at(x + len, 1.7, z + 0.4), frame)];
                for k in 0..3 {
                    let h = 0.2 + k as f32 * 0.5;
                    let color = goods[rng.random_range(0..goods.len())];
                    blocks.push(bx(at(x + 0.05, h, z), at(x + len - 0.05, h + 0.3, z + 0.6), color));
                }
                items.push(Item::new(blocks, false));
                if rng.random_bool(0.35) {
                    spots.push((at(x + rng.random_range(0.3..len - 0.3), 0.0, z - 0.6), Vec3::Z));
                }
            }
            x += len + 1.6;
        }
        z += 2.6;
    }
}

/// Draws a storey's furniture as one mesh.
fn storey_mesh(items: &[Item]) -> CityMesh {
    let mut m = CityMesh::default();
    for item in items {
        for b in &item.blocks {
            add_block(&mut m, b);
        }
    }
    m
}

fn add_block(m: &mut CityMesh, b: &Block) {
    let (lo, hi) = (b.min, b.max);
    let c = |x: bool, y: bool, z: bool| Vec3::new(if x { hi.x } else { lo.x }, if y { hi.y } else { lo.y }, if z { hi.z } else { lo.z });
    let faces = [
        (Vec3::X, [c(true, false, false), c(true, true, false), c(true, true, true), c(true, false, true)]),
        (Vec3::NEG_X, [c(false, false, false), c(false, false, true), c(false, true, true), c(false, true, false)]),
        (Vec3::Y, [c(false, true, false), c(false, true, true), c(true, true, true), c(true, true, false)]),
        (Vec3::NEG_Y, [c(false, false, false), c(true, false, false), c(true, false, true), c(false, false, true)]),
        (Vec3::Z, [c(false, false, true), c(true, false, true), c(true, true, true), c(false, true, true)]),
        (Vec3::NEG_Z, [c(false, false, false), c(false, true, false), c(true, true, false), c(true, false, false)]),
    ];
    for (n, mut q) in faces {
        // Counter-clockwise from outside.
        if (q[1] - q[0]).cross(q[2] - q[0]).dot(n) < 0.0 {
            q.reverse();
        }
        let col = b.color * face_shade(n);
        m.quad(q, n, [col; 4]);
    }
}

/// A storey's furniture mesh.
#[derive(Component)]
struct FurnitureMesh;

/// Redraws storeys whose furniture changed.
fn redraw(
    mut commands: Commands,
    mut interiors: ResMut<Interiors>,
    mut meshes: ResMut<Assets<Mesh>>,
    mats: Res<CityMaterials>,
) {
    for inside in interiors.buildings.values_mut() {
        for storey in inside.storeys.iter_mut().filter(|s| s.dirty) {
            storey.dirty = false;
            if let Some(e) = storey.mesh.take() {
                commands.entity(e).despawn();
            }
            if storey.items.is_empty() {
                continue;
            }
            let mesh = meshes.add(storey_mesh(&storey.items).into_mesh());
            storey.mesh = Some(commands.spawn((FurnitureMesh, Mesh3d(mesh), MeshMaterial3d(mats.plain()), Transform::default())).id());
        }
    }
}

// ---------- the people ----------

/// Someone at work, or getting out.
#[derive(Component)]
pub(crate) struct Worker {
    /// Their building: (lot, building).
    key: (usize, usize),
    doing: Doing,
    speed: f32,
    /// Runs with arms windmilling rather than just running.
    flail: bool,
    /// For their fidgeting at the desk.
    phase: f32,
}

enum Doing {
    /// At their desk, facing `face`; `panic` counts down once the alarm's gone up.
    Working { face: Vec3, panic: Option<f32> },
    /// Running across their floor to the stairwell door.
    ToStairs { to: Vec3 },
    /// Down the stairs to street level, then out at `exit`.
    Stairs { bottom: f32, exit: Vec3 },
    /// Across the ground floor and out.
    ToExit { to: Vec3, out: Vec3 },
    /// Away down the street.
    Fleeing { dir: Vec3, timer: f32 },
    Falling { vel: Vec3 },
    Lying { timer: f32 },
}

/// Furnishes and staffs storeys near each blast, blows furniture and people about,
/// drops what's lost its floor, and sounds the alarm.
#[allow(clippy::too_many_arguments)]
fn on_booms(
    mut commands: Commands,
    time: Res<Time>,
    mut booms: MessageReader<Boom>,
    city: Res<City>,
    mut interiors: ResMut<Interiors>,
    mut assets: ResMut<InteriorAssets>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    peds: Option<Res<PedAssets>>,
    mut workers: Query<(Entity, &mut Worker, &Transform)>,
    mut splat: Splat,
) {
    let now = time.elapsed_secs();
    let mut rng = rand::rng();
    let mut count = workers.iter().count();
    for boom in booms.read() {
        let mut lots = city.lots_near(boom.at, boom.radius + HIT_REACH);
        lots.retain(|&lot| !city.plans(lot).is_empty());
        for &lot in &lots {
            interiors.learn(&city, lot);
        }
        let mut debris_left = DEBRIS_PER_BLAST;
        let interiors = &mut *interiors;
        let hit: Vec<(usize, usize)> = interiors
            .buildings
            .iter()
            .filter(|(k, b)| lots.contains(&k.0) && boom.at.clamp(b.plan.min, b.plan.max).distance(boom.at) < boom.radius + HIT_REACH)
            .map(|(k, _)| *k)
            .collect();
        for key in &hit {
            let inside = interiors.buildings.get_mut(key).unwrap();
            if boom.live && inside.alarm.is_none() {
                inside.alarm = Some(now);
            }
            let staffed = boom.live && inside.alarm.is_some_and(|t| now - t < EVACUATE_FOR);
            // Earlier blasts near this building, which storeys furnished now have missed.
            let earlier: Vec<(Vec3, f32)> = city
                .damage
                .chunk(0, city.damage.len())
                .filter(|&(at, r)| (at, r) != (boom.at, boom.radius))
                .filter(|&(at, r)| at.clamp(inside.plan.min, inside.plan.max).distance(at) < r)
                .collect();
            for s in 0..inside.storeys.len() {
                let floor_y = inside.plan.floors[s].y;
                if inside.storeys[s].furnished || (floor_y - boom.at.y).abs() > REACH {
                    continue;
                }
                let (mut items, mut spots) = furnish(&inside.plan, inside, s);
                items.retain(|item| !earlier.iter().any(|&(at, r)| item.reaches(at, r)));
                let storey = &mut inside.storeys[s];
                storey.furnished = true;
                storey.items = items;
                storey.dirty = true;
                if staffed && let Some(peds) = &peds {
                    let crowd = rng.random_range(PER_FLOOR / 2..=PER_FLOOR).min(spots.len()).min(MAX_WORKERS.saturating_sub(count));
                    for _ in 0..crowd {
                        let (foot, face) = spots.swap_remove(rng.random_range(0..spots.len()));
                        let delay = PANIC_DELAY + foot.distance(boom.at) * PANIC_PER_METRE + rng.random_range(0.0..0.8);
                        let tf = Transform::from_translation(foot + Vec3::Y * CRITTER_STAND).looking_to(face, Vec3::Y);
                        let worker = Worker {
                            key: *key,
                            doing: Doing::Working { face, panic: Some(delay) },
                            speed: rng.random_range(RUN.0..RUN.1),
                            flail: rng.random_bool(0.4),
                            phase: rng.random_range(0.0..10.0),
                        };
                        spawn_critter(&mut commands, peds, &mut rng, tf, worker);
                        count += 1;
                    }
                }
            }
        }

        // Furniture caught in the blast, or left with nothing under it.
        for &lot in &lots {
            for (k, inside) in interiors.buildings.iter_mut() {
                if k.0 != lot {
                    continue;
                }
                for storey in inside.storeys.iter_mut().filter(|s| s.furnished) {
                    let before = storey.items.len();
                    let mut kept = Vec::with_capacity(before);
                    for item in storey.items.drain(..) {
                        let blown = item.reaches(boom.at, boom.radius);
                        if !blown && item.supported(&city) {
                            kept.push(item);
                            continue;
                        }
                        if !boom.live {
                            continue;
                        }
                        for b in &item.blocks {
                            if debris_left == 0 {
                                break;
                            }
                            debris_left -= 1;
                            let centre = (b.min + b.max) * 0.5;
                            let size = (b.max - b.min).max(Vec3::splat(0.03));
                            let vel = if blown {
                                let f = (1.0 - centre.distance(boom.at) / (boom.radius * 1.5)).max(0.1);
                                (centre - boom.at).normalize_or(Vec3::Y) * BLAST_PUSH * f + Vec3::Y * 4.0
                            } else {
                                Vec3::ZERO
                            };
                            let key = (b.color.clamp(Vec3::ZERO, Vec3::ONE) * 255.0).as_uvec3().to_array().map(|v| v as u8);
                            let mat = assets
                                .materials
                                .entry(key)
                                .or_insert_with(|| materials.add(Color::linear_rgb(b.color.x, b.color.y, b.color.z)))
                                .clone();
                            let tf = Transform::from_translation(centre).with_scale(size);
                            let radius = (size.min_element() * 0.5).clamp(0.03, 0.4);
                            debris::spawn_piece(&mut commands, assets.cube.clone(), mat, tf, vel, radius, &mut rng);
                        }
                    }
                    storey.items = kept;
                    if storey.items.len() != before {
                        storey.dirty = true;
                    }
                }
            }
        }

        // People.
        if !boom.live {
            continue;
        }
        for (e, mut w, tf) in &mut workers {
            let d = tf.translation.distance(boom.at);
            let f = 1.0 - d / BLAST_RADIUS;
            if f > SPLAT_BLAST {
                splat.splat(e, tf.translation, (tf.translation - boom.at).normalize_or(Vec3::Y) * BLAST_PUSH, &mut rng);
                continue;
            }
            if f > 0.0 {
                let away = (tf.translation - boom.at).normalize_or(Vec3::Y);
                w.doing = Doing::Falling { vel: away * BLAST_PUSH * f + Vec3::Y * (5.0 + 8.0 * f) };
            } else if hit.contains(&w.key)
                && let Doing::Working { panic: panic @ None, .. } = &mut w.doing
            {
                *panic = Some(PANIC_DELAY + d * PANIC_PER_METRE + rng.random_range(0.0..0.8));
            }
        }
    }
}

/// Splattering someone.
#[derive(bevy::ecs::system::SystemParam)]
struct Splat<'w, 's> {
    commands: Commands<'w, 's>,
    parts: MeshParts<'w, 's>,
    children: Query<'w, 's, &'static Children>,
    debris: Res<'w, DebrisAssets>,
    mayhem: ResMut<'w, Mayhem>,
}

impl Splat<'_, '_> {
    fn splat(&mut self, e: Entity, at: Vec3, vel: Vec3, rng: &mut impl Rng) {
        debris::shatter(&mut self.commands, &self.parts, &self.children, e, vel, 7.0, 0.18, rng);
        debris::burst(&mut self.commands, &self.debris, None, at, vel * 0.8, 14, 7.0, rng);
        sound::play(&mut self.commands, Sfx::Splat, Some(at), 0.8);
        self.mayhem.splattered += 1;
        self.commands.entity(e).despawn();
    }
}

/// Moves everyone along: working, running for it, falling, lying there.
#[allow(clippy::too_many_arguments)]
fn run_workers(
    mut commands: Commands,
    time: Res<Time>,
    city: Res<City>,
    interiors: Res<Interiors>,
    camera: Single<&Transform, (With<Camera3d>, Without<Worker>)>,
    mut workers: Query<(Entity, &mut Worker, &mut Critter, &mut Transform)>,
    mut splat: Splat,
) {
    // Movement takes small steps; waiting goes by the clock, however slow the frames.
    let dt = time.delta_secs().min(0.05);
    let real_dt = time.delta_secs().min(0.5);
    let t = time.elapsed_secs();
    let mut rng = rand::rng();
    let supported = |p: Vec3| {
        let probe = p - Vec3::Y * (CRITTER_STAND + 0.25);
        city.solid_at(probe) || probe.y <= ground_height(probe) + 0.3
    };
    // Towards `to` along the floor; true once there.
    let run = |tf: &mut Transform, to: Vec3, speed: f32| {
        let off = (to - tf.translation).with_y(0.0);
        let step = speed * dt;
        let dir = off.normalize_or_zero();
        if dir != Vec3::ZERO {
            let face = Transform::default().looking_to(dir, Vec3::Y).rotation;
            tf.rotation = tf.rotation.slerp(face, (10.0 * dt).min(1.0));
        }
        if off.length() <= step {
            tf.translation += off;
            true
        } else {
            tf.translation += dir * step;
            false
        }
    };

    for (e, mut w, mut anim, mut tf) in &mut workers {
        let w = &mut *w;
        let running = if w.flail { (CLIP_FLAIL, 1.6) } else { (CLIP_WALK, w.speed / 1.4) };
        let inside = interiors.buildings.get(&w.key);
        let mut next: Option<Doing> = None;
        match &mut w.doing {
            Doing::Working { face, panic } => {
                (anim.clip, anim.speed) = (CLIP_WALK, 0.0);
                // A little fidget: typing, looking about.
                let sway = (t * 1.3 + w.phase).sin() * 0.08;
                tf.rotation = Transform::default().looking_to(*face, Vec3::Y).rotation * Quat::from_rotation_y(sway);
                if let Some(left) = panic {
                    *left -= real_dt;
                    if *left <= 0.0 {
                        next = Some(match inside {
                            Some(b) => head_out(b, &interiors, tf.translation),
                            None => Doing::Fleeing { dir: tf.forward().as_vec3().with_y(0.0).normalize_or(Vec3::X), timer: 0.0 },
                        });
                    }
                }
            }
            Doing::ToStairs { to } => {
                (anim.clip, anim.speed) = running;
                if run(&mut tf, *to, w.speed) {
                    next = Some(match inside {
                        Some(b) => {
                            let (bottom, exit) = way_out(b, &interiors);
                            Doing::Stairs { bottom, exit }
                        }
                        None => Doing::Fleeing { dir: Vec3::X, timer: 0.0 },
                    });
                }
            }
            Doing::Stairs { bottom, exit } => {
                (anim.clip, anim.speed) = (CLIP_WALK, 2.5);
                tf.translation.y -= STAIRS_SPEED * dt;
                if tf.translation.y <= *bottom + CRITTER_STAND {
                    tf.translation.y = *bottom + CRITTER_STAND;
                    let out = (*exit - tf.translation).with_y(0.0).normalize_or(Vec3::X);
                    next = Some(Doing::ToExit { to: *exit, out });
                }
            }
            Doing::ToExit { to, out } => {
                (anim.clip, anim.speed) = running;
                let arrived = run(&mut tf, *to, w.speed);
                let outside = inside.is_none_or(|b| !b.contains(tf.translation));
                if arrived || outside {
                    next = Some(Doing::Fleeing { dir: *out, timer: 0.0 });
                }
            }
            Doing::Fleeing { dir, timer } => {
                (anim.clip, anim.speed) = running;
                *timer += real_dt;
                let to = tf.translation + *dir * 10.0;
                run(&mut tf, to, w.speed);
                tf.translation.y = ground_height(tf.translation) + CRITTER_STAND;
                if *timer > FLEE_TIME || tf.translation.distance(camera.translation) > 150.0 {
                    commands.entity(e).despawn();
                }
                continue;
            }
            Doing::Falling { vel } => {
                (anim.clip, anim.speed) = (CLIP_FLAIL, 1.0);
                vel.y -= GRAVITY * dt;
                let mut pos = tf.translation + *vel * dt;
                let mut landed = None;
                for &(min, max) in city.boxes_near(pos) {
                    if let Some((p, n)) = push_sphere_out_of_aabb(pos, RADIUS, min, max) {
                        pos = p;
                        let into = vel.dot(n);
                        if into < 0.0 {
                            if n.y > 0.5 {
                                landed = Some(landed.unwrap_or(0.0f32).max(-into));
                            }
                            *vel -= n * into * 1.3;
                        }
                    }
                }
                let floor = ground_height(pos) + LIE_HEIGHT;
                if pos.y <= floor {
                    pos.y = floor;
                    landed = Some(landed.unwrap_or(0.0f32).max(-vel.y));
                }
                tf.translation = pos;
                let flat = vel.with_y(0.0).normalize_or(Vec3::X);
                let axis = flat.cross(Vec3::NEG_Y).normalize_or(Vec3::Z);
                tf.rotation = (Quat::from_axis_angle(axis, 7.0 * dt) * tf.rotation).normalize();
                if let Some(speed) = landed.filter(|_| vel.y <= 0.5) {
                    if speed > SPLAT_SPEED {
                        splat.splat(e, pos, *vel * 0.5, &mut rng);
                        continue;
                    }
                    *vel = Vec3::ZERO;
                    next = Some(Doing::Lying { timer: 0.0 });
                }
            }
            Doing::Lying { timer } => {
                (anim.clip, anim.speed) = (CLIP_DAZED, 1.0);
                *timer += real_dt;
                let up = tf.rotation * Vec3::Y;
                let flat = up.with_y(0.0).normalize_or(Vec3::X);
                tf.rotation = tf.rotation.slerp(Quat::from_rotation_arc(Vec3::Y, flat), (6.0 * dt).min(1.0));
                if !supported(tf.translation + Vec3::Y * (CRITTER_STAND - LIE_HEIGHT)) {
                    next = Some(Doing::Falling { vel: Vec3::ZERO });
                } else if *timer > LIE_TIME {
                    // Back on their feet, and still getting out.
                    tf.translation.y += CRITTER_STAND - LIE_HEIGHT;
                    tf.rotation = Transform::default().looking_to(flat, Vec3::Y).rotation;
                    let p = tf.translation;
                    let here = city.lot_at(p).and_then(|lot| {
                        interiors.buildings.iter().find(|(k, b)| k.0 == lot && b.contains(p)).map(|(k, _)| *k)
                    });
                    next = Some(match here.and_then(|k| interiors.buildings.get(&k).map(|b| (k, b))) {
                        Some((k, b)) => {
                            w.key = k;
                            head_out(b, &interiors, p)
                        }
                        None => Doing::Fleeing { dir: flat, timer: 0.0 },
                    });
                }
            }
        }
        // Anyone on their feet indoors whose floor has gone falls through.
        let standing = matches!(w.doing, Doing::Working { .. } | Doing::ToStairs { .. } | Doing::ToExit { .. });
        if next.is_none() && standing && !supported(tf.translation) {
            let vel = match &w.doing {
                Doing::Working { .. } => Vec3::ZERO,
                _ => tf.forward().as_vec3() * w.speed,
            };
            next = Some(Doing::Falling { vel });
        }
        if let Some(n) = next {
            w.doing = n;
        }
    }
}

/// Where someone at `p` in building `b` heads first when they panic.
fn head_out(b: &Inside, interiors: &Interiors, p: Vec3) -> Doing {
    let storey = b.storey_at(p.y - CRITTER_STAND).unwrap_or(0);
    let (bottom, exit) = way_out(b, interiors);
    if storey == 0 && b.plan.min.y < 1.0 {
        // Already on the ground floor: straight out.
        let out = (exit - p).with_y(0.0).normalize_or(Vec3::X);
        return Doing::ToExit { to: exit.with_y(bottom + CRITTER_STAND), out };
    }
    Doing::ToStairs { to: Vec3::new(b.door.x, p.y, b.door.y) }
}

/// The bottom of the stairs (the floor of the street-level storey below the building's
/// stairwell), and the way out of the building at the bottom.
fn way_out(b: &Inside, interiors: &Interiors) -> (f32, Vec3) {
    let base = interiors.base_under(b.plan.lot, b.core).unwrap_or(b);
    let bottom = base.plan.floors.first().map_or(base.plan.min.y + 0.5, |f| f.y);
    // Out through the nearest wall, and a couple of metres beyond it.
    let (lo, hi) = (base.plan.min.xz(), base.plan.max.xz());
    let c = b.door;
    let gaps = [(c.x - lo.x, Vec2::NEG_X), (hi.x - c.x, Vec2::X), (c.y - lo.y, Vec2::NEG_Y), (hi.y - c.y, Vec2::Y)];
    let (gap, dir) = gaps.into_iter().min_by(|a, b| a.0.total_cmp(&b.0)).unwrap();
    let out = c + dir * (gap + 2.0);
    (bottom, Vec3::new(out.x, bottom + CRITTER_STAND, out.y))
}

/// The player bowls people over (or splatters them, going fast enough).
fn bump_workers(
    mut player: Single<(&mut Player, &Transform), Without<Worker>>,
    mut workers: Query<(Entity, &mut Worker, &Transform)>,
    mut splat: Splat,
) {
    let (ref mut p, ptf) = *player;
    let speed = p.vel.length();
    if speed < KNOCK_SPEED {
        return;
    }
    let mut rng = rand::rng();
    for (e, mut w, tf) in &mut workers {
        if matches!(w.doing, Doing::Falling { .. } | Doing::Stairs { .. }) {
            continue;
        }
        if tf.translation.distance(ptf.translation) > PLAYER_RADIUS + RADIUS {
            continue;
        }
        if speed > SPLAT_SPEED * 2.0 {
            splat.splat(e, tf.translation, p.vel, &mut rng);
        } else {
            w.doing = Doing::Falling { vel: p.vel * 1.1 + Vec3::Y * (3.0 + speed * 0.1) };
        }
        p.vel *= 0.95;
    }
}

/// With GRAPPLE_AUTOPILOT=<dir> GRAPPLE_AUTOPILOT_TEST=interiors: blow a hole in the
/// side of a building, look in, and watch everyone get out. Logs how many people there
/// are and what they're doing, and saves screenshots.
#[allow(clippy::too_many_arguments)]
fn debug_interiors(
    mut commands: Commands,
    time: Res<Time>,
    city: Res<City>,
    interiors: Res<Interiors>,
    mut blasts: ResMut<crate::weapons::Blasts>,
    mut rig: ResMut<crate::CamRig>,
    mut player: Single<(&mut Player, &mut Transform), Without<Worker>>,
    workers: Query<(&Worker, &Transform)>,
    mut target: Local<Option<(Vec3, Vec3)>>,
    mut stage: Local<u32>,
    mut exit: MessageWriter<AppExit>,
) {
    let Ok(dir) = std::env::var("GRAPPLE_AUTOPILOT") else {
        return;
    };
    if std::env::var("GRAPPLE_AUTOPILOT_TEST").as_deref() != Ok("interiors") {
        return;
    }
    let shot = |commands: &mut Commands, name: &str| {
        commands
            .spawn(bevy::render::view::screenshot::Screenshot::primary_window())
            .observe(bevy::render::view::screenshot::save_to_disk(format!("{dir}/shot_{name}.png")));
    };
    let report = |label: &str| {
        let mut doing: HashMap<&str, usize> = HashMap::new();
        for (w, _) in &workers {
            let name = match w.doing {
                Doing::Working { panic: None, .. } => "working",
                Doing::Working { .. } => "about to panic",
                Doing::ToStairs { .. } => "running for the stairs",
                Doing::Stairs { .. } => "on the stairs",
                Doing::ToExit { .. } => "running for the door",
                Doing::Fleeing { .. } => "fleeing",
                Doing::Falling { .. } => "falling",
                Doing::Lying { .. } => "lying dazed",
            };
            *doing.entry(name).or_default() += 1;
        }
        let storeys: usize = interiors.buildings.values().map(|b| b.storeys.iter().filter(|s| s.furnished).count()).sum();
        let items: usize = interiors.buildings.values().flat_map(|b| &b.storeys).map(|s| s.items.len()).sum();
        info!("interiors test ({label}): {} people {doing:?}; {storeys} storeys furnished, {items} pieces of furniture", workers.iter().count());
    };
    let t = time.elapsed_secs();
    let (ref mut p, ref mut tf) = *player;
    // Hold still, looking in.
    p.vel = Vec3::ZERO;
    match *stage {
        0 if t > 1.0 => {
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
                info!("interiors test: no suitable building");
                exit.write(AppExit::Success);
                *stage = 99;
                return;
            };
            info!("interiors test: target {min} .. {max}");
            *stage = 1;
        }
        1 if t > 1.5 => {
            let (min, max) = target.unwrap();
            let mid = (min.z + max.z) * 0.5;
            blasts.0.push(Vec3::new(max.x, 9.0, mid));
            blasts.0.push(Vec3::new(max.x, 9.0, mid + 5.0));
            *stage = 2;
        }
        2 if t > 1.7 => {
            let (_, max) = target.unwrap();
            let (min, _) = target.unwrap();
            let mid = (min.z + max.z) * 0.5;
            // Across the street, up level with the hole, looking in.
            tf.translation = Vec3::new(max.x + 13.0, 9.5, mid + 2.5);
            rig.yaw = std::f32::consts::FRAC_PI_2;
            rig.pitch = -0.05;
            report("just after the blast");
            *stage = 3;
        }
        3 if t > 2.1 => {
            shot(&mut commands, "interior_blast");
            *stage = 4;
        }
        4 if t > 3.6 => {
            report("panic");
            shot(&mut commands, "interior_panic");
            *stage = 5;
        }
        5 if t > 9.0 => {
            report("getting out");
            let (min, max) = target.unwrap();
            // Down in the street, looking at the building.
            tf.translation = Vec3::new(max.x + 16.0, 1.2, (min.z + max.z) * 0.5 - 10.0);
            rig.yaw = 2.2;
            rig.pitch = 0.1;
            *stage = 6;
        }
        6 if t > 9.5 => {
            shot(&mut commands, "interior_street");
            *stage = 7;
        }
        7 if t > 20.0 => {
            report("later");
            exit.write(AppExit::Success);
            *stage = 99;
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A building opened up by a blast, and its inside.
    fn opened() -> (City, Inside) {
        let mut city = crate::city::test_city();
        let at = Vec3::new(38.0, 7.0, -30.5);
        city.blast(at, 3.5);
        let plan = city.plans(city.lot_at(at).unwrap()).into_iter().find(|p| p.floors.len() > 3).expect("a tall building");
        (city, Inside::new(plan))
    }

    #[test]
    fn every_storey_is_furnished_the_same_way_every_time() {
        let (city, inside) = opened();
        for s in 0..inside.storeys.len() {
            let (items, spots) = furnish(&inside.plan, &inside, s);
            let (again, _) = furnish(&inside.plan, &inside, s);
            assert_eq!(format!("{items:?}"), format!("{again:?}"));
            assert!(items.len() > 20, "storey {s}: only {} items", items.len());
            assert!(!spots.is_empty(), "storey {s}: nowhere for anyone");
            let f = &inside.plan.floors[s];
            for item in &items {
                for b in &item.blocks {
                    let inside_walls = b.min.xz().cmpge(f.min - 0.01).all() && b.max.xz().cmple(f.max + 0.2).all();
                    assert!(inside_walls && b.min.y >= f.y - 0.01 && b.max.y <= f.ceiling + 0.01, "storey {s}: {b:?} sticks out of {f:?}");
                }
            }
            // Away from the blast, everything has a floor under it.
            if (f.y - 7.0).abs() > 6.0 {
                assert!(items.iter().all(|i| i.supported(&city)), "storey {s} has furniture in mid-air");
            }
        }
        // The ground floor's a shop.
        assert!(inside.plan.floors[0].shop);
    }

    #[test]
    fn the_way_out_leaves_the_building() {
        let (_, inside) = opened();
        let mut interiors = Interiors::default();
        let key = (inside.plan.lot, inside.plan.building);
        interiors.buildings.insert(key, inside);
        let b = &interiors.buildings[&key];
        let (bottom, exit) = way_out(b, &interiors);
        assert!((bottom - b.plan.floors[0].y).abs() < 0.01);
        assert!(!b.contains(exit), "{exit} is still inside");
        let up_top = Vec3::new(b.door.x, b.plan.floors[3].y + CRITTER_STAND, b.door.y);
        assert!(matches!(head_out(b, &interiors, up_top + Vec3::X * 3.0), Doing::ToStairs { .. }));
        let downstairs = Vec3::new(b.door.x, b.plan.floors[0].y + CRITTER_STAND, b.door.y);
        assert!(matches!(head_out(b, &interiors, downstairs), Doing::ToExit { .. }));
    }
}
