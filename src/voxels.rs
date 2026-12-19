//! Voxel copies of damaged buildings.
//!
//! A grid of half-metre cells covering one block's lot. Each cell is air (0) or the
//! index + 1 of the part of the lot it belongs to (see city.rs), so faces can be drawn
//! in the right colours. Explosions carve cells out; anything left with no path through
//! solid cells down to the street falls. Nothing here knows about Bevy's ECS: city.rs
//! turns grids into meshes and collision boxes.

use bevy::math::{IVec3, Vec3};

/// Edge length of one voxel, in metres.
pub const VOXEL: f32 = 0.5;

pub struct Grid {
    /// World position of the minimum corner of cell (0, 0, 0).
    pub origin: Vec3,
    pub dims: IVec3,
    cells: Vec<u8>,
}

/// A rectangle of exposed voxel faces that share a key, merged together.
pub struct Face {
    pub normal: IVec3,
    /// Counter-clockwise as seen from outside.
    pub corners: [Vec3; 4],
    pub key: u32,
}

pub const DIRS: [IVec3; 6] = [IVec3::X, IVec3::NEG_X, IVec3::Y, IVec3::NEG_Y, IVec3::Z, IVec3::NEG_Z];

/// A repeatable pseudo-random number in [0, 1) for a cell, so every game carves the
/// same ragged hole.
fn hash01(c: IVec3) -> f32 {
    let mut h = (c.x as u32).wrapping_mul(0x8da6_b343)
        ^ (c.y as u32).wrapping_mul(0xd816_3841)
        ^ (c.z as u32).wrapping_mul(0xcb1a_b31f);
    h ^= h >> 13;
    h = h.wrapping_mul(0x5bd1_e995);
    h ^= h >> 15;
    (h & 0xffff) as f32 / 65536.0
}

impl Grid {
    /// An empty grid covering `size` metres from `origin`.
    pub fn new(origin: Vec3, size: Vec3) -> Self {
        let dims = (size / VOXEL).ceil().as_ivec3().max(IVec3::ONE);
        Self { origin, dims, cells: vec![0; (dims.x * dims.y * dims.z) as usize] }
    }

    fn index(&self, c: IVec3) -> Option<usize> {
        let d = self.dims;
        (c.cmpge(IVec3::ZERO).all() && c.cmplt(d).all()).then(|| ((c.y * d.z + c.z) * d.x + c.x) as usize)
    }

    fn coords(&self, i: usize) -> IVec3 {
        let (i, d) = (i as i32, self.dims);
        IVec3::new(i % d.x, i / (d.x * d.z), (i / d.x) % d.z)
    }

    /// The cell's value: 0 for air (and anywhere outside the grid).
    pub fn get(&self, c: IVec3) -> u8 {
        self.index(c).map_or(0, |i| self.cells[i])
    }

    pub fn set(&mut self, c: IVec3, v: u8) {
        if let Some(i) = self.index(c) {
            self.cells[i] = v;
        }
    }

    #[cfg(test)]
    pub fn solid_count(&self) -> usize {
        self.cells.iter().filter(|&&v| v != 0).count()
    }

    pub fn center(&self, c: IVec3) -> Vec3 {
        self.origin + (c.as_vec3() + 0.5) * VOXEL
    }

    pub fn corner(&self, c: IVec3) -> Vec3 {
        self.origin + c.as_vec3() * VOXEL
    }

    /// The cell containing world position `p` (possibly outside the grid).
    pub fn cell_of(&self, p: Vec3) -> IVec3 {
        ((p - self.origin) / VOXEL).floor().as_ivec3()
    }

