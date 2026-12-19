//! The police.
//!
//! Crime earns infamy: firing rockets (they wreck the city), stealing cars and planes,
//! knocking people down, splattering them and wrecking cars. It shows as stars, top
//! left: at one star the police turn up, two cops for each star or so, with bazookas.
//! At five stars a helicopter joins them, flying along the streets.
//!
//! Each new star brings reinforcements; cops who fall aren't replaced otherwise. Wipe
//! out every cop (and the helicopter) and you've escaped: the stars clear. Die and they
//! clear too, and if it was the police who killed you, WASTED.
//!
//! Cops find their way along the streets (intersection to intersection) until they can
//! see you, then stop and fire. They can be hooked, run over, blown up, or knocked
//! flying (they don't survive a hard landing). The cops are tigers and the helicopter a
//! proper chopper (assets/police/*.glb, made in art/police.blend): Run, Aim, Fire, Flail.
//!
//! The police are each player's own: your cops chase you, in your game. Other players
//! see them (they travel in your player state, see net.rs: `CopInfo`) and their rockets
//! (fired like yours), and their explosions reach your cops like everything else.

use std::{collections::HashMap, time::Duration};

use bevy::{asset::RenderAssetUsages, prelude::*, render::render_resource::{Extent3d, TextureDimension, TextureFormat}};
use rand::Rng;

use crate::{
    city::{raycast, City},
    regions::in_city,
    debris::{self, DebrisAssets, MeshParts},
    injury::Injuries,
    minimap::MapDot,
    net::{Outbox, RemotePlayer},
    pedestrians::KnockCount,
    streets::{ground_height, intersection, node_in_grid, push_sphere_out_of_aabb},
    tow::Grabbable,
    traffic::{CarBox, CarColliders, CarHits},
    weapons::{self, Blasts, FxAssets, Launcher, BLAST_RADIUS},
    Player, BLOCKS, BLOCK_SIZE, GRAVITY, PLAYER_RADIUS,
};

/// Infamy for each crime (a star per whole point).
pub const CRIME_ROCKET: f32 = 0.2;
pub const CRIME_STEAL: f32 = 0.6;
pub(crate) const CRIME_KNOCK: f32 = 0.06;
const CRIME_SPLAT: f32 = 0.3;
const CRIME_WRECK: f32 = 0.3;
const MAX_HEAT: f32 = 5.99;
/// Cops sent for each star level.
const COPS: [usize; 6] = [0, 2, 4, 6, 9, 12];
const COP_SPEED: f32 = 8.0;
const COP_RANGE: f32 = 50.0;
/// Seconds between a cop's shots, at one star and at five.
const COP_RELOAD: (f32, f32) = (6.0, 3.5);
const HELI_SPEED: f32 = 17.0;
const HELI_HEIGHT: f32 = 24.0;
const HELI_RANGE: f32 = 140.0;
const HELI_RELOAD: f32 = 2.4;
const HELI_HEALTH: u8 = 2;
/// How far off a police rocket can go: a steady wobble, and now and then a wild one.
const AIM_WOBBLE: f32 = 0.16;
const AIM_WILD: (f64, f32) = (0.25, 0.45);
/// Seconds between reinforcements arriving.
const ARRIVE_EVERY: f32 = 0.8;
/// A death this soon after a police rocket went off nearby was the police's doing.
const BLAME_WINDOW: f32 = 0.8;
const WASTED_FOR: f32 = 5.0;
const ESCAPED_FOR: f32 = 3.0;

/// Bullets and lightsabers that hit our police this frame (see arsenal.rs): (where,
/// how hard it throws them).
#[derive(Resource, Default)]
pub struct Struck(pub Vec<(Vec3, Vec3)>);

/// How wanted you are.
#[derive(Resource, Default)]
pub struct Infamy {
    pub heat: f32,
    /// The star level the police have answered so far.
    answered: u8,
    /// Seconds to flash the stars for (a new one).
    flash: f32,
    /// Reinforcements on the way: (cops, helicopter).
    due: (usize, bool),
    arrive: f32,
}

impl Infamy {
    pub fn stars(&self) -> u8 {
        (self.heat as u8).min(5)
    }

    pub fn crime(&mut self, amount: f32) {
        let before = self.stars();
        self.heat = (self.heat + amount).min(MAX_HEAT);
        if self.stars() > before {
            self.flash = 2.0;
        }
    }

    fn clear(&mut self) {
        *self = Infamy::default();
    }
}

/// What other players need to draw one of your police: (id, kind, where, facing).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CopInfo {
    pub id: u8,
    /// 0 a cop, 1 the helicopter.
    pub kind: u8,
    pub pos: Vec3,
    pub yaw: f32,
}

/// Our police, for net.rs to send.
#[derive(Resource, Default)]
pub struct PoliceOut(pub Vec<CopInfo>);

#[derive(Component)]
pub(crate) struct Cop {
    id: u8,
    reload: f32,
    /// Seconds left of the recoil after a shot.
    fired: f32,
    waypoint: Option<IVec2>,
    /// Knocked off their feet (by a rope or a blast): no running until they land.
    flying: bool,
    aiming: bool,
    yaw: f32,
}

#[derive(Component)]
pub(crate) struct Heli {
    reload: f32,
    waypoint: Option<IVec2>,
    health: u8,
    yaw: f32,
}

/// A spinning part of the helicopter: about its own up axis, this fast.
#[derive(Component)]
struct Rotor(f32);

#[derive(Component)]
struct Siren(bool);

/// On a helicopter model: find its rotors and sirens once it has spawned. A civilian
/// one (see vehicles.rs) has this paint instead of the navy, and no sirens.
#[derive(Component)]
struct HeliModel(Option<Handle<StandardMaterial>>);

/// The tiger's clips, in `PoliceAssets::nodes` order.
const CLIPS: [&str; 4] = ["Run", "Aim", "Fire", "Flail"];
const RUN: usize = 0;
const AIM: usize = 1;
const FIRE: usize = 2;
const FLAIL: usize = 3;
/// How long the Fire clip plays (14 frames at 30 fps).
const FIRE_FOR: f32 = 0.47;

