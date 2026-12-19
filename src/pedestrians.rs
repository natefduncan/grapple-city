//! Pedestrians that walk the sidewalks and get knocked flying.
//!
//! Each pedestrian walks from sidewalk corner to sidewalk corner around a block, and
//! now and then crosses the street to the next block. Running into one (or a car, or
//! another flying pedestrian, hitting one) knocks them down: they tumble, lie there
//! for a few seconds, then get up and carry on.
//!
//! People are fragile, though: a very hard hit (or slamming into a wall or the street),
//! or being knocked down too many times, and they come apart. Someone new turns up
//! elsewhere in the city to take their place.
//!
//! The people are animals in shirts: mice, foxes and deer (assets/animals/*.glb, made in
//! art/animals.blend). Each model is rigid low-poly parts hung on bones, so it animates
//! like a skeleton but can still be smashed into debris. Each species has its own Walk,
//! and they all share a Flail (knocked flying) and Dazed (lying there seeing stars).
//!
//! In multiplayer, one game hosts the pedestrians (see world.rs): only it splatters people
//! and brings in new ones, and it streams everyone's state to the others, who keep
//! simulating their copies between updates (`mirror_peds`). Each person picks their
//! next corner from their own seeded generator, so every game's copy walks the same way.

use std::{collections::HashMap, time::Duration};

use bevy::{gltf::Gltf, prelude::*};
use rand::{rngs::StdRng, Rng, SeedableRng};

use crate::{
    debris::{self, DebrisAssets, Mayhem, MeshParts},
    density,
    net::{NetEvent, Outbox},
    sound::{self, Sfx},
    tow::Kind,
    wire::{Reader, Writer},
    world::{self, Mirror, Shared, Shattered},
    injury::{Impacts, Surface},
    voices::{Bark, Hitter},
    streets::{
        block_at, block_in_grid, corner_from_signs, corner_signs, ground_height,
        push_sphere_out_of_aabb, sidewalk_corner, SIDEWALK_HEIGHT,
    },
    traffic::CarColliders,
    net::RemotePlayer,
    City, Player, BLOCKS, GRAVITY, PLAYER_RADIUS,
};

/// Most that come or go in one frame when the density changes.
const KEEP_PER_FRAME: usize = 25;
/// Height of a pedestrian's centre above the ground while standing.
const STAND_HEIGHT: f32 = 0.95;
/// ... and while lying down.
const LIE_HEIGHT: f32 = 0.3;
const PED_RADIUS: f32 = 0.35;
/// Player speed needed to knock someone over; slower than this you just shove past.
const KNOCK_SPEED: f32 = 5.0;
const LIE_TIME: f32 = 3.5;
const GET_UP_TIME: f32 = 0.9;
const CROSS_CHANCE: f32 = 0.15; // per street, at each corner
/// A hit this hard breaks someone apart outright.
const SHATTER_SPEED: f32 = 30.0;
/// Hitting a wall or the street this hard while flying counts as another hit.
const SLAM_SPEED: f32 = 18.0;
/// This many hits and they come apart.
const MAX_HITS: u8 = 3;

pub struct PedestriansPlugin;

impl Plugin for PedestriansPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<KnockCount>()
            .add_systems(Startup, spawn_pedestrians)
            .add_systems(
                Update,
                (
                    walk,
                    collide,
                    tumble,
                    (shatter_pedestrians, keep_peds).chain().run_if(world::hosting),
                    build_graphs,
                    attach_anims,
                    animate,
                )
                    .chain()
                    .after(crate::simulate),
            )
            .add_systems(Update, mirror_peds.before(walk).after(crate::simulate))
            .add_observer(tint_shirts);
    }
}

/// How many people have been knocked over, for the HUD.
#[derive(Resource, Default)]
pub struct KnockCount(pub u32);

#[derive(Component)]
pub struct Pedestrian {
    /// Shared by every game's copy of this person (see world.rs).
    id: u16,
    /// How many corners they've chosen so far (seeds the next choice).
    legs: u32,
    /// Shirt (index into PedAssets::shirts), species (into SPECIES) and size (0..=255,
    /// from smallest to largest for the species).
    look: [u8; 3],
    pub state: PedState,
    vel: Vec3,
    block: IVec2,
    corner: u8,
    counter_clockwise: bool,
    /// Sideways position on the sidewalk, so people don't walk in single file.
    offset: f32,
    speed: f32,
    hits: u8,
    /// Set when they're about to come apart: the velocity to send the pieces off with.
    doomed: Option<Vec3>,
}

/// (model file, how often it turns up, how much it's scaled up or down at random)
const SPECIES: [(&str, f32, f32); 3] = [
    ("animals/mouse.glb", 0.35, 0.12),
    ("animals/fox.glb", 0.35, 0.08),
    ("animals/deer.glb", 0.30, 0.06),
];
/// Clip names in each model, in AnimalModel::nodes order.
const CLIPS: [&str; 3] = ["Walk", "Flail", "Dazed"];
const WALK: usize = 0;
const FLAIL: usize = 1;
const DAZED: usize = 2;
/// Walking speed that plays the walk cycle at its authored pace.
const WALK_PACE: f32 = 1.4;
const FADE: Duration = Duration::from_millis(150);

/// One species: its model, and once that's loaded, its animation graph.
struct AnimalModel {
    gltf: Handle<Gltf>,
    scene: Handle<WorldAsset>,
    graph: Option<Handle<AnimationGraph>>,
    nodes: Vec<AnimationNodeIndex>,
}