    /// Cells whose centres lie in [min, max), as a half-open range clamped to the grid.
    /// A box thinner than a cell still gets the cells containing its centre.
    pub fn cells_in(&self, min: Vec3, max: Vec3) -> (IVec3, IVec3) {
        let mut lo = ((min - self.origin) / VOXEL - 0.5).ceil().as_ivec3();
        let mut hi = ((max - self.origin) / VOXEL - 0.5).ceil().as_ivec3();
        let mid = self.cell_of((min + max) * 0.5);
        for a in 0..3 {
            if hi[a] <= lo[a] {
                lo[a] = mid[a];
                hi[a] = mid[a] + 1;
            }
        }
        (lo.max(IVec3::ZERO), hi.min(self.dims))
    }

    /// Fills the cells of a box with `value`. With `floors`, only the box's outer skin
    /// is filled, plus a slab at each of those heights: a hollow building.
    pub fn fill_box(&mut self, min: Vec3, max: Vec3, value: u8, floors: Option<&[f32]>) {
        let (lo, hi) = self.cells_in(min, max);
        let slabs: Vec<i32> = floors
            .unwrap_or(&[])
            .iter()
            .map(|&y| self.cell_of(Vec3::new(min.x, y, min.z)).y)
            .collect();
        for y in lo.y..hi.y {
            for z in lo.z..hi.z {
                for x in lo.x..hi.x {
                    let skin = x == lo.x || x == hi.x - 1 || z == lo.z || z == hi.z - 1 || y == lo.y || y == hi.y - 1;
                    if floors.is_none() || skin || slabs.contains(&y) {
                        self.set(IVec3::new(x, y, z), value);
                    }
                }
            }
        }
    }

    /// Continues the outer skin of the box [min, max) upwards for `height` metres above
    /// its top, as a low wall round the roof.
    pub fn fill_rim(&mut self, min: Vec3, max: Vec3, height: f32, value: u8) {
        let (lo, hi) = self.cells_in(min, max);
        let top = (hi.y + (height / VOXEL).round().max(1.0) as i32).min(self.dims.y);
        for y in hi.y..top {
            for z in lo.z..hi.z {
                for x in lo.x..hi.x {
                    if x == lo.x || x == hi.x - 1 || z == lo.z || z == hi.z - 1 {
                        self.set(IVec3::new(x, y, z), value);
                    }
                }
            }
        }
    }

    /// Removes cells within about `radius` of `at`, with a ragged edge. Returns the
    /// removed cells and what they were.
    pub fn carve(&mut self, at: Vec3, radius: f32) -> Vec<(IVec3, u8)> {
        let reach = radius * 1.15;
        let lo = self.cell_of(at - Vec3::splat(reach)).max(IVec3::ZERO);
        let hi = self.cell_of(at + Vec3::splat(reach)).min(self.dims - 1);
        let mut removed = Vec::new();
        for y in lo.y..=hi.y {
            for z in lo.z..=hi.z {
                for x in lo.x..=hi.x {
                    let c = IVec3::new(x, y, z);
                    let v = self.get(c);
                    if v != 0 && self.center(c).distance(at) < radius * (0.75 + 0.4 * hash01(c)) {
                        self.set(c, 0);
                        removed.push((c, v));
                    }
                }
            }
        }
        removed
    }

    /// Removes everything with no path of solid cells (sharing faces) down to the bottom
    /// layer, which stands on the street. Returns what was removed.
    pub fn collapse(&mut self) -> Vec<(IVec3, u8)> {
        let d = self.dims;
        let (row, layer) = (d.x as usize, (d.x * d.z) as usize);
        let mut reached = vec![false; self.cells.len()];
        let mut stack: Vec<usize> = (0..layer).filter(|&i| self.cells[i] != 0).collect();
        for &i in &stack {
            reached[i] = true;
        }
        while let Some(i) = stack.pop() {
            let c = self.coords(i);
            let mut visit = |j: usize| {
                if self.cells[j] != 0 && !reached[j] {
                    reached[j] = true;
                    stack.push(j);
                }
            };
            if c.x > 0 {
                visit(i - 1);
            }
            if c.x < d.x - 1 {
                visit(i + 1);
            }
            if c.z > 0 {
                visit(i - row);
            }
            if c.z < d.z - 1 {
                visit(i + row);
            }
            if c.y > 0 {
                visit(i - layer);
            }
            if c.y < d.y - 1 {
                visit(i + layer);
            }
        }
        let mut fallen = Vec::new();
        for i in 0..self.cells.len() {
            if self.cells[i] != 0 && !reached[i] {
                fallen.push((self.coords(i), self.cells[i]));
                self.cells[i] = 0;
            }
        }
        fallen
    }