/// The tiger cop and the helicopter: assets/police/*.glb, made in art/police.blend.
#[derive(Resource)]
pub(crate) struct PoliceAssets {
    tiger_gltf: Handle<bevy::gltf::Gltf>,
    tiger: Handle<WorldAsset>,
    heli: Handle<WorldAsset>,
    graph: Option<Handle<AnimationGraph>>,
    nodes: Vec<AnimationNodeIndex>,
    red: Handle<StandardMaterial>,
    blue: Handle<StandardMaterial>,
    /// Civilian helicopters' paint jobs.
    civil: Vec<Handle<StandardMaterial>>,
}

/// On a tiger's animation player: whose it is (a Cop, or another player's Puppet) and
/// which clip it's playing.
#[derive(Component)]
struct CopAnim {
    owner: Entity,
    playing: Option<usize>,
}

#[derive(Component)]
struct Star(u8);

#[derive(Component)]
struct Banner;

/// Police rockets in flight (and where they were last), and recent police blasts.
#[derive(Resource, Default)]
pub(crate) struct Blame {
    rockets: HashMap<Entity, Vec3>,
    blasts: Vec<(Vec3, f32)>,
}

/// The big words in the middle of the screen: what, colour, how long, for how long.
#[derive(Resource, Default)]
pub(crate) struct BannerState(Option<(&'static str, Color, f32, f32)>);

pub struct PolicePlugin;

impl Plugin for PolicePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Infamy>()
            .init_resource::<Struck>()
            .init_resource::<PoliceOut>()
            .init_resource::<Blame>()
            .init_resource::<BannerState>()
            .add_systems(Startup, (setup_police, setup_hud))
            .add_observer(rig_heli)
            .add_systems(Update, (build_graph, attach_anims).chain().before(animate_cops))
            .add_systems(
                Update,
                (watch_crimes, dispatch, run_cops, fly_heli, publish).chain().after(crate::traffic::drive_cars).before(crate::simulate),
            )
            .add_systems(Update, hurt_police.after(weapons::fly_rockets).before(weapons::explode))
            .add_systems(Update, damage_heli.after(weapons::explode).before(crate::traffic::damage_cars))
            .add_systems(Update, (watch_deaths.after(crate::injury::apply_injuries), show_hud, animate_cops, remote_police));
    }
}

fn setup_police(mut commands: Commands, assets_server: Res<AssetServer>, mut materials: ResMut<Assets<StandardMaterial>>) {
    let light = |c: LinearRgba, materials: &mut Assets<StandardMaterial>| {
        materials.add(StandardMaterial { base_color: Color::BLACK, emissive: c * 4000.0, ..default() })
    };
    let red = light(LinearRgba::rgb(1.0, 0.05, 0.05), &mut materials);
    let blue = light(LinearRgba::rgb(0.1, 0.2, 1.0), &mut materials);
    let civil = [Color::srgb(0.8, 0.12, 0.1), Color::srgb(0.95, 0.6, 0.08), Color::srgb(0.15, 0.5, 0.3), Color::srgb(0.1, 0.55, 0.75)]
        .map(|c| materials.add(StandardMaterial { base_color: c, perceptual_roughness: 0.4, ..default() }))
        .to_vec();
    commands.insert_resource(PoliceAssets {
        tiger_gltf: assets_server.load("police/tiger.glb"),
        tiger: assets_server.load(GltfAssetLabel::Scene(0).from_asset("police/tiger.glb")),
        heli: assets_server.load(GltfAssetLabel::Scene(0).from_asset("police/heli.glb")),
        graph: None,
        nodes: Vec::new(),
        red,
        blue,
        civil,
    });
}

/// A cop: a tiger in a navy uniform and cap, a bazooka on the shoulder. Feet at the
/// origin, facing -Z. `look` sizes them a little bigger or smaller.
fn cop_visual(commands: &mut Commands, a: &PoliceAssets, parent: Entity, look: u8) {
    let scale = 0.95 + (look % 5) as f32 * 0.03;
    commands.entity(parent).with_children(|b| {
        b.spawn((WorldAssetRoot(a.tiger.clone()), Transform::from_scale(Vec3::splat(scale))));
    });
}

/// The helicopter: navy and white, spinning rotors, flashing lights. Facing -Z.
fn heli_visual(commands: &mut Commands, a: &PoliceAssets, parent: Entity) {
    commands.entity(parent).with_children(|b| {
        b.spawn((WorldAssetRoot(a.heli.clone()), Transform::default(), HeliModel(None)));
    });
}

/// Paint for `civil_heli_visual` that makes it the police helicopter (one stolen from them).
pub(crate) const POLICE_PAINT: u8 = 255;
/// The bottom of a helicopter's skids, below its origin.
pub(crate) const HELI_GEAR: f32 = 1.5;

/// A helicopter for the airport (see vehicles.rs): the police model in civilian colours
/// (`paint` picks them), or the police helicopter itself for POLICE_PAINT.
pub(crate) fn civil_heli_visual(commands: &mut Commands, a: &PoliceAssets, parent: Entity, paint: u8) {
    let civil = (paint != POLICE_PAINT).then(|| a.civil[paint as usize % a.civil.len()].clone());
    commands.entity(parent).with_children(|b| {
        b.spawn((WorldAssetRoot(a.heli.clone()), Transform::default(), HeliModel(civil)));
    });
}

