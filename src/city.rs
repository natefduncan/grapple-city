//! The city: buildings, streets, and the boxes everything collides with.
//!
//! Each block's buildings start out as plain boxes drawn with window textures (see
//! facade.rs). The first time an explosion reaches a block, its buildings are rebuilt
//! as voxels (see voxels.rs): hollow, with a slab for every floor, so they can be blown
//! apart and can collapse. Either way, collisions only ever see a list of boxes; a
//! damaged block's voxels are merged back into as few boxes as possible after each hit.
//!
//! Every game builds the same city from a fixed seed and applies the same explosions
//! (net.rs shares them), so damage looks the same for everyone. What a set of blasts does
//! doesn't depend on the order they happen in: carving only removes cells, and a cell
//! that falls was already cut off from the ground, so removing it can't cut off anything
//! else. So games can swap their `DamageLog`s and replay whatever blasts they've missed
//! (someone who joined late, say), in any order, and end up with the same city.

use std::collections::{HashMap, HashSet};

use bevy::{asset::RenderAssetUsages, mesh::Indices, prelude::*, render::render_resource::PrimitiveTopology};
use rand::{rngs::StdRng, Rng, SeedableRng};

use crate::{
    facade::{self, Style, BAY, FLOOR, GROUND_FLOOR, SHOP_BAY, SHOP_TILE, TILE},
    streets,
    voxels::{Grid, VOXEL},
    BLOCKS, BLOCK_SIZE, STREET,
};

/// Height of the plain band between the top floor's windows and the roof.
const TOP_BAND: f32 = 1.0;
/// Low wall around the edge of a roof. Solid, so you can stand behind it.
const PARAPET_HEIGHT: f32 = 0.8;
const PARAPET_THICK: f32 = 0.35;
/// Height above which walls are no longer darkened.
const AO_TOP: f32 = 40.0;
/// Falling wreckage is broken into cubes of this many voxels a side...
const CHUNK: i32 = 4;
/// ...or bigger ones, if that would make more pieces than this.
const MAX_CHUNKS: usize = 250;

// ---------- the City resource ----------

/// Everything solid in the city, as axis-aligned boxes, plus the buildings themselves.
#[derive(Resource)]
pub struct City {
    /// Every box. Rebuilt whenever a building is damaged.
    pub boxes: Vec<(Vec3, Vec3)>,
    /// The boxes in each block cell (x * BLOCKS + z).
    cells: Vec<Vec<(Vec3, Vec3)>>,
    lots: Vec<Lot>,
    /// Static landscape structures, indexed by the same grid as the city.
    landmarks: HashMap<IVec2, Vec<(Vec3, Vec3)>>,
    landmark_boxes: Vec<(Vec3, Vec3)>,
    /// Blocks whose meshes are out of date.
    dirty: Vec<usize>,
    /// Every blast that has reached a building.
    pub damage: DamageLog,
}

/// The inside of one storey of a building (see interiors.rs).
#[derive(Clone, Debug)]
pub struct FloorPlan {
    /// Inside the walls, at floor level (x, z).
    pub min: Vec2,
    pub max: Vec2,
    /// The floor's top surface, and the underside of the ceiling.
    pub y: f32,
    pub ceiling: f32,
    /// A shop at street level, rather than offices.
    pub shop: bool,
}

/// The inside of one building box, once its lot is voxels.
#[derive(Clone, Debug)]
pub struct BuildingPlan {
    pub lot: usize,
    pub building: usize,
    /// The building's outside.
    pub min: Vec3,
    pub max: Vec3,
    /// Its storeys, from the bottom up.
    pub floors: Vec<FloorPlan>,
}

/// Every blast that has damaged the city: (where, radius), in the order applied here.
#[derive(Default)]
pub struct DamageLog {
    blasts: Vec<(Vec3, f32)>,
    seen: HashSet<[u32; 4]>,
    digest: u64,
}

impl DamageLog {
    fn key(at: Vec3, radius: f32) -> [u32; 4] {
        [at.x.to_bits(), at.y.to_bits(), at.z.to_bits(), radius.to_bits()]
    }

    pub fn contains(&self, at: Vec3, radius: f32) -> bool {
        self.seen.contains(&Self::key(at, radius))
    }

    pub(crate) fn record(&mut self, at: Vec3, radius: f32) {
        let key = Self::key(at, radius);
        if self.seen.insert(key) {
            self.blasts.push((at, radius));
            // Order doesn't matter, so neither does it to the digest.
            let mut h = 0x9E37_79B9_7F4A_7C15u64;
            for k in key {
                h = (h ^ k as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9);
                h ^= h >> 31;
            }
            self.digest ^= h;
        }
    }

    pub fn len(&self) -> usize {
        self.blasts.len()
    }

    /// Identifies the set of blasts: two logs with the same digest hold the same blasts.
    pub fn digest(&self) -> u64 {
        self.digest
    }

    /// Up to `n` blasts starting at `from` (wrapping round to the start).
    pub fn chunk(&self, from: usize, n: usize) -> impl Iterator<Item = (Vec3, f32)> + '_ {
        let len = self.blasts.len();
        (0..n.min(len)).map(move |i| self.blasts[(from + i) % len])
    }
}

/// What an explosion did to the buildings.
#[derive(Default)]
pub struct Damage {
    /// The colour of what was blown away, for the dust and chips.
    pub material: Option<Vec3>,
    /// Pieces of building that lost their support: (centre, edge length, colour).
    pub fallen: Vec<(Vec3, f32, Vec3)>,
}

impl City {
    fn new(lots: Vec<Lot>) -> Self {
        let cells = lots.iter().map(Lot::collision_boxes).collect();
        let mut city = Self { boxes: Vec::new(), cells, lots, landmarks: HashMap::new(), landmark_boxes: Vec::new(), dirty: Vec::new(), damage: DamageLog::default() };
        city.boxes = city.cells.concat();
        city
    }

    /// The boxes in the block cell containing `pos`. Every building sits inside one
    /// cell's lot, so this is all that a small object at `pos` can touch.
    pub fn boxes_near(&self, pos: Vec3) -> impl Iterator<Item = &(Vec3, Vec3)> {
        let b = streets::block_at(pos);
        let cell: &[(Vec3, Vec3)] = if streets::block_in_grid(b) {
            &self.cells[(b.x * BLOCKS + b.y) as usize]
        } else {
            &[]
        };
        cell.iter().chain(self.landmarks.get(&b).into_iter().flatten())
    }

    pub(crate) fn add_landmark_box(&mut self, min: Vec3, max: Vec3) {
        self.boxes.push((min, max));
        self.landmark_boxes.push((min, max));
        let lo = streets::block_at(min - Vec3::splat(2.0));
        let hi = streets::block_at(max + Vec3::splat(2.0));
        for x in lo.x..=hi.x {
            for z in lo.y..=hi.y {
                self.landmarks.entry(IVec2::new(x, z)).or_default().push((min, max));
            }
        }
    }

