//! Loose pieces: car parts, pedestrian bits and lost limbs.
//!
//! Anything that breaks apart is turned into debris: copies of its meshes that fly off,
//! bounce off buildings and the street, settle, and shrink away after a while. Pieces
//! only collide with the city, not with each other or with people.

use bevy::prelude::*;
use rand::Rng;

use crate::{streets::{ground_height, push_sphere_out_of_aabb}, City, GRAVITY};

/// How long a piece lies around before it shrinks away.
const LIFETIME: f32 = 30.0;
const SHRINK_TIME: f32 = 2.0;
/// The oldest pieces go first once there are more than this.
const MAX_PIECES: usize = 1500;
const BOUNCE: f32 = 0.3;

pub struct DebrisPlugin;

impl Plugin for DebrisPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Mayhem>()
            .add_systems(Startup, setup_debris)
            .add_systems(PostUpdate, update_debris.before(TransformSystems::Propagate));
    }
}

/// Running totals for the HUD.
#[derive(Resource, Default)]
pub struct Mayhem {
    pub splattered: u32,
    pub wrecked: u32,
    pub deaths: u32,
    pub birds: u32,
}

#[derive(Component)]
pub struct Debris {
    pub vel: Vec3,
    spin: Vec3,
    age: f32,
    radius: f32,
    resting: bool,
}

impl Debris {
    /// Gives a piece a push, waking it if it had settled.
    pub fn kick(&mut self, dv: Vec3) {
        self.vel += dv;
        self.resting = false;
    }
}

/// Shared meshes and materials for small chunks.
#[derive(Resource)]
pub struct DebrisAssets {
    chunk: Handle<Mesh>,
    gore: Handle<StandardMaterial>,
}

fn setup_debris(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    commands.insert_resource(DebrisAssets {
        chunk: meshes.add(Cuboid::from_length(0.16)),
        gore: materials.add(Color::srgb(0.55, 0.05, 0.05)),
    });
}

fn random_dir(rng: &mut impl Rng) -> Vec3 {
    Vec3::new(rng.random_range(-1.0..1.0), rng.random_range(-1.0..1.0), rng.random_range(-1.0..1.0))
        .normalize_or(Vec3::Y)
}

/// Spawns one loose piece.
pub fn spawn_piece(
    commands: &mut Commands,
    mesh: Handle<Mesh>,
    material: Handle<StandardMaterial>,
    transform: Transform,
    vel: Vec3,
    radius: f32,
    rng: &mut impl Rng,
) -> Entity {
    let spin = random_dir(rng) * rng.random_range(3.0..14.0);
    commands
        .spawn((
            Mesh3d(mesh),
            MeshMaterial3d(material),
            transform,
            Debris { vel, spin, age: 0.0, radius, resting: false },
        ))
        .id()
}

/// Everything needed to copy an entity's visible meshes into debris.
pub type MeshParts<'w, 's> = Query<
    'w,
    's,
    (
        &'static Mesh3d,
        &'static MeshMaterial3d<StandardMaterial>,
        &'static GlobalTransform,
        &'static InheritedVisibility,
        Has<bevy::mesh::skinning::SkinnedMesh>,
    ),
>;

/// Turns one visible mesh entity into a flying piece (the original is left alone; hide
/// or despawn it yourself). `vel` is the base velocity; `spread` adds a random kick.
pub fn break_off(
    commands: &mut Commands,
    parts: &MeshParts,
    entity: Entity,
    vel: Vec3,
    spread: f32,
    radius: f32,
    rng: &mut impl Rng,
) -> Option<Entity> {
    let (mesh, mat, global, visible, skinned) = parts.get(entity).ok()?;
    // A skinned mesh can't be drawn without its skeleton; callers make their own pieces.
    if !visible.get() || skinned {
        return None;
    }
    let v = vel + random_dir(rng) * rng.random_range(0.3..1.0) * spread;
    Some(spawn_piece(commands, mesh.0.clone(), mat.0.clone(), global.compute_transform(), v, radius, rng))
}

/// Breaks every visible mesh under `root` (and `root` itself) into pieces. Returns the
/// pieces spawned, in hierarchy order. Doesn't despawn `root`.
pub fn shatter(
    commands: &mut Commands,
    parts: &MeshParts,
    children: &Query<&Children>,
    root: Entity,
    vel: Vec3,
    spread: f32,
    radius: f32,
    rng: &mut impl Rng,
) -> Vec<Entity> {
    std::iter::once(root)
        .chain(children.iter_descendants(root))
        .filter_map(|e| break_off(commands, parts, e, vel, spread, radius, rng))
        .collect()
}

/// A spray of small chunks of `material` (or gore when `None`).
pub fn burst(
    commands: &mut Commands,
    assets: &DebrisAssets,
    material: Option<Handle<StandardMaterial>>,
    at: Vec3,
    vel: Vec3,
    count: usize,
    spread: f32,
    rng: &mut impl Rng,
) {
    let mat = material.unwrap_or_else(|| assets.gore.clone());
    for _ in 0..count {
        let v = vel + random_dir(rng) * rng.random_range(0.4..1.0) * spread;
        let tf = Transform::from_translation(at + random_dir(rng) * 0.3)
            .with_scale(Vec3::splat(rng.random_range(0.6..1.4)));
        spawn_piece(commands, assets.chunk.clone(), mat.clone(), tf, v, 0.08, rng);
    }
}

fn update_debris(
    mut commands: Commands,
    time: Res<Time>,
    city: Res<City>,
    mut pieces: Query<(Entity, &mut Debris, &mut Transform)>,
) {
    let dt = time.delta_secs().min(0.05);
    for (e, mut d, mut tf) in &mut pieces {
        d.age += dt;
        if d.age > LIFETIME {
            commands.entity(e).despawn();
            continue;
        }
        let left = LIFETIME - d.age;
        if left < SHRINK_TIME {
            tf.scale = tf.scale.min(Vec3::splat(left / SHRINK_TIME));
        }
        if d.resting {
            continue;
        }

        d.vel.y -= GRAVITY * dt;
        let mut pos = tf.translation + d.vel * dt;
        for &(min, max) in city.boxes_near(pos) {
            if let Some((p, n)) = push_sphere_out_of_aabb(pos, d.radius, min, max) {
                pos = p;
                let into = d.vel.dot(n);
                if into < 0.0 {
                    d.vel -= n * into * (1.0 + BOUNCE);
                    d.vel *= 0.8;
                }
            }
        }
        let floor = ground_height(pos) + d.radius;
        let mut on_ground = false;
        if pos.y <= floor {
            pos.y = floor;
            on_ground = true;
            d.vel.y = if d.vel.y < -3.0 { -d.vel.y * BOUNCE } else { 0.0 };
            let friction = (1.0 - 5.0 * dt).max(0.0);
            d.vel.x *= friction;
            d.vel.z *= friction;
            d.spin *= friction;
        }
        tf.translation = pos;
        tf.rotation = (Quat::from_scaled_axis(d.spin * dt) * tf.rotation).normalize();
        if on_ground && d.vel.length_squared() < 0.05 {
            d.resting = true;
        }
    }

    // Keep the piece count bounded.
    let count = pieces.iter().count();
    if count > MAX_PIECES {
        let mut by_age: Vec<(f32, Entity)> = pieces.iter().map(|(e, d, _)| (d.age, e)).collect();
        by_age.sort_by(|a, b| b.0.total_cmp(&a.0));
        for (_, e) in by_age.into_iter().take(count - MAX_PIECES) {
            commands.entity(e).try_despawn();
        }
    }
}