/// Once the helicopter's model has spawned: spin its rotors, light its sirens.
fn rig_heli(
    ready: On<bevy::world_serialization::WorldInstanceReady>,
    mut commands: Commands,
    models: Query<&HeliModel>,
    assets: Res<PoliceAssets>,
    children: Query<&Children>,
    names: Query<&Name>,
    mut meshes: Query<(&mut MeshMaterial3d<StandardMaterial>, Option<&bevy::gltf::GltfMaterialName>)>,
) {
    let Ok(model) = models.get(ready.entity) else {
        return;
    };
    if let Some(paint) = &model.0 {
        for e in children.iter_descendants(ready.entity) {
            if let Ok((mut mat, Some(name))) = meshes.get_mut(e)
                && name.0 == "Heli_Navy"
            {
                mat.0 = paint.clone();
            }
            match names.get(e).map(|n| n.as_str()) {
                Ok("SirenRed" | "SirenBlue" | "LightBar") => {
                    commands.entity(e).insert(Visibility::Hidden);
                }
                Ok("MainRotor") => {
                    commands.entity(e).insert(Rotor(22.0));
                }
                Ok("TailRotor") => {
                    commands.entity(e).insert(Rotor(30.0));
                }
                _ => {}
            }
        }
        return;
    }
    for e in children.iter_descendants(ready.entity) {
        let Ok(name) = names.get(e) else {
            continue;
        };
        match name.as_str() {
            "MainRotor" => {
                commands.entity(e).try_insert(Rotor(22.0));
            }
            "TailRotor" => {
                commands.entity(e).try_insert(Rotor(30.0));
            }
            "SirenRed" | "SirenBlue" => {
                let red = name.as_str() == "SirenRed";
                commands.entity(e).try_insert(Siren(red));
                for m in children.iter_descendants(e) {
                    if let Ok((mut mat, _)) = meshes.get_mut(m) {
                        mat.0 = if red { assets.red.clone() } else { assets.blue.clone() };
                    }
                }
            }
            _ => {}
        }
    }
}

/// Once the tiger's model has loaded, build its animation graph.
fn build_graph(mut assets: ResMut<PoliceAssets>, gltfs: Res<Assets<bevy::gltf::Gltf>>, mut graphs: ResMut<Assets<AnimationGraph>>) {
    if assets.graph.is_some() {
        return;
    }
    let Some(gltf) = gltfs.get(&assets.tiger_gltf) else {
        return;
    };
    let clips: Option<Vec<_>> = CLIPS.iter().map(|c| gltf.named_animations.get(*c).cloned()).collect();
    let Some(clips) = clips else {
        warn!("police: tiger.glb is missing some of {CLIPS:?}");
        assets.graph = Some(Handle::default());
        return;
    };
    let (graph, nodes) = AnimationGraph::from_clips(clips);
    assets.graph = Some(graphs.add(graph));
    assets.nodes = nodes;
}

/// Give each tiger's animation player the graph.
fn attach_anims(
    mut commands: Commands,
    assets: Res<PoliceAssets>,
    players: Query<Entity, (With<AnimationPlayer>, Without<CopAnim>)>,
    parents: Query<&ChildOf>,
    owners: Query<(), Or<(With<Cop>, With<Puppet>)>>,
) {
    let Some(graph) = assets.graph.clone().filter(|_| !assets.nodes.is_empty()) else {
        return;
    };
    for e in &players {
        let Some(owner) = parents.iter_ancestors(e).find(|a| owners.contains(*a)) else {
            continue;
        };
        commands.entity(e).try_insert((
            AnimationGraphHandle(graph.clone()),
            AnimationTransitions::new(),
            CopAnim { owner, playing: None },
        ));
    }
}

/// Crimes since we last looked.
#[allow(clippy::too_many_arguments)]
fn watch_crimes(
    mut infamy: ResMut<Infamy>,
    mayhem: Res<debris::Mayhem>,
    knocked: Res<KnockCount>,
    mut last: Local<Option<(u32, u32, u32)>>,
) {
    let now = (mayhem.splattered, mayhem.wrecked, knocked.0);
    let before = last.replace(now).unwrap_or(now);
    let crimes = (now.0.saturating_sub(before.0)) as f32 * CRIME_SPLAT
        + (now.1.saturating_sub(before.1)) as f32 * CRIME_WRECK
        + (now.2.saturating_sub(before.2)) as f32 * CRIME_KNOCK;
    if crimes > 0.0 {
        infamy.crime(crimes);
    }
}

/// The nearest intersection.
fn node_near(p: Vec3) -> IVec2 {
    let k = |v: f32| ((v / BLOCK_SIZE) + BLOCKS as f32 * 0.5).round() as i32;
    IVec2::new(k(p.x), k(p.z)).clamp(IVec2::ZERO, IVec2::splat(BLOCKS))
}

/// The next intersection to make for, from `here`, to get to `goal`.
fn next_node(here: IVec2, goal: Vec3, rng: &mut impl Rng) -> IVec2 {
    let target = node_near(goal);
    let mut best = here;
    let mut best_d = f32::MAX;
    for step in [IVec2::X, IVec2::NEG_X, IVec2::Y, IVec2::NEG_Y] {
        let n = here + step;
        if !node_in_grid(n) {
            continue;
        }
        // (A little randomness so a crowd of cops spreads over several streets.)
        let d = (n - target).abs().element_sum() as f32 + rng.random_range(0.0..0.6);
        if d < best_d {
            best_d = d;
            best = n;
        }
    }
    best
}

/// Can they see you?
/// Throw an aimed direction off: police aim is shaky, and sometimes way off.
fn haywire(dir: Vec3, rng: &mut impl Rng) -> Vec3 {
    let mut off = Vec3::new(rng.random_range(-1.0..1.0), rng.random_range(-1.0..1.0), rng.random_range(-1.0..1.0)) * AIM_WOBBLE;
    if rng.random_bool(AIM_WILD.0) {
        off += Vec3::new(rng.random_range(-1.0..1.0), rng.random_range(-0.5..1.0), rng.random_range(-1.0..1.0)) * AIM_WILD.1;
    }
    (dir + off).normalize_or(dir)
}

fn sees(city: &City, from: Vec3, to: Vec3) -> bool {
    let d = to - from;
    let len = d.length();
    len < 1.0 || raycast(city, from, d / len, len - 1.0).is_none()
}

