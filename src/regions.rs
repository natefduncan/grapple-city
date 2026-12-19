//! The countryside around the existing street grid. Terrain is deterministic and the
//! same height samples are used for its triangles and for ground collision.

use std::f32::consts::TAU;

use bevy::{light::NotShadowCaster, prelude::*};
use rand::{Rng, SeedableRng, rngs::StdRng};

use crate::{
    city::{City, CityMaterials, CityMesh, face_shade},
    minimap::MapDot,
    streets,
    traffic::{CarBox, CarColliders},
    world::Shared,
};

pub const MAP_SPAN: f32 = 2400.0;
pub const CITY_MARGIN: f32 = 330.0;
pub const RIVER_BLOCK: i32 = 9;
pub const RIVER_X: f32 = 115.0;
pub const RIVER_HALF: f32 = 15.0;
pub const WATER: f32 = -3.5;
pub const BED: f32 = -9.0;
const LAKE: Vec2 = Vec2::new(115.0, -620.0);
const LAKE_RADII: Vec2 = Vec2::new(145.0, 155.0);
const TRACK: Vec2 = Vec2::new(-610.0, 155.0);
const TRACK_RADII: Vec2 = Vec2::new(165.0, 115.0);
const STEP: f32 = 5.0;
const EXTENT: i32 = 1200;
const CHUNK: i32 = 200;
const GRASS: Vec3 = Vec3::new(0.19, 0.33, 0.12);
const SNOW: Vec3 = Vec3::new(0.86, 0.91, 0.96);
const SAND: Vec3 = Vec3::new(0.78, 0.61, 0.34);
const DIRT: Vec3 = Vec3::new(0.38, 0.19, 0.075);
const ASPHALT: Vec3 = Vec3::new(0.19, 0.21, 0.23);
const CONCRETE: Vec3 = Vec3::new(0.47, 0.49, 0.51);
const WHITE: Vec3 = Vec3::new(0.90, 0.91, 0.87);
const BLUE: Vec3 = Vec3::new(0.12, 0.36, 0.54);
const WOOD: Vec3 = Vec3::new(0.40, 0.23, 0.12);

// A terminal and six stands, with enough room in front of the planes to taxi out.
pub const PARKED_PLANES: [(Vec3, Vec3); 6] = [
    (Vec3::new(565.0, 0.0, -100.0), Vec3::X),
    (Vec3::new(565.0, 0.0, -60.0), Vec3::X),
    (Vec3::new(565.0, 0.0, -20.0), Vec3::X),
    (Vec3::new(565.0, 0.0, 20.0), Vec3::X),
    (Vec3::new(565.0, 0.0, 60.0), Vec3::X),
    (Vec3::new(565.0, 0.0, 100.0), Vec3::X),
];

pub struct RegionsPlugin;

impl Plugin for RegionsPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, setup_landscape.after(crate::city::setup_city))
            .add_systems(Update, animate_bikes.before(crate::simulate))
            .add_systems(Update, replenish_boats.before(animate_boats))
            .add_systems(Update, animate_wakes.after(crate::simulate))
            .add_systems(Update, debug_regions.after(crate::update_camera))
            .add_systems(
                Update,
                (animate_boats, animate_lifts)
                    .after(crate::traffic::drive_cars)
                    .before(crate::simulate),
            );
    }
}

pub fn in_city(p: Vec2) -> bool {
    p.abs().max_element() <= CITY_MARGIN
}

pub fn in_canal(p: Vec2) -> bool {
    (p.x - RIVER_X).abs() < RIVER_HALF
}

pub fn water_at(p: Vec3) -> bool {
    if in_city(p.xz()) {
        return in_canal(p.xz()) && (!at_bridge(p.z) || p.y < -0.65);
    }
    terrain_height(p.xz()) < WATER
}

pub fn at_bridge(z: f32) -> bool {
    let edge = crate::BLOCKS as f32 * crate::BLOCK_SIZE * 0.5;
    let line = ((z + edge) / crate::BLOCK_SIZE).round() * crate::BLOCK_SIZE - edge;
    (z - line).abs() <= crate::STREET * 0.5
}

fn coast(z: f32, x: f32) -> f32 {
    z - (540.0 + 13.0 * (x * 0.012).sin())
}

fn lake_distance(p: Vec2) -> f32 {
    let local = (p - LAKE) / LAKE_RADII;
    let a = local.y.atan2(local.x);
    let shore = 1.0 + 0.055 * (3.0 * a + 0.6).sin() + 0.035 * (5.0 * a).cos();
    local.length() / shore
}

fn mountain_height(p: Vec2) -> f32 {
    if p.x > -230.0 || p.y > -340.0 {
        return 0.0;
    }
    let mut height: f32 = 0.0;
    for (x, z, rx, rz, h) in [
        (-730.0, -690.0, 285.0, 305.0, 310.0),
        (-490.0, -710.0, 245.0, 305.0, 255.0),
        (-955.0, -870.0, 245.0, 285.0, 275.0),
        (-570.0, -970.0, 275.0, 240.0, 355.0),
        (-320.0, -910.0, 125.0, 230.0, 210.0),
    ] {
        let d = ((p - Vec2::new(x, z)) / Vec2::new(rx, rz)).length();
        let ridge = 1.0
            + 0.11 * (p.x * 0.071 + p.y * 0.042).sin()
            + 0.07 * (p.x * 0.12 - p.y * 0.065).cos();
        height = height.max((1.0 - d).max(0.0).powf(1.15) * h * ridge);
    }
    height * ((-p.x - 230.0) / 65.0).clamp(0.0, 1.0) * ((-p.y - 340.0) / 65.0).clamp(0.0, 1.0)
}

fn track_radius(a: f32) -> f32 {
    1.0 + 0.12 * (3.0 * a + 0.5).sin() + 0.07 * (5.0 * a).cos()
}

fn track_coordinates(p: Vec2) -> (f32, f32) {
    let local = (p - TRACK) / TRACK_RADII;
    let angle = local.y.atan2(local.x);
    ((local.length() - track_radius(angle)).abs() * 126.0, angle)
}

fn track_point(angle: f32) -> Vec2 {
    TRACK + Vec2::from_angle(angle) * TRACK_RADII * track_radius(angle)
}

fn track_height(p: Vec2) -> f32 {
    if (p - TRACK).abs().max_element() > 215.0 {
        return 0.0;
    }
    let (distance, a) = track_coordinates(p);
    let mut height: f32 = 0.0;
    for (at, h, length) in [
        (0.2, 5.5, 0.16),
        (1.55, 7.5, 0.19),
        (3.0, 4.5, 0.15),
        (4.6, 6.5, 0.20),
        (5.1, 3.2, 0.12),
    ] {
        let d = (a - at).sin().atan2((a - at).cos());
        let ramp = if d < 0.0 {
            1.0 + d / length
        } else {
            1.0 - d / (length * 0.68)
        };
        height = height.max(ramp.max(0.0) * h);
    }
    height * (1.0 - (distance - 6.0).max(0.0) / 11.0).clamp(0.0, 1.0)
}

/// Sampled height field outside the city. The river broadens into a lake and sea.
fn height_sample(p: Vec2) -> f32 {
    let d = lake_distance(p);
    let mut height = mountain_height(p).max(track_height(p));
    if d < 1.15 {
        height = height.min(((d - 0.96) * 44.0).clamp(BED, 0.0));
    }
    let distance = (p.x - RIVER_X).abs();
    if p.y > LAKE.y && p.y < 570.0 && distance < RIVER_HALF {
        let river = ((distance - RIVER_HALF) * 1.4).clamp(BED, 0.0);
        height = height.min(river);
    }
    height + (-coast(p.y, p.x) * 0.24).clamp(-14.0, 0.0)
}

/// Match the two planar triangles in each terrain cell, including their diagonal.
pub fn terrain_height(p: Vec2) -> f32 {
    if in_city(p) {
        return if in_canal(p) && !at_bridge(p.y) {
            BED
        } else {
            0.0
        };
    }
    if p.abs().max_element() >= EXTENT as f32 {
        return if p.y > 540.0 { -14.0 } else { 0.0 };
    }
    let lo = (p / STEP).floor() * STEP;
    let f = (p - lo) / STEP;
    let a = height_sample(lo);
    let d = height_sample(lo + Vec2::splat(STEP));
    if f.x >= f.y {
        let b = height_sample(lo + Vec2::X * STEP);
        a + (b - a) * f.x + (d - b) * f.y
    } else {
        let c = height_sample(lo + Vec2::Y * STEP);
        a + (d - c) * f.x + (c - a) * f.y
    }
}

