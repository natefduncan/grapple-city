//! Trees, bushes and grass in the parks.
//!
//! All low-poly and made here in code: a tree is a six-sided trunk under two or three
//! faceted blobs of leaves, a bush is one squashed blob, a grass tuft is a few thin
//! blades. Like the city, their light and shade are baked into vertex colours and they're
//! drawn with the city's plain material, so they switch between unlit and lit with it
//! (see shadows.rs). Each park's plants are merged into one mesh.
//!
//! Bushes and grass are just for looks. Trees can be destroyed: each is its own entity
//! (a stump, a trunk and two or three clumps of leaves), and an explosion nearby, a
//! rocket into its leaves, or you crashing through it fast knocks everything but the
//! stump off as debris. You can't stand on or hook them; at speed you smash through.
//!
//! Explosions are shared (net.rs), so every game loses the same trees to them, and a
//! blast that breaks a tree goes into the city's damage log so players who join later
//! lose those trees too (quietly: `Boom::live` is false). A tree you crash through is
//! shared as a `Gone` event, so only players already there see that one go.
//!
//! `TreeSpots` lists where the trees are, for anything that wants to find one (falling
//! leaves, in particles.rs; rockets, in weapons.rs).

use bevy::{asset::RenderAssetUsages, mesh::Indices, prelude::*, render::render_resource::PrimitiveTopology};
use rand::{rngs::StdRng, Rng, SeedableRng};

use crate::{
    city::{City, CityMaterials},
    debris::{self, DebrisAssets, MeshParts},
    net::{NetEvent, Outbox},
    sound::{self, Sfx},
    streets,
    weapons::Boom,
    world::{GoneIn, GONE_TREE},
    Player, PLAYER_RADIUS,
};

/// Park ground is raised this much.
const PARK_TOP: f32 = 0.2;
/// Keep this far from the edge of the lot.
const MARGIN: f32 = 2.0;
/// No trees this close to where you first spawn.
const SPAWN_CLEAR: f32 = 7.0;

/// Smash through a tree at least this fast (m/s) and it breaks.
const SMASH_SPEED: f32 = 12.0;
/// You keep this much of your speed going through one.
const SMASH_KEEP: f32 = 0.8;
/// How far beyond a blast's carving radius trees still break.
const BLAST_REACH: f32 = 1.5;
/// How hard a blast throws the pieces (m/s at the centre).
const BLAST_PUSH: f32 = 22.0;
/// Height of the stump left behind.
const STUMP: f32 = 0.45;

/// Where the trees are: (base of the trunk, height), by index. A broken tree's height
/// is 0.
#[derive(Resource, Default)]
pub struct TreeSpots(pub Vec<(Vec3, f32)>);

impl TreeSpots {
    /// Where a standing tree's leaves are: (centre, radius).
    fn canopy(base: Vec3, h: f32) -> (Vec3, f32) {
        (base + Vec3::Y * h * 0.7, h * 0.33)
    }

    /// The leaves of standing trees within `reach` of `p`: (centre, radius).
    pub fn canopies_near(&self, p: Vec3, reach: f32) -> impl Iterator<Item = (Vec3, f32)> + '_ {
        self.0
            .iter()
            .filter(|(_, h)| *h > 0.0)
            .map(|&(base, h)| Self::canopy(base, h))
            .filter(move |(c, r)| c.distance_squared(p) < (reach + r) * (reach + r))
    }

    /// How far `p` is from the standing tree `i` (its trunk or its leaves), if it's standing.
    fn distance(&self, i: usize, p: Vec3) -> Option<f32> {
        let (base, h) = *self.0.get(i)?;
        if h <= 0.0 {
            return None;
        }
        let along = (p.y - base.y).clamp(0.0, h * 0.6);
        let trunk = p.distance(base + Vec3::Y * along) - 0.3;
        let (c, r) = Self::canopy(base, h);
        Some(trunk.min(p.distance(c) - r).max(0.0))
    }
}

/// Each tree's entity, by index (as TreeSpots).
#[derive(Resource, Default)]
struct TreeEntities(Vec<Entity>);