#[derive(Resource)]
pub(crate) struct PedAssets {
    animals: Vec<AnimalModel>,
    shirts: Vec<Handle<StandardMaterial>>,
}

/// An animal that isn't a pedestrian (an office worker: see interiors.rs). Whoever owns
/// it picks the clip, and how fast it plays; `animate` does the rest.
#[derive(Component)]
pub(crate) struct Critter {
    look: [u8; 3],
    pub clip: usize,
    pub speed: f32,
}

/// Clips a `Critter` can play.
pub(crate) const CLIP_WALK: usize = WALK;
pub(crate) const CLIP_FLAIL: usize = FLAIL;
pub(crate) const CLIP_DAZED: usize = DAZED;
/// How high a standing animal's origin is above its feet.
pub(crate) const CRITTER_STAND: f32 = STAND_HEIGHT;

/// Spawns an animal with a random species, size and shirt at `tf` (its origin
/// CRITTER_STAND above its feet, facing -Z), as a `Critter`, with `extra` on it.
pub(crate) fn spawn_critter(commands: &mut Commands, assets: &PedAssets, rng: &mut impl Rng, tf: Transform, extra: impl Bundle) -> Entity {
    let look = [rng.random_range(0..assets.shirts.len()) as u8, pick_species(rng) as u8, rng.random()];
    let e = commands.spawn((tf, Visibility::default(), Critter { look, clip: WALK, speed: 0.0 }, extra)).id();
    dress(commands, assets, e, look);
    e
}

/// Hangs the animal model `look` describes under `e`.
fn dress(commands: &mut Commands, assets: &PedAssets, e: Entity, look: [u8; 3]) {
    let species = look[1] as usize % SPECIES.len();
    let shirt = assets.shirts[look[0] as usize % assets.shirts.len()].clone();
    let scale = 1.0 + SPECIES[species].2 * (look[2] as f32 / 127.5 - 1.0);
    let scene = assets.animals[species].scene.clone();
    commands.entity(e).with_children(|c| {
        c.spawn((
            WorldAssetRoot(scene),
            // Feet on the ground; the model faces +Z, the animal faces -Z.
            Transform {
                translation: Vec3::Y * -STAND_HEIGHT,
                rotation: Quat::from_rotation_y(std::f32::consts::PI),
                scale: Vec3::splat(scale),
            },
            Shirt(shirt),
        ));
    });
}

/// On an animal model's root: the shirt colour to dress it in once it has spawned.
#[derive(Component)]
struct Shirt(Handle<StandardMaterial>);

/// On each pedestrian's AnimationPlayer: whose it is and which clip it's playing.
#[derive(Component)]
pub(crate) struct PedAnim {
    ped: Entity,
    playing: Option<usize>,
}

pub enum PedState {
    Walking,
    Knocked {
        timer: f32,
        spin_axis: Vec3,
        landed: bool,
    },
    GettingUp {
        t: f32,
        from_rot: Quat,
        from_y: f32,
    },
}

impl Pedestrian {
    fn target(&self) -> Vec3 {
        let mut p = sidewalk_corner(self.block, self.corner, self.offset);
        p.y += STAND_HEIGHT - SIDEWALK_HEIGHT;
        p
    }

    /// Arrived at a corner: carry on round the block, or cross to a neighbouring one
    /// (the same choice in every game).
    fn choose_next(&mut self) {
        let rng = &mut world::decision_rng(2, self.id, self.legs);
        self.legs += 1;
        let s = corner_signs(self.corner);
        let roll: f32 = rng.random();
        let across_x = self.block + IVec2::new(s.x, 0);
        let across_z = self.block + IVec2::new(0, s.y);
        if roll < CROSS_CHANCE && block_in_grid(across_x) {
            self.block = across_x;
            self.corner = corner_from_signs(IVec2::new(-s.x, s.y));
            self.counter_clockwise = rng.random();
        } else if roll < CROSS_CHANCE * 2.0 && block_in_grid(across_z) {
            self.block = across_z;
            self.corner = corner_from_signs(IVec2::new(s.x, -s.y));
            self.counter_clockwise = rng.random();
        } else {
            self.corner = if self.counter_clockwise {
                (self.corner + 1) % 4
            } else {
                (self.corner + 3) % 4
            };
        }
    }

    /// After getting up, head for the nearest corner of the block we're on.
    fn rejoin(&mut self, pos: Vec3) {
        let b = block_at(pos).clamp(IVec2::ZERO, IVec2::splat(BLOCKS - 1));
        self.block = b;
        self.corner = (0..4u8)
            .min_by(|&a, &c| {
                let da = sidewalk_corner(b, a, 0.0).distance_squared(pos);
                let dc = sidewalk_corner(b, c, 0.0).distance_squared(pos);
                da.total_cmp(&dc)
            })
            .unwrap();
    }

    /// Counts a hit of the given speed, and dooms them if it was one too many.
    fn hurt(&mut self, impact: f32) {
        self.hits = self.hits.saturating_add(1);
        if self.doomed.is_none() && (impact >= SHATTER_SPEED || self.hits >= MAX_HITS) {
            self.doomed = Some(self.vel);
        }
    }