/// Sends reinforcements as the stars go up; clears the stars when you've escaped.
#[allow(clippy::too_many_arguments)]
fn dispatch(
    mut commands: Commands,
    time: Res<Time>,
    assets: Res<PoliceAssets>,
    mut infamy: ResMut<Infamy>,
    mut banner: ResMut<BannerState>,
    player: Single<(&Transform, &Injuries), With<Player>>,
    cops: Query<&Cop>,
    helis: Query<(), With<Heli>>,
) {
    let (ptf, inj) = *player;
    let stars = infamy.stars();
    if inj.is_dead() {
        return;
    }
    if stars > infamy.answered {
        let more = COPS[stars as usize] - COPS[infamy.answered as usize];
        infamy.due.0 += more;
        infamy.due.1 |= stars == 5 && helis.is_empty();
        infamy.answered = stars;
    }
    let (alive, flying) = (cops.iter().count(), !helis.is_empty());
    if infamy.answered > 0 && alive == 0 && !flying && infamy.due == (0, false) {
        info!("police: escaped at {} stars", infamy.answered);
        infamy.clear();
        banner.0 = Some(("ESCAPED!", Color::srgb(0.4, 1.0, 0.5), 0.0, ESCAPED_FOR));
        return;
    }
    infamy.arrive -= time.delta_secs();
    if infamy.arrive > 0.0 || infamy.due == (0, false) {
        return;
    }
    infamy.arrive = ARRIVE_EVERY;
    let mut rng = rand::rng();
    // Somewhere a few blocks away.
    let here = node_near(ptf.translation);
    let node = loop {
        let n = here + IVec2::new(rng.random_range(-5..=5), rng.random_range(-5..=5));
        let d = (n - here).abs().element_sum();
        if node_in_grid(n) && (2..=5).contains(&d) {
            break n;
        }
    };
    let at = intersection(node);
    if infamy.due.1 {
        infamy.due.1 = false;
        let e = commands
            .spawn((
                Heli { reload: HELI_RELOAD, waypoint: None, health: HELI_HEALTH, yaw: 0.0 },
                Grabbable::new(20.0, 3.5),
                MapDot { color: Color::srgb(1.0, 0.2, 0.2), size: 9.0 },
                Transform::from_translation(at + Vec3::Y * 70.0),
                Visibility::default(),
            ))
            .id();
        heli_visual(&mut commands, &assets, e);
        info!("police: helicopter on its way");
        return;
    }
    infamy.due.0 -= 1;
    let id = (0..=255u8).find(|i| cops.iter().all(|c| c.id != *i)).unwrap_or(0);
    let at = at + Vec3::new(rng.random_range(-3.0..3.0), 0.0, rng.random_range(-3.0..3.0));
    let mut g = Grabbable::new(0.6, 0.7);
    g.vel = Vec3::ZERO;
    let e = commands
        .spawn((
            Cop { id, reload: rng.random_range(2.0..4.0), fired: 0.0, waypoint: None, flying: false, aiming: false, yaw: 0.0 },
            g,
            MapDot { color: Color::srgb(0.3, 0.45, 1.0), size: 6.0 },
            Transform::from_translation(at.with_y(ground_height(at))),
            Visibility::default(),
        ))
        .id();
    cop_visual(&mut commands, &assets, e, id);
}

/// Cops: along the streets until they see you, then stop and fire.
#[allow(clippy::too_many_arguments)]
fn run_cops(
    mut commands: Commands,
    time: Res<Time>,
    city: Res<City>,
    infamy: Res<Infamy>,
    fx: Res<FxAssets>,
    mut launcher: ResMut<Launcher>,
    mut outbox: ResMut<Outbox>,
    mut blame: ResMut<Blame>,
    player: Single<(&Transform, &Player, &Injuries), Without<Cop>>,
    mut cops: Query<(&mut Cop, &mut Grabbable, &mut Transform)>,
) {
    let dt = time.delta_secs().min(0.05);
    let (ptf, p, inj) = *player;
    let target = ptf.translation;
    let mut rng = rand::rng();
    let reload = COP_RELOAD.0 + (COP_RELOAD.1 - COP_RELOAD.0) * (infamy.stars().max(1) - 1) as f32 / 4.0;
    for (mut cop, mut g, mut tf) in &mut cops {
        if g.tug.length() > 2.0 {
            cop.flying = true;
        }
        g.tug = Vec3::ZERO;
        let pos = tf.translation;
        let floor = ground_height(pos);
        cop.aiming = false;
        if cop.flying {
            g.vel.y -= GRAVITY * dt;
        } else {
            let eye = pos + Vec3::Y * 1.6;
            let to = target - eye;
            let dist = to.length();
            let in_sight = !inj.is_dead() && dist < COP_RANGE && sees(&city, eye, target);
            let mut want = Vec3::ZERO;
            if in_sight {
                cop.aiming = true;
                cop.waypoint = None;
                cop.yaw = (-to.x).atan2(-to.z);
                if dist < 10.0 {
                    want = -to.with_y(0.0).normalize_or_zero() * COP_SPEED * 0.6;
                }
                cop.reload -= dt;
                if cop.reload <= 0.0 {
                    cop.reload = reload * rng.random_range(0.8..1.2);
                    cop.fired = FIRE_FOR;
                    let face = Vec3::new(-cop.yaw.sin(), 0.0, -cop.yaw.cos());
                    let from = pos + Vec3::Y * 1.6 + face * 0.9;
                    // Lead you a little, and miss a lot.
                    let lead = target + p.vel * (dist / 60.0) * 0.5;
                    let dir = haywire((lead - from).normalize_or(face), &mut rng);
                    let rocket = weapons::fire_npc(&mut commands, &fx, &mut launcher, &mut outbox, from, dir);
                    blame.rockets.insert(rocket, from);
                }
            } else {
                let here = node_near(pos);
                // To the nearest intersection, then on from one to the next.
                let wp = match cop.waypoint {
                    Some(w) if intersection(w).with_y(pos.y).distance(pos) > 2.0 => w,
                    _ if intersection(here).with_y(pos.y).distance(pos) < 2.5 => next_node(here, target, &mut rng),
                    _ => here,
                };
                cop.waypoint = Some(wp);
                let to = (intersection(wp) - pos).with_y(0.0);
                want = to.normalize_or_zero() * COP_SPEED;
                if want != Vec3::ZERO {
                    cop.yaw = (-want.x).atan2(-want.z);
                }
            }
            let flat = g.vel.with_y(0.0).lerp(want, (8.0 * dt).min(1.0));
            g.vel = Vec3::new(flat.x, g.vel.y - GRAVITY * dt, flat.z);
        }
        let mut next = pos + g.vel * dt;
        // Out of buildings.
        let centre = next + Vec3::Y * 0.9;
        for &(min, max) in city.boxes_near(centre) {
            if let Some((fixed, n)) = push_sphere_out_of_aabb(centre, 0.4, min, max) {
                next += fixed - centre;
                let into = g.vel.dot(n);
                if into < 0.0 {
                    g.vel -= n * into;
                }
            }
        }
        if next.y <= floor {
            if cop.flying && g.vel.y < -14.0 {
                // A hard landing: done for (see hurt_police).
                g.tug = Vec3::Y * 999.0;
            }
            next.y = floor;
            g.vel.y = 0.0;
            if cop.flying && g.vel.length() < 4.0 {
                cop.flying = false;
            }
            if cop.flying {
                g.vel *= 1.0 - (6.0 * dt).min(1.0);
            }
        }
        tf.translation = next;
        tf.rotation = tf.rotation.slerp(Quat::from_rotation_y(cop.yaw), (10.0 * dt).min(1.0));
    }
}

