//! Trees, bushes and grass in the parks.
//!
//! All low-poly and made here in code: a tree is a six-sided trunk under two or three
//! faceted blobs of leaves, a bush is one squashed blob, a grass tuft is a few thin
//! blades. Like the city, their light and shade are baked into vertex colours and they're
//! drawn with the city's plain material, so they switch between unlit and lit with it
//! (see shadows.rs). Each park's plants are merged into one mesh.
//!
//! Plants are just for looks: you can't hit or hook them. `TREE_SPOTS` lists where the
//! trees are, for anything that wants to find one (falling leaves, in particles.rs).

use bevy::{asset::RenderAssetUsages, mesh::Indices, prelude::*, render::render_resource::PrimitiveTopology};
use rand::{rngs::StdRng, Rng, SeedableRng};

use crate::{
    city::{City, CityMaterials},
    streets,
};

/// Park ground is raised this much.
const PARK_TOP: f32 = 0.2;
/// Keep this far from the edge of the lot.
const MARGIN: f32 = 2.0;
/// No trees this close to where you first spawn.
const SPAWN_CLEAR: f32 = 7.0;

/// Where the trees are: (base of the trunk, height).
#[derive(Resource, Default)]
pub struct TreeSpots(pub Vec<(Vec3, f32)>);

pub struct FoliagePlugin;

impl Plugin for FoliagePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<TreeSpots>().add_systems(Startup, plant.after(crate::city::setup_city));
    }
}

#[derive(Default)]
struct Builder {
    pos: Vec<[f32; 3]>,
    nor: Vec<[f32; 3]>,
    col: Vec<[f32; 4]>,
}

impl Builder {
    /// One flat-shaded triangle, its colour shaded by which way it faces.
    fn tri(&mut self, a: Vec3, b: Vec3, c: Vec3, color: Vec3) {
        let n = (b - a).cross(c - a).normalize_or(Vec3::Y);
        let shade = 0.62 + 0.30 * n.y.max(0.0) + 0.10 * n.x - 0.12 * (-n.y).max(0.0);
        let col = (color * shade).extend(1.0).to_array();
        for p in [a, b, c] {
            self.pos.push(p.to_array());
            self.nor.push(n.to_array());
            self.col.push(col);
        }
    }

    fn quad(&mut self, a: Vec3, b: Vec3, c: Vec3, d: Vec3, color: Vec3) {
        self.tri(a, b, c, color);
        self.tri(a, c, d, color);
    }

    /// A prism with `sides` sides, from `base` up `h`, radius `r0` at the bottom and `r1`
    /// at the top.
    fn prism(&mut self, base: Vec3, h: f32, r0: f32, r1: f32, sides: u32, color: Vec3) {
        let ring = |r: f32, y: f32, i: u32| {
            let a = i as f32 / sides as f32 * std::f32::consts::TAU;
            base + Vec3::new(a.cos() * r, y, a.sin() * r)
        };
        for i in 0..sides {
            let (a0, a1) = (ring(r0, 0.0, i), ring(r0, 0.0, i + 1));
            let (b0, b1) = (ring(r1, h, i), ring(r1, h, i + 1));
            self.quad(a0, b0, b1, a1, color);
        }
    }

    /// A faceted blob: a once-subdivided icosahedron, squashed by `scale`, its corners
    /// jittered a little so no two look alike.
    fn blob(&mut self, centre: Vec3, scale: Vec3, color: Vec3, rng: &mut impl Rng) {
        let t = (1.0 + 5f32.sqrt()) / 2.0;
        let mut v: Vec<Vec3> = [
            (-1.0, t, 0.0), (1.0, t, 0.0), (-1.0, -t, 0.0), (1.0, -t, 0.0),
            (0.0, -1.0, t), (0.0, 1.0, t), (0.0, -1.0, -t), (0.0, 1.0, -t),
            (t, 0.0, -1.0), (t, 0.0, 1.0), (-t, 0.0, -1.0), (-t, 0.0, 1.0),
        ]
        .iter()
        .map(|&(x, y, z)| Vec3::new(x, y, z).normalize())
        .collect();
        let faces: [[usize; 3]; 20] = [
            [0, 11, 5], [0, 5, 1], [0, 1, 7], [0, 7, 10], [0, 10, 11],
            [1, 5, 9], [5, 11, 4], [11, 10, 2], [10, 7, 6], [7, 1, 8],
            [3, 9, 4], [3, 4, 2], [3, 2, 6], [3, 6, 8], [3, 8, 9],
            [4, 9, 5], [2, 4, 11], [6, 2, 10], [8, 6, 7], [9, 8, 1],
        ];
        for p in &mut v {
            *p *= 1.0 + rng.random_range(-0.12..0.12);
        }
        let tint = color * rng.random_range(0.88..1.1);
        for f in faces {
            let [a, b, c] = f.map(|i| centre + v[i] * scale);
            self.tri(a, b, c, tint);
        }
    }

