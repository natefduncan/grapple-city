//! Destructible ground.
//!
//! A blast near the ground digs a crater out of it. The ground is treated as columns on
//! a 0.5 m grid (voxels, stacked only downwards), each dug to some depth, kept in 16 m
//! chunks that exist only once something has dug into them. `streets::ground_height`
//! takes the digging into account, so everything that stands, rolls or lands on the
//! ground (you, people, cars, rubble) falls into the holes.
//!
//! The street-level mesh is drawn in 64 m regions. A region is rebuilt when a blast digs
//! into it: the surface is cut away over dug columns, which get a dirt floor and walls
//! down to their neighbours, for a blocky, voxel look. Untouched regions keep their few
//! big quads.
//!
//! In multiplayer every blast reaches every game (see weapons.rs), and digging depends
//! only on where the blast was (each column keeps the deepest dig), so craters come out
//! the same everywhere, in any order; late joiners get them with the damage log.

use std::{
    collections::{HashMap, HashSet},
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex, RwLock,
    },
};

use bevy::prelude::*;

use crate::city::{face_shade, CityMaterials, CityMesh};

/// Columns are this wide (m).
pub const CELL: f32 = 0.5;
/// A chunk of columns: this many on a side (16 m).
const CHUNK_CELLS: i32 = 32;
const CHUNK: f32 = CELL * CHUNK_CELLS as f32;
/// Depth is stored in steps of this (m).
const STEP: f32 = 0.25;
/// Deepest a crater can go (m).
const MAX_DEPTH: f32 = 8.0;
/// The mesh is drawn in regions of this many chunks on a side (64 m).
const REGION_CHUNKS: i32 = 4;
const REGION: f32 = CHUNK * REGION_CHUNKS as f32;
/// The diggable (and region-drawn) area: this far from the middle each way.
const REGIONS_EACH_WAY: i32 = 7;
const AREA: f32 = REGION * REGIONS_EACH_WAY as f32;
/// How much of a blast's carving radius reaches into the ground.
const DIG_SHARE: f32 = 0.85;
const DIRT: Vec3 = Vec3::new(0.36, 0.28, 0.2);

type Chunk = Box<[u8; (CHUNK_CELLS * CHUNK_CELLS) as usize]>;

static DUG: RwLock<Option<HashMap<IVec2, Chunk>>> = RwLock::new(None);
static ANY: AtomicBool = AtomicBool::new(false);
/// Regions to redraw.
static DIRTY: Mutex<Vec<IVec2>> = Mutex::new(Vec::new());

fn cell_of(x: f32, z: f32) -> IVec2 {
    IVec2::new((x / CELL).floor() as i32, (z / CELL).floor() as i32)
}

fn chunk_of(cell: IVec2) -> (IVec2, usize) {
    let c = IVec2::new(cell.x.div_euclid(CHUNK_CELLS), cell.y.div_euclid(CHUNK_CELLS));
    let l = cell - c * CHUNK_CELLS;
    (c, (l.y * CHUNK_CELLS + l.x) as usize)
}

/// How deep the ground is dug at column `cell` (m).
fn depth_cell(map: &HashMap<IVec2, Chunk>, cell: IVec2) -> f32 {
    let (c, i) = chunk_of(cell);
    map.get(&c).map_or(0.0, |ch| ch[i] as f32 * STEP)
}

/// How deep the ground has been dug at `p` (m).
pub fn depth_at(p: Vec3) -> f32 {
    if !ANY.load(Ordering::Relaxed) {
        return 0.0;
    }
    let map = DUG.read().unwrap();
    map.as_ref().map_or(0.0, |m| depth_cell(m, cell_of(p.x, p.z)))
}