/// The helicopter: along the streets, above the traffic, until it sees you; then it
/// hangs there and fires.
#[allow(clippy::too_many_arguments)]
fn fly_heli(
    mut commands: Commands,
    time: Res<Time>,
    city: Res<City>,
    fx: Res<FxAssets>,
    mut launcher: ResMut<Launcher>,
    mut outbox: ResMut<Outbox>,
    mut blame: ResMut<Blame>,
    mut colliders: ResMut<CarColliders>,
    player: Single<(&Transform, &Player, &Injuries), Without<Heli>>,
    mut helis: Query<(Entity, &mut Heli, &mut Grabbable, &mut Transform)>,
) {
    let dt = time.delta_secs().min(0.05);
    let (ptf, p, inj) = *player;
    let target = ptf.translation;
    let mut rng = rand::rng();
    for (e, mut h, mut g, mut tf) in &mut helis {
        g.tug = Vec3::ZERO;
        let pos = tf.translation;
        let to = target - pos;
        let dist = to.length();
        let in_sight = !inj.is_dead() && dist < HELI_RANGE && sees(&city, pos - Vec3::Y * 1.5, target);
        let want = if in_sight {
            h.waypoint = None;
            h.yaw = (-to.x).atan2(-to.z);
            h.reload -= dt;
            if h.reload <= 0.0 {
                h.reload = HELI_RELOAD * rng.random_range(0.8..1.2);
                let from = pos - Vec3::Y * 1.6 + Vec3::new(-h.yaw.sin(), 0.0, -h.yaw.cos()) * 2.5;
                let lead = target + p.vel * (dist / 60.0) * 0.5;
                let dir = haywire((lead - from).normalize_or(Vec3::NEG_Y), &mut rng);
                let rocket = weapons::fire_npc(&mut commands, &fx, &mut launcher, &mut outbox, from, dir);
                blame.rockets.insert(rocket, from);
            }
            // Hold height a little above you (and the hills); keep some distance.
            let floor = ground_height(pos).max(0.0) + HELI_HEIGHT * 0.7;
            let height = (target.y + 14.0).max(floor).min(floor.max(target.y) + 90.0);
            let mut w = Vec3::Y * (height - pos.y).clamp(-5.0, 5.0);
            if dist < 30.0 {
                w -= to.with_y(0.0).normalize_or_zero() * 6.0;
            }
            w
        } else if !in_city(target.xz()) || !in_city(pos.xz()) {
            // Out past the city limits there are no streets to follow: straight for you,
            // over the hills, and quicker.
            h.waypoint = None;
            let flat = (target - pos).with_y(0.0);
            if flat.length() > 1.0 {
                h.yaw = (-flat.x).atan2(-flat.z);
            }
            let mut height = target.y.max(0.0) + HELI_HEIGHT;
            for d in [0.0, 20.0, 45.0] {
                let ahead = pos + flat.normalize_or_zero() * d;
                height = height.max(ground_height(ahead).max(0.0) + HELI_HEIGHT);
            }
            let climb = (height - pos.y).clamp(-8.0, 10.0);
            flat.normalize_or_zero() * HELI_SPEED * 2.2 + Vec3::Y * climb
        } else {
            let here = node_near(pos);
            let wp = match h.waypoint {
                Some(w) if intersection(w).with_y(pos.y).distance(pos) > 4.0 => w,
                _ if intersection(here).with_y(pos.y).distance(pos) < 4.0 => next_node(here, target, &mut rng),
                _ => here,
            };
            h.waypoint = Some(wp);
            let aim = intersection(wp) + Vec3::Y * HELI_HEIGHT;
            let flat = (aim - pos).with_y(0.0);
            if flat.length() > 1.0 {
                h.yaw = (-flat.x).atan2(-flat.z);
            }
            // Come down to street level before setting off along it.
            let climb = (aim.y - pos.y).clamp(-8.0, 8.0);
            if pos.y > HELI_HEIGHT + 10.0 { Vec3::Y * climb } else { flat.normalize_or_zero() * HELI_SPEED + Vec3::Y * climb }
        };
        g.vel = g.vel.lerp(want, (1.5 * dt).min(1.0));
        let mut next = pos + g.vel * dt;
        for &(min, max) in city.boxes_near(next) {
            if let Some((fixed, n)) = push_sphere_out_of_aabb(next, 3.0, min, max) {
                next = fixed;
                let into = g.vel.dot(n).min(0.0);
                g.vel -= n * into;
            }
        }
        next.y = next.y.max(ground_height(next) + 3.0);
        tf.translation = next;
        let tilt = Quat::from_rotation_x((-g.vel.with_y(0.0).length() * 0.02).max(-0.3));
        tf.rotation = tf.rotation.slerp(Quat::from_rotation_y(h.yaw) * tilt, (3.0 * dt).min(1.0));
        colliders.0.push(CarBox { center: next, rot: tf.rotation, half: Vec3::new(1.2, 1.2, 2.6), vel: g.vel, entity: e });
    }
}

/// Our police, for the network.
fn publish(mut out: ResMut<PoliceOut>, cops: Query<(&Cop, &Transform)>, helis: Query<(&Heli, &Transform)>) {
    out.0.clear();
    out.0.extend(cops.iter().map(|(c, tf)| CopInfo { id: c.id, kind: 0, pos: tf.translation, yaw: c.yaw }));
    out.0.extend(helis.iter().map(|(h, tf)| CopInfo { id: 255, kind: 1, pos: tf.translation, yaw: h.yaw }));
}