    fn into_mesh(self) -> Mesh {
        let n = self.pos.len() as u32;
        Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::default())
            .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, self.pos)
            .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, self.nor)
            .with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, self.col)
            .with_inserted_indices(Indices::U32((0..n).collect()))
    }
}

fn tree(m: &mut Builder, base: Vec3, rng: &mut impl Rng) -> f32 {
    let h = rng.random_range(4.0..7.5);
    let trunk = Vec3::new(0.32, 0.2, 0.1);
    m.prism(base, h * 0.55, 0.28, 0.2, 6, trunk);
    let leaves = [Vec3::new(0.16, 0.42, 0.12), Vec3::new(0.22, 0.48, 0.14), Vec3::new(0.12, 0.36, 0.14)][rng.random_range(0..3)];
    let r = h * 0.3;
    m.blob(base + Vec3::Y * h * 0.7, Vec3::new(r, r * 0.85, r), leaves, rng);
    for _ in 0..rng.random_range(1..3) {
        let off = Vec3::new(rng.random_range(-0.6..0.6), rng.random_range(-0.1..0.4), rng.random_range(-0.6..0.6)) * r;
        let s = r * rng.random_range(0.55..0.75);
        m.blob(base + Vec3::Y * h * 0.7 + off, Vec3::new(s, s * 0.85, s), leaves, rng);
    }
    h
}

fn bush(m: &mut Builder, base: Vec3, rng: &mut impl Rng) {
    let r = rng.random_range(0.6..1.2);
    let color = Vec3::new(0.14, 0.38, 0.12);
    m.blob(base + Vec3::Y * r * 0.45, Vec3::new(r, r * 0.65, r * rng.random_range(0.8..1.2)), color, rng);
}

fn grass(m: &mut Builder, base: Vec3, rng: &mut impl Rng) {
    let color = Vec3::new(0.25, 0.5, 0.18) * rng.random_range(0.85..1.15);
    for _ in 0..rng.random_range(3..6) {
        let a = rng.random_range(0.0..std::f32::consts::TAU);
        let side = Vec3::new(a.cos(), 0.0, a.sin()) * 0.06;
        let foot = base + Vec3::new(rng.random_range(-0.15..0.15), 0.0, rng.random_range(-0.15..0.15));
        let tip = foot + Vec3::new(rng.random_range(-0.15..0.15), rng.random_range(0.3..0.6), rng.random_range(-0.15..0.15));
        // Both sides, so it shows from anywhere.
        m.tri(foot - side, foot + side, tip, color);
        m.tri(foot + side, foot - side, tip, color);
    }
}

fn plant(
    mut commands: Commands,
    city: Res<City>,
    mats: Res<CityMaterials>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut spots: ResMut<TreeSpots>,
) {
    let mut rng = StdRng::seed_from_u64(77);
    for b in city.parks() {
        let lo = streets::lot_min(b) + Vec2::splat(MARGIN);
        let span = streets::LOT - 2.0 * MARGIN;
        let spot = |rng: &mut StdRng| Vec3::new(lo.x + rng.random_range(0.0..span), PARK_TOP, lo.y + rng.random_range(0.0..span));
        let mut m = Builder::default();
        let mut trunks: Vec<Vec3> = Vec::new();
        for _ in 0..rng.random_range(7..13) {
            let at = spot(&mut rng);
            if at.distance(crate::SPAWN) < SPAWN_CLEAR || trunks.iter().any(|t| t.distance(at) < 4.0) {
                continue;
            }
            let h = tree(&mut m, at, &mut rng);
            trunks.push(at);
            spots.0.push((at, h));
        }
        for _ in 0..rng.random_range(10..18) {
            let at = spot(&mut rng);
            if at.distance(crate::SPAWN) > SPAWN_CLEAR * 0.5 {
                bush(&mut m, at, &mut rng);
            }
        }
        for _ in 0..160 {
            grass(&mut m, spot(&mut rng), &mut rng);
        }
        commands.spawn((Mesh3d(meshes.add(m.into_mesh())), MeshMaterial3d(mats.plain()), Transform::default()));
    }
    info!("foliage: {} trees in {} parks", spots.0.len(), city.parks().len());
}