/// Ray intersections with the outdoor ground, so hills can stop rockets and be hooked.
pub fn raycast_terrain(origin: Vec3, dir: Vec3, reach: f32) -> Option<f32> {
    if in_city(origin.xz()) && in_city((origin + dir * reach).xz()) {
        return None;
    }
    let above = |t: f32| {
        let p = origin + dir * t;
        in_city(p.xz()) || p.y > terrain_height(p.xz())
    };
    let count = (reach / 3.0).ceil().max(1.0) as usize;
    let mut previous = 0.0;
    for i in 1..=count {
        let t = reach * i as f32 / count as f32;
        if !above(t) {
            let (mut lo, mut hi) = (previous, t);
            for _ in 0..8 {
                let mid = (lo + hi) * 0.5;
                if above(mid) {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            return Some(hi);
        }
        previous = t;
    }
    None
}

fn snowy(p: Vec2) -> bool {
    p.x < -245.0 && p.y < -345.0 && mountain_height(p) > 2.0
}

fn forest(p: Vec2) -> bool {
    p.x > -210.0 && p.x < 355.0 && p.y < -345.0 && p.y > -925.0
}

fn runway(p: Vec2) -> bool {
    [720.0, 900.0]
        .into_iter()
        .any(|x| (p.x - x).abs() <= 19.0 && p.y.abs() <= 260.0)
}

fn apron(p: Vec2) -> bool {
    p.x >= 430.0 && p.x <= 995.0 && p.y.abs() < 150.0
        || p.y.abs() <= 260.0 && [770.0, 950.0].into_iter().any(|x| (p.x - x).abs() <= 9.0)
        || p.x >= 700.0 && p.x <= 970.0 && (p.y.abs() - 243.0).abs() <= 12.0
}

fn beach(p: Vec2) -> bool {
    coast(p.y, p.x) > -112.0
}

fn land_color(p: Vec2, height: f32) -> Vec3 {
    if height < WATER {
        return Vec3::new(0.18, 0.32, 0.31);
    }
    if runway(p) || apron(p) {
        return if runway(p) { ASPHALT } else { CONCRETE };
    }
    if snowy(p) {
        let rock = Vec3::new(0.40, 0.43, 0.47);
        let streak = (p.x * 0.06 + p.y * 0.045).sin() * (p.x * 0.029 - p.y * 0.079).cos();
        return rock.lerp(
            SNOW,
            ((height - 25.0) / 85.0 + 0.60 + streak * 0.24).clamp(0.0, 1.0),
        );
    }
    if beach(p) || height < -0.2 || (lake_distance(p) - 1.0).abs() < 0.05 {
        return SAND;
    }
    if (p - TRACK).length() < 220.0 && track_coordinates(p).0 < 5.0 {
        return DIRT;
    }
    if forest(p) {
        return Vec3::new(0.12, 0.24, 0.08);
    }
    // The city streets continue as access roads to the new regions.
    if (p.y.abs() < 7.0 && p.x.abs() < 700.0)
        || ((p.x + 184.0).abs() < 6.0 && p.y > 325.0 && p.y < 465.0)
        || ((p.x + 184.0).abs() < 6.0 && p.y < -325.0 && p.y > -405.0)
    {
        return ASPHALT;
    }
    GRASS
}

pub fn map_color(p: Vec2) -> [u8; 4] {
    let h = terrain_height(p);
    if h < WATER || in_city(p) && in_canal(p) && !at_bridge(p.y) {
        return [43, 125, 172, 255];
    }
    if in_city(p) && in_canal(p) && at_bridge(p.y) {
        return [89, 94, 100, 255];
    }
    let c = if (p - TRACK).length() < 220.0 && track_coordinates(p).0 < 12.0 {
        DIRT
    } else {
        land_color(p, h)
    };
    [
        (c.x * 255.0) as u8,
        (c.y * 255.0) as u8,
        (c.z * 255.0) as u8,
        255,
    ]
}

fn spawn_mesh(
    commands: &mut Commands,
    meshes: &mut Assets<Mesh>,
    mats: &CityMaterials,
    mesh: CityMesh,
) {
    if !mesh.is_empty() {
        commands.spawn((
            Mesh3d(meshes.add(mesh.into_mesh())),
            MeshMaterial3d(mats.plain()),
            Transform::default(),
        ));
    }
}

fn triangle(mesh: &mut CityMesh, a: Vec3, b: Vec3, c: Vec3, color: Vec3) {
    let n = (b - a).cross(c - a).normalize_or(Vec3::Y);
    mesh.triangle([a, b, c], n, [color * face_shade(n); 3]);
}

fn build_terrain(commands: &mut Commands, meshes: &mut Assets<Mesh>, mats: &CityMaterials) {
    // Chunked meshes let the renderer cull parts of the expanded map behind the camera.
    for z0 in (-EXTENT..EXTENT).step_by(CHUNK as usize) {
        for x0 in (-EXTENT..EXTENT).step_by(CHUNK as usize) {
            let mut m = CityMesh::default();
            for z in (z0..z0 + CHUNK).step_by(STEP as usize) {
                // Merge consecutive level tiles of the same material into a single quad.
                // Only hills, shores and jumps need the full-resolution triangles.
                let mut run: Option<(f32, f32, f32, Vec3)> = None;
                let flush = |m: &mut CityMesh, run: &mut Option<(f32, f32, f32, Vec3)>| {
                    if let Some((x_start, x_end, height, color)) = run.take() {
                        m.flat(x_start, z as f32, x_end, z as f32 + STEP, height, color);
                    }
                };
                for x in (x0..x0 + CHUNK).step_by(STEP as usize) {
                    let lo = Vec2::new(x as f32, z as f32);
                    let centre = lo + Vec2::splat(STEP * 0.5);
                    if in_city(centre) {
                        flush(&mut m, &mut run);
                        continue;
                    }
                    let point = |p: Vec2| Vec3::new(p.x, height_sample(p), p.y);
                    let (a, b, c, d) = (
                        point(lo),
                        point(lo + Vec2::X * STEP),
                        point(lo + Vec2::Y * STEP),
                        point(lo + Vec2::splat(STEP)),
                    );
                    let color = land_color(centre, (a.y + b.y + c.y + d.y) * 0.25);
                    if a.y == b.y && a.y == c.y && a.y == d.y {
                        if let Some((_, x_end, height, run_color)) = &mut run {
                            if *height == a.y && *run_color == color {
                                *x_end = lo.x + STEP;
                                continue;
                            }
                        }
                        flush(&mut m, &mut run);
                        run = Some((lo.x, lo.x + STEP, a.y, color));
                    } else {
                        flush(&mut m, &mut run);
                        triangle(&mut m, a, d, b, color);
                        triangle(&mut m, a, c, d, color);
                    }
                }
                flush(&mut m, &mut run);
            }
            spawn_mesh(commands, meshes, mats, m);
        }
    }
    // Extend the landscape to the fog beyond the detailed map.
    let mut backdrop = CityMesh::default();
    let e = EXTENT as f32;
    for (x0, z0, x1, z1) in [
        (-2200.0, -2200.0, 2200.0, -e),
        (-2200.0, -e, -e, 540.0),
        (e, -e, 2200.0, 540.0),
    ] {
        backdrop.flat(x0, z0, x1, z1, 0.0, GRASS);
    }
    spawn_mesh(commands, meshes, mats, backdrop);
}

fn solid(mesh: &mut CityMesh, city: &mut City, min: Vec3, max: Vec3, color: Vec3) {
    mesh.cuboid(min, max, color);
    city.add_landmark_box(min, max);
}

fn build_canal(m: &mut CityMesh, city: &mut City) {
    let (left, right) = (RIVER_X - RIVER_HALF, RIVER_X + RIVER_HALF);
    m.flat(
        left,
        -CITY_MARGIN,
        right,
        CITY_MARGIN,
        BED,
        Vec3::new(0.20, 0.28, 0.28),
    );
    // Retaining walls and continuous railings along each embankment, interrupted at roads.
    for side in [-1.0, 1.0] {
        let x = RIVER_X + side * RIVER_HALF;
        let n = Vec3::X * -side;
        let (start, t) = if side < 0.0 {
            (CITY_MARGIN, Vec3::NEG_Z)
        } else {
            (-CITY_MARGIN, Vec3::Z)
        };
        m.wall(
            Vec3::new(x, 0.0, start),
            t,
            n,
            CITY_MARGIN * 2.0,
            BED,
            0.0,
            CONCRETE,
            |_| [0.0; 2],
        );
        for i in 0..crate::BLOCKS {
            let z0 = streets::street_line(i) + 8.5;
            let z1 = streets::street_line(i + 1) - 8.5;
            let min = Vec3::new(x - 0.13, 0.15, z0);
            let max = Vec3::new(x + 0.13, 1.15, z1);
            city.add_landmark_box(min, max);
            m.cuboid(min.with_y(1.0), max, Vec3::splat(0.35));
            for k in 0..=7 {
                let z = z0 + (z1 - z0) * k as f32 / 7.0;
                m.cuboid(
                    Vec3::new(x - 0.10, 0.15, z - 0.10),
                    Vec3::new(x + 0.10, 1.0, z + 0.10),
                    CONCRETE,
                );
            }
        }
    }
    for i in 0..=crate::BLOCKS {
        let z = streets::street_line(i);
        // Deck is above the water; a small vessel can pass underneath it.
        m.ledge(
            Vec3::new(left, -0.65, z - 8.0),
            Vec3::new(right, -0.015, z + 8.0),
            CONCRETE,
        );
        city.add_landmark_box(
            Vec3::new(left, -0.65, z - 8.0),
            Vec3::new(right, 0.0, z + 8.0),
        );
        for side in [-1.0, 1.0] {
            let edge = z + 7.8 * side;
            solid(
                m,
                city,
                Vec3::new(left, 0.0, edge - 0.16),
                Vec3::new(right, 0.8, edge + 0.16),
                CONCRETE,
            );
        }
    }
}

fn build_airport(m: &mut CityMesh, city: &mut City) {
    m.flat(425.0, -150.0, 995.0, 150.0, 0.025, CONCRETE);
    for x in [720.0, 900.0] {
        m.flat(x - 19.0, -260.0, x + 19.0, 260.0, 0.04, ASPHALT);
        for side in [-1.0, 1.0] {
            let edge = x + 17.0 * side;
            m.flat(edge - 0.2, -257.0, edge + 0.2, 257.0, 0.05, WHITE);
            for z in (-250..=250).step_by(20) {
                let p = Vec3::new(x + 20.0 * side, 0.0, z as f32);
                m.cuboid(
                    p - Vec3::new(0.3, 0.0, 0.3),
                    p + Vec3::new(0.3, 0.33, 0.3),
                    Vec3::new(0.35, 0.74, 1.0),
                );
            }
        }
        for z in (-216..=216).step_by(24) {
            m.flat(
                x - 0.35,
                z as f32 - 7.0,
                x + 0.35,
                z as f32 + 7.0,
                0.05,
                WHITE,
            );
        }
        for side in [-1.0, 1.0] {
            for off in [-12.0, -8.0, -4.0, 4.0, 8.0, 12.0] {
                m.flat(
                    x + off - 0.8,
                    side * 248.0,
                    x + off + 0.8,
                    side * 232.0,
                    0.05,
                    WHITE,
                );
            }
            m.flat(
                x,
                side * 243.0 - 8.0,
                x + 50.0,
                side * 243.0 + 8.0,
                0.03,
                CONCRETE,
            );
        }
        m.flat(x + 42.0, -245.0, x + 58.0, 245.0, 0.035, CONCRETE);
        m.flat(
            x + 49.8,
            -243.0,
            x + 50.2,
            243.0,
            0.06,
            Vec3::new(0.95, 0.68, 0.08),
        );
    }
    // Glass terminal, overhanging roof, doors, jet bridges and an air traffic tower.
    solid(
        m,
        city,
        Vec3::new(450.0, 0.0, -132.0),
        Vec3::new(532.0, 10.0, 132.0),
        BLUE,
    );
    solid(
        m,
        city,
        Vec3::new(446.0, 10.0, -136.0),
        Vec3::new(536.0, 12.0, 136.0),
        WHITE,
    );
    for z in (-128..=128).step_by(8) {
        for x in [449.8, 532.2] {
            m.cuboid(
                Vec3::new(x - 0.25, 0.0, z as f32 - 0.3),
                Vec3::new(x + 0.25, 10.0, z as f32 + 0.3),
                CONCRETE,
            );
        }
    }
    for &(at, _) in &PARKED_PLANES {
        let z = at.z;
        solid(
            m,
            city,
            Vec3::new(532.0, 2.0, z - 2.0),
            Vec3::new(552.0, 5.5, z + 2.0),
            Vec3::splat(0.54),
        );
        m.cuboid(
            Vec3::new(550.0, 0.0, z - 1.0),
            Vec3::new(552.0, 2.0, z + 1.0),
            CONCRETE,
        );
        m.flat(553.0, z - 10.0, 595.0, z - 9.5, 0.06, WHITE);
        m.flat(553.0, z + 9.5, 595.0, z + 10.0, 0.06, WHITE);
        m.flat(
            565.0,
            z - 0.18,
            700.0,
            z + 0.18,
            0.06,
            Vec3::new(0.95, 0.72, 0.08),
        );
    }
    solid(
        m,
        city,
        Vec3::new(470.0, 0.0, -175.0),
        Vec3::new(480.0, 28.0, -165.0),
        CONCRETE,
    );
    solid(
        m,
        city,
        Vec3::new(466.0, 28.0, -179.0),
        Vec3::new(484.0, 35.0, -161.0),
        BLUE,
    );
    solid(
        m,
        city,
        Vec3::new(465.0, 35.0, -180.0),
        Vec3::new(485.0, 37.0, -160.0),
        WHITE,
    );
    m.cuboid(
        Vec3::new(474.7, 37.0, -170.3),
        Vec3::new(475.3, 44.0, -169.7),
        Vec3::new(0.75, 0.12, 0.09),
    );
    // Service parking and a road from downtown to the terminal entrance.
    m.flat(330.0, -7.0, 450.0, 7.0, 0.035, ASPHALT);
    m.flat(365.0, -102.0, 441.0, -15.0, 0.035, ASPHALT);
    for z in (-99..=-20).step_by(7) {
        for x in [372.0, 405.0] {
            m.flat(x, z as f32, x + 14.0, z as f32 + 0.2, 0.05, WHITE);
        }
    }
}

fn pine(m: &mut CityMesh, at: Vec3, h: f32, radius: f32, snow: bool, rng: &mut StdRng) {
    m.cuboid(
        at - Vec3::new(0.3, 0.0, 0.3),
        at + Vec3::new(0.3, h * 0.8, 0.3),
        WOOD,
    );
    let green = Vec3::new(0.06, 0.22, 0.095) * rng.random_range(0.8..1.24);
    let turn = rng.random_range(0.0..TAU);
    for layer in 0..3 {
        let r = radius * (1.0 - layer as f32 * 0.23);
        let base = at + Vec3::Y * h * (0.17 + layer as f32 * 0.23);
        let top = base + Vec3::Y * h * 0.55;
        for side in 0..7 {
            let point = |i: i32| {
                let a = turn + TAU * i as f32 / 7.0;
                base + Vec3::new(a.cos() * r, 0.0, a.sin() * r)
            };
            let (a, b) = (point(side), point(side + 1));
            if snow {
                let (c, d) = (a.lerp(top, 0.42), b.lerp(top, 0.42));
                triangle(m, a, c, b, green);
                triangle(m, b, c, d, green);
                triangle(m, c, top, d, SNOW);
            } else {
                triangle(m, a, top, b, green);
            }
        }
    }
}

fn build_woodlands(
    commands: &mut Commands,
    meshes: &mut Assets<Mesh>,
    mats: &CityMaterials,
    city: &mut City,
) {
    let mut rng = StdRng::seed_from_u64(1103);
    for (min, max, step, snow) in [
        (
            Vec2::new(-205.0, -930.0),
            Vec2::new(350.0, -345.0),
            14,
            false,
        ),
        (
            Vec2::new(-1050.0, -1030.0),
            Vec2::new(-245.0, -350.0),
            23,
            true,
        ),
    ] {
        // Separate small batches of trees keep the distant forest inexpensive to draw.
        for z in (min.y as i32..max.y as i32).step_by(140) {
            for x in (min.x as i32..max.x as i32).step_by(140) {
                let mut m = CityMesh::default();
                for tz in (z..(z + 140).min(max.y as i32)).step_by(step) {
                    for tx in (x..(x + 140).min(max.x as i32)).step_by(step) {
                        let p = Vec2::new(
                            tx as f32 + rng.random_range(0.0..step as f32 * 0.7),
                            tz as f32 + rng.random_range(0.0..step as f32 * 0.7),
                        );
                        let h = terrain_height(p);
                        if snow {
                            // The main ski run and high ridges are clear of trees.
                            let run_x = -510.0 + (p.y + 400.0) * 0.28;
                            if !(8.0..170.0).contains(&h) || (p.x - run_x).abs() < 45.0 {
                                continue;
                            }
                        } else if lake_distance(p) < 1.07
                            || in_canal(p)
                            || h < -0.1
                            || p.distance(Vec2::new(115.0, -435.0)) < 22.0
                        {
                            continue;
                        }
                        let height = rng.random_range(7.0..17.0);
                        let at = Vec3::new(p.x, h, p.y);
                        pine(
                            &mut m,
                            at,
                            height,
                            height * rng.random_range(0.22..0.31),
                            snow,
                            &mut rng,
                        );
                        city.add_landmark_box(
                            at - Vec3::new(0.34, 0.0, 0.34),
                            at + Vec3::new(0.34, height * 0.7, 0.34),
                        );
                    }
                }
                spawn_mesh(commands, meshes, mats, m);
            }
        }
    }
}

const LIFT_BASE: Vec2 = Vec2::new(-510.0, -400.0);
const LIFT_TOP: Vec2 = Vec2::new(-600.0, -735.0);

fn lift_point(t: f32) -> Vec3 {
    let p = LIFT_BASE.lerp(LIFT_TOP, t);
    let clearance = 5.4 + (t.min(1.0 - t) * 12.0).clamp(0.0, 1.0) * 7.6;
    Vec3::new(p.x, terrain_height(p) + clearance, p.y)
}

fn chalet(m: &mut CityMesh, city: &mut City, p: Vec2, w: f32, d: f32) {
    let ground = terrain_height(p);
    let min = Vec3::new(p.x - w * 0.5, ground - 2.0, p.y - d * 0.5);
    let max = Vec3::new(p.x + w * 0.5, ground + 5.0, p.y + d * 0.5);
    solid(m, city, min, max, WOOD);
    for x in [-1.0, 1.0] {
        let edge = p.x + x * w * 0.61;
        let a = Vec3::new(edge, max.y, min.z - 1.5);
        let b = Vec3::new(edge, max.y, max.z + 1.5);
        let c = Vec3::new(p.x, max.y + 4.5, min.z - 1.5);
        let d = Vec3::new(p.x, max.y + 4.5, max.z + 1.5);
        if x > 0.0 {
            triangle(m, a, c, d, SNOW);
            triangle(m, a, d, b, SNOW);
        } else {
            triangle(m, a, d, c, SNOW);
            triangle(m, a, b, d, SNOW);
        }
    }
    triangle(
        m,
        Vec3::new(min.x, max.y, min.z),
        Vec3::new(p.x, max.y + 4.5, min.z),
        Vec3::new(max.x, max.y, min.z),
        WOOD,
    );
    triangle(
        m,
        Vec3::new(max.x, max.y, max.z),
        Vec3::new(p.x, max.y + 4.5, max.z),
        Vec3::new(min.x, max.y, max.z),
        WOOD,
    );
    for x in [-0.32, 0.0, 0.32] {
        let mid = p.x + x * w;
        m.cuboid(
            Vec3::new(mid - 1.6, ground + 1.5, max.z),
            Vec3::new(mid + 1.6, ground + 3.5, max.z + 0.12),
            BLUE,
        );
    }
}

fn line_box(m: &mut CityMesh, a: Vec3, b: Vec3, width: f32, color: Vec3) {
    let side = (b - a).cross(Vec3::Y).normalize_or(Vec3::X) * width * 0.5;
    let up = (b - a).cross(side).normalize_or(Vec3::Y) * width * 0.5;
    for (lo, hi) in [
        (side + up, -side + up),
        (-side + up, -side - up),
        (-side - up, side - up),
        (side - up, side + up),
    ] {
        triangle(m, a + lo, b + lo, b + hi, color);
        triangle(m, a + lo, b + hi, a + hi, color);
    }
}

fn build_ski_resort(m: &mut CityMesh, city: &mut City) {
    chalet(m, city, Vec2::new(-465.0, -378.0), 38.0, 22.0);
    chalet(m, city, Vec2::new(-540.0, -375.0), 18.0, 15.0);
    chalet(m, city, Vec2::new(-615.0, -742.0), 14.0, 12.0);
    for i in 0..=12 {
        let top = lift_point(i as f32 / 12.0);
        let base = top.with_y(terrain_height(top.xz()));
        solid(
            m,
            city,
            base - Vec3::new(0.65, 0.0, 0.65),
            top + Vec3::new(0.65, 0.0, 0.65),
            CONCRETE,
        );
        m.cuboid(
            top - Vec3::new(5.0, 0.5, 0.6),
            top + Vec3::new(5.0, 0.5, 0.6),
            Vec3::splat(0.25),
        );
        if i < 12 {
            let next = lift_point((i + 1) as f32 / 12.0);
            for side in [-1.0, 1.0] {
                let off = Vec3::X * side * 4.0;
                line_box(m, top + off, next + off, 0.16, Vec3::splat(0.19));
            }
        }
    }
    // Paired brightly coloured ski markers down the open slope.
    for i in 0..=30 {
        let t = i as f32 / 30.0;
        let p = LIFT_BASE.lerp(LIFT_TOP, t);
        for side in [-1.0, 1.0] {
            let x = p.x + 24.0 + 15.0 * side;
            let y = terrain_height(Vec2::new(x, p.y));
            m.cuboid(
                Vec3::new(x - 0.12, y, p.y - 0.12),
                Vec3::new(x + 0.12, y + 2.3, p.y + 0.12),
                if side < 0.0 {
                    BLUE
                } else {
                    Vec3::new(0.85, 0.15, 0.12)
                },
            );
        }
    }
}

fn build_track(m: &mut CityMesh, city: &mut City) {
    // A narrow, finely tessellated dirt surface follows the collidable terrain, with
    // worn racing lines and clean edges independent of the underlying terrain grid.
    let point = |angle: f32, offset: f32| {
        let center = track_point(angle);
        let normal = (track_point(angle + 0.01) - center).normalize().perp();
        let p = center + normal * offset;
        Vec3::new(p.x, terrain_height(p) + 0.14, p.y)
    };
    for i in 0..600 {
        let a = TAU * i as f32 / 600.0;
        let b = TAU * (i + 1) as f32 / 600.0;
        for lane in 0..12 {
            let lo = -12.0 + 2.0 * lane as f32;
            let hi = lo + 2.0;
            let color = DIRT
                * if lane == 3 || lane == 8 {
                    0.81
                } else if lane == 0 || lane == 11 {
                    1.12
                } else {
                    1.0
                };
            let (p, q, r, s) = (point(a, lo), point(a, hi), point(b, hi), point(b, lo));
            triangle(m, p, q, r, color);
            triangle(m, p, r, s, color);
        }
    }
    // Track edge markers follow the same path that defines its sculpted jumps.
    for i in 0..96 {
        let a = TAU * i as f32 / 96.0;
        let p = track_point(a);
        let tangent = (track_point(a + 0.01) - p).normalize();
        let side = tangent.perp();
        for sign in [-1.0, 1.0] {
            let p = p + side * sign * 14.0;
            let at = Vec3::new(p.x, terrain_height(p), p.y);
            m.cuboid(
                at - Vec3::new(0.25, 0.0, 0.25),
                at + Vec3::new(0.25, 1.1, 0.25),
                if i % 2 == 0 {
                    WHITE
                } else {
                    Vec3::new(0.88, 0.32, 0.05)
                },
            );
        }
    }
    let start = track_point(TAU * 0.19);
    let y = terrain_height(start);
    for side in [-1.0, 1.0] {
        let x = start.x + side * 12.0;
        solid(
            m,
            city,
            Vec3::new(x - 0.5, y - 1.0, start.y - 0.5),
            Vec3::new(x + 0.5, y + 7.0, start.y + 0.5),
            WHITE,
        );
    }
    for i in 0..12 {
        for j in 0..2 {
            let p = Vec3::new(
                start.x - 12.0 + i as f32 * 2.0,
                y + 5.5 + j as f32,
                start.y - 0.5,
            );
            m.cuboid(
                p,
                p + Vec3::new(2.0, 1.0, 1.0),
                if (i + j) % 2 == 0 {
                    WHITE
                } else {
                    Vec3::splat(0.06)
                },
            );
        }
    }
    // Spectator bleachers and paddock.
    for i in 0..5 {
        solid(
            m,
            city,
            Vec3::new(-690.0, 0.0, 305.0 + 3.0 * i as f32),
            Vec3::new(-610.0, 1.0 + i as f32 * 0.75, 308.0 + 3.0 * i as f32),
            CONCRETE,
        );
    }
}

fn dock(m: &mut CityMesh, city: &mut City, x: f32, z0: f32, z1: f32) {
    let y = WATER + 2.0;
    solid(
        m,
        city,
        Vec3::new(x - 2.5, y - 0.35, z0),
        Vec3::new(x + 2.5, y, z1),
        WOOD,
    );
    for i in 0..=((z1 - z0) / 5.0) as i32 {
        let z = z0 + 5.0 * i as f32;
        m.flat(
            x - 2.5,
            z,
            x + 2.5,
            z + 0.12,
            y + 0.01,
            Vec3::new(0.22, 0.13, 0.06),
        );
        for side in [-1.0, 1.0] {
            let px = x + side * 2.1;
            m.cuboid(
                Vec3::new(px - 0.2, WATER - 4.0, z - 0.2),
                Vec3::new(px + 0.2, y + 0.5, z + 0.2),
                WOOD,
            );
        }
    }
}

fn build_beach(m: &mut CityMesh, city: &mut City) {
    for x in [-315.0, -250.0, -185.0, 250.0, 315.0, 380.0] {
        let z = 520.0;
        dock(m, city, x, z, 615.0);
    }
    dock(m, city, 20.0, -580.0, -485.0);
    for i in 0..24 {
        let x = -360.0 + i as f32 * 32.0;
        if (x - RIVER_X).abs() < 35.0 {
            continue;
        }
        let z = 490.0 + (i as f32 * 1.8).sin() * 12.0;
        let p = Vec3::new(x, terrain_height(Vec2::new(x, z)), z);
        m.cuboid(
            p - Vec3::new(0.12, 0.0, 0.12),
            p + Vec3::new(0.12, 3.7, 0.12),
            WOOD,
        );
        for side in 0..8 {
            let a = side as f32 * TAU / 8.0;
            let b = (side + 1) as f32 * TAU / 8.0;
            let edge = |angle: f32| p + Vec3::new(angle.cos() * 3.3, 2.8, angle.sin() * 3.3);
            let color = if side % 2 == 0 {
                WHITE
            } else {
                [
                    BLUE,
                    Vec3::new(0.86, 0.22, 0.12),
                    Vec3::new(0.94, 0.65, 0.13),
                ][i as usize % 3]
            };
            triangle(m, edge(a), p + Vec3::Y * 3.9, edge(b), color);
        }
        m.cuboid(
            p + Vec3::new(-1.2, 0.15, 1.5),
            p + Vec3::new(1.2, 0.55, 2.6),
            WHITE,
        );
    }
    // A row of low-poly palms behind the umbrellas gives the beach a distinct skyline.
    for i in 0..22 {
        let x = -430.0 + i as f32 * 41.0;
        if (x - RIVER_X).abs() < 30.0 {
            continue;
        }
        let z = 441.0 + (i as f32 * 2.1).sin() * 13.0;
        let base = Vec3::new(x, terrain_height(Vec2::new(x, z)), z);
        let top = base + Vec3::new(1.3 * (i as f32).sin(), 10.0 + 2.0 * (i as f32).cos(), 1.2);
        line_box(m, base, base.lerp(top, 0.5) - Vec3::X, 0.6, WOOD);
        line_box(m, base.lerp(top, 0.5) - Vec3::X, top, 0.45, WOOD);
        for j in 0..7 {
            let a = TAU * j as f32 / 7.0 + i as f32 * 0.6;
            let dir = Vec3::new(a.cos(), 0.0, a.sin());
            let side = Vec3::new(-dir.z, 0.0, dir.x) * 1.1;
            let mid = top + dir * 2.8 + Vec3::Y * 0.9;
            let tip = top + dir * 5.0 - Vec3::Y * 1.1;
            let green = Vec3::new(0.10, 0.34, 0.10);
            triangle(m, top, mid + side, mid, green);
            triangle(m, top, mid, mid - side, green * 0.82);
            triangle(m, mid, mid + side, tip, green);
            triangle(m, mid - side, mid, tip, green * 0.82);
        }
    }
    // Long white surf streaks close to the shore.
    for x in (-1100..1100).step_by(24) {
        if (x as f32 - RIVER_X).abs() < 30.0 {
            continue;
        }
        let z = 540.0 + 13.0 * (x as f32 * 0.012).sin() + 17.0;
        m.flat(
            x as f32,
            z,
            x as f32 + 18.0,
            z + 0.5,
            WATER + 0.025,
            Vec3::new(0.55, 0.78, 0.83),
        );
    }
}

// A closed circuit for airport traffic. Seconds are longer on the taxiway and at the
// beginning of the takeoff roll; the plane climbs out over the sea, comes around the
// east side and lines up for a long approach from the north.
const FLIGHT_POINTS: [(f32, Vec3); 19] = [
    (0.0, Vec3::new(0.0, 1.6, -233.0)),
    (6.0, Vec3::new(0.0, 1.6, -180.0)),
    (12.0, Vec3::new(0.0, 1.6, -55.0)),
    (16.0, Vec3::new(0.0, 8.0, 75.0)),
    (22.0, Vec3::new(0.0, 56.0, 295.0)),
    (29.0, Vec3::new(70.0, 132.0, 505.0)),
    (37.0, Vec3::new(145.0, 175.0, 345.0)),
    (50.0, Vec3::new(145.0, 160.0, -150.0)),
    (61.0, Vec3::new(85.0, 96.0, -530.0)),
    (68.0, Vec3::new(0.0, 60.0, -570.0)),
    (76.0, Vec3::new(0.0, 31.0, -390.0)),
    (84.0, Vec3::new(0.0, 1.6, -180.0)),
    (94.0, Vec3::new(0.0, 1.6, 80.0)),
    (104.0, Vec3::new(0.0, 1.6, 224.0)),
    (112.0, Vec3::new(50.0, 1.6, 243.0)),
    (130.0, Vec3::new(50.0, 1.6, 0.0)),
    (148.0, Vec3::new(50.0, 1.6, -224.0)),
    (156.0, Vec3::new(12.0, 1.6, -250.0)),
    (160.0, Vec3::new(0.0, 1.6, -233.0)),
];
pub const FLIGHT_DURATION: f32 = 160.0;

pub fn airport_position(lane: u16, time: f32) -> Vec3 {
    let time = time.rem_euclid(FLIGHT_DURATION);
    let i = FLIGHT_POINTS
        .partition_point(|&(t, _)| t <= time)
        .saturating_sub(1);
    let (t0, b) = FLIGHT_POINTS[i];
    let (t1, c) = FLIGHT_POINTS[i + 1];
    let a = FLIGHT_POINTS[if i == 0 {
        FLIGHT_POINTS.len() - 2
    } else {
        i - 1
    }]
    .1;
    let d = FLIGHT_POINTS[if i + 2 == FLIGHT_POINTS.len() {
        1
    } else {
        i + 2
    }]
    .1;
    let t = (time - t0) / (t1 - t0);
    let smooth = (2.0 * b
        + (c - a) * t
        + (2.0 * a - 5.0 * b + 4.0 * c - d) * t * t
        + (-a + 3.0 * b - 3.0 * c + d) * t * t * t)
        * 0.5;
    let x = if b.x == c.x {
        b.x
    } else {
        smooth.x.clamp(b.x.min(c.x), b.x.max(c.x))
    };
    let y = if b.y == c.y {
        b.y
    } else {
        smooth.y.clamp(b.y.min(c.y), b.y.max(c.y))
    };
    Vec3::new(
        x + if lane % 2 == 0 { 720.0 } else { 900.0 },
        y,
        smooth.z.clamp(b.z.min(c.z), b.z.max(c.z)),
    )
}

#[derive(Clone, Copy)]
enum BoatRoute {
    Lake { phase: f32, radius: f32 },
    River { phase: f32 },
    Sea { phase: f32, center: Vec2 },
    Docked(Vec2),
}

impl BoatRoute {
    fn point(&self, t: f32) -> Vec2 {
        match *self {
            Self::Lake { phase, radius } => {
                LAKE + Vec2::from_angle(t * 0.052 + phase) * LAKE_RADII * radius
            }
            Self::River { phase } => {
                // Long, narrow circuit with U-turns in open water at each end.
                let radius = 4.4;
                let straight = 1260.0;
                let turn = std::f32::consts::PI * radius;
                let f = (t * 5.0 + phase).rem_euclid(2.0 * (straight + turn));
                if f < straight {
                    Vec2::new(RIVER_X - radius, -610.0 + f)
                } else if f < straight + turn {
                    let a = std::f32::consts::PI - (f - straight) / radius;
                    Vec2::new(RIVER_X, 650.0) + Vec2::from_angle(a) * radius
                } else if f < 2.0 * straight + turn {
                    Vec2::new(RIVER_X + radius, 650.0 - (f - straight - turn))
                } else {
                    let a = -(f - 2.0 * straight - turn) / radius;
                    Vec2::new(RIVER_X, -610.0) + Vec2::from_angle(a) * radius
                }
            }
            Self::Sea { phase, center } => {
                center + Vec2::from_angle(t * 0.035 + phase) * Vec2::new(110.0, 65.0)
            }
            Self::Docked(p) => p,
        }
    }
}

fn boat_mesh(color: Vec3, cabin: bool) -> CityMesh {
    let mut m = CityMesh::default();
    // Tapered bow, broad stern, bottom and painted sides above the waterline.
    let hull = [
        Vec3::new(-1.35, 0.32, 3.4),
        Vec3::new(1.35, 0.32, 3.4),
        Vec3::new(1.5, 0.32, -1.5),
        Vec3::new(0.0, 0.42, -4.7),
        Vec3::new(-1.5, 0.32, -1.5),
    ];
    let center = Vec3::new(0.0, 0.32, 0.0);
    for i in 0..hull.len() {
        let a = hull[i];
        let b = hull[(i + 1) % hull.len()];
        let c = Vec3::new(a.x * 0.72, -0.65, a.z * 0.85);
        let d = Vec3::new(b.x * 0.72, -0.65, b.z * 0.85);
        triangle(&mut m, a, b, center, WHITE);
        triangle(&mut m, a, c, d, color);
        triangle(&mut m, a, d, b, color);
    }
    if cabin {
        m.cuboid(
            Vec3::new(-1.02, 0.32, -1.95),
            Vec3::new(1.02, 1.65, 0.55),
            WHITE,
        );
        m.cuboid(
            Vec3::new(-1.03, 0.9, -1.97),
            Vec3::new(1.03, 1.45, -1.72),
            BLUE,
        );
        m.cuboid(
            Vec3::new(-1.14, 1.65, -2.12),
            Vec3::new(1.14, 1.84, 0.7),
            color,
        );
    } else {
        m.cuboid(
            Vec3::new(-0.95, 0.32, -0.9),
            Vec3::new(0.95, 0.82, -0.3),
            BLUE,
        );
        m.cuboid(
            Vec3::new(-0.95, 0.32, 1.4),
            Vec3::new(0.95, 0.75, 1.9),
            color,
        );
    }
    m.cuboid(
        Vec3::new(-0.35, -0.15, 3.2),
        Vec3::new(0.35, 0.50, 3.9),
        Vec3::splat(0.15),
    );
    m
}

/// The same stable boat spots exist in every game, like the aircraft stands.
#[derive(Clone, Copy)]
struct BoatSpot {
    route: BoatRoute,
    paint: u8,
    model: u8,
}

#[derive(Component)]
pub(crate) struct Boat {
    pub id: u16,
    pub paint: u8,
    pub model: u8,
    pub vel: Vec3,
    route: BoatRoute,
}

#[derive(Component)]
struct BoatWake;

#[derive(Resource)]
pub(crate) struct BoatFleet {
    spots: Vec<BoatSpot>,
    hulls: [[Handle<Mesh>; 4]; 2],
    wake: Handle<Mesh>,
    material: Handle<StandardMaterial>,
    returning: Vec<f32>,
}

impl BoatFleet {
    pub fn taken(&mut self, id: u16) {
        if let Some(wait) = self.returning.get_mut(id as usize) {
            *wait = 60.0;
        }
    }

    pub fn visual(&self, commands: &mut Commands, parent: Entity, model: u8, paint: u8) {
        let mesh = self.hulls[model.min(1) as usize][paint as usize % 4].clone();
        commands.entity(parent).with_children(|b| {
            b.spawn((
                Mesh3d(mesh),
                MeshMaterial3d(self.material.clone()),
                Transform::default(),
            ));
            b.spawn((
                BoatWake,
                Mesh3d(self.wake.clone()),
                MeshMaterial3d(self.material.clone()),
                Transform::default(),
                Visibility::Hidden,
            ));
        });
    }

    fn spawn(&self, commands: &mut Commands, id: u16, time: f32) {
        let spot = self.spots[id as usize];
        let (tf, vel) = boat_pose(spot.route, time);
        let e = commands
            .spawn((
                Boat {
                    id,
                    paint: spot.paint,
                    model: spot.model,
                    vel,
                    route: spot.route,
                },
                tf,
                Visibility::default(),
                MapDot {
                    color: Color::srgb(0.36, 0.76, 0.98),
                    size: 4.0,
                },
            ))
            .id();
        self.visual(commands, e, spot.model, spot.paint);
    }
}

fn create_fleet(meshes: &mut Assets<Mesh>, mats: &CityMaterials, colors: [Vec3; 4]) -> BoatFleet {
    let mut spots = Vec::new();
    for i in 0..4 {
        spots.extend([
            BoatSpot {
                route: BoatRoute::Lake {
                    phase: i as f32 * TAU / 4.0,
                    radius: 0.54 + (i % 2) as f32 * 0.18,
                },
                paint: i,
                model: 1,
            },
            BoatSpot {
                route: BoatRoute::River {
                    phase: 160.0 + i as f32 * 600.0,
                },
                paint: i,
                model: 0,
            },
            BoatSpot {
                route: BoatRoute::Sea {
                    phase: i as f32 * 1.7,
                    center: Vec2::new(-380.0 + i as f32 * 250.0, 730.0),
                },
                paint: i,
                model: 1,
            },
        ]);
    }
    for (i, x) in [-315.0, -250.0, -185.0, 250.0, 315.0, 380.0]
        .into_iter()
        .enumerate()
    {
        spots.push(BoatSpot {
            route: BoatRoute::Docked(Vec2::new(x + 5.0, 600.0 - (i % 2) as f32 * 15.0)),
            paint: (i % 4) as u8,
            model: 1,
        });
    }
    let hulls = std::array::from_fn(|model| {
        colors.map(|color| meshes.add(boat_mesh(color, model == 1).into_mesh()))
    });
    let mut wake = CityMesh::default();
    for sign in [-1.0, 1.0] {
        let a = Vec3::new(sign * 0.5, 0.02, 3.6);
        let b = Vec3::new(sign * 2.0, 0.02, 12.5);
        let c = Vec3::new(sign * 0.7, 0.02, 9.5);
        let color = Vec3::new(0.64, 0.85, 0.88);
        if sign > 0.0 {
            triangle(&mut wake, a, c, b, color);
        } else {
            triangle(&mut wake, a, b, c, color);
        }
    }
    BoatFleet {
        returning: vec![0.0; spots.len()],
        spots,
        hulls,
        wake: meshes.add(wake.into_mesh()),
        material: mats.plain(),
    }
}

fn boat_pose(route: BoatRoute, time: f32) -> (Transform, Vec3) {
    let p = route.point(time);
    let dir = route.point(time + 0.1) - route.point(time - 0.1);
    let vel = Vec3::new(dir.x, 0.0, dir.y) / 0.2;
    (
        Transform::from_xyz(p.x, WATER, p.y).looking_to(vel.normalize_or(Vec3::NEG_Z), Vec3::Y),
        vel,
    )
}

/// Replace taken boats after a minute and remove the same slot when a peer steals one.
fn replenish_boats(
    mut commands: Commands,
    time: Res<Time>,
    shared: Res<Shared>,
    mut fleet: ResMut<BoatFleet>,
    mut gone: ResMut<crate::world::GoneIn>,
    boats: Query<(Entity, &Boat)>,
) {
    gone.0.retain(|&(what, id, _)| {
        if what != crate::world::GONE_BOAT {
            return true;
        }
        fleet.taken(id);
        for (e, b) in &boats {
            if b.id == id {
                commands.entity(e).despawn();
            }
        }
        false
    });
    for i in 0..fleet.spots.len() {
        let wait = &mut fleet.returning[i];
        if *wait > 0.0 {
            *wait = (*wait - time.delta_secs()).max(0.0);
            continue;
        }
        if !boats.iter().any(|(_, b)| b.id as usize == i) {
            fleet.spawn(&mut commands, i as u16, shared.world_age);
        }
    }
}

pub(crate) fn boat_colliders(
    entity: Entity,
    tf: &Transform,
    vel: Vec3,
    model: u8,
    boxes: &mut CarColliders,
) {
    boxes.0.push(CarBox {
        center: tf.transform_point(Vec3::new(0.0, 0.02, 0.0)),
        rot: tf.rotation,
        half: Vec3::new(1.28, 0.3, 3.0),
        vel,
        entity,
    });
    if model == 1 {
        boxes.0.push(CarBox {
            center: tf.transform_point(Vec3::new(0.0, 1.0, -0.7)),
            rot: tf.rotation,
            half: Vec3::new(1.02, 0.72, 1.25),
            vel,
            entity,
        });
    }
}

pub(crate) fn animate_boats(
    shared: Res<Shared>,
    mut boats: Query<(Entity, &mut Boat, &mut Transform)>,
    mut colliders: ResMut<CarColliders>,
) {
    for (entity, mut boat, mut tf) in &mut boats {
        let (pose, vel) = boat_pose(boat.route, shared.world_age);
        *tf = pose;
        boat.vel = vel;
        boat_colliders(entity, &tf, vel, boat.model, &mut colliders);
    }
}

fn animate_wakes(
    mut wakes: Query<(&ChildOf, &mut Visibility), With<BoatWake>>,
    boats: Query<&Boat>,
    driven: Query<&crate::vehicles::Driven>,
) {
    for (parent, mut visible) in &mut wakes {
        let speed = boats
            .get(parent.0)
            .map(|b| b.vel.length())
            .or_else(|_| driven.get(parent.0).map(|d| d.vel.length()))
            .unwrap_or(0.0);
        *visible = if speed > 1.5 {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        };
    }
}

/// Depth beneath the water, including the channel under the city's bridges.
pub(crate) fn water_depth(p: Vec2) -> f32 {
    if in_city(p) {
        if in_canal(p) { WATER - BED } else { 0.0 }
    } else {
        (WATER - terrain_height(p)).max(0.0)
    }
}

#[derive(Component)]
struct Bike {
    phase: f32,
    speed: f32,
    lane: f32,
}

fn bike_position(bike: &Bike, t: f32) -> Vec3 {
    let angle = t * bike.speed + bike.phase;
    let center = track_point(angle);
    let side = (track_point(angle + 0.01) - center).normalize().perp();
    let p = center + side * bike.lane;
    let mut air: f32 = 0.0;
    for (crest, height) in [(0.2, 2.0), (1.55, 3.0), (3.0, 1.5), (4.6, 2.6), (5.1, 1.1)] {
        let after = (angle - crest).rem_euclid(TAU);
        if after < 0.26 {
            air = air.max((after / 0.26 * std::f32::consts::PI).sin() * height);
        }
    }
    Vec3::new(p.x, terrain_height(p) + 0.6 + air, p.y)
}

fn animate_bikes(shared: Res<Shared>, mut bikes: Query<(&Bike, &mut Transform)>) {
    for (bike, mut tf) in &mut bikes {
        let t = shared.world_age;
        let p = bike_position(bike, t);
        let dir = bike_position(bike, t + 0.05) - bike_position(bike, t - 0.05);
        *tf = Transform::from_translation(p).looking_to(dir, Vec3::Y);
    }
}

fn bike_mesh(color: Vec3) -> CityMesh {
    let mut m = CityMesh::default();
    for z in [-1.0, 1.0] {
        for i in 0..12 {
            let a = TAU * i as f32 / 12.0;
            let b = TAU * (i + 1) as f32 / 12.0;
            let p = |r: f32, angle: f32, x: f32| Vec3::new(x, angle.cos() * r, z + angle.sin() * r);
            let tire = Vec3::splat(0.08);
            m.quad(
                [
                    p(0.58, a, -0.16),
                    p(0.58, b, -0.16),
                    p(0.58, b, 0.16),
                    p(0.58, a, 0.16),
                ],
                Vec3::new(0.0, a.cos(), a.sin()),
                [tire; 4],
            );
            triangle(
                &mut m,
                p(0.58, a, -0.16),
                p(0.0, a, -0.16),
                p(0.58, b, -0.16),
                tire,
            );
            triangle(
                &mut m,
                p(0.58, b, 0.16),
                p(0.0, a, 0.16),
                p(0.58, a, 0.16),
                tire,
            );
        }
    }
    m.cuboid(
        Vec3::new(-0.30, 0.35, -0.65),
        Vec3::new(0.30, 0.88, 0.8),
        color,
    );
    m.cuboid(
        Vec3::new(-0.24, 0.88, 0.05),
        Vec3::new(0.24, 1.0, 0.75),
        Vec3::splat(0.12),
    );
    line_box(
        &mut m,
        Vec3::new(0.0, 0.0, -1.0),
        Vec3::new(0.0, 1.25, -0.5),
        0.12,
        CONCRETE,
    );
    m.cuboid(
        Vec3::new(-0.5, 1.2, -0.55),
        Vec3::new(0.5, 1.32, -0.43),
        Vec3::splat(0.15),
    );
    // Helmet and rider crouched over the handlebars.
    m.cuboid(
        Vec3::new(-0.3, 1.0, -0.14),
        Vec3::new(0.3, 1.76, 0.31),
        color,
    );
    m.cuboid(
        Vec3::new(-0.29, 1.76, -0.4),
        Vec3::new(0.29, 2.26, 0.13),
        WHITE,
    );
    m.cuboid(
        Vec3::new(-0.26, 1.88, -0.43),
        Vec3::new(0.26, 2.12, -0.38),
        BLUE,
    );
    for sign in [-1.0, 1.0] {
        line_box(
            &mut m,
            Vec3::new(sign * 0.29, 1.64, -0.1),
            Vec3::new(sign * 0.43, 1.26, -0.5),
            0.19,
            color,
        );
        line_box(
            &mut m,
            Vec3::new(sign * 0.25, 1.1, 0.1),
            Vec3::new(sign * 0.36, 0.45, 0.5),
            0.27,
            Vec3::splat(0.15),
        );
    }
    m
}

#[derive(Component)]
struct Lift {
    phase: f32,
}

fn lift_transform(phase: f32, time: f32) -> Transform {
    const TURN: f32 = 0.04;
    let cycle = (time * 0.011 + phase).rem_euclid(2.0 + 2.0 * TURN);
    let (along, offset) = if cycle < 1.0 {
        (cycle, Vec2::new(-4.0, 0.0))
    } else if cycle < 1.0 + TURN {
        let a = std::f32::consts::PI + (cycle - 1.0) / TURN * std::f32::consts::PI;
        (1.0, Vec2::from_angle(a) * 4.0)
    } else if cycle < 2.0 + TURN {
        (2.0 + TURN - cycle, Vec2::new(4.0, 0.0))
    } else {
        let a = (cycle - 2.0 - TURN) / TURN * std::f32::consts::PI;
        (0.0, Vec2::from_angle(a) * 4.0)
    };
    let segment = along * 12.0;
    let i = segment.floor();
    let p = lift_point(i / 12.0).lerp(lift_point(((i + 1.0) / 12.0).min(1.0)), segment.fract());
    Transform::from_translation(p + Vec3::new(offset.x, 0.0, offset.y))
}

fn animate_lifts(
    shared: Res<Shared>,
    mut lifts: Query<(Entity, &Lift, &mut Transform)>,
    mut colliders: ResMut<CarColliders>,
) {
    for (entity, lift, mut tf) in &mut lifts {
        let t = shared.world_age;
        *tf = lift_transform(lift.phase, t);
        let vel = (lift_transform(lift.phase, t + 0.05).translation
            - lift_transform(lift.phase, t - 0.05).translation)
            / 0.1;
        colliders.0.push(CarBox {
            center: tf.transform_point(Vec3::new(0.0, -3.95, 0.0)),
            rot: tf.rotation,
            half: Vec3::new(1.5, 0.15, 0.65),
            vel,
            entity,
        });
    }
}

fn setup_landscape(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mats: Res<CityMaterials>,
    mut city: ResMut<City>,
) {
    build_terrain(&mut commands, &mut meshes, &mats);
    build_woodlands(&mut commands, &mut meshes, &mats, &mut city);
    for builder in [
        build_canal,
        build_airport,
        build_ski_resort,
        build_track,
        build_beach,
    ] {
        let mut m = CityMesh::default();
        builder(&mut m, &mut city);
        spawn_mesh(&mut commands, &mut meshes, &mats, m);
    }
    // Water sits below the landscape, so its shoreline follows the actual terrain.
    let mut water = CityMesh::default();
    water.flat(
        LAKE.x - LAKE_RADII.x,
        LAKE.y - LAKE_RADII.y,
        LAKE.x + LAKE_RADII.x,
        -465.0,
        WATER,
        Vec3::ONE,
    );
    water.flat(
        RIVER_X - RIVER_HALF,
        -465.0,
        RIVER_X + RIVER_HALF,
        530.0,
        WATER,
        Vec3::ONE,
    );
    water.flat(-2200.0, 530.0, 2200.0, 2200.0, WATER, Vec3::ONE);
    let material = materials.add(StandardMaterial {
        base_color: Color::srgb(0.12, 0.42, 0.59),
        metallic: 0.12,
        perceptual_roughness: 0.27,
        ..default()
    });
    commands.spawn((
        Mesh3d(meshes.add(water.into_mesh())),
        MeshMaterial3d(material),
        Transform::default(),
        NotShadowCaster,
    ));
    let mut ripples = CityMesh::default();
    let mut rng = StdRng::seed_from_u64(682);
    for i in 0..420 {
        let p = if i < 100 {
            LAKE + Vec2::from_angle(rng.random_range(0.0..TAU))
                * LAKE_RADII
                * rng.random_range(0.1..0.78)
        } else {
            Vec2::new(
                rng.random_range(-1100.0..1100.0),
                rng.random_range(580.0..1170.0),
            )
        };
        let width = rng.random_range(3.0..13.0);
        ripples.flat(
            p.x - width,
            p.y,
            p.x + width,
            p.y + 0.25,
            WATER + 0.02,
            Vec3::new(0.27, 0.50, 0.62),
        );
    }
    spawn_mesh(&mut commands, &mut meshes, &mats, ripples);
    let colors = [
        Vec3::new(0.84, 0.19, 0.10),
        BLUE,
        Vec3::new(0.85, 0.67, 0.16),
        Vec3::new(0.16, 0.65, 0.44),
    ];
    for i in 0..4 {
        let color = colors[i];
        let bike = Bike {
            phase: i as f32 * TAU / 4.0,
            speed: 0.13 + i as f32 * 0.006,
            lane: -3.0 + i as f32 * 2.0,
        };
        commands.spawn((
            Mesh3d(meshes.add(bike_mesh(color).into_mesh())),
            MeshMaterial3d(mats.plain()),
            Transform::from_translation(bike_position(&bike, 0.0)),
            bike,
        ));
    }
    let fleet = create_fleet(&mut meshes, &mats, colors);
    for id in 0..fleet.spots.len() {
        fleet.spawn(&mut commands, id as u16, 0.0);
    }
    commands.insert_resource(fleet);
    let mut chair = CityMesh::default();
    chair.cuboid(
        Vec3::new(-0.12, -3.8, -0.12),
        Vec3::new(0.12, 0.0, 0.12),
        CONCRETE,
    );
    chair.cuboid(
        Vec3::new(-1.5, -4.1, -0.6),
        Vec3::new(1.5, -3.8, 0.75),
        BLUE,
    );
    chair.cuboid(
        Vec3::new(-1.5, -3.8, 0.55),
        Vec3::new(1.5, -2.5, 0.75),
        BLUE,
    );
    let chair = meshes.add(chair.into_mesh());
    for i in 0..12 {
        let phase = i as f32 * 2.08 / 12.0;
        commands.spawn((
            Mesh3d(chair.clone()),
            MeshMaterial3d(mats.plain()),
            lift_transform(phase, 0.0),
            Lift { phase },
        ));
    }
}

/// GRAPPLE_AUTOPILOT_TEST=regions: capture each destination from the air to check the
/// terrain, scenery, moving traffic and minimap together through the normal renderer.
fn debug_regions(
    mut commands: Commands,
    time: Res<Time>,
    mut camera: Single<&mut Transform, With<Camera3d>>,
    mut taken: Local<usize>,
    mut exit: MessageWriter<AppExit>,
) {
    let Ok(dir) = std::env::var("GRAPPLE_AUTOPILOT") else {
        return;
    };
    if std::env::var("GRAPPLE_AUTOPILOT_TEST").as_deref() != Ok("regions") {
        return;
    }
    let views = [
        (
            "airport",
            Vec3::new(1000.0, 270.0, 265.0),
            Vec3::new(690.0, 0.0, 0.0),
        ),
        (
            "ski",
            Vec3::new(-340.0, 270.0, -380.0),
            Vec3::new(-680.0, 115.0, -720.0),
        ),
        (
            "forest",
            Vec3::new(200.0, 230.0, -390.0),
            Vec3::new(115.0, 0.0, -640.0),
        ),
        (
            "track",
            Vec3::new(-440.0, 180.0, 365.0),
            Vec3::new(-610.0, 0.0, 155.0),
        ),
        (
            "river",
            Vec3::new(190.0, 225.0, 275.0),
            Vec3::new(115.0, 0.0, -60.0),
        ),
        (
            "beach",
            Vec3::new(-40.0, 180.0, 805.0),
            Vec3::new(35.0, 0.0, 510.0),
        ),
    ];
    let elapsed = time.elapsed_secs();
    let i = ((elapsed - 3.0).max(0.0) / 3.0) as usize;
    if i >= views.len() {
        exit.write(AppExit::Success);
        return;
    }
    let (name, eye, target) = views[i];
    **camera = Transform::from_translation(eye).looking_at(target, Vec3::Y);
    if elapsed >= 4.5 + i as f32 * 3.0 && *taken == i {
        commands
            .spawn(bevy::render::view::screenshot::Screenshot::primary_window())
            .observe(bevy::render::view::screenshot::save_to_disk(format!(
                "{dir}/shot_{name}.png"
            )));
        *taken += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn river_connects_lake_city_and_sea() {
        for z in [-620.0, -430.0, -299.0, 23.0, 350.0, 620.0] {
            assert!(water_at(Vec3::new(RIVER_X, WATER, z)), "dry at {z}");
        }
        for i in 0..=crate::BLOCKS {
            let z = streets::street_line(i);
            assert_eq!(streets::surface_height(Vec3::new(RIVER_X, 1.0, z)), 0.0);
            assert!(water_at(Vec3::new(RIVER_X, WATER, z)));
        }
        assert!(!water_at(Vec3::new(RIVER_X + 25.0, 1.0, 20.0)));
    }

    #[test]
    fn mountains_and_track_have_physical_elevation() {
        assert!(terrain_height(Vec2::new(-730.0, -690.0)) > 200.0);
        assert!(terrain_height(track_point(1.55)) > 4.0);
        assert_eq!(terrain_height(Vec2::new(720.0, 200.0)), 0.0);
    }

    #[test]
    fn boats_stay_in_navigable_water() {
        for route in [
            BoatRoute::Lake {
                phase: 0.0,
                radius: 0.72,
            },
            BoatRoute::River { phase: 0.0 },
            BoatRoute::Sea {
                phase: 0.0,
                center: Vec2::new(330.0, 730.0),
            },
        ] {
            for t in 0..600 {
                let p = route.point(t as f32);
                assert!(water_at(Vec3::new(p.x, WATER, p.y)), "boat on land at {p}");
            }
        }
    }
}