    /// The blocks with no buildings on them: parks (and the open block you start in).
    pub fn parks(&self) -> Vec<IVec2> {
        (0..BLOCKS * BLOCKS)
            .filter(|&i| i / BLOCKS != crate::regions::RIVER_BLOCK && self.lots[i as usize].parts.is_empty())
            .map(|i| IVec2::new(i / BLOCKS, i % BLOCKS))
            .collect()
    }

    /// Whether there's anything solid within `eps` of `p`.
    pub fn solid_near(&self, p: Vec3, eps: f32) -> bool {
        self.boxes_near(p).any(|&(min, max)| p.clamp(min, max).distance_squared(p) <= eps * eps)
    }

    /// The lot (block) containing `p`, if it's in the city.
    pub fn lot_at(&self, p: Vec3) -> Option<usize> {
        let b = streets::block_at(p);
        streets::block_in_grid(b).then_some((b.x * BLOCKS + b.y) as usize)
    }

    /// The lots within `reach` of `p` (sideways).
    pub fn lots_near(&self, p: Vec3, reach: f32) -> Vec<usize> {
        let lo = streets::block_at(p - Vec3::splat(reach));
        let hi = streets::block_at(p + Vec3::splat(reach));
        let mut out = Vec::new();
        for bx in lo.x..=hi.x {
            for bz in lo.y..=hi.y {
                if streets::block_in_grid(IVec2::new(bx, bz)) {
                    out.push((bx * BLOCKS + bz) as usize);
                }
            }
        }
        out
    }

    /// Whether `p` is inside solid building: a voxel of a damaged lot, or one of an
    /// intact lot's boxes.
    pub fn solid_at(&self, p: Vec3) -> bool {
        let Some(i) = self.lot_at(p) else {
            return false;
        };
        match &self.lots[i].grid {
            Some(grid) => grid.get(grid.cell_of(p)) != 0,
            None => self.cells[i].iter().any(|&(min, max)| p.cmpge(min).all() && p.cmplt(max).all()),
        }
    }

    /// The insides of a voxel lot's buildings, storey by storey (none if it's intact).
    pub fn plans(&self, lot: usize) -> Vec<BuildingPlan> {
        let Some(l) = self.lots.get(lot) else {
            return Vec::new();
        };
        let Some(grid) = &l.grid else {
            return Vec::new();
        };
        l.buildings
            .iter()
            .enumerate()
            .map(|(i, b)| {
                // The same cells `Grid::fill_box` filled: a skin of one voxel, and slabs.
                let (lo, hi) = grid.cells_in(b.min, b.max);
                let inner_min = grid.corner(lo + IVec3::ONE);
                let inner_max = grid.corner(hi - IVec3::ONE);
                let slabs: Vec<i32> = b.floor_heights().iter().map(|&y| grid.cell_of(Vec3::new(b.min.x, y, b.min.z)).y).collect();
                let mut floors = Vec::new();
                let mut bottom = lo.y;
                for (k, &slab) in slabs.iter().chain(std::iter::once(&(hi.y - 1))).enumerate() {
                    let y = grid.corner(IVec3::new(0, bottom + 1, 0)).y;
                    let ceiling = grid.corner(IVec3::new(0, slab, 0)).y;
                    if ceiling - y > 2.0 {
                        floors.push(FloorPlan {
                            min: inner_min.xz(),
                            max: inner_max.xz(),
                            y,
                            ceiling,
                            shop: b.shop && k == 0,
                        });
                    }
                    bottom = slab;
                }
                BuildingPlan { lot, building: i, min: b.min, max: b.max, floors }
            })
            .collect()
    }

    /// Blows a hole of about `radius` around `at` in any building it reaches, and drops
    /// whatever that leaves hanging.
    pub fn blast(&mut self, at: Vec3, radius: f32) -> Damage {
        let mut damage = Damage::default();
        let lo = streets::block_at(at - Vec3::splat(radius));
        let hi = streets::block_at(at + Vec3::splat(radius));
        for bx in lo.x..=hi.x {
            for bz in lo.y..=hi.y {
                if !streets::block_in_grid(IVec2::new(bx, bz)) {
                    continue;
                }
                let i = (bx * BLOCKS + bz) as usize;
                let lot = &mut self.lots[i];
                let reaches = lot.parts.iter().any(|p| at.clamp(p.min, p.max).distance(at) < radius);
                if !reaches {
                    continue;
                }
                self.damage.record(at, radius);
                if lot.grid.is_none() {
                    lot.voxelize();
                }
                let grid = lot.grid.as_mut().unwrap();
                let carved = grid.carve(at, radius);
                if carved.is_empty() {
                    continue;
                }
                let fallen = grid.collapse();
                damage.material = damage.material.or(Some(lot.part_color(carved[0].1)));
                damage.fallen.extend(lot.chunks(&fallen));
                self.cells[i] = lot.collision_boxes();
                self.dirty.push(i);
            }
        }
        if !damage.fallen.is_empty() || damage.material.is_some() {
            self.boxes = self.cells.concat();
            self.boxes.extend_from_slice(&self.landmark_boxes);
        }
        damage
    }
}

/// Slab test: distance along `dir` (unit) to the box, if the ray hits it.
pub fn ray_aabb(origin: Vec3, dir: Vec3, min: Vec3, max: Vec3) -> Option<f32> {
    let inv = dir.recip();
    let t1 = (min - origin) * inv;
    let t2 = (max - origin) * inv;
    let t_near = t1.min(t2).max_element();
    let t_far = t1.max(t2).min_element();
    (t_far >= t_near.max(0.0)).then_some(t_near.max(0.0))
}

/// Distance along `dir` (unit) to the first building, if within `max_dist`.
pub fn raycast(city: &City, origin: Vec3, dir: Vec3, max_dist: f32) -> Option<f32> {
    city.boxes
        .iter()
        .filter_map(|&(min, max)| ray_aabb(origin, dir, min, max))
        .chain(crate::regions::raycast_terrain(origin, dir, max_dist))
        .filter(|&t| t <= max_dist)
        .min_by(f32::total_cmp)
}

// ---------- lots ----------

/// One block's buildings.
struct Lot {
    /// Minimum corner of the lot, at street level.
    origin: Vec3,
    buildings: Vec<Building>,
    parts: Vec<Part>,
    decor: Vec<Decor>,
    /// Set once the lot has been hit.
    grid: Option<Grid>,
}

/// A solid box in a lot.
struct Part {
    min: Vec3,
    max: Vec3,
    kind: PartKind,
}

enum PartKind {
    /// A building with windows and floors (index into Lot::buildings).
    Building(usize),
    /// A plain solid block. `hidden` ones are drawn by decoration until damaged.
    Solid { color: Vec3, hidden: bool },
    /// The low wall round a building's roof (index into Lot::buildings). Thinner than a
    /// voxel, so as voxels it's drawn as the building's walls carrying on upwards.
    Parapet(usize),
}

/// Details that don't collide. They're lost once the lot is damaged.
enum Decor {
    WaterTower(Vec3),
    Antenna { base: Vec3, height: f32 },
}