/// A blast at `at`, carving `radius`: digs a bowl wherever its ball reaches below the
/// surface. The same blast always digs the same bowl, whatever's been dug before.
pub fn dig(at: Vec3, radius: f32) {
    let r = radius * DIG_SHARE;
    if at.x.abs() > AREA || at.z.abs() > AREA || at.y - crate::streets::surface_height(at) > r {
        return;
    }
    let mut changed = false;
    {
        let mut guard = DUG.write().unwrap();
        let map = guard.get_or_insert_with(HashMap::new);
        let (lo, hi) = (cell_of(at.x - r, at.z - r), cell_of(at.x + r, at.z + r));
        for cz in lo.y..=hi.y {
            for cx in lo.x..=hi.x {
                let centre = Vec3::new((cx as f32 + 0.5) * CELL, 0.0, (cz as f32 + 0.5) * CELL);
                if !crate::regions::in_city(centre.xz()) || crate::regions::in_canal(centre.xz()) {
                    continue;
                }
                let d2 = (centre.x - at.x).powi(2) + (centre.z - at.z).powi(2);
                if d2 >= r * r {
                    continue;
                }
                // How far below the surface the ball reaches here.
                let surface = crate::streets::surface_height(centre);
                let depth = ((r * r - d2).sqrt() - (at.y - surface)).min(MAX_DEPTH);
                let steps = (depth / STEP).floor();
                if steps < 1.0 {
                    continue;
                }
                let (c, i) = chunk_of(IVec2::new(cx, cz));
                let chunk = map.entry(c).or_insert_with(|| Box::new([0; (CHUNK_CELLS * CHUNK_CELLS) as usize]));
                if (steps as u8) > chunk[i] {
                    chunk[i] = steps as u8;
                    changed = true;
                }
            }
        }
    }
    if changed {
        ANY.store(true, Ordering::Relaxed);
        // Its region, and any neighbour its walls touch.
        let mut dirty = DIRTY.lock().unwrap();
        for dz in [-1.0, 1.0] {
            for dx in [-1.0, 1.0] {
                let k = region_of(at.x + dx * (r + CELL), at.z + dz * (r + CELL));
                if !dirty.contains(&k) {
                    dirty.push(k);
                }
            }
        }
    }
}

/// Forget all digging (tests).
#[cfg(test)]
fn clear() {
    *DUG.write().unwrap() = None;
    ANY.store(false, Ordering::Relaxed);
}

fn region_of(x: f32, z: f32) -> IVec2 {
    IVec2::new((x / REGION).floor() as i32, (z / REGION).floor() as i32)
}

// ---------- the street-level shapes ----------

/// What the street level is made of, as city.rs lays it out: flat rectangles (asphalt,
/// markings, kerbs) and low boxes (sidewalks, parks).
#[derive(Resource, Default)]
pub struct GroundSpec {
    flats: Vec<Flat>,
    walls: Vec<Wall>,
}

#[derive(Clone, Copy)]
struct Flat {
    min: Vec2,
    max: Vec2,
    y: f32,
    color: Vec3,
}

/// A side of a low box (see CityMesh::wall).
#[derive(Clone, Copy)]
struct Wall {
    a: Vec3,
    t: Vec3,
    n: Vec3,
    w: f32,
    y0: f32,
    y1: f32,
    color: Vec3,
}

impl GroundSpec {
    /// A flat, upward-facing rectangle at height `y`, in exactly `color`.
    pub fn flat(&mut self, x0: f32, z0: f32, x1: f32, z1: f32, y: f32, color: Vec3) {
        self.flats.push(Flat { min: Vec2::new(x0.min(x1), z0.min(z1)), max: Vec2::new(x0.max(x1), z0.max(z1)), y, color });
    }

    /// The five visible faces of a box (shaded as CityMesh::cuboid does).
    pub fn cuboid(&mut self, min: Vec3, max: Vec3, color: Vec3) {
        for (n, t, a, w) in crate::city::box_sides(min, max) {
            self.walls.push(Wall { a, t, n, w, y0: min.y, y1: max.y, color });
        }
        self.flat(min.x, min.z, max.x, max.z, max.y, color * crate::city::ground_ao(max.y));
    }
}

/// The shapes in each region, clipped to it.
#[derive(Resource, Default)]
struct Regions(HashMap<IVec2, (Vec<Flat>, Vec<Wall>, Handle<Mesh>)>);