    /// Sends this pedestrian flying with velocity `vel` after a hit of speed `impact`.
    /// Returns true if they were standing (i.e. this is a new knockdown).
    pub(crate) fn knock(&mut self, vel: Vec3, impact: f32) -> bool {
        let was_up = !matches!(self.state, PedState::Knocked { .. });
        let flat = Vec3::new(vel.x, 0.0, vel.z).normalize_or(Vec3::X);
        self.vel = vel;
        self.state = PedState::Knocked {
            timer: 0.0,
            // Topple forwards along the direction of the hit.
            spin_axis: flat.cross(Vec3::NEG_Y).normalize_or(Vec3::Z),
            landed: false,
        };
        self.hurt(impact);
        was_up
    }

    /// How fast they're moving (about zero while walking or getting up).
    pub(crate) fn velocity(&self) -> Vec3 {
        match self.state {
            PedState::Knocked { .. } => self.vel,
            _ => Vec3::ZERO,
        }
    }

    /// Pulled by a grappling hook (see tow.rs): changes their velocity by `dv`, taking
    /// them off their feet if need be. A tug isn't a hit; what they slam into is.
    pub(crate) fn tug(&mut self, dv: Vec3) {
        match &mut self.state {
            PedState::Knocked { timer, .. } => {
                self.vel += dv;
                if dv.length() > 0.3 {
                    *timer = 0.0; // can't get up while being dragged about
                }
            }
            _ => {
                let flat = Vec3::new(dv.x, 0.0, dv.z).normalize_or(Vec3::X);
                self.vel = dv;
                self.state = PedState::Knocked {
                    timer: 0.0,
                    spin_axis: flat.cross(Vec3::NEG_Y).normalize_or(Vec3::Z),
                    landed: false,
                };
            }
        }
    }
}

fn spawn_pedestrians(
    mut commands: Commands,
    mut shared: ResMut<Shared>,
    settings: Res<crate::settings::Settings>,
    assets_server: Res<AssetServer>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let mut rng = StdRng::seed_from_u64(7);
    let mut mats = |colors: &[Color]| -> Vec<Handle<StandardMaterial>> {
        colors
            .iter()
            .map(|&c| materials.add(StandardMaterial { base_color: c, perceptual_roughness: 0.9, ..default() }))
            .collect()
    };
    let assets = PedAssets {
        animals: SPECIES
            .iter()
            .map(|(file, ..)| AnimalModel {
                gltf: assets_server.load(*file),
                scene: assets_server.load(GltfAssetLabel::Scene(0).from_asset(*file)),
                graph: None,
                nodes: Vec::new(),
            })
            .collect(),
        shirts: mats(&[
            Color::srgb(0.20, 0.45, 0.80),
            Color::srgb(0.85, 0.85, 0.82),
            Color::srgb(0.15, 0.15, 0.18),
            Color::srgb(0.55, 0.20, 0.45),
            Color::srgb(0.20, 0.60, 0.40),
            Color::srgb(0.90, 0.55, 0.15),
            Color::srgb(0.70, 0.15, 0.15),
            Color::srgb(0.45, 0.40, 0.35),
            Color::srgb(0.95, 0.80, 0.20),
            Color::srgb(0.95, 0.55, 0.65),
        ]),
    };

    let count = density::count(density::PEDS, settings.density[density::PEDS]);
    for id in 0..count as u16 {
        let block = crowd_block(&mut rng);
        spawn_pedestrian(&mut commands, &assets, &mut rng, block, id);
    }
    shared.next_ped = count as u16;
    commands.insert_resource(assets);
}

/// A block to put someone on, crowding the middle of the city, where the player starts.
fn crowd_block(rng: &mut impl Rng) -> IVec2 {
    let centre = IVec2::splat(BLOCKS / 2);
    loop {
        let b = if rng.random_bool(0.75) {
            centre + IVec2::new(rng.random_range(-4..4), rng.random_range(-4..4))
        } else {
            IVec2::new(rng.random_range(0..BLOCKS), rng.random_range(0..BLOCKS))
        };
        if block_in_grid(b) {
            return b;
        }
    }
}

/// The host: brings people in or sends them away when the density changes (see
/// density.rs). Those leaving are the ones walking furthest from any player; followers
/// drop them when the host stops mentioning them.
fn keep_peds(
    mut commands: Commands,
    density: Res<density::Density>,
    mut shared: ResMut<Shared>,
    assets: Res<PedAssets>,
    peds: Query<(Entity, &Pedestrian, &Transform), Without<crate::chat::Chatting>>,
    chatting: Query<(), (With<Pedestrian>, With<crate::chat::Chatting>)>,
    player: Single<&Transform, (With<Player>, Without<Pedestrian>)>,
    remotes: Query<&Transform, (With<RemotePlayer>, Without<Pedestrian>, Without<Player>)>,
) {
    let want = density.count(density::PEDS);
    let have = peds.iter().count() + chatting.iter().count();
    if have < want {
        let mut rng = rand::rng();
        for _ in 0..(want - have).min(KEEP_PER_FRAME) {
            let id = shared.new_ped_id();
            let block = crowd_block(&mut rng);
            spawn_pedestrian(&mut commands, &assets, &mut rng, block, id);
        }
    } else if have > want {
        let players: Vec<Vec3> = std::iter::once(player.translation).chain(remotes.iter().map(|t| t.translation)).collect();
        let nearest = |p: Vec3| players.iter().map(|q| q.distance_squared(p)).fold(f32::MAX, f32::min);
        let mut walking: Vec<(f32, Entity)> = peds
            .iter()
            .filter(|(_, p, _)| matches!(p.state, PedState::Walking))
            .map(|(e, _, tf)| (nearest(tf.translation), e))
            .collect();
        walking.sort_by(|a, b| b.0.total_cmp(&a.0));
        for (_, e) in walking.into_iter().take((have - want).min(KEEP_PER_FRAME)) {
            commands.entity(e).despawn();
        }
    }
}