/// One box of a building and how to draw it.
struct Building {
    min: Vec3,
    max: Vec3,
    color: Vec3,
    roof: Vec3,
    style: Style,
    /// Shops at street level (false for setback towers sitting on a roof).
    shop: bool,
    /// Where in the window texture this building starts, so neighbours differ.
    u_off: f32,
    v_off: f32,
}

/// Which surface of a building a voxel face is on (part of a face's merge key).
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
enum Surface {
    Shop = 1,
    Windows,
    Band,
    Roof,
    Under,
    Inside,
    Solid,
}

impl Surface {
    fn from_u32(v: u32) -> Self {
        match v {
            1 => Surface::Shop,
            2 => Surface::Windows,
            3 => Surface::Band,
            4 => Surface::Roof,
            5 => Surface::Under,
            6 => Surface::Inside,
            _ => Surface::Solid,
        }
    }
}

impl Building {
    /// Bottom of the windowed storeys, top of them, and the height of each.
    fn levels(&self) -> (f32, f32, f32) {
        let base = self.min.y + if self.shop { GROUND_FLOOR } else { 0.0 };
        let top = self.max.y - TOP_BAND;
        let floors = ((top - base) / FLOOR).round();
        // Stretch floors slightly so a whole number of them fits.
        let floor_h = if floors >= 1.0 { (top - base) / floors } else { 0.0 };
        (base, top, floor_h)
    }

    /// Heights of the floor slabs inside.
    fn floor_heights(&self) -> Vec<f32> {
        let (base, top, floor_h) = self.levels();
        let mut ys = Vec::new();
        if self.shop {
            ys.push(base);
        }
        if floor_h > 0.0 {
            let mut y = base + floor_h;
            while y < top - 0.1 {
                ys.push(y);
                y += floor_h;
            }
        }
        ys
    }

    fn facade_tint(&self) -> Vec3 {
        match self.style {
            Style::Curtain => self.color.lerp(Vec3::new(0.55, 0.66, 0.78), 0.65),
            _ => self.color,
        }
    }

    fn shop_tint(&self) -> Vec3 {
        self.color.lerp(Vec3::ONE, 0.4)
    }

    fn inside_color(&self) -> Vec3 {
        self.color.lerp(Vec3::splat(0.5), 0.5) * 0.75
    }

    /// The side of the building facing `n`: (direction along it, its start corner, width).
    fn side(&self, n: Vec3) -> (Vec3, Vec3, f32) {
        let (_, t, a, w) = box_sides(self.min, self.max).into_iter().find(|s| s.0.dot(n) > 0.5).unwrap();
        (t, a, w)
    }

    fn window_uv(&self, n: Vec3, p: Vec3) -> [f32; 2] {
        let (t, a, w) = self.side(n);
        let (base, _, floor_h) = self.levels();
        let bays = (w / BAY).round().max(1.0);
        let along = (p - a).dot(t);
        [self.u_off + along / w * bays / TILE, self.v_off - (p.y - base) / floor_h.max(0.1) / TILE]
    }

    fn shop_uv(&self, n: Vec3, p: Vec3) -> [f32; 2] {
        let (t, a, w) = self.side(n);
        let bays = (w / SHOP_BAY).round().max(1.0);
        let along = (p - a).dot(t);
        [along / w * bays / SHOP_TILE, 1.0 - (p.y - self.min.y) / GROUND_FLOOR]
    }

    /// Which surface a vertical outside face at height `y` is on.
    fn wall_surface(&self, y: f32) -> Surface {
        let (base, top, floor_h) = self.levels();
        if self.shop && y < base {
            Surface::Shop
        } else if floor_h > 0.0 && y < top {
            Surface::Windows
        } else {
            Surface::Band
        }
    }

    /// The low walls around the roof's edge.
    fn parapets(&self) -> [(Vec3, Vec3); 4] {
        let (min, max) = (self.min, self.max);
        let (y0, y1, pt) = (max.y, max.y + PARAPET_HEIGHT, PARAPET_THICK);
        [
            (Vec3::new(min.x, y0, min.z), Vec3::new(max.x, y1, min.z + pt)),
            (Vec3::new(min.x, y0, max.z - pt), Vec3::new(max.x, y1, max.z)),
            (Vec3::new(min.x, y0, min.z + pt), Vec3::new(min.x + pt, y1, max.z - pt)),
            (Vec3::new(max.x - pt, y0, min.z + pt), Vec3::new(max.x, y1, max.z - pt)),
        ]
    }
}

impl Lot {
    fn collision_boxes(&self) -> Vec<(Vec3, Vec3)> {
        match &self.grid {
            Some(grid) => grid.boxes(),
            None => self.parts.iter().map(|p| (p.min, p.max)).collect(),
        }
    }

    /// The colour of a voxel of part `id` (a grid value).
    fn part_color(&self, id: u8) -> Vec3 {
        match self.parts[id as usize - 1].kind {
            PartKind::Building(b) | PartKind::Parapet(b) => self.buildings[b].color,
            PartKind::Solid { color, .. } => color,
        }
    }

    /// Rebuilds the lot as voxels, ready to be damaged.
    fn voxelize(&mut self) {
        assert!(self.parts.len() < 255, "too many parts in one lot");
        let height = self.parts.iter().map(|p| p.max.y).fold(0.0, f32::max) + VOXEL;
        let mut grid = Grid::new(self.origin, Vec3::new(streets::LOT, height, streets::LOT));
        for (i, p) in self.parts.iter().enumerate() {
            let id = i as u8 + 1;
            match p.kind {
                PartKind::Building(b) => {
                    grid.fill_box(p.min, p.max, id, Some(&self.buildings[b].floor_heights()));
                }
                PartKind::Parapet(b) => {
                    let b = &self.buildings[b];
                    grid.fill_rim(b.min, b.max, PARAPET_HEIGHT, id);
                }
                PartKind::Solid { .. } => grid.fill_box(p.min, p.max, id, None),
            }
        }
        self.grid = Some(grid);
    }

    /// Groups fallen voxels into cubes of wreckage: (centre, edge length, colour).
    fn chunks(&self, fallen: &[(IVec3, u8)]) -> Vec<(Vec3, f32, Vec3)> {
        let Some(grid) = &self.grid else {
            return Vec::new();
        };
        let mut size = CHUNK;
        loop {
            let mut groups: HashMap<IVec3, (u32, u8)> = HashMap::new();
            for &(c, v) in fallen {
                groups.entry(c.div_euclid(IVec3::splat(size))).or_insert((0, v)).0 += 1;
            }
            if groups.len() > MAX_CHUNKS && size < 32 {
                size *= 2;
                continue;
            }
            let edge = size as f32 * VOXEL;
            return groups
                .into_iter()
                .map(|(g, (count, v))| {
                    let fill = (count as f32 / (size * size * size) as f32).cbrt();
                    let centre = grid.origin + (g.as_vec3() + 0.5) * edge;
                    (centre, edge * fill.max(0.35), self.part_color(v))
                })
                .collect();
        }
    }