pub struct GroundPlugin;

impl Plugin for GroundPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Regions>()
            .add_systems(Startup, build_ground.after(crate::city::setup_city))
            .add_systems(Update, redraw);
    }
}

fn clip(f: &Flat, min: Vec2, max: Vec2) -> Option<Flat> {
    let (a, b) = (f.min.max(min), f.max.min(max));
    (a.x < b.x && a.y < b.y).then_some(Flat { min: a, max: b, ..*f })
}

fn build_ground(mut commands: Commands, mut meshes: ResMut<Assets<Mesh>>, mats: Res<CityMaterials>, spec: Res<GroundSpec>, mut regions: ResMut<Regions>) {
    // Outside the diggable area: one mesh, never redrawn.
    let mut far = CityMesh::default();
    let (lo, hi) = (Vec2::splat(-AREA), Vec2::splat(AREA));
    for f in &spec.flats {
        let big = Vec2::splat(1e6);
        for (a, b) in [
            (Vec2::new(-1e6, -1e6), Vec2::new(1e6, lo.y)),
            (Vec2::new(-1e6, hi.y), Vec2::new(1e6, 1e6)),
            (Vec2::new(-1e6, lo.y), Vec2::new(lo.x, hi.y)),
            (Vec2::new(hi.x, lo.y), big.with_y(hi.y)),
        ] {
            if let Some(c) = clip(f, a, b) {
                far.flat(c.min.x, c.min.y, c.max.x, c.max.y, c.y, c.color);
            }
        }
    }
    if !far.is_empty() {
        commands.spawn((Mesh3d(meshes.add(far.into_mesh())), MeshMaterial3d(mats.plain()), Transform::default()));
    }
    // The regions.
    for rz in -REGIONS_EACH_WAY..REGIONS_EACH_WAY {
        for rx in -REGIONS_EACH_WAY..REGIONS_EACH_WAY {
            let key = IVec2::new(rx, rz);
            let (min, max) = (key.as_vec2() * REGION, (key + 1).as_vec2() * REGION);
            let flats: Vec<Flat> = spec.flats.iter().filter_map(|f| clip(f, min, max)).collect();
            let walls: Vec<Wall> = spec
                .walls
                .iter()
                .filter(|w| {
                    let mid = w.a + w.t * w.w * 0.5;
                    region_of(mid.x, mid.z) == key
                })
                .copied()
                .collect();
            if flats.is_empty() && walls.is_empty() {
                continue;
            }
            let mesh = meshes.add(region_mesh(&flats, &walls, min).into_mesh());
            commands.spawn((Mesh3d(mesh.clone()), MeshMaterial3d(mats.plain()), Transform::default()));
            regions.0.insert(key, (flats, walls, mesh));
        }
    }
    commands.remove_resource::<GroundSpec>();
}

/// Redraws regions that have been dug into.
fn redraw(mut meshes: ResMut<Assets<Mesh>>, regions: Res<Regions>) {
    let dirty: Vec<IVec2> = std::mem::take(&mut *DIRTY.lock().unwrap());
    for key in dirty {
        if let Some((flats, walls, handle)) = regions.0.get(&key) {
            let min = key.as_vec2() * REGION;
            let _ = meshes.insert(handle.id(), region_mesh(flats, walls, min).into_mesh());
        }
    }
}