/// Blasts, cars, you and hard landings.
#[allow(clippy::too_many_arguments)]
fn hurt_police(
    mut commands: Commands,
    blasts: Res<Blasts>,
    mut struck: ResMut<Struck>,
    cars: Res<CarColliders>,
    hazards: Res<crate::rubble::Hazards>,
    player: Single<(&Transform, &Player), Without<Cop>>,
    mut cops: Query<(Entity, &mut Cop, &mut Grabbable, &Transform)>,
    parts: MeshParts,
    children: Query<&Children>,
    debris_assets: Res<DebrisAssets>,
) {
    let (ptf, p) = *player;
    let mut rng = rand::rng();
    for (e, mut cop, mut g, tf) in &mut cops {
        let centre = tf.translation + Vec3::Y * 0.9;
        let mut fling = None;
        if g.tug.y > 500.0 {
            fling = Some(Vec3::ZERO);
        }
        for &at in &blasts.0 {
            let d = at.distance(centre);
            if d < BLAST_RADIUS * 0.6 {
                fling = Some((centre - at).normalize_or(Vec3::Y) * 20.0 + Vec3::Y * 8.0);
            } else if d < BLAST_RADIUS {
                g.vel += (centre - at).normalize_or(Vec3::Y) * 12.0 + Vec3::Y * 6.0;
                cop.flying = true;
            }
        }
        for &(at, vel) in &struck.0 {
            if at.distance(centre) < 0.9 {
                fling = Some(vel);
            }
        }
        for car in &cars.0 {
            if car.vel.length() > 7.0 && car.push_sphere(centre, 0.45).is_some() {
                fling = Some(car.vel * 1.2 + Vec3::Y * 6.0);
            }
        }
        for &(c, r, vel, mass) in &hazards.0 {
            if c.distance(centre) < r + 0.45 && vel.length() * (mass / (mass + 1.0)) > 10.0 {
                fling = Some(vel + Vec3::Y * 4.0);
            }
        }
        if centre.distance(ptf.translation) < PLAYER_RADIUS + 0.45 {
            let rel = (p.vel - g.vel).length();
            if rel > 14.0 {
                fling = Some(p.vel + Vec3::Y * 4.0);
            } else {
                g.vel += (centre - ptf.translation).with_y(0.0).normalize_or_zero() * 3.0;
            }
        }
        if let Some(v) = fling {
            debris::shatter(&mut commands, &parts, &children, e, v, 6.0, 0.25, &mut rng);
            debris::burst(&mut commands, &debris_assets, None, centre, v * 0.5, 12, 5.0, &mut rng);
            crate::sound::play(&mut commands, crate::sound::Sfx::Splat, Some(centre), 0.7);
            commands.entity(e).try_despawn();
        }
    }
    struck.0.clear();
}

/// Rockets (as cars count them) bring the helicopter down.
fn damage_heli(
    mut commands: Commands,
    hits: Res<CarHits>,
    mut blasts: ResMut<Blasts>,
    mut outbox: ResMut<Outbox>,
    mut helis: Query<(&mut Heli, &Grabbable, &Transform)>,
    parts: MeshParts,
    children: Query<&Children>,
) {
    let mut done: Vec<Entity> = Vec::new();
    for &(e, impact, _) in &hits.0 {
        let Ok((mut h, g, tf)) = helis.get_mut(e) else {
            continue;
        };
        if impact < 30.0 || done.contains(&e) || h.health == 0 {
            continue;
        }
        h.health -= 1;
        if h.health == 0 {
            info!("police: helicopter down");
            let at = tf.translation;
            blasts.0.push(at);
            outbox.0.push(crate::net::NetEvent::Explode { rocket: crate::planes::CRASH_BLAST, at });
            debris::shatter(&mut commands, &parts, &children, e, g.vel, 12.0, 0.6, &mut rand::rng());
            commands.entity(e).try_despawn();
            done.push(e);
        }
    }
}

/// Clears the stars (and sends the police home) when you die; WASTED if they did it.
#[allow(clippy::too_many_arguments)]
fn watch_deaths(
    mut commands: Commands,
    time: Res<Time>,
    mut infamy: ResMut<Infamy>,
    mut blame: ResMut<Blame>,
    mut banner: ResMut<BannerState>,
    player: Single<(&Transform, &Injuries), With<Player>>,
    transforms: Query<&Transform, Without<Player>>,
    police: Query<Entity, Or<(With<Cop>, With<Heli>)>>,
    mut was_dead: Local<bool>,
) {
    let now = time.elapsed_secs();
    // Where each police rocket went off.
    let mut ended = Vec::new();
    for (e, last) in blame.rockets.iter_mut() {
        match transforms.get(*e) {
            Ok(tf) => *last = tf.translation,
            Err(_) => ended.push(*e),
        }
    }
    for e in ended {
        if let Some(at) = blame.rockets.remove(&e) {
            blame.blasts.push((at, now));
        }
    }
    blame.blasts.retain(|&(_, t)| now - t < BLAME_WINDOW + 0.5);
    let (ptf, inj) = *player;
    let dead = inj.is_dead();
    if dead && !*was_dead {
        let by_police = blame.blasts.iter().any(|&(at, t)| now - t < BLAME_WINDOW && at.distance(ptf.translation) < BLAST_RADIUS + 4.0);
        if by_police {
            banner.0 = Some(("WASTED", Color::srgb(0.85, 0.1, 0.1), 0.0, WASTED_FOR));
        }
        if infamy.heat > 0.0 || !police.is_empty() {
            info!("police: you died{}; stars cleared", if by_police { " at their hands" } else { "" });
            infamy.clear();
            for e in &police {
                commands.entity(e).try_despawn();
            }
        }
    }
    *was_dead = dead;
}