    /// The lot's geometry, as boxes or (once damaged) voxels.
    fn layers(&self) -> CityLayers {
        let mut l = CityLayers::default();
        if self.grid.is_some() {
            self.voxel_layers(&mut l);
            return l;
        }
        for p in &self.parts {
            match p.kind {
                PartKind::Building(b) => add_building(&mut l, &self.buildings[b]),
                PartKind::Solid { color, hidden: false } => l.plain.cuboid(p.min, p.max, color),
                PartKind::Parapet(b) => l.plain.cuboid(p.min, p.max, self.buildings[b].color),
                PartKind::Solid { hidden: true, .. } => {}
            }
        }
        for d in &self.decor {
            match *d {
                Decor::WaterTower(at) => add_water_tower(&mut l.plain, at),
                Decor::Antenna { base, height } => {
                    let (b, m) = (Vec3::new(0.8, 0.0, 0.8), Vec3::new(0.12, 0.0, 0.12));
                    l.plain.cuboid(base - b, (base + b).with_y(base.y + 1.2), Vec3::new(0.30, 0.30, 0.32));
                    l.plain.cuboid(base - m, (base + m).with_y(base.y + height), Vec3::splat(0.25));
                }
            }
        }
        l
    }

    fn voxel_layers(&self, l: &mut CityLayers) {
        let grid = self.grid.as_ref().unwrap();
        // Key: part id (8 bits), surface (4 bits), above AO_TOP (1 bit).
        let faces = grid.faces(|c, dir| {
            let id = grid.get(c);
            let part = &self.parts[id as usize - 1];
            let centre = grid.center(c);
            let surface = match part.kind {
                PartKind::Solid { .. } | PartKind::Parapet(_) => Surface::Solid,
                PartKind::Building(b) => {
                    let n = grid.center(c + dir);
                    let outside = n.cmplt(part.min).any() || n.cmpge(part.max).any();
                    if !outside {
                        Surface::Inside
                    } else if dir.y > 0 {
                        Surface::Roof
                    } else if dir.y < 0 {
                        Surface::Under
                    } else {
                        self.buildings[b].wall_surface(centre.y)
                    }
                }
            };
            id as u32 | (surface as u32) << 8 | ((centre.y >= AO_TOP) as u32) << 12
        });
        for f in faces {
            let id = (f.key & 0xff) as usize;
            let surface = Surface::from_u32((f.key >> 8) & 0xf);
            let n = f.normal.as_vec3();
            let (layer, color): (&mut CityMesh, Vec3) = match (&self.parts[id - 1].kind, surface) {
                (PartKind::Solid { color, .. }, _) => (&mut l.plain, *color),
                (PartKind::Parapet(b), _) => (&mut l.plain, self.buildings[*b].color),
                (PartKind::Building(b), s) => {
                    let b = &self.buildings[*b];
                    match s {
                        Surface::Shop => (&mut l.shop, b.shop_tint()),
                        Surface::Windows => (&mut l.styles[b.style.index()], b.facade_tint()),
                        Surface::Roof => (&mut l.plain, b.roof),
                        Surface::Inside => (&mut l.plain, b.inside_color()),
                        _ => (&mut l.plain, b.color),
                    }
                }
            };
            let k = face_shade(n);
            let colors = f.corners.map(|p| color * k * ground_ao(p.y));
            let uvs = match (&self.parts[id - 1].kind, surface) {
                (PartKind::Building(b), Surface::Shop) => f.corners.map(|p| self.buildings[*b].shop_uv(n, p)),
                (PartKind::Building(b), Surface::Windows) => f.corners.map(|p| self.buildings[*b].window_uv(n, p)),
                _ => [[0.0; 2]; 4],
            };
            layer.quad_uv(f.corners, n, colors, uvs);
        }
    }
}

// ---------- meshes ----------

/// Part of the city mesh. Built from vertex-coloured quads with lighting baked into the
/// colours (per-face brightness plus darker bases), so it can be drawn unlit: cheap,
/// which matters a lot on software renderers.
#[derive(Default)]
pub(crate) struct CityMesh {
    pos: Vec<[f32; 3]>,
    nor: Vec<[f32; 3]>,
    col: Vec<[f32; 4]>,
    uv: Vec<[f32; 2]>,
    idx: Vec<u32>,
}

/// The city's geometry, split by texture.
#[derive(Default)]
struct CityLayers {
    plain: CityMesh,
    shop: CityMesh,
    styles: [CityMesh; 3],
}

/// Fake sun: top is brightest, each side a different shade.
pub(crate) fn face_shade(n: Vec3) -> f32 {
    if n.y > 0.5 {
        1.0
    } else if n.y < -0.5 {
        0.45
    } else if n.x > 0.5 {
        0.82
    } else if n.z > 0.5 {
        0.72
    } else if n.z < -0.5 {
        0.58
    } else {
        0.50
    }
}

/// Darken towards street level, like ambient occlusion.
pub(crate) fn ground_ao(y: f32) -> f32 {
    0.55 + 0.45 * (y / AO_TOP).clamp(0.0, 1.0)
}

/// The four sides of a box as (outward normal, direction along the face, the face's
/// bottom corner where that direction starts, width). The direction runs left to right
/// as seen from outside.
pub(crate) fn box_sides(min: Vec3, max: Vec3) -> [(Vec3, Vec3, Vec3, f32); 4] {
    let (dx, dz) = (max.x - min.x, max.z - min.z);
    [
        (Vec3::X, Vec3::NEG_Z, Vec3::new(max.x, 0.0, max.z), dz),
        (Vec3::NEG_X, Vec3::Z, Vec3::new(min.x, 0.0, min.z), dz),
        (Vec3::Z, Vec3::X, Vec3::new(min.x, 0.0, max.z), dx),
        (Vec3::NEG_Z, Vec3::NEG_X, Vec3::new(max.x, 0.0, min.z), dx),
    ]
}

impl CityMesh {
    pub(crate) fn is_empty(&self) -> bool {
        self.idx.is_empty()
    }

    pub(crate) fn quad(&mut self, corners: [Vec3; 4], normal: Vec3, colors: [Vec3; 4]) {
        self.quad_uv(corners, normal, colors, [[0.0; 2]; 4]);
    }

    pub(crate) fn triangle(&mut self, corners: [Vec3; 3], normal: Vec3, colors: [Vec3; 3]) {
        let base = self.pos.len() as u32;
        for (p, col) in corners.into_iter().zip(colors) {
            self.pos.push(p.to_array());
            self.nor.push(normal.to_array());
            self.col.push(col.extend(1.0).to_array());
            self.uv.push([0.0; 2]);
        }
        self.idx.extend([base, base + 1, base + 2]);
    }

    fn quad_uv(&mut self, corners: [Vec3; 4], normal: Vec3, colors: [Vec3; 4], uvs: [[f32; 2]; 4]) {
        let base = self.pos.len() as u32;
        for ((c, col), uv) in corners.iter().zip(colors).zip(uvs) {
            self.pos.push(c.to_array());
            self.nor.push(normal.to_array());
            self.col.push([col.x, col.y, col.z, 1.0]);
            self.uv.push(uv);
        }
        self.idx.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
    }