/// The part of a tree that stays when it's broken.
#[derive(Component)]
struct Stump;

/// Green chips for when a tree goes.
#[derive(Resource)]
struct LeafMaterial(Handle<StandardMaterial>);

pub struct FoliagePlugin;

impl Plugin for FoliagePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<TreeSpots>()
            .init_resource::<TreeEntities>()
            .add_systems(Startup, plant.after(crate::city::setup_city))
            .add_systems(Update, (gone_trees, blast_trees, smash_trees).chain().after(crate::simulate))
            .add_systems(Update, debug_trees.before(crate::simulate));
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
    fn blob(&mut self, centre: Vec3, scale: Vec3, color: Vec3, rng: &mut (impl Rng + ?Sized)) {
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

/// One tree's pieces, each built round its own centre (relative to the base of the
/// trunk), so a piece spins about its middle when it's knocked off.
struct TreeParts {
    h: f32,
    stump: Builder,
    trunk: (Vec3, Builder),
    crowns: Vec<(Vec3, Builder)>,
}

fn tree(rng: &mut impl Rng) -> TreeParts {
    let h = rng.random_range(4.0..7.5);
    let bark = Vec3::new(0.32, 0.2, 0.1);
    let trunk_h = h * 0.55;
    let (r0, r1) = (0.28, 0.2);
    let r_cut = r0 + (r1 - r0) * STUMP / trunk_h;
    let mut stump = Builder::default();
    stump.prism(Vec3::ZERO, STUMP, r0, r_cut, 6, bark);
    // The pale cut top, only seen once the rest has gone.
    let wood = Vec3::new(0.78, 0.62, 0.40);
    let top = |i: u32| {
        let a = i as f32 / 6.0 * std::f32::consts::TAU;
        Vec3::new(a.cos() * r_cut, STUMP, a.sin() * r_cut)
    };
    for i in 0..6 {
        stump.tri(Vec3::Y * STUMP, top(i + 1), top(i), wood);
    }
    let rest = trunk_h - STUMP;
    let trunk_mid = Vec3::Y * (STUMP + rest * 0.5);
    let mut trunk = Builder::default();
    trunk.prism(Vec3::Y * STUMP - trunk_mid, rest, r_cut, r1, 6, bark);

    let leaves = [Vec3::new(0.16, 0.42, 0.12), Vec3::new(0.22, 0.48, 0.14), Vec3::new(0.12, 0.36, 0.14)][rng.random_range(0..3)];
    let r = h * 0.3;
    let mut crowns = Vec::new();
    let mut crown = |at: Vec3, scale: Vec3, rng: &mut dyn rand::RngCore| {
        let mut m = Builder::default();
        m.blob(Vec3::ZERO, scale, leaves, rng);
        crowns.push((at, m));
    };
    crown(Vec3::Y * h * 0.7, Vec3::new(r, r * 0.85, r), rng);
    for _ in 0..rng.random_range(1..3) {
        let off = Vec3::new(rng.random_range(-0.6..0.6), rng.random_range(-0.1..0.4), rng.random_range(-0.6..0.6)) * r;
        let s = r * rng.random_range(0.55..0.75);
        crown(Vec3::Y * h * 0.7 + off, Vec3::new(s, s * 0.85, s), rng);
    }
    TreeParts { h, stump, trunk: (trunk_mid, trunk), crowns }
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
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut spots: ResMut<TreeSpots>,
    mut entities: ResMut<TreeEntities>,
) {
    commands.insert_resource(LeafMaterial(materials.add(Color::srgb(0.2, 0.45, 0.14))));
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
            let parts = tree(&mut rng);
            trunks.push(at);
            spots.0.push((at, parts.h));
            let mut piece = |b: Builder| (Mesh3d(meshes.add(b.into_mesh())), MeshMaterial3d(mats.plain()));
            let e = commands
                .spawn((Transform::from_translation(at), Visibility::default()))
                .with_children(|c| {
                    c.spawn((piece(parts.stump), Transform::default(), Stump));
                    c.spawn((piece(parts.trunk.1), Transform::from_translation(parts.trunk.0)));
                    for (centre, crown) in parts.crowns {
                        c.spawn((piece(crown), Transform::from_translation(centre)));
                    }
                })
                .id();
            entities.0.push(e);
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

/// Everything needed to break a tree.
#[derive(bevy::ecs::system::SystemParam)]
struct Felling<'w, 's> {
    commands: Commands<'w, 's>,
    spots: ResMut<'w, TreeSpots>,
    entities: Res<'w, TreeEntities>,
    parts: MeshParts<'w, 's>,
    children: Query<'w, 's, &'static Children>,
    stumps: Query<'w, 's, (), With<Stump>>,
    debris: Res<'w, DebrisAssets>,
    leaf: Res<'w, LeafMaterial>,
}

impl Felling<'_, '_> {
    /// Breaks tree `i`, leaving the stump. With `vel`, the rest flies off at about that
    /// velocity; without, it quietly goes (old damage being caught up on).
    fn fell(&mut self, i: usize, vel: Option<Vec3>, rng: &mut impl Rng) {
        let Some(&(base, h)) = self.spots.0.get(i) else {
            return;
        };
        if h <= 0.0 {
            return;
        }
        self.spots.0[i].1 = 0.0;
        let tree = self.entities.0[i];
        let Ok(kids) = self.children.get(tree) else {
            return;
        };
        for &kid in kids {
            if self.stumps.contains(kid) {
                continue;
            }
            if let Some(v) = vel {
                debris::break_off(&mut self.commands, &self.parts, kid, v, 5.0, 0.5, rng);
            }
            self.commands.entity(kid).despawn();
        }
        if let Some(v) = vel {
            let (crown, r) = TreeSpots::canopy(base, h);
            debris::burst(&mut self.commands, &self.debris, Some(self.leaf.0.clone()), crown, v * 0.5, 30, r * 3.0, rng);
            sound::play(&mut self.commands, Sfx::Crash, Some(base + Vec3::Y * 1.5), 0.7);
        }
    }
}

/// Explosions break the trees near them.
fn blast_trees(mut booms: MessageReader<Boom>, mut city: ResMut<City>, mut felling: Felling) {
    let mut rng = rand::rng();
    for boom in booms.read() {
        let mut broke = false;
        for i in 0..felling.spots.0.len() {
            let Some(d) = felling.spots.distance(i, boom.at) else {
                continue;
            };
            let reach = boom.radius + BLAST_REACH;
            if d > reach {
                continue;
            }
            broke = true;
            let (base, h) = felling.spots.0[i];
            let (crown, _) = TreeSpots::canopy(base, h);
            let away = (crown - boom.at).normalize_or(Vec3::Y);
            let push = BLAST_PUSH * (1.0 - d / reach);
            let vel = boom.live.then_some(away * push + Vec3::Y * push * 0.4);
            felling.fell(i, vel, &mut rng);
        }
        // So players who join later lose these trees too, even if no building was hit.
        if broke && boom.live && !city.damage.contains(boom.at, boom.radius) {
            city.damage.record(boom.at, boom.radius);
        }
    }
}

/// Crashing through a tree fast enough breaks it, and costs a little speed.
fn smash_trees(mut felling: Felling, mut outbox: ResMut<Outbox>, mut player: Single<(&mut Player, &Transform)>) {
    let (ref mut p, tf) = *player;
    if p.vel.length() < SMASH_SPEED {
        return;
    }
    let mut rng = rand::rng();
    for i in 0..felling.spots.0.len() {
        if felling.spots.distance(i, tf.translation).is_some_and(|d| d < PLAYER_RADIUS) {
            let vel = p.vel * 0.6 + Vec3::Y * 3.0;
            felling.fell(i, Some(vel), &mut rng);
            outbox.0.push(NetEvent::Gone { what: GONE_TREE, id: i as u16, vel });
            p.vel *= SMASH_KEEP;
        }
    }
}

/// Trees other players crashed through.
fn gone_trees(mut gone: ResMut<GoneIn>, mut felling: Felling) {
    let mut rng = rand::rng();
    gone.0.retain(|&(what, id, vel)| {
        if what != GONE_TREE {
            return true;
        }
        felling.fell(id as usize, Some(vel), &mut rng);
        false
    });
}

/// With GRAPPLE_AUTOPILOT=<dir> GRAPPLE_AUTOPILOT_TEST=trees: blow up a tree near where
/// you start, then crash through another. Logs which trees are left and saves screenshots.
#[allow(clippy::too_many_arguments)]
fn debug_trees(
    mut commands: Commands,
    time: Res<Time>,
    spots: Res<TreeSpots>,
    mut blasts: ResMut<crate::weapons::Blasts>,
    mut rig: ResMut<crate::CamRig>,
    mut player: Single<(&mut Player, &mut Transform)>,
    mut chosen: Local<Vec<usize>>,
    mut stage: Local<u32>,
    mut exit: MessageWriter<AppExit>,
) {
    let Ok(dir) = std::env::var("GRAPPLE_AUTOPILOT") else {
        return;
    };
    if std::env::var("GRAPPLE_AUTOPILOT_TEST").as_deref() != Ok("trees") {
        return;
    }
    let shot = |commands: &mut Commands, name: &str| {
        commands
            .spawn(bevy::render::view::screenshot::Screenshot::primary_window())
            .observe(bevy::render::view::screenshot::save_to_disk(format!("{dir}/shot_{name}.png")));
    };
    let standing = |spots: &TreeSpots| spots.0.iter().filter(|s| s.1 > 0.0).count();
    let t = time.elapsed_secs();
    let (ref mut p, ref mut tf) = *player;
    match *stage {
        0 if t > 1.0 => {
            // The two trees nearest the start.
            let mut by_distance: Vec<usize> = (0..spots.0.len()).collect();
            by_distance.sort_by(|&a, &b| spots.0[a].0.distance(crate::SPAWN).total_cmp(&spots.0[b].0.distance(crate::SPAWN)));
            *chosen = by_distance.into_iter().take(2).collect(); // (the second is picked later)
            let (base, h) = spots.0[chosen[0]];
            info!("trees test: {} trees standing; blowing up the one at {base} ({h:.1} m)", standing(&spots));
            tf.translation = base + Vec3::new(0.0, 1.2, 14.0);
            p.vel = Vec3::ZERO;
            rig.yaw = 0.0;
            rig.pitch = 0.1;
            *stage = 1;
        }
        1 if t > 1.5 => {
            shot(&mut commands, "tree_before");
            *stage = 2;
        }
        2 if t > 2.0 => {
            blasts.0.push(spots.0[chosen[0]].0 + Vec3::new(2.0, 1.0, 0.0));
            *stage = 3;
        }
        3 if t > 2.25 => {
            shot(&mut commands, "tree_blast");
            *stage = 4;
        }
        4 if t > 4.0 => {
            shot(&mut commands, "tree_stump");
            info!("trees test: first tree {}; {} standing", if spots.0[chosen[0]].1 > 0.0 { "STILL STANDING" } else { "gone" }, standing(&spots));
            // Run straight at the nearest one still standing, fast.
            let first = spots.0[chosen[0]].0;
            chosen[1] = (0..spots.0.len())
                .filter(|&i| spots.0[i].1 > 0.0)
                .min_by(|&a, &b| spots.0[a].0.distance(first).total_cmp(&spots.0[b].0.distance(first)))
                .unwrap();
            let (base, h) = spots.0[chosen[1]];
            tf.translation = base + Vec3::new(-8.0, h * 0.6, 0.0);
            p.vel = Vec3::new(25.0, 0.0, 0.0);
            *stage = 5;
        }
        5 if t > 5.0 => {
            info!(
                "trees test: second tree {}; {} standing; done",
                if spots.0[chosen[1]].1 > 0.0 { "STILL STANDING" } else { "gone" },
                standing(&spots)
            );
            exit.write(AppExit::Success);
            *stage = 9;
        }
        _ => {}
    }
}