/// Tigers: run along the streets, stand and aim, kick back with each shot, flail when
/// knocked flying. And the helicopter's rotors and sirens.
#[allow(clippy::too_many_arguments)]
fn animate_cops(
    time: Res<Time>,
    assets: Res<PoliceAssets>,
    mut cops: Query<(&mut Cop, &Grabbable)>,
    puppets: Query<&Puppet>,
    mut players: Query<(&mut CopAnim, &mut AnimationPlayer, &mut AnimationTransitions)>,
    mut rotors: Query<(&Rotor, &mut Transform)>,
    mut sirens: Query<(&Siren, &mut Visibility)>,
) {
    let dt = time.delta_secs();
    let t = time.elapsed_secs();
    for (mut anim, mut player, mut transitions) in &mut players {
        let (clip, speed) = if let Ok((mut cop, g)) = cops.get_mut(anim.owner) {
            let fired = cop.fired > 0.0;
            cop.fired = (cop.fired - dt).max(0.0);
            let moving = g.vel.with_y(0.0).length();
            if cop.flying {
                (FLAIL, 1.0)
            } else if fired {
                (FIRE, 1.0)
            } else if cop.aiming || moving < 0.5 {
                (AIM, 1.0)
            } else {
                (RUN, (moving / COP_SPEED).clamp(0.4, 1.3))
            }
        } else if let Ok(p) = puppets.get(anim.owner) {
            if p.speed > 0.5 { (RUN, (p.speed / COP_SPEED).clamp(0.4, 1.3)) } else { (AIM, 1.0) }
        } else {
            continue;
        };
        let Some(&node) = assets.nodes.get(clip) else {
            continue;
        };
        if anim.playing != Some(clip) {
            let fade = if clip == FIRE { Duration::from_millis(40) } else { Duration::from_millis(160) };
            let active = transitions.play(&mut player, node, fade);
            if clip != FIRE {
                active.repeat();
            }
            anim.playing = Some(clip);
        }
        if let Some(active) = player.animation_mut(node) {
            active.set_speed(speed);
        }
    }
    for (r, mut tf) in &mut rotors {
        tf.rotation *= Quat::from_rotation_y(r.0 * dt);
    }
    let blink = (t * 4.0) as i32 % 2 == 0;
    for (s, mut v) in &mut sirens {
        *v = if s.0 == blink { Visibility::Inherited } else { Visibility::Hidden };
    }
}

/// Other players' police: drawn where they say.
fn remote_police(
    mut commands: Commands,
    time: Res<Time>,
    assets: Res<PoliceAssets>,
    remotes: Query<(Entity, &RemotePlayer)>,
    mut puppets: Query<(&mut Puppet, &mut Transform)>,
    mut shown: Local<HashMap<(Entity, u8), Entity>>,
) {
    let dt = time.delta_secs().max(1e-4);
    let mut seen = std::collections::HashSet::new();
    for (re, r) in &remotes {
        for c in &r.police {
            let key = (re, c.id);
            seen.insert(key);
            let rot = Quat::from_rotation_y(c.yaw);
            match shown.get(&key).and_then(|&e| puppets.get_mut(e).ok()) {
                Some((mut p, mut tf)) => {
                    let next = tf.translation.lerp(c.pos, 0.3);
                    let v = (next - tf.translation).with_y(0.0).length() / dt;
                    p.speed += (v - p.speed) * (6.0 * dt).min(1.0);
                    tf.translation = next;
                    tf.rotation = tf.rotation.slerp(rot, 0.3);
                }
                None => {
                    let e = commands.spawn((Puppet { speed: 0.0 }, Transform::from_translation(c.pos).with_rotation(rot), Visibility::default())).id();
                    if c.kind == 1 {
                        heli_visual(&mut commands, &assets, e);
                    } else {
                        cop_visual(&mut commands, &assets, e, c.id);
                    }
                    shown.insert(key, e);
                }
            }
        }
    }
    shown.retain(|key, e| {
        let keep = seen.contains(key);
        if !keep {
            commands.entity(*e).despawn();
        }
        keep
    });
}

/// Another player's cop or helicopter, and how fast it's going (for the run cycle).
#[derive(Component)]
struct Puppet {
    speed: f32,
}

/// A five-pointed star, white on clear, for the HUD (tinted per star).
fn star_image() -> Image {
    const N: u32 = 64;
    let mut data = vec![0u8; (N * N * 4) as usize];
    let points: Vec<Vec2> = (0..10)
        .map(|i| {
            let a = std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::PI / 5.0;
            let r = if i % 2 == 0 { 0.48 } else { 0.2 };
            Vec2::new(a.cos(), -a.sin()) * r + Vec2::splat(0.5)
        })
        .collect();
    let inside = |p: Vec2| {
        let mut c = false;
        for i in 0..points.len() {
            let (a, b) = (points[i], points[(i + 1) % points.len()]);
            if (a.y > p.y) != (b.y > p.y) && p.x < (b.x - a.x) * (p.y - a.y) / (b.y - a.y) + a.x {
                c = !c;
            }
        }
        c
    };
    for y in 0..N {
        for x in 0..N {
            // 4x supersampled edges.
            let mut cover = 0;
            for s in 0..4 {
                let p = Vec2::new((x as f32 + 0.25 + (s % 2) as f32 * 0.5) / N as f32, (y as f32 + 0.25 + (s / 2) as f32 * 0.5) / N as f32);
                cover += inside(p) as u32;
            }
            let i = ((y * N + x) * 4) as usize;
            data[i..i + 4].copy_from_slice(&[255, 255, 255, (cover * 255 / 4) as u8]);
        }
    }
    Image::new(Extent3d { width: N, height: N, depth_or_array_layers: 1 }, TextureDimension::D2, data, TextureFormat::Rgba8UnormSrgb, RenderAssetUsages::RENDER_WORLD)
}