    /// A flat, upward-facing rectangle at height `y`, in exactly `color`.
    pub(crate) fn flat(&mut self, x0: f32, z0: f32, x1: f32, z1: f32, y: f32, color: Vec3) {
        self.quad(
            [Vec3::new(x0, y, z1), Vec3::new(x1, y, z1), Vec3::new(x1, y, z0), Vec3::new(x0, y, z0)],
            Vec3::Y,
            [color; 4],
        );
    }

    /// The top of a box, shaded.
    fn roof(&mut self, min: Vec3, max: Vec3, color: Vec3) {
        self.flat(min.x, min.z, max.x, max.z, max.y, color * ground_ao(max.y));
    }

    /// A vertical rectangle on the side of a box: from `a` (its y is ignored), `w` metres
    /// along `t`, between heights `y0` and `y1`, facing `n`, with texture coordinates
    /// `uv(point)`. Split at AO_TOP so the baked darkening follows `ground_ao` exactly.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn wall(&mut self, a: Vec3, t: Vec3, n: Vec3, w: f32, y0: f32, y1: f32, color: Vec3, uv: impl Fn(Vec3) -> [f32; 2]) {
        if y1 <= y0 + 1e-4 {
            return;
        }
        let k = face_shade(n);
        let mut cuts = vec![y0];
        if y0 < AO_TOP && AO_TOP < y1 {
            cuts.push(AO_TOP);
        }
        cuts.push(y1);
        let p = |along: f32, y: f32| Vec3::new(a.x, y, a.z) + t * along;
        for s in cuts.windows(2) {
            let (ya, yb) = (s[0], s[1]);
            let corners = [p(0.0, ya), p(w, ya), p(w, yb), p(0.0, yb)];
            self.quad_uv(corners, n, corners.map(|c| color * k * ground_ao(c.y)), corners.map(&uv));
        }
    }

    /// Adds the five visible faces of a box (no bottom).
    pub(crate) fn cuboid(&mut self, min: Vec3, max: Vec3, color: Vec3) {
        for (n, t, a, w) in box_sides(min, max) {
            self.wall(a, t, n, w, min.y, max.y, color, |_| [0.0; 2]);
        }
        self.roof(min, max, color);
    }

    /// A box seen from below too: ledges and cornices that stick out from a wall.
    pub(crate) fn ledge(&mut self, min: Vec3, max: Vec3, color: Vec3) {
        self.cuboid(min, max, color);
        let c = color * face_shade(Vec3::NEG_Y) * ground_ao(min.y);
        let y = min.y;
        self.quad(
            [Vec3::new(min.x, y, min.z), Vec3::new(max.x, y, min.z), Vec3::new(max.x, y, max.z), Vec3::new(min.x, y, max.z)],
            Vec3::NEG_Y,
            [c; 4],
        );
    }

    /// An upright `sides`-sided tank standing on `base`, with a pointed cap.
    fn tank(&mut self, base: Vec3, radius: f32, h: f32, cap: f32, sides: u32, color: Vec3) {
        let ang = |i: u32| std::f32::consts::TAU * i as f32 / sides as f32;
        let top = base.y + h;
        let apex = base + Vec3::Y * (h + cap);
        for i in 0..sides {
            let d0 = Vec3::new(ang(i).cos(), 0.0, ang(i).sin());
            let d1 = Vec3::new(ang(i + 1).cos(), 0.0, ang(i + 1).sin());
            let n = (d0 + d1).normalize();
            // Order the edge left to right as seen from outside.
            let (l, r) = if (d1 - d0).dot(Vec3::Y.cross(n)) > 0.0 { (d0, d1) } else { (d1, d0) };
            let (bl, br) = (base + l * radius, base + r * radius);
            let (tl, tr) = (bl.with_y(top), br.with_y(top));
            let k = face_shade(n);
            let (cb, ct) = (color * k * ground_ao(base.y), color * k * ground_ao(top));
            self.quad([bl, br, tr, tl], n, [cb, cb, ct, ct]);
            let c = color * 0.95 * ground_ao(top);
            self.quad([tl, tr, apex, apex], (n + Vec3::Y).normalize(), [c; 4]);
        }
    }

    pub(crate) fn into_mesh(self) -> Mesh {
        Mesh::new(
            PrimitiveTopology::TriangleList,
            RenderAssetUsages::MAIN_WORLD | RenderAssetUsages::RENDER_WORLD,
        )
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, self.pos)
        .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, self.nor)
        .with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, self.col)
        .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, self.uv)
        .with_inserted_indices(Indices::U32(self.idx))
    }
}

/// Windowed walls, shopfronts, roof and trim for one building box. The trim sticks out
/// less than the player's radius, so it isn't part of any collision box.
fn add_building(l: &mut CityLayers, b: &Building) {
    let (min, max) = (b.min, b.max);
    let (base, top, floor_h) = b.levels();
    for (n, t, a, w) in box_sides(min, max) {
        if b.shop {
            l.shop.wall(a, t, n, w, min.y, base, b.shop_tint(), |p| b.shop_uv(n, p));
        }
        if floor_h > 0.0 {
            l.styles[b.style.index()].wall(a, t, n, w, base, top, b.facade_tint(), |p| b.window_uv(n, p));
            l.plain.wall(a, t, n, w, top, max.y, b.color, |_| [0.0; 2]);
        } else {
            l.plain.wall(a, t, n, w, base, max.y, b.color, |_| [0.0; 2]);
        }
    }
    l.plain.roof(min, max, b.roof);

    // A ledge over the shops and a cornice under the roof.
    if b.shop {
        let o = Vec3::new(0.15, 0.0, 0.15);
        l.plain.ledge((min - o).with_y(base - 0.35), (max + o).with_y(base), b.color * 0.9);
    }
    let o = Vec3::new(0.3, 0.0, 0.3);
    l.plain.ledge((min - o).with_y(max.y - 0.6), (max + o).with_y(max.y - 0.04), b.color * 1.08);
}

/// Size of a water tower: tank radius, leg height, tank height.
const TOWER: (f32, f32, f32) = (1.5, 2.5, 3.2);

/// A wooden water tank on legs, standing on the roof at `at`.
fn add_water_tower(m: &mut CityMesh, at: Vec3) {
    let (r, legs, h) = TOWER;
    let leg = Vec3::new(0.12, 0.0, 0.12);
    for (sx, sz) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
        let c = at + Vec3::new(sx, 0.0, sz) * r * 0.65;
        m.cuboid(c - leg, c + leg + Vec3::Y * legs, Vec3::splat(0.18));
    }
    m.ledge(at - Vec3::new(r, -legs + 0.15, r), at + Vec3::new(r, legs, r), Vec3::splat(0.22));
    m.tank(at + Vec3::Y * legs, r, h, 1.0, 8, Vec3::new(0.45, 0.32, 0.22));
}