    /// The solid cells as a list of boxes, merging runs of cells greedily (along x,
    /// then z, then y) so there are few of them.
    pub fn boxes(&self) -> Vec<(Vec3, Vec3)> {
        let d = self.dims;
        let mut used = vec![false; self.cells.len()];
        let mut out = Vec::new();
        for i in 0..self.cells.len() {
            if self.cells[i] == 0 || used[i] {
                continue;
            }
            let c = self.coords(i);
            let free = |x: i32, y: i32, z: i32, used: &[bool]| {
                let j = self.index(IVec3::new(x, y, z)).unwrap();
                self.cells[j] != 0 && !used[j]
            };
            let mut x1 = c.x + 1;
            while x1 < d.x && free(x1, c.y, c.z, &used) {
                x1 += 1;
            }
            let mut z1 = c.z + 1;
            while z1 < d.z && (c.x..x1).all(|x| free(x, c.y, z1, &used)) {
                z1 += 1;
            }
            let mut y1 = c.y + 1;
            while y1 < d.y && (c.z..z1).all(|z| (c.x..x1).all(|x| free(x, y1, z, &used))) {
                y1 += 1;
            }
            for y in c.y..y1 {
                for z in c.z..z1 {
                    for x in c.x..x1 {
                        used[self.index(IVec3::new(x, y, z)).unwrap()] = true;
                    }
                }
            }
            out.push((self.corner(c), self.corner(IVec3::new(x1, y1, z1))));
        }
        out
    }

    /// A face is drawn where a solid cell meets air. Below the grid is the street.
    fn exposed(&self, c: IVec3, dir: IVec3) -> bool {
        let n = c + dir;
        if n.y < 0 {
            return false;
        }
        self.get(n) == 0
    }

