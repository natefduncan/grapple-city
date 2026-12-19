//! Street-grid geometry shared by the city, traffic and pedestrians.
//!
//! The city is a BLOCKS x BLOCKS grid of cells. Each cell is a lot surrounded by half a
//! street on every side; street centre lines run along the cell borders. A raised
//! sidewalk rings every lot.

use bevy::prelude::*;

use crate::{BLOCKS, BLOCK_SIZE, STREET};

/// Width of each lot (the buildable square inside a cell).
pub const LOT: f32 = BLOCK_SIZE - STREET;
pub const SIDEWALK_WIDTH: f32 = 2.0;
pub const SIDEWALK_HEIGHT: f32 = 0.15;

/// Position of street centre line `k` (0..=BLOCKS) along either axis.
pub fn street_line(k: i32) -> f32 {
    (k as f32 - BLOCKS as f32 * 0.5) * BLOCK_SIZE
}

/// World position of the intersection of street lines `i` (x) and `j` (z).
pub fn intersection(node: IVec2) -> Vec3 {
    Vec3::new(street_line(node.x), 0.0, street_line(node.y))
}

pub fn node_in_grid(node: IVec2) -> bool {
    node.x >= 0 && node.y >= 0 && node.x <= BLOCKS && node.y <= BLOCKS
}

pub fn block_in_grid(block: IVec2) -> bool {
    block.x >= 0 && block.y >= 0 && block.x < BLOCKS && block.y < BLOCKS
}

/// The lot's minimum (x, z) corner for block `b`.
pub fn lot_min(b: IVec2) -> Vec2 {
    Vec2::new(street_line(b.x), street_line(b.y)) + Vec2::splat(STREET * 0.5)
}

/// The block cell containing a world position (may be outside the grid).
pub fn block_at(p: Vec3) -> IVec2 {
    let half = BLOCKS as f32 * 0.5;
    IVec2::new(
        (p.x / BLOCK_SIZE + half).floor() as i32,
        (p.z / BLOCK_SIZE + half).floor() as i32,
    )
}
/// Height of the walkable surface: sidewalks are raised, streets are at 0.
/// Height of the ground at `p`, counting any craters dug into it (see ground.rs).
pub fn ground_height(p: Vec3) -> f32 {
    surface_height(p) - crate::ground::depth_at(p)
}

/// Height of the street level at `p` as built: 0 on the street, a little up on sidewalks.
pub fn surface_height(p: Vec3) -> f32 {
    if !crate::regions::in_city(p.xz()) {
        return crate::regions::terrain_height(p.xz());
    }
    if crate::regions::in_canal(p.xz()) && (!crate::regions::at_bridge(p.z) || p.y < -0.65) {
        return crate::regions::BED;
    }
    let b = block_at(p);
    if !block_in_grid(b) {
        return 0.0;
    }
    let lo = lot_min(b) - Vec2::splat(SIDEWALK_WIDTH);
    let hi = lot_min(b) + Vec2::splat(LOT + SIDEWALK_WIDTH);
    if p.x >= lo.x && p.x <= hi.x && p.z >= lo.y && p.z <= hi.y {
        SIDEWALK_HEIGHT
    } else {
        0.0
    }
}

/// Signs (x, z) of a lot corner: 0 = (-,-), 1 = (+,-), 2 = (+,+), 3 = (-,+), going
/// counter-clockwise when seen from above.
pub fn corner_signs(c: u8) -> IVec2 {
    match c % 4 {
        0 => IVec2::new(-1, -1),
        1 => IVec2::new(1, -1),
        2 => IVec2::new(1, 1),
        _ => IVec2::new(-1, 1),
    }
}

pub fn corner_from_signs(s: IVec2) -> u8 {
    match (s.x > 0, s.y > 0) {
        (false, false) => 0,
        (true, false) => 1,
        (true, true) => 2,
        (false, true) => 3,
    }
}

/// A point on the sidewalk at corner `c` of block `b`. `offset` moves it across the
/// sidewalk (0 = middle, positive = towards the street).
pub fn sidewalk_corner(b: IVec2, c: u8, offset: f32) -> Vec3 {
    let s = corner_signs(c);
    let m = lot_min(b);
    let out = SIDEWALK_WIDTH * 0.5 + offset;
    let x = if s.x > 0 { m.x + LOT + out } else { m.x - out };
    let z = if s.y > 0 { m.y + LOT + out } else { m.y - out };
    Vec3::new(x, SIDEWALK_HEIGHT, z)
}

/// Pushes a sphere out of an axis-aligned box. Returns the corrected centre and the
/// contact normal if they overlapped.
pub fn push_sphere_out_of_aabb(pos: Vec3, radius: f32, min: Vec3, max: Vec3) -> Option<(Vec3, Vec3)> {
    let closest = pos.clamp(min, max);
    let d = pos - closest;
    let dist2 = d.length_squared();
    if dist2 >= radius * radius {
        return None;
    }
    if dist2 > 1e-8 {
        let normal = d / dist2.sqrt();
        return Some((closest + normal * radius, normal));
    }
    // Centre is inside the box: push out through the nearest face.
    let to_min = pos - min;
    let to_max = max - pos;
    let (_, normal, face) = [
        (to_min.x, Vec3::NEG_X, Vec3::new(min.x, pos.y, pos.z)),
        (to_max.x, Vec3::X, Vec3::new(max.x, pos.y, pos.z)),
        (to_min.y, Vec3::NEG_Y, Vec3::new(pos.x, min.y, pos.z)),
        (to_max.y, Vec3::Y, Vec3::new(pos.x, max.y, pos.z)),
        (to_min.z, Vec3::NEG_Z, Vec3::new(pos.x, pos.y, min.z)),
        (to_max.z, Vec3::Z, Vec3::new(pos.x, pos.y, max.z)),
    ]
    .into_iter()
    .min_by(|a, b| a.0.total_cmp(&b.0))
    .unwrap();
    Some((face + normal * radius, normal))
}