/// Centre lines along every street and zebra crossings at each intersection.
fn add_street_markings(m: &mut crate::ground::GroundSpec) {
    let y = 0.02;
    let yellow = Vec3::new(0.80, 0.62, 0.12);
    let white = Vec3::splat(0.85);
    // Half-width of the roadway between the kerbs, and where crossings start and end.
    let road = STREET * 0.5 - streets::SIDEWALK_WIDTH;
    let (cw0, cw1) = (road + 0.4, road + 3.4);
    for k in 0..=BLOCKS {
        let line = streets::street_line(k);
        for i in 0..BLOCKS {
            let a = streets::street_line(i) + cw1 + 0.8;
            let b = streets::street_line(i + 1) - cw1 - 0.8;
            for off in [-0.18, 0.18] {
                let (l0, l1) = (line + off - 0.06, line + off + 0.06);
                m.flat(a, l0, b, l1, y, yellow);
                m.flat(l0, a, l1, b, y, yellow);
            }
        }
    }
    for i in 0..=BLOCKS {
        for j in 0..=BLOCKS {
            let node = IVec2::new(i, j);
            let c = streets::intersection(node);
            for d in [IVec2::X, IVec2::NEG_X, IVec2::Y, IVec2::NEG_Y] {
                if !streets::node_in_grid(node + d) {
                    continue;
                }
                // The crossing's extent along the street, on the side `d` points to.
                let (n0, n1) = if d.x + d.y > 0 { (cw0, cw1) } else { (-cw1, -cw0) };
                let mut s = -road + 0.6;
                while s + 0.6 <= road - 0.6 {
                    if d.x != 0 {
                        m.flat(c.x + n0, c.z + s, c.x + n1, c.z + s + 0.6, y, white);
                    } else {
                        m.flat(c.x + s, c.z + n0, c.x + s + 0.6, c.z + n1, y, white);
                    }
                    s += 1.2;
                }
            }
        }
    }
}

// ---------- ECS ----------

/// The materials city meshes are drawn with, one per texture.
#[derive(Resource)]
pub struct CityMaterials {
    plain: Handle<StandardMaterial>,
    shop: Handle<StandardMaterial>,
    styles: [Handle<StandardMaterial>; 3],
}

impl CityMaterials {
    /// The untextured material (vertex colours only), for anything drawn like the city.
    pub fn plain(&self) -> Handle<StandardMaterial> {
        self.plain.clone()
    }

    /// Every material the city is drawn with.
    pub fn all(&self) -> impl Iterator<Item = &Handle<StandardMaterial>> {
        [&self.plain, &self.shop].into_iter().chain(&self.styles)
    }
}

/// A mesh showing (part of) one block's buildings.
#[derive(Component)]
pub struct LotMesh(usize);

fn spawn_lot(commands: &mut Commands, meshes: &mut Assets<Mesh>, mats: &CityMaterials, i: usize, layers: CityLayers) {
    let CityLayers { plain, shop, styles } = layers;
    let mut parts = vec![(plain, mats.plain.clone()), (shop, mats.shop.clone())];
    parts.extend(styles.into_iter().zip(mats.styles.clone()));
    for (mesh, material) in parts {
        if mesh.is_empty() {
            continue;
        }
        commands.spawn((LotMesh(i), Mesh3d(meshes.add(mesh.into_mesh())), MeshMaterial3d(material), Transform::default()));
    }
}

/// Replaces the meshes of blocks that were damaged this frame.
pub fn refresh_lots(
    mut commands: Commands,
    mut city: ResMut<City>,
    mut meshes: ResMut<Assets<Mesh>>,
    mats: Res<CityMaterials>,
    existing: Query<(Entity, &LotMesh)>,
) {
    if city.dirty.is_empty() {
        return;
    }
    let mut dirty = std::mem::take(&mut city.dirty);
    dirty.sort_unstable();
    dirty.dedup();
    for (e, lot) in &existing {
        if dirty.contains(&lot.0) {
            commands.entity(e).despawn();
        }
    }
    for i in dirty {
        spawn_lot(&mut commands, &mut meshes, &mats, i, city.lots[i].layers());
    }
}

pub fn setup_city(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut images: ResMut<Assets<Image>>,
) {
    let (ground, lots) = generate();
    let unlit = |texture: Option<Handle<Image>>| StandardMaterial {
        base_color: Color::WHITE,
        base_color_texture: texture,
        unlit: true,
        ..default()
    };
    let mats = CityMaterials {
        plain: materials.add(unlit(None)),
        shop: materials.add(unlit(Some(images.add(facade::shop_image())))),
        styles: Style::ALL.map(|s| materials.add(unlit(Some(images.add(facade::facade_image(s)))))),
    };
    // The street level is drawn by ground.rs, in regions that can be dug into.
    commands.insert_resource(ground);
    for (i, l) in lots.iter().enumerate() {
        spawn_lot(&mut commands, &mut meshes, &mats, i, l.layers());
    }
    commands.insert_resource(mats);
    commands.insert_resource(City::new(lots));

    commands.spawn((
        DirectionalLight {
            illuminance: 9000.0,
            shadow_maps_enabled: false,
            ..default()
        },
        // Shadows are switched on, and the light levels set, by shadows.rs.
        crate::shadows::Sun,
        crate::shadows::sun_transform(),
    ));
}

/// The city as every game builds it, for tests elsewhere.
#[cfg(test)]
pub(crate) fn test_city() -> City {
    City::new(generate().1)
}