/// Spawns someone walking somewhere on the sidewalk around `block`.
fn spawn_pedestrian(commands: &mut Commands, assets: &PedAssets, rng: &mut impl Rng, block: IVec2, id: u16) {
    let ped = Pedestrian {
        id,
        legs: 0,
        look: [
            rng.random_range(0..assets.shirts.len()) as u8,
            pick_species(rng) as u8,
            rng.random(),
        ],
        state: PedState::Walking,
        vel: Vec3::ZERO,
        block,
        corner: rng.random_range(0..4),
        counter_clockwise: rng.random(),
        offset: rng.random_range(-0.6..0.6),
        speed: rng.random_range(1.1..1.8),
        hits: 0,
        doomed: None,
    };
    // Start somewhere along the edge leading to that corner.
    let from = {
        let prev = if ped.counter_clockwise {
            (ped.corner + 3) % 4
        } else {
            (ped.corner + 1) % 4
        };
        let mut p = sidewalk_corner(block, prev, ped.offset);
        p.y += STAND_HEIGHT - SIDEWALK_HEIGHT;
        p
    };
    let pos = from.lerp(ped.target(), rng.random_range(0.0..1.0));
    spawn_pedestrian_entity(commands, assets, ped, Transform::from_translation(pos));
}

/// Spawns `ped`, as `ped.look` says: species, size and shirt.
fn spawn_pedestrian_entity(commands: &mut Commands, assets: &PedAssets, ped: Pedestrian, tf: Transform) {
    let look = ped.look;
    let e = commands.spawn((tf, Visibility::default(), ped)).id();
    dress(commands, assets, e, look);
}

fn pick_species(rng: &mut impl Rng) -> usize {
    let total: f32 = SPECIES.iter().map(|s| s.1).sum();
    let mut roll = rng.random_range(0.0..total);
    for (i, s) in SPECIES.iter().enumerate() {
        if roll < s.1 {
            return i;
        }
        roll -= s.1;
    }
    SPECIES.len() - 1
}

/// Dress each animal in its shirt once its model has spawned.
fn tint_shirts(
    ready: On<bevy::world_serialization::WorldInstanceReady>,
    shirts: Query<&Shirt>,
    children: Query<&Children>,
    mut meshes: Query<(&mut MeshMaterial3d<StandardMaterial>, &bevy::gltf::GltfMaterialName)>,
) {
    let Ok(shirt) = shirts.get(ready.entity) else {
        return;
    };
    for e in children.iter_descendants(ready.entity) {
        if let Ok((mut mat, name)) = meshes.get_mut(e)
            && name.0 == "Shirt"
        {
            mat.0 = shirt.0.clone();
        }
    }
}

/// Once a species' model has loaded, build its animation graph.
fn build_graphs(mut assets: ResMut<PedAssets>, gltfs: Res<Assets<Gltf>>, mut graphs: ResMut<Assets<AnimationGraph>>) {
    for (i, animal) in assets.animals.iter_mut().enumerate() {
        if animal.graph.is_some() {
            continue;
        }
        let Some(gltf) = gltfs.get(&animal.gltf) else {
            continue;
        };
        let clips: Option<Vec<_>> = CLIPS.iter().map(|c| gltf.named_animations.get(*c).cloned()).collect();
        let Some(clips) = clips else {
            warn!("pedestrians: {} is missing some of {CLIPS:?}", SPECIES[i].0);
            animal.graph = Some(Handle::default());
            continue;
        };
        let (graph, nodes) = AnimationGraph::from_clips(clips);
        animal.graph = Some(graphs.add(graph));
        animal.nodes = nodes;
    }
}

/// Give each pedestrian's animation player its species' graph.
fn attach_anims(
    mut commands: Commands,
    assets: Res<PedAssets>,
    players: Query<Entity, (With<AnimationPlayer>, Without<PedAnim>, Without<crate::anim::PipAnimator>)>,
    parents: Query<&ChildOf>,
    peds: Query<&Pedestrian>,
    critters: Query<&Critter>,
) {
    for e in &players {
        let species = |a: Entity| {
            peds.get(a).map(|p| p.species()).or_else(|_| critters.get(a).map(|c| c.look[1] as usize % SPECIES.len())).ok()
        };
        let Some((owner, species)) = parents.iter_ancestors(e).find_map(|a| species(a).map(|s| (a, s))) else {
            continue;
        };
        let animal = &assets.animals[species];
        let Some(graph) = animal.graph.clone().filter(|_| !animal.nodes.is_empty()) else {
            continue;
        };
        commands.entity(e).insert((
            AnimationGraphHandle(graph),
            AnimationTransitions::new(),
            PedAnim { ped: owner, playing: None },
        ));
    }
}