fn setup_hud(mut commands: Commands, mut images: ResMut<Assets<Image>>) {
    let star = images.add(star_image());
    commands
        .spawn(Node { position_type: PositionType::Absolute, top: Val::Px(34.0), left: Val::Px(8.0), column_gap: Val::Px(2.0), ..default() })
        .with_children(|row| {
            for i in 0..5 {
                row.spawn((Star(i), ImageNode::new(star.clone()), Node { width: Val::Px(26.0), height: Val::Px(26.0), ..default() }));
            }
        });
    commands
        .spawn(Node {
            position_type: PositionType::Absolute,
            width: Val::Percent(100.0),
            height: Val::Percent(100.0),
            justify_content: JustifyContent::Center,
            align_items: AlignItems::Center,
            ..default()
        })
        .with_children(|c| {
            c.spawn((
                Banner,
                Text::new(""),
                TextFont { font_size: FontSize::Px(96.0), ..default() },
                TextColor(Color::NONE),
                TextShadow { offset: Vec2::splat(4.0), color: Color::srgba(0.0, 0.0, 0.0, 0.0) },
            ));
        });
}

fn show_hud(
    time: Res<Time>,
    mut infamy: ResMut<Infamy>,
    mut banner: ResMut<BannerState>,
    mut stars: Query<(&Star, &mut ImageNode)>,
    mut text: Single<(&mut Text, &mut TextColor, &mut TextShadow), With<Banner>>,
) {
    let dt = time.delta_secs();
    infamy.flash = (infamy.flash - dt).max(0.0);
    let lit = infamy.stars();
    let blink = infamy.flash > 0.0 && (time.elapsed_secs() * 6.0) as i32 % 2 == 0;
    for (s, mut img) in &mut stars {
        img.color = if s.0 < lit && !blink {
            Color::srgb(1.0, 0.82, 0.2)
        } else if s.0 < lit {
            Color::WHITE
        } else {
            Color::srgba(0.1, 0.1, 0.1, 0.35)
        };
    }
    let (ref mut t, ref mut color, ref mut shadow) = *text;
    match &mut banner.0 {
        Some((words, c, age, life)) => {
            *age += dt;
            let a = (*age / 0.3).min(1.0) * ((*life - *age) / 1.5).clamp(0.0, 1.0);
            if t.0 != *words {
                t.0 = words.to_string();
            }
            color.0 = c.with_alpha(a);
            shadow.color = Color::srgba(0.0, 0.0, 0.0, a * 0.8);
            if *age >= *life {
                banner.0 = None;
            }
        }
        None => {
            if !t.0.is_empty() {
                t.0.clear();
            }
        }
    }
}

/// Autopilot test "police": five stars at once; logs the response, and whether the
/// police got us (WASTED). Saves screenshots.
#[allow(clippy::too_many_arguments)]
pub fn debug_police(
    mut commands: Commands,
    time: Res<Time>,
    mut infamy: ResMut<Infamy>,
    banner: Res<BannerState>,
    mut rig: ResMut<crate::CamRig>,
    blame: Res<Blame>,
    mut cops: Query<&mut Transform, (With<Cop>, Without<Player>)>,
    helis: Query<&Transform, (With<Heli>, Without<Player>, Without<Cop>)>,
    player: Single<(&Transform, &Injuries), With<Player>>,
    mut stage: Local<(u32, f32)>,
    mut exit: MessageWriter<AppExit>,
) {
    let Ok(dir) = std::env::var("GRAPPLE_AUTOPILOT") else {
        return;
    };
    if std::env::var("GRAPPLE_AUTOPILOT_TEST").as_deref() != Ok("police") {
        return;
    }
    let shot = |commands: &mut Commands, name: &str| {
        commands
            .spawn(bevy::render::view::screenshot::Screenshot::primary_window())
            .observe(bevy::render::view::screenshot::save_to_disk(format!("{dir}/shot_{name}.png")));
    };
    let t = time.elapsed_secs();
    if (t - time.delta_secs()).floor() != t.floor() {
        info!("police test tick {t:.1}");
    }
    let (ptf, inj) = *player;
    let nearest = cops.iter().min_by(|a, b| a.translation.distance(ptf.translation).total_cmp(&b.translation.distance(ptf.translation)));
    match stage.0 {
        0 if t > 3.0 => {
            infamy.crime(5.5);
            info!("police test: {} stars", infamy.stars());
            stage.0 = 1;
        }
        1 if t > 8.0 && stage.1 == 0.0 => {
            // Bring them close, round the nearest intersections.
            let here = node_near(ptf.translation);
            let ahead = Vec3::new(-rig.yaw.sin(), 0.0, -rig.yaw.cos());
            for (i, mut tf) in cops.iter_mut().enumerate() {
                let n = here + [IVec2::X, IVec2::NEG_X, IVec2::Y, IVec2::NEG_Y][i % 4];
                tf.translation = intersection(n) + Vec3::new(i as f32, 0.0, 0.0);
                if i == 0 {
                    // One right in front of the camera, for a close look.
                    let at = ptf.translation + ahead * 9.0;
                    tf.translation = at.with_y(ground_height(at));
                }
            }
            stage.1 = 1.0;
        }
        1 if t > 9.8 && stage.1 == 1.0 => {
            shot(&mut commands, "tiger");
            stage.1 = 2.0;
        }
        1 if t > 14.0 => {
            stage.1 = 0.0;
            info!(
                "police test: {} cops (nearest {:.0} m), {} helicopter, {} rockets in flight",
                cops.iter().count(),
                nearest.map_or(-1.0, |c| c.translation.distance(ptf.translation)),
                helis.iter().count(),
                blame.rockets.len()
            );
            if let Some(c) = nearest {
                let d = c.translation - ptf.translation;
                rig.yaw = (-d.x).atan2(-d.z);
            }
            shot(&mut commands, "police");
            stage.0 = 2;
        }
        2 if inj.is_dead() && stage.1 == 0.0 => {
            stage.1 = t;
            info!("police test: died at {t:.1}s; banner {:?}", banner.0.map(|b| b.0));
        }
        2 if stage.1 > 0.0 && t > stage.1 + 1.0 => {
            shot(&mut commands, "wasted");
            info!("police test: stars now {}, police left {}", infamy.stars(), cops.iter().count() + helis.iter().count());
            stage.0 = 3;
            stage.1 = t;
        }
        2 if t > 60.0 => {
            info!("police test: still alive after a minute");
            stage.0 = 9;
        }
        3 if t > stage.1 + 1.0 => stage.0 = 9,
        9 => {
            exit.write(AppExit::Success);
            stage.0 = 10;
        }
        _ => {}
    }
}