    /// Every exposed face, merged into rectangles of equal `key(cell, direction)`. A key
    /// of 0 leaves the face out.
    pub fn faces(&self, key: impl Fn(IVec3, IVec3) -> u32) -> Vec<Face> {
        let d = self.dims;
        let mut out = Vec::new();
        for dir in DIRS {
            let a = if dir.x != 0 { 0 } else if dir.y != 0 { 1 } else { 2 };
            let (u, v) = ((a + 1) % 3, (a + 2) % 3);
            let (du, dv) = (d[u], d[v]);
            let mut mask = vec![0u32; (du * dv) as usize];
            for k in 0..d[a] {
                for j in 0..dv {
                    for i in 0..du {
                        let mut c = IVec3::ZERO;
                        c[a] = k;
                        c[u] = i;
                        c[v] = j;
                        mask[(j * du + i) as usize] =
                            if self.get(c) != 0 && self.exposed(c, dir) { key(c, dir) } else { 0 };
                    }
                }
                for j in 0..dv {
                    let mut i = 0;
                    while i < du {
                        let m = mask[(j * du + i) as usize];
                        if m == 0 {
                            i += 1;
                            continue;
                        }
                        let mut i1 = i + 1;
                        while i1 < du && mask[(j * du + i1) as usize] == m {
                            i1 += 1;
                        }
                        let mut j1 = j + 1;
                        while j1 < dv && (i..i1).all(|ii| mask[(j1 * du + ii) as usize] == m) {
                            j1 += 1;
                        }
                        for jj in j..j1 {
                            for ii in i..i1 {
                                mask[(jj * du + ii) as usize] = 0;
                            }
                        }
                        let plane = if dir[a] > 0 { k + 1 } else { k };
                        let p = |ii: i32, jj: i32| {
                            let mut g = IVec3::ZERO;
                            g[a] = plane;
                            g[u] = ii;
                            g[v] = jj;
                            self.corner(g)
                        };
                        let mut corners = [p(i, j), p(i1, j), p(i1, j1), p(i, j1)];
                        if (corners[1] - corners[0]).cross(corners[2] - corners[0]).dot(dir.as_vec3()) < 0.0 {
                            corners = [corners[0], corners[3], corners[2], corners[1]];
                        }
                        out.push(Face { normal: dir, corners, key: m });
                        i = i1;
                    }
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tower() -> Grid {
        // A 5 m x 20 m x 5 m hollow tower with floors every 4 m.
        let mut g = Grid::new(Vec3::ZERO, Vec3::new(5.0, 21.0, 5.0));
        g.fill_box(Vec3::ZERO, Vec3::new(5.0, 20.0, 5.0), 1, Some(&[4.0, 8.0, 12.0, 16.0]));
        g
    }

    #[test]
    fn hollow_building_has_walls_and_floors() {
        let g = tower();
        assert_eq!(g.get(IVec3::new(0, 10, 0)), 1, "wall");
        assert_eq!(g.get(IVec3::new(5, 10, 5)), 0, "inside is hollow");
        assert_eq!(g.get(IVec3::new(5, 8, 5)), 1, "floor slab at 4 m");
        assert_eq!(g.get(IVec3::new(5, 0, 5)), 1, "ground slab");
        assert_eq!(g.get(IVec3::new(5, 39, 5)), 1, "roof");
        assert_eq!(g.get(IVec3::new(5, 40, 5)), 0, "above the roof");
    }

    #[test]
    fn boxes_cover_exactly_the_solid_cells() {
        let mut g = tower();
        g.carve(Vec3::new(0.0, 10.0, 2.5), 2.0);
        let volume: f32 = g.boxes().iter().map(|(a, b)| (*b - *a).element_product()).sum();
        let cells = g.solid_count() as f32 * VOXEL.powi(3);
        assert!((volume - cells).abs() < 1e-3, "{volume} vs {cells}");
    }

    #[test]
    fn a_small_blast_leaves_the_tower_standing() {
        let mut g = tower();
        assert!(!g.carve(Vec3::new(0.0, 10.0, 2.5), 2.0).is_empty());
        assert!(g.collapse().is_empty());
    }

    #[test]
    fn cutting_through_every_wall_drops_the_top() {
        let mut g = tower();
        // Remove a full storey-high ring of wall between 5 and 7 m.
        for y in 10..14 {
            for z in 0..10 {
                for x in 0..10 {
                    g.set(IVec3::new(x, y, z), 0);
                }
            }
        }
        let fallen = g.collapse();
        assert!(!fallen.is_empty());
        assert!(fallen.iter().all(|(c, _)| c.y >= 14));
        assert_eq!(g.get(IVec3::new(0, 30, 0)), 0);
        assert_eq!(g.get(IVec3::new(0, 5, 0)), 1, "the part below the cut stays");
    }

    #[test]
    fn a_solid_cube_has_five_merged_faces() {
        // The bottom face rests on the street and isn't drawn.
        let mut g = Grid::new(Vec3::ZERO, Vec3::splat(2.0));
        g.fill_box(Vec3::ZERO, Vec3::splat(2.0), 1, None);
        let faces = g.faces(|_, _| 1);
        assert_eq!(faces.len(), 5);
        for f in &faces {
            let [a, b, c, _] = f.corners;
            assert!((b - a).cross(c - a).dot(f.normal.as_vec3()) > 0.0, "faces outwards");
        }
    }

    #[test]
    fn carving_is_the_same_every_time() {
        let (mut a, mut b) = (tower(), tower());
        assert_eq!(a.carve(Vec3::new(2.0, 9.0, 0.0), 2.5), b.carve(Vec3::new(2.0, 9.0, 0.0), 2.5));
    }
}