/// Walk while walking (faster for brisk walkers), stand still while talking, flail while flying or skidding along,
/// lie there dazed, then walk it off.
fn animate(
    assets: Res<PedAssets>,
    peds: Query<(&Pedestrian, Has<crate::chat::Chatting>)>,
    critters: Query<&Critter>,
    mut players: Query<(&mut PedAnim, &mut AnimationPlayer, &mut AnimationTransitions)>,
) {
    for (mut anim, mut player, mut transitions) in &mut players {
        let Ok((ped, chatting)) = peds.get(anim.ped) else {
            // Someone else's animal: they choose.
            if let Ok(c) = critters.get(anim.ped) {
                let species = c.look[1] as usize % SPECIES.len();
                let Some(&node) = assets.animals[species].nodes.get(c.clip) else {
                    continue;
                };
                if anim.playing != Some(c.clip) {
                    transitions.play(&mut player, node, FADE).repeat();
                    anim.playing = Some(c.clip);
                }
                if let Some(active) = player.animation_mut(node) {
                    active.set_speed(c.speed);
                }
            }
            continue;
        };
        let (clip, speed) = match ped.state {
            // Stood still, talking: hold the walk mid-stride.
            PedState::Walking if chatting => (WALK, 0.0),
            PedState::Walking => (WALK, ped.speed / WALK_PACE),
            PedState::Knocked { landed, .. } => {
                let skidding = Vec2::new(ped.vel.x, ped.vel.z).length() > 4.0;
                if !landed || skidding {
                    (FLAIL, 1.0)
                } else {
                    (DAZED, 1.0)
                }
            }
            PedState::GettingUp { .. } => (WALK, 0.5),
        };
        let Some(&node) = assets.animals[ped.species()].nodes.get(clip) else {
            continue;
        };
        if anim.playing != Some(clip) {
            transitions.play(&mut player, node, FADE).repeat();
            anim.playing = Some(clip);
        }
        if let Some(active) = player.animation_mut(node) {
            active.set_speed(speed);
        }
    }
}

/// Breaks doomed pedestrians into pieces, and brings in someone new elsewhere.
#[allow(clippy::too_many_arguments)]
fn shatter_pedestrians(
    mut commands: Commands,
    mut shared: ResMut<Shared>,
    mut outbox: ResMut<Outbox>,
    peds: Query<(Entity, &Pedestrian, &Transform)>,
    player: Single<&Transform, (With<Player>, Without<Pedestrian>)>,
    assets: Res<PedAssets>,
    debris_assets: Res<DebrisAssets>,
    parts: MeshParts,
    children: Query<&Children>,
    mut mayhem: ResMut<Mayhem>,
    mut barks: MessageWriter<Bark>,
) {
    let mut rng = rand::rng();
    let here = block_at(player.translation);
    for (e, ped, tf) in &peds {
        let Some(vel) = ped.doomed else {
            continue;
        };
        splatter(&mut commands, &parts, &children, &debris_assets, e, tf.translation, vel, &mut rng);
        outbox.0.push(NetEvent::Splatted { ped: ped.id, vel });
        mayhem.splattered += 1;
        barks.write(Bark::Splat { at: tf.translation });

        let block = loop {
            let b = IVec2::new(rng.random_range(0..BLOCKS), rng.random_range(0..BLOCKS));
            if (b - here).abs().max_element() >= 3 {
                break b;
            }
        };
        let id = shared.new_ped_id();
        spawn_pedestrian(&mut commands, &assets, &mut rng, block, id);
    }
}

/// Breaks someone into pieces (they're despawned).
#[allow(clippy::too_many_arguments)]
fn splatter(
    commands: &mut Commands,
    parts: &MeshParts,
    children: &Query<&Children>,
    assets: &DebrisAssets,
    e: Entity,
    at: Vec3,
    vel: Vec3,
    rng: &mut impl Rng,
) {
    debris::shatter(commands, parts, children, e, vel, 7.0, 0.18, rng);
    debris::burst(commands, assets, None, at, vel * 0.8, 14, 7.0, rng);
    sound::play(commands, Sfx::Splat, Some(at), 0.8);
    commands.entity(e).despawn();
}

// ---------- the network ----------

/// Writes everything about a person another game needs to carry on simulating them.
pub(crate) fn write_ped(ped: &Pedestrian, tf: &Transform, w: &mut Writer) {
    w.u16(ped.id);
    w.u32(ped.legs);
    ped.look.iter().for_each(|&b| w.u8(b));
    w.vec3(tf.translation);
    w.quat(tf.rotation);
    w.vec3(ped.vel);
    match &ped.state {
        PedState::Walking => w.u8(0),
        PedState::Knocked { timer, spin_axis, landed } => {
            w.u8(1 | (*landed as u8) << 2);
            w.f32(*timer);
            w.vec3(*spin_axis);
        }
        PedState::GettingUp { t, from_rot, from_y } => {
            w.u8(2);
            w.f32(*t);
            w.quat(*from_rot);
            w.f32(*from_y);
        }
    }
    w.u16(ped.block.x as u16);
    w.u16(ped.block.y as u16);
    w.u8(ped.corner | (ped.counter_clockwise as u8) << 2);
    w.f32(ped.offset);
    w.f32(ped.speed);
    w.u8(ped.hits);
}