/// Lays out the city: the street-level mesh, and every block's buildings.
fn generate() -> (crate::ground::GroundSpec, Vec<Lot>) {
    // `rng` decides the layout, which every peer must agree on: don't change what it's
    // asked for. Decoration draws from `decor`, which is seeded too, so it also matches.
    let mut rng = StdRng::seed_from_u64(1977);
    let mut decor = StdRng::seed_from_u64(2024);
    let mut ground = crate::ground::GroundSpec::default();
    let mut lots = Vec::new();

    let palette = [
        Vec3::new(0.62, 0.57, 0.52),
        Vec3::new(0.50, 0.48, 0.47),
        Vec3::new(0.72, 0.67, 0.60),
        Vec3::new(0.58, 0.38, 0.30), // brick
        Vec3::new(0.42, 0.47, 0.54),
        Vec3::new(0.80, 0.77, 0.70),
    ];
    const BRICK: usize = 3;
    let roof = Vec3::new(0.30, 0.30, 0.32);
    let park = Vec3::new(0.33, 0.55, 0.28);

    let g = crate::regions::CITY_MARGIN;
    let left = crate::regions::RIVER_X - crate::regions::RIVER_HALF;
    let right = crate::regions::RIVER_X + crate::regions::RIVER_HALF;
    ground.flat(-g, -g, left, g, 0.0, Vec3::splat(0.26));
    ground.flat(right, -g, g, g, 0.0, Vec3::splat(0.26));
    for i in 0..=BLOCKS {
        let z = streets::street_line(i);
        ground.flat(left, z - STREET * 0.5, right, z + STREET * 0.5, 0.0, Vec3::splat(0.26));
    }
    add_street_markings(&mut ground);

    let lot = BLOCK_SIZE - STREET;
    for bx in 0..BLOCKS {
        for bz in 0..BLOCKS {
            let x0 = (bx as f32 - BLOCKS as f32 * 0.5) * BLOCK_SIZE + STREET * 0.5;
            let z0 = (bz as f32 - BLOCKS as f32 * 0.5) * BLOCK_SIZE + STREET * 0.5;
            let mut here = Lot {
                origin: Vec3::new(x0, 0.0, z0),
                buildings: Vec::new(),
                parts: Vec::new(),
                decor: Vec::new(),
                grid: None,
            };

            // Sidewalk slab under every block, with a paler kerb along its edge.
            let sw = streets::SIDEWALK_WIDTH;
            let sh = streets::SIDEWALK_HEIGHT;
            let canal = bx == crate::regions::RIVER_BLOCK;
            if canal {
                // Sidewalks continue along both banks and across each bridge.
                for (a, b) in [(x0 - sw, left), (right, x0 + lot + sw)] {
                    ground.cuboid(Vec3::new(a, 0.0, z0 - sw), Vec3::new(b, sh, z0 + lot + sw), Vec3::splat(0.55));
                }
                for (a, b) in [(z0 - sw, z0), (z0 + lot, z0 + lot + sw)] {
                    ground.cuboid(Vec3::new(left, 0.0, a), Vec3::new(right, sh, b), Vec3::splat(0.55));
                }
            } else {
                ground.cuboid(Vec3::new(x0 - sw, 0.0, z0 - sw), Vec3::new(x0 + lot + sw, sh, z0 + lot + sw), Vec3::splat(0.55));
                let kerb = Vec3::splat(0.75) * ground_ao(sh);
                let (lo, hi, k, y) = (Vec2::new(x0 - sw, z0 - sw), Vec2::new(x0 + lot + sw, z0 + lot + sw), 0.3, sh + 0.005);
                ground.flat(lo.x, lo.y, hi.x, lo.y + k, y, kerb);
                ground.flat(lo.x, hi.y - k, hi.x, hi.y, y, kerb);
                ground.flat(lo.x, lo.y + k, lo.x + k, hi.y - k, y, kerb);
                ground.flat(hi.x - k, lo.y + k, hi.x, hi.y - k, y, kerb);
            }

            // Leave the spawn block open, and the occasional park.
            let is_spawn = bx == BLOCKS / 2 && bz == BLOCKS / 2;
            if is_spawn || rng.random_bool(0.06) {
                if !canal {
                    ground.cuboid(Vec3::new(x0, 0.0, z0), Vec3::new(x0 + lot, 0.2, z0 + lot), park);
                }
                lots.push(here);
                continue;
            }

            // Taller towers towards the middle of the city.
            let cx = bx as f32 - BLOCKS as f32 * 0.5 + 0.5;
            let cz = bz as f32 - BLOCKS as f32 * 0.5 + 0.5;
            let centre = 1.0 - ((cx * cx + cz * cz).sqrt() / (BLOCKS as f32 * 0.7)).min(1.0);

            // Split the lot into 1x1, 1x2, 2x1 or 2x2 buildings.
            let nx = rng.random_range(1..=2);
            let nz = rng.random_range(1..=2);
            let gap = 1.5;
            let w = (lot - gap * (nx as f32 - 1.0)) / nx as f32;
            let d = (lot - gap * (nz as f32 - 1.0)) / nz as f32;
            for ix in 0..nx {
                for iz in 0..nz {
                    let min_x = x0 + ix as f32 * (w + gap);
                    let min_z = z0 + iz as f32 * (d + gap);
                    let base = 18.0 + 90.0 * centre * centre;
                    let h = (base * rng.random_range(0.5..1.4)).max(10.0);
                    let tone = rng.random_range(0..palette.len());
                    let color = palette[tone] * rng.random_range(0.9..1.1);
                    let min = Vec3::new(min_x, 0.0, min_z);
                    let max = Vec3::new(min_x + w, h, min_z + d);

                    // Glass towers downtown, masonry further out; brick always masonry.
                    let style = {
                        use Style::*;
                        let r: f32 = decor.random();
                        if tone == BRICK {
                            Punched
                        } else if h > 55.0 {
                            if r < 0.55 { Curtain } else if r < 0.85 { Ribbon } else { Punched }
                        } else if r < 0.55 {
                            Punched
                        } else if r < 0.85 {
                            Ribbon
                        } else {
                            Curtain
                        }
                    };
                    let building = |here: &mut Lot, min: Vec3, max: Vec3, color: Vec3, shop: bool, decor: &mut StdRng| {
                        let b = Building {
                            min,
                            max,
                            color,
                            roof: Vec3::new(0.40, 0.40, 0.41).lerp(color, 0.3) * decor.random_range(0.9..1.1),
                            style,
                            shop,
                            u_off: decor.random_range(0..TILE as u32) as f32 / TILE,
                            v_off: decor.random_range(0..TILE as u32) as f32 / TILE,
                        };
                        let parapets = b.parapets();
                        let index = here.buildings.len();
                        here.parts.push(Part { min, max, kind: PartKind::Building(index) });
                        for (pmin, pmax) in parapets {
                            here.parts.push(Part { min: pmin, max: pmax, kind: PartKind::Parapet(index) });
                        }
                        here.buildings.push(b);
                    };
                    building(&mut here, min, max, color, true, &mut decor);

                    // Setback tower on top of some taller buildings.
                    if h > 50.0 && rng.random_bool(0.6) {
                        let inset = Vec3::new(w * 0.2, 0.0, d * 0.2);
                        let h2 = h * rng.random_range(0.2..0.6);
                        let tmin = Vec3::new(min.x + inset.x, h, min.z + inset.z);
                        let tmax = Vec3::new(max.x - inset.x, h + h2, max.z - inset.z);
                        building(&mut here, tmin, tmax, color * 1.05, false, &mut decor);
                        if decor.random_bool(0.5) {
                            // Antenna mast: too thin to bother colliding with.
                            let height = decor.random_range(6.0..14.0);
                            here.decor.push(Decor::Antenna { base: ((tmin + tmax) * 0.5).with_y(tmax.y), height });
                        }
                    } else if rng.random_bool(0.4) {
                        // Small rooftop box (stairwell / water tank).
                        let s = rng.random_range(3.0..5.0);
                        let p = Vec3::new(
                            rng.random_range(min.x + 1.0..(max.x - s - 1.0).max(min.x + 1.5)),
                            h,
                            rng.random_range(min.z + 1.0..(max.z - s - 1.0).max(min.z + 1.5)),
                        );
                        let pmax = p + Vec3::new(s, s * 0.8, s);
                        here.parts.push(Part { min: p, max: pmax, kind: PartKind::Solid { color: roof, hidden: false } });
                    } else if w > 9.0 && d > 9.0 && decor.random_bool(0.45) {
                        let m = 3.0;
                        let at = Vec3::new(
                            decor.random_range(min.x + m..max.x - m),
                            h,
                            decor.random_range(min.z + m..max.z - m),
                        );
                        let (r, legs, th) = TOWER;
                        here.parts.push(Part {
                            min: at - Vec3::new(r, 0.0, r),
                            max: at + Vec3::new(r, legs + th + 1.0, r),
                            kind: PartKind::Solid { color: Vec3::new(0.45, 0.32, 0.22), hidden: true },
                        });
                        here.decor.push(Decor::WaterTower(at));
                    }
                }
            }
            // Consume the same random choices as before so the remaining city stays put.
            if canal {
                here.buildings.clear();
                here.parts.clear();
                here.decor.clear();
            }
            lots.push(here);
        }
    }
    (ground, lots)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_lot() -> Lot {
        let b = Building {
            min: Vec3::new(2.0, 0.0, 2.0),
            max: Vec3::new(16.0, 30.0, 16.0),
            color: Vec3::splat(0.6),
            roof: Vec3::splat(0.4),
            style: Style::Punched,
            shop: true,
            u_off: 0.0,
            v_off: 0.0,
        };
        let mut parts = vec![Part { min: b.min, max: b.max, kind: PartKind::Building(0) }];
        for (min, max) in b.parapets() {
            parts.push(Part { min, max, kind: PartKind::Parapet(0) });
        }
        Lot { origin: Vec3::ZERO, buildings: vec![b], parts, decor: Vec::new(), grid: None }
    }

    #[test]
    fn blasts_in_any_order_leave_the_same_city() {
        // Into the same building: overlapping holes, then the ground floor all round.
        let mut blasts = vec![Vec3::new(38.0, 7.0, -30.5), Vec3::new(38.0, 9.0, -28.0), Vec3::new(30.0, 12.0, -8.0)];
        for i in 0..=10 {
            let s = i as f32 / 10.0;
            blasts.push(Vec3::new(23.75 + 14.25 * s, 2.5, -38.0));
            blasts.push(Vec3::new(23.75 + 14.25 * s, 2.5, -8.0));
            blasts.push(Vec3::new(23.75, 2.5, -38.0 + 30.0 * s));
            blasts.push(Vec3::new(38.0, 2.5, -38.0 + 30.0 * s));
        }
        let lots = || generate().1;
        let mut a = City::new(lots());
        let mut b = City::new(lots());
        for &p in &blasts {
            a.blast(p, 3.5);
        }
        // Reversed and shuffled about, with repeats.
        let mut order: Vec<Vec3> = blasts.iter().rev().copied().collect();
        order.rotate_left(7);
        order.extend_from_slice(&blasts[..5]);
        for &p in &order {
            b.blast(p, 3.5);
        }
        let sorted = |c: &City| {
            let mut v: Vec<[u32; 6]> = c.boxes.iter().map(|(lo, hi)| {
                [lo.x, lo.y, lo.z, hi.x, hi.y, hi.z].map(f32::to_bits)
            }).collect();
            v.sort();
            v
        };
        assert!(a.boxes.len() < City::new(lots()).boxes.len() + 1000, "the building didn't come down");
        assert_eq!(sorted(&a), sorted(&b));
        assert_eq!(a.damage.digest(), b.damage.digest());
        // (The corners of the ground floor come up twice.)
        let unique: HashSet<[u32; 3]> = blasts.iter().map(|p| p.to_array().map(f32::to_bits)).collect();
        assert_eq!(a.damage.len(), unique.len());
    }

    #[test]
    fn a_few_rockets_dont_bring_down_a_real_building() {
        let mut city = City::new(generate().1);
        let wall_x = 38.0;
        for (y, z) in [(7.0, -30.5), (10.0, -23.0), (13.0, -15.5)] {
            let damage = city.blast(Vec3::new(wall_x, y, z), 3.5);
            assert!(damage.material.is_some(), "the blast at {y}, {z} missed");
            // Slivers at the edge of the hole may drop, but the building stays up.
            let size: f32 = damage.fallen.iter().map(|f| f.1.powi(3)).sum();
            assert!(size < 10.0, "{size} m3 fell after the blast at {y}, {z}");
        }
    }

    #[test]
    fn floor_plans_sit_on_the_slabs() {
        let mut city = City::new(generate().1);
        let at = Vec3::new(38.0, 7.0, -30.5);
        city.blast(at, 3.5);
        let lot = city.lot_at(at).unwrap();
        let plans = city.plans(lot);
        assert!(!plans.is_empty());
        for plan in &plans {
            assert!(!plan.floors.is_empty(), "{plan:?}");
            for f in &plan.floors {
                assert!(f.ceiling - f.y > 2.0 && f.ceiling <= plan.max.y);
                // Somewhere in the middle of the floor, away from any hole.
                let p = Vec3::new(f.min.x + 1.2, f.y, f.max.y - 1.2);
                assert!(city.solid_at(p - Vec3::Y * 0.25), "no floor under {p}");
                assert!(!city.solid_at(p + Vec3::Y * 1.0), "solid above the floor at {p}");
                assert!(city.solid_at(Vec3::new(p.x, f.ceiling + 0.25, p.z)), "no ceiling over {p}");
            }
            assert!(plan.floors.windows(2).all(|w| w[0].ceiling < w[1].y));
        }
        // Intact lots have no plans.
        assert!(city.plans(city.lot_at(Vec3::new(-60.0, 5.0, -60.0)).unwrap()).is_empty());
    }

    #[test]
    fn nothing_floats_in_a_freshly_voxelized_city() {
        for mut lot in generate().1 {
            lot.voxelize();
            let fallen = lot.grid.as_mut().unwrap().collapse();
            assert!(fallen.is_empty(), "{} cells float in the lot at {}", fallen.len(), lot.origin);
        }
    }

    #[test]
    fn voxelized_lot_keeps_its_outline() {
        let mut lot = test_lot();
        lot.voxelize();
        let boxes = lot.collision_boxes();
        let (min, max) = boxes.iter().fold((Vec3::MAX, Vec3::MIN), |(lo, hi), (a, b)| (lo.min(*a), hi.max(*b)));
        assert!(min.distance(Vec3::new(2.0, 0.0, 2.0)) < 0.6, "{min}");
        assert!((max - Vec3::new(16.0, 30.8, 16.0)).abs().max_element() < 0.6, "{max}");
    }

    #[test]
    fn voxelized_lot_draws_windows_and_shops() {
        let mut lot = test_lot();
        lot.voxelize();
        let l = lot.layers();
        assert!(!l.shop.is_empty());
        assert!(!l.styles[Style::Punched.index()].is_empty());
    }

    #[test]
    fn knocking_out_the_ground_floor_drops_the_building() {
        let mut lot = test_lot();
        lot.voxelize();
        let grid = lot.grid.as_mut().unwrap();
        // Blast all the way round the building at waist height.
        let mut x = 2.0;
        while x <= 16.0 {
            for (bx, bz) in [(x, 2.0), (x, 16.0), (2.0, x), (16.0, x)] {
                grid.carve(Vec3::new(bx, 2.5, bz), 3.0);
            }
            x += 2.0;
        }
        let fallen = grid.collapse();
        assert!(fallen.len() > 1000, "{}", fallen.len());
        let chunks = lot.chunks(&fallen);
        assert!(!chunks.is_empty() && chunks.len() <= MAX_CHUNKS);
    }
}