/// One region's street level, with any digging cut out of it.
fn region_mesh(flats: &[Flat], walls: &[Wall], min: Vec2) -> CityMesh {
    let mut m = CityMesh::default();
    let guard = DUG.read().unwrap();
    let empty = HashMap::new();
    let map = guard.as_ref().unwrap_or(&empty);
    let chunk_lo = IVec2::new((min.x / CHUNK).floor() as i32, (min.y / CHUNK).floor() as i32);
    let dug: HashSet<IVec2> = (0..REGION_CHUNKS)
        .flat_map(|z| (0..REGION_CHUNKS).map(move |x| chunk_lo + IVec2::new(x, z)))
        .filter(|c| map.contains_key(c))
        .collect();
    let depth = |cell: IVec2| depth_cell(map, cell);

    for f in flats {
        if dug.is_empty() {
            m.flat(f.min.x, f.min.y, f.max.x, f.max.y, f.y, f.color);
            continue;
        }
        // Chunk by chunk: whole where nothing's dug, in runs of undug columns where it is.
        let c0 = IVec2::new((f.min.x / CHUNK).floor() as i32, (f.min.y / CHUNK).floor() as i32);
        let c1 = IVec2::new(((f.max.x - 1e-4) / CHUNK).floor() as i32, ((f.max.y - 1e-4) / CHUNK).floor() as i32);
        for cz in c0.y..=c1.y {
            for cx in c0.x..=c1.x {
                let c = IVec2::new(cx, cz);
                let (cmin, cmax) = (c.as_vec2() * CHUNK, (c + 1).as_vec2() * CHUNK);
                let Some(part) = clip(f, cmin, cmax) else {
                    continue;
                };
                if !dug.contains(&c) {
                    m.flat(part.min.x, part.min.y, part.max.x, part.max.y, part.y, part.color);
                    continue;
                }
                let l0 = cell_of(part.min.x, part.min.y);
                let l1 = cell_of(part.max.x - 1e-4, part.max.y - 1e-4);
                for z in l0.y..=l1.y {
                    let mut x = l0.x;
                    while x <= l1.x {
                        if depth(IVec2::new(x, z)) > 0.0 {
                            x += 1;
                            continue;
                        }
                        let start = x;
                        while x <= l1.x && depth(IVec2::new(x, z)) == 0.0 {
                            x += 1;
                        }
                        let (x0, x1) = ((start as f32 * CELL).max(part.min.x), (x as f32 * CELL).min(part.max.x));
                        let (z0, z1) = ((z as f32 * CELL).max(part.min.y), ((z + 1) as f32 * CELL).min(part.max.y));
                        if x0 < x1 && z0 < z1 {
                            m.flat(x0, z0, x1, z1, part.y, part.color);
                        }
                    }
                }
            }
        }
    }
    for w in walls {
        m.wall(w.a, w.t, w.n, w.w, w.y0, w.y1, w.color, |_| [0.0; 2]);
    }
    // The holes: a dirt floor in each dug column, and walls up to its neighbours.
    for c in &dug {
        for z in 0..CHUNK_CELLS {
            for x in 0..CHUNK_CELLS {
                let cell = *c * CHUNK_CELLS + IVec2::new(x, z);
                let d = depth(cell);
                if d <= 0.0 {
                    continue;
                }
                let (x0, z0) = (cell.x as f32 * CELL, cell.y as f32 * CELL);
                let centre = Vec3::new(x0 + CELL * 0.5, 0.0, z0 + CELL * 0.5);
                let floor = crate::streets::surface_height(centre) - d;
                let shade = 0.75 - (d / MAX_DEPTH) * 0.3;
                m.flat(x0, z0, x0 + CELL, z0 + CELL, floor, DIRT * shade);
                for (step, n, a, t) in [
                    (IVec2::X, Vec3::NEG_X, Vec3::new(x0 + CELL, 0.0, z0), Vec3::Z),
                    (IVec2::NEG_X, Vec3::X, Vec3::new(x0, 0.0, z0 + CELL), Vec3::NEG_Z),
                    (IVec2::Y, Vec3::NEG_Z, Vec3::new(x0 + CELL, 0.0, z0 + CELL), Vec3::NEG_X),
                    (IVec2::NEG_Y, Vec3::Z, Vec3::new(x0, 0.0, z0), Vec3::X),
                ] {
                    let other = cell + step;
                    let oc = Vec3::new((other.x as f32 + 0.5) * CELL, 0.0, (other.y as f32 + 0.5) * CELL);
                    let top = crate::streets::surface_height(oc) - depth(other);
                    if top > floor + 1e-3 {
                        // Facing into this column (towards the hole's middle).
                        let k = face_shade(n) * shade;
                        let corners = [a.with_y(floor), (a + t * CELL).with_y(floor), (a + t * CELL).with_y(top), a.with_y(top)];
                        m.quad(corners, n, [DIRT * k; 4]);
                    }
                }
            }
        }
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digging_is_a_bowl_and_order_does_not_matter() {
        clear();
        let (a, b) = (Vec3::new(10.0, 1.0, 10.0), Vec3::new(13.0, 0.5, 10.0));
        dig(a, 7.0);
        dig(b, 7.0);
        let one: Vec<f32> = (0..40).map(|i| depth_at(Vec3::new(4.0 + i as f32 * 0.5, 0.0, 10.2))).collect();
        clear();
        dig(b, 7.0);
        dig(a, 7.0);
        let two: Vec<f32> = (0..40).map(|i| depth_at(Vec3::new(4.0 + i as f32 * 0.5, 0.0, 10.2))).collect();
        assert_eq!(one, two);
        // Deepest under the blasts, nothing far away.
        assert!(depth_at(a) > 3.0, "{}", depth_at(a));
        assert_eq!(depth_at(Vec3::new(40.0, 0.0, 40.0)), 0.0);
        // A blast high up digs nothing.
        clear();
        dig(Vec3::new(10.0, 30.0, 10.0), 7.0);
        assert_eq!(depth_at(Vec3::new(10.0, 0.0, 10.0)), 0.0);
        clear();
    }
}

/// Autopilot test "crater": three blasts on the street beside you, then a look into the
/// hole, and a drop into it. Logs depths and saves screenshots.
pub fn debug_crater(
    mut commands: Commands,
    time: Res<Time>,
    mut blasts: ResMut<crate::weapons::Blasts>,
    mut rig: ResMut<crate::CamRig>,
    mut player: Single<(&mut crate::Player, &mut Transform)>,
    mut stage: Local<(u32, Vec3)>,
    mut exit: MessageWriter<AppExit>,
) {
    let Ok(dir) = std::env::var("GRAPPLE_AUTOPILOT") else {
        return;
    };
    if std::env::var("GRAPPLE_AUTOPILOT_TEST").as_deref() != Ok("crater") {
        return;
    }
    let shot = |commands: &mut Commands, name: &str| {
        commands
            .spawn(bevy::render::view::screenshot::Screenshot::primary_window())
            .observe(bevy::render::view::screenshot::save_to_disk(format!("{dir}/shot_{name}.png")));
    };
    let t = time.elapsed_secs();
    let (ref mut p, ref mut tf) = *player;
    match stage.0 {
        0 if t > 3.0 => {
            // The middle of the street east of the start.
            let c = crate::streets::intersection(IVec2::splat(crate::BLOCKS / 2)) + Vec3::new(crate::BLOCK_SIZE * 0.5, 0.0, 0.0);
            for k in [-6.0, 0.0, 6.0] {
                blasts.0.push(c + Vec3::new(k, 0.5, 0.0));
            }
            stage.1 = c;
            tf.translation = c + Vec3::new(-24.0, 14.0, 8.0);
            p.vel = Vec3::ZERO;
            let d = c - tf.translation;
            rig.yaw = (-d.x).atan2(-d.z);
            rig.pitch = -0.45;
            stage.0 = 1;
        }
        1 if t > 4.5 => {
            info!(
                "crater test: depth at the middle {:.2} m, ground there {:.2}, 9 m off {:.2}",
                depth_at(stage.1),
                crate::streets::ground_height(stage.1),
                depth_at(stage.1 + Vec3::new(0.0, 0.0, 9.0))
            );
            shot(&mut commands, "crater");
            tf.translation = stage.1 + Vec3::Y * 3.0;
            p.vel = Vec3::ZERO;
            stage.0 = 2;
        }
        2 if t > 7.0 => {
            info!("crater test: dropped in: standing at y {:.2} (grounded {})", tf.translation.y, p.grounded);
            stage.0 = 3;
        }
        3 => {
            exit.write(AppExit::Success);
            stage.0 = 4;
        }
        _ => {}
    }
}