/// Reads what `write_ped` wrote: the person, and where they are.
pub(crate) fn read_ped(bytes: &[u8]) -> Option<(Pedestrian, Transform)> {
    let mut r = Reader(bytes);
    let id = r.u16()?;
    let legs = r.u32()?;
    let look = [r.u8()?, r.u8()?, r.u8()?];
    let pos = r.vec3()?;
    let rot = r.quat()?;
    let vel = r.vec3()?;
    let tag = r.u8()?;
    let state = match tag & 3 {
        0 => PedState::Walking,
        1 => PedState::Knocked { timer: r.f32()?, spin_axis: r.vec3()?.normalize_or(Vec3::Z), landed: tag & 4 != 0 },
        2 => PedState::GettingUp { t: r.f32()?.clamp(0.0, 1.0), from_rot: r.quat()?, from_y: r.f32()? },
        _ => return None,
    };
    let block = IVec2::new(r.u16()? as i16 as i32, r.u16()? as i16 as i32);
    let corner = r.u8()?;
    let ped = Pedestrian {
        id,
        legs,
        look,
        state,
        vel,
        block: block.clamp(IVec2::ZERO, IVec2::splat(BLOCKS - 1)),
        corner: corner & 3,
        counter_clockwise: corner & 4 != 0,
        offset: r.f32()?,
        speed: r.f32()?,
        hits: r.u8()?,
        doomed: None,
    };
    Some((ped, Transform::from_translation(pos).with_rotation(rot)))
}

impl Pedestrian {
    pub(crate) fn id(&self) -> u16 {
        self.id
    }

    /// Flying, lying about or getting up: worth keeping others up to date on.
    pub(crate) fn lively(&self) -> bool {
        !matches!(self.state, PedState::Walking)
    }
}

/// Followers: take on the host's pedestrians (see world.rs). People it's told us about
/// are set to its state, ones we haven't got appear, ones it's splattered come apart, and
/// ones it hasn't mentioned in a while (it doesn't have them) are dropped.
#[allow(clippy::too_many_arguments)]
fn mirror_peds(
    mut commands: Commands,
    time: Res<Time>,
    mut shared: ResMut<Shared>,
    mut mirror: ResMut<Mirror>,
    mut shattered: ResMut<Shattered>,
    assets: Res<PedAssets>,
    mut peds: Query<(Entity, &mut Pedestrian, &mut Transform)>,
    (parts, children, debris_assets): (MeshParts, Query<&Children>, Res<DebrisAssets>),
    mut mayhem: ResMut<Mayhem>,
    mut barks: MessageWriter<Bark>,
) {
    if shared.host {
        mirror.peds.clear();
        mirror.ped_roster.clear();
        shattered.0.retain(|s| s.0 != Kind::Person);
        return;
    }
    let now = time.elapsed_secs();
    for id in mirror.ped_roster.drain(..) {
        shared.heard_peds.insert(id, now);
    }
    let mut rng = rand::rng();
    let mut by_id: HashMap<u16, Entity> = peds.iter().map(|(e, p, _)| (p.id, e)).collect();

    for (_, id, vel) in shattered.0.iter().filter(|s| s.0 == Kind::Person) {
        if let Some(e) = by_id.remove(id) {
            let at = peds.get(e).map(|(_, _, tf)| tf.translation).unwrap_or_default();
            splatter(&mut commands, &parts, &children, &debris_assets, e, at, *vel, &mut rng);
            mayhem.splattered += 1;
            barks.write(Bark::Splat { at });
        }
        shared.heard_peds.remove(id);
    }
    shattered.0.retain(|s| s.0 != Kind::Person);

    // The newest word on each person (several packets can arrive in one frame).
    let mut latest: HashMap<u16, (Pedestrian, Transform)> = HashMap::new();
    for bytes in mirror.peds.drain(..) {
        if let Some((ped, tf)) = read_ped(&bytes) {
            latest.insert(ped.id, (ped, tf));
        }
    }
    for (id, (ped, tf)) in latest {
        shared.heard_peds.insert(id, now);
        shared.next_ped = shared.next_ped.max(id.wrapping_add(1));
        match by_id.get(&id).and_then(|&e| peds.get_mut(e).ok()) {
            Some((_, mut here, mut here_tf)) if here.look == ped.look => {
                // Just knocked flying here, and the host hasn't caught up yet: keep ours.
                let just_hit = matches!(here.state, PedState::Knocked { timer, landed: false, .. } if timer == 0.0)
                    && matches!(ped.state, PedState::Walking);
                if !just_hit {
                    shared.record_drift(here_tf.translation.distance(tf.translation));
                    *here = ped;
                    *here_tf = tf;
                }
            }
            other => {
                if let Some((e, ..)) = other {
                    commands.entity(e).despawn();
                }
                spawn_pedestrian_entity(&mut commands, &assets, ped, tf);
            }
        }
    }

    for (e, ped, _) in &peds {
        if shared.forgotten(shared.heard_peds.get(&ped.id), now) {
            commands.entity(e).despawn();
        }
    }
}

/// (Not while someone's talking to them: see chat.rs.)
fn walk(time: Res<Time>, mut peds: Query<(&mut Pedestrian, &mut Transform), Without<crate::chat::Chatting>>) {
    let dt = time.delta_secs().min(0.1);
    for (mut ped, mut tf) in &mut peds {
        if !matches!(ped.state, PedState::Walking) {
            continue;
        }
        let mut target = ped.target();
        let mut to = target - tf.translation;
        to.y = 0.0;
        if to.length() < 0.3 {
            ped.choose_next();
            target = ped.target();
            to = target - tf.translation;
            to.y = 0.0;
        }
        let dir = to.normalize_or_zero();
        let mut pos = tf.translation + dir * ped.speed * dt;
        pos.y = ground_height(pos) + STAND_HEIGHT;
        tf.translation = pos;
        if dir != Vec3::ZERO {
            let face = Transform::default().looking_to(dir, Vec3::Y).rotation;
            tf.rotation = tf.rotation.slerp(face, (8.0 * dt).min(1.0));
        }
    }
}

/// A runner sweeping from `before` to `now` at `vel` meets a pedestrian: fast enough
/// knocks them flying, slower just shoves them aside. Returns Some(new knockdown) if
/// they were knocked.
fn runner_hits(ped: &mut Pedestrian, tf: &mut Transform, before: Vec3, now: Vec3, vel: Vec3) -> Option<bool> {
    let c = tf.translation;
    let reach = PLAYER_RADIUS + PED_RADIUS;
    let seg = now - before;
    let t = if seg.length_squared() > 1e-6 {
        ((c - before).dot(seg) / seg.length_squared()).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let d = c - (before + seg * t);
    if d.length() >= reach {
        return None;
    }
    let speed = vel.length();
    if speed > KNOCK_SPEED && (vel - ped.vel).dot(d) > 0.0 {
        let impact = (vel - ped.vel).length();
        let launch = vel * 1.1 + Vec3::Y * (3.0 + 0.12 * speed).min(12.0);
        return Some(ped.knock(launch, impact));
    }
    if matches!(ped.state, PedState::Walking) {
        // Walking pace: just shove them aside.
        let flat = Vec3::new(d.x, 0.0, d.z).normalize_or(Vec3::X);
        tf.translation += flat * (reach - d.length()).max(0.0);
    }
    None
}

/// Knockdowns: players (local and remote), cars, and flying pedestrians hitting standing ones.
pub(crate) fn collide(
    time: Res<Time>,
    mut impacts: ResMut<Impacts>,
    mut peds: Query<(Entity, &mut Pedestrian, &mut Transform)>,
    mut player: Single<(&mut Player, &Transform), Without<Pedestrian>>,
    remotes: Query<(&RemotePlayer, &Transform), (Without<Pedestrian>, Without<Player>)>,
    cars: Res<CarColliders>,
    mut count: ResMut<KnockCount>,
    mut last_player_pos: Local<Option<Vec3>>,
    mut barks: MessageWriter<Bark>,
) {
    let (ref mut p, ptf) = *player;
    let now = ptf.translation;
    // Test against the path the player swept this frame, so fast swings can't tunnel.
    let before = last_player_pos.replace(now).unwrap_or(now);
    // Remote players: sweep back along their velocity over this frame.
    let dt = time.delta_secs();
    let others: Vec<(Vec3, Vec3, Vec3)> = remotes
        .iter()
        .map(|(r, rtf)| (rtf.translation - r.velocity() * dt, rtf.translation, r.velocity()))
        .collect();

    let mut flying: Vec<(Vec3, Vec3)> = Vec::new();
    for (e, mut ped, mut tf) in &mut peds {
        // Players
        let rel = (p.vel - ped.vel).length();
        if let Some(new) = runner_hits(&mut ped, &mut tf, before, now, p.vel) {
            impacts.record(rel, Surface::Person);
            count.0 += new as u32;
            p.vel *= 0.93;
            barks.write(Bark::Hit { ped: e, by: Hitter::Player, speed: rel, already_down: !new });
        }
        for &(from, to, vel) in &others {
            if let Some(new) = runner_hits(&mut ped, &mut tf, from, to, vel) {
                count.0 += new as u32;
                barks.write(Bark::Hit { ped: e, by: Hitter::OtherPlayer, speed: vel.length(), already_down: !new });
            }
        }
        let c = tf.translation;

        // Cars
        for car in &cars.0 {
            if car.vel.length() < 3.0 {
                continue;
            }
            if car.push_sphere(c, PED_RADIUS).is_some() {
                let was_up = matches!(ped.state, PedState::Walking | PedState::GettingUp { .. });
                if was_up || ped.vel.dot(car.vel.normalize()) < car.vel.length() {
                    let launch = car.vel * 1.2 + Vec3::Y * 5.0;
                    let new = ped.knock(launch, car.vel.length());
                    count.0 += new as u32;
                    barks.write(Bark::Hit { ped: e, by: Hitter::Car, speed: car.vel.length(), already_down: !new });
                }
            }
        }

        if let PedState::Knocked { .. } = ped.state {
            if ped.vel.length() > 5.0 {
                flying.push((tf.translation, ped.vel));
            }
        }
    }

    // Flying pedestrians bowl over standing ones.
    if flying.is_empty() {
        return;
    }
    for (e, mut ped, tf) in &mut peds {
        if !matches!(ped.state, PedState::Walking) {
            continue;
        }
        for &(fp, fv) in &flying {
            if fp.distance(tf.translation) < PED_RADIUS * 2.2 {
                if ped.knock(fv * 0.7 + Vec3::Y * 2.0, fv.length() * 0.7) {
                    count.0 += 1;
                    barks.write(Bark::Hit { ped: e, by: Hitter::FlyingPerson, speed: fv.length() * 0.7, already_down: false });
                }
                break;
            }
        }
    }
}

/// Physics for knocked-down pedestrians, and getting back up.
fn tumble(time: Res<Time>, city: Res<City>, mut peds: Query<(&mut Pedestrian, &mut Transform)>) {
    let dt = time.delta_secs().min(0.05);
    for (mut ped, mut tf) in &mut peds {
        let ped = &mut *ped;
        // Hardest slam into a wall or the street this frame (counted as a hit).
        let mut slam: f32 = 0.0;
        match &mut ped.state {
            PedState::Walking => {}
            PedState::Knocked {
                timer,
                spin_axis,
                landed,
            } => {
                ped.vel.y -= GRAVITY * dt;
                let mut pos = tf.translation + ped.vel * dt;

                // Bounce off buildings.
                for &(min, max) in &city.boxes {
                    if let Some((p, n)) = push_sphere_out_of_aabb(pos, PED_RADIUS, min, max) {
                        pos = p;
                        let into = ped.vel.dot(n);
                        if into < 0.0 {
                            if -into > SLAM_SPEED {
                                slam = slam.max(-into);
                            }
                            ped.vel -= n * into * 1.4;
                        }
                    }
                }

                let floor = ground_height(pos) + LIE_HEIGHT;
                let on_ground = pos.y <= floor;
                if on_ground {
                    pos.y = floor;
                    if -ped.vel.y > SLAM_SPEED {
                        slam = slam.max(-ped.vel.y);
                    }
                    ped.vel.y = if ped.vel.y < -5.0 { -ped.vel.y * 0.3 } else { 0.0 };
                    let friction = (1.0 - 6.0 * dt).max(0.0);
                    ped.vel.x *= friction;
                    ped.vel.z *= friction;
                    *landed = true;
                }
                tf.translation = pos;

                let flat_speed = Vec2::new(ped.vel.x, ped.vel.z).length();
                if !*landed || flat_speed > 4.0 {
                    // Cartwheel through the air.
                    let spin = Quat::from_axis_angle(*spin_axis, (6.0 + flat_speed * 0.4) * dt);
                    tf.rotation = (spin * tf.rotation).normalize();
                } else {
                    // Settle flat on the ground, lying along whichever way the body points.
                    let up = tf.rotation * Vec3::Y;
                    let flat = Vec3::new(up.x, 0.0, up.z).normalize_or(Vec3::X);
                    let lie = Quat::from_rotation_arc(Vec3::Y, flat);
                    tf.rotation = tf.rotation.slerp(lie, (6.0 * dt).min(1.0));
                    if on_ground {
                        *timer += dt;
                    }
                }

                if *timer > LIE_TIME {
                    ped.state = PedState::GettingUp {
                        t: 0.0,
                        from_rot: tf.rotation,
                        from_y: tf.translation.y,
                    };
                    ped.vel = Vec3::ZERO;
                }
            }
            PedState::GettingUp { t, from_rot, from_y } => {
                *t = (*t + dt / GET_UP_TIME).min(1.0);
                let ease = *t * *t * (3.0 - 2.0 * *t);
                let fwd = *from_rot * Vec3::Y;
                let face = Vec3::new(fwd.x, 0.0, fwd.z).normalize_or(Vec3::X);
                let upright = Transform::default().looking_to(face, Vec3::Y).rotation;
                tf.rotation = from_rot.slerp(upright, ease);
                let stand = ground_height(tf.translation) + STAND_HEIGHT;
                tf.translation.y = *from_y + (stand - *from_y) * ease;
                if *t >= 1.0 {
                    let pos = tf.translation;
                    ped.rejoin(pos);
                    ped.state = PedState::Walking;
                }
            }
        }
        if slam > 0.0 {
            ped.hurt(slam);
        }
    }
}


impl Pedestrian {
    /// Index into SPECIES.
    fn species(&self) -> usize {
        self.look[1] as usize % SPECIES.len()
    }

    /// How many times they've been knocked down.
    pub(crate) fn hits(&self) -> u8 {
        self.hits
    }

    /// "mouse", "fox" or "deer".
    pub(crate) fn species_name(&self) -> &'static str {
        let file = SPECIES[self.species()].0;
        file.trim_start_matches("animals/").trim_end_matches(".glb")
    }

    /// 0 (smallest) ..= 255 (largest) for their species.
    pub(crate) fn size(&self) -> u8 {
        self.look[2]
    }

    /// On their feet (walking, or getting up).
    pub(crate) fn is_up(&self) -> bool {
        !matches!(self.state, PedState::Knocked { .. })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pedestrian_record_round_trip() {
        let states = [
            PedState::Walking,
            PedState::Knocked { timer: 1.5, spin_axis: Vec3::Z, landed: true },
            PedState::GettingUp { t: 0.4, from_rot: Quat::from_rotation_x(1.0), from_y: 0.3 },
        ];
        for state in states {
            let ped = Pedestrian {
                id: 599,
                legs: 3,
                look: [1, 2, 200],
                state,
                vel: Vec3::new(1.0, -2.0, 3.0),
                block: IVec2::new(4, 9),
                corner: 2,
                counter_clockwise: true,
                offset: -0.4,
                speed: 1.3,
                hits: 2,
                doomed: None,
            };
            let tf = Transform::from_xyz(1.0, 0.95, -3.0).with_rotation(Quat::from_rotation_y(2.0));
            let mut w = Writer::default();
            write_ped(&ped, &tf, &mut w);
            let (back, back_tf) = read_ped(&w.0).expect("reads back");
            assert_eq!((back.id, back.legs, back.look, back.vel), (ped.id, ped.legs, ped.look, ped.vel));
            assert_eq!((back.block, back.corner, back.counter_clockwise), (ped.block, ped.corner, ped.counter_clockwise));
            assert_eq!((back.offset, back.speed, back.hits), (ped.offset, ped.speed, ped.hits));
            assert_eq!(std::mem::discriminant(&back.state), std::mem::discriminant(&ped.state));
            assert_eq!(back_tf.translation, tf.translation);
            assert_eq!(back.species(), 2);
            assert!(read_ped(&w.0[..w.0.len() - 1]).is_none());
        }
    }
}
