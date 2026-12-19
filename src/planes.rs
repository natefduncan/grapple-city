//! Planes: light aircraft circling above the rooftops (two at the usual density).
//!
//! A plane cruises just under the clouds, wandering, and turns back for the middle when
//! it nears the edge of the map. It climbs over anything tall in its way, but a rope can
//! drag it down (it's heavy, though: hook one and mostly it takes you for a ride). It
//! counts as a car for collisions (see traffic::CarColliders), so you bump off it, people
//! are knocked down by it, and rockets hit it. If it hits a building, the ground or the
//! other plane, or takes a rocket, it blows up, and a new one comes in at the edge of the
//! map a little later.
//!
//! The model is made here out of boxes. In multiplayer the host flies the real planes
//! (as with cars, see world.rs) and streams them; followers fly their copies along and
//! ease them onto the host's. A follower's rope pulls on the host's plane through
//! world::TowOut (planes carry a network id in their `Grabbable`).

use bevy::prelude::*;
use rand::Rng;

use crate::{
    city::City,
    debris::{self, DebrisAssets, MeshParts},
    minimap::MapDot,
    net::{NetEvent, Outbox},
    streets::ground_height,
    tow::Grabbable,
    traffic::{CarBox, CarColliders, CarHits},
    weapons::Blasts,
    wire::{Reader, Writer},
    world::{Extras, GoneIn, Mirror, Shared, GONE_HIJACKED, GONE_PLANE, TAG_PLANE},
    BLOCKS, BLOCK_SIZE,
};

const SPEED: f32 = 34.0;
/// Cruising height: above the tallest towers, below the clouds.
const ALTITUDE: f32 = 168.0;
/// Fastest turn, rad/s.
const TURN_RATE: f32 = 0.35;
/// How quickly a plane gets back on course after being pulled about (1/s).
const RECOVER: f32 = 0.5;
/// Relative to the player's (a car is 8).
pub(crate) const MASS: f32 = 60.0;
/// A hit this hard (m/s, as cars count it) brings a plane down: a rocket does.
const DESTROY_IMPACT: f32 = 30.0;
/// A new plane comes in this long after one is lost.
const RESPAWN_AFTER: f32 = 6.0;
const SEND_EVERY: f32 = 0.1;
/// Rocket id used for a crash's explosion over the network (no rocket has it).
pub const CRASH_BLAST: u32 = u32::MAX;
const EDGE: f32 = BLOCKS as f32 * BLOCK_SIZE * 0.5;

/// The plane's boxes, for collisions: (centre offset, half size). Nose is -Z.
pub(crate) const BOXES: [(Vec3, Vec3); 2] = [
    (Vec3::new(0.0, 0.0, 0.0), Vec3::new(1.0, 1.1, 7.2)),
    (Vec3::new(0.0, -0.2, -0.5), Vec3::new(8.0, 0.3, 1.3)),
];
/// Points that must stay out of buildings: nose, tail, wingtips, belly.
const PROBES: [Vec3; 5] = [
    Vec3::new(0.0, 0.0, -7.6),
    Vec3::new(0.0, 2.5, 6.5),
    Vec3::new(8.0, -0.2, -0.5),
    Vec3::new(-8.0, -0.2, -0.5),
    Vec3::new(0.0, -1.1, 0.0),
];

#[derive(Component)]
pub struct Plane {
    pub id: u16,
    /// Where it's heading (yaw), and the point it's making for.
    heading: f32,
    goal: Vec2,
    /// Followers: the host's latest word (position, rotation).
    target: Option<(Vec3, Quat)>,
    /// Seconds along the airport circuit, for the two runway aircraft.
    airport_time: Option<f32>,
}

#[derive(Resource)]
pub(crate) struct PlaneAssets {
    /// assets/planes/plane.glb, made in art/police.blend.
    scene: Handle<WorldAsset>,
    trim: [Handle<StandardMaterial>; 3],
    red: Handle<StandardMaterial>,
    green: Handle<StandardMaterial>,
}

/// On a plane model: the trim colour to paint it once it has spawned.
#[derive(Component)]
struct Paint(Handle<StandardMaterial>);

impl Plane {
    pub(crate) fn id(&self) -> u16 {
        self.id
    }
}

/// Planes someone took over in flight (see vehicles.rs), and when: their records are
/// ignored for a moment, so a follower's mirror doesn't bring them back before the host
/// hears. (The host sends for a replacement on its own: it's a plane short.)
#[derive(Resource, Default)]
pub(crate) struct Hijacked(pub std::collections::HashMap<u16, f32>);
const HIJACK_MEMORY: f32 = 4.0;

/// The host: planes due to come in, as seconds to wait.
#[derive(Resource, Default)]
struct Due(Vec<f32>);

pub struct PlanesPlugin;

impl Plugin for PlanesPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(Due(Vec::new()))
            .init_resource::<Hijacked>()
            .add_systems(Startup, setup_planes)
            .add_observer(paint_planes)
            .add_systems(
                Update,
                (mirror_planes, gone_planes, spawn_due, fly_planes, send_planes)
                    .chain()
                    .after(crate::traffic::drive_cars)
                    .before(crate::simulate),
            )
            .add_systems(
                Update,
                damage_planes.after(crate::weapons::explode).before(crate::traffic::damage_cars),
            );
    }
}

fn setup_planes(mut commands: Commands, assets_server: Res<AssetServer>, mut materials: ResMut<Assets<StandardMaterial>>) {
    let mut mat = |c: Color| materials.add(StandardMaterial { base_color: c, perceptual_roughness: 0.45, ..default() });
    let trim = [Color::srgb(0.8, 0.15, 0.12), Color::srgb(0.12, 0.3, 0.7), Color::srgb(0.95, 0.65, 0.1)].map(&mut mat);
    let light = |c: LinearRgba, materials: &mut Assets<StandardMaterial>| {
        materials.add(StandardMaterial { base_color: Color::BLACK, emissive: c * 3000.0, ..default() })
    };
    commands.insert_resource(PlaneAssets {
        scene: assets_server.load(GltfAssetLabel::Scene(0).from_asset("planes/plane.glb")),
        trim,
        red: light(LinearRgba::rgb(1.0, 0.05, 0.02), &mut materials),
        green: light(LinearRgba::rgb(0.05, 1.0, 0.1), &mut materials),
    });
}

/// Brings in a plane. Its id picks the colour of its trim.
fn spawn_plane(commands: &mut Commands, assets: &PlaneAssets, id: u16, at: Vec3, heading: f32) -> Entity {
    let dir = Vec3::new(heading.cos(), 0.0, heading.sin());
    let mut g = Grabbable::new(MASS, 6.5);
    g.vel = dir * SPEED;
    g.net = Some(id);
    let e = commands
        .spawn((
            Plane { id, heading, goal: Vec2::ZERO, target: None, airport_time: None },
            g,
            MapDot { color: Color::srgb(0.4, 0.85, 1.0), size: 9.0 },
            Transform::from_translation(at).looking_to(dir, Vec3::Y),
            Visibility::default(),
        ))
        .id();
    plane_visual(commands, assets, e, id as u8);
    e
}

/// Dresses `parent` as a plane (facing -Z); `paint` picks the colour of its trim.
pub(crate) fn plane_visual(commands: &mut Commands, assets: &PlaneAssets, parent: Entity, paint: u8) {
    let trim = assets.trim[paint as usize % 3].clone();
    commands.entity(parent).with_children(|b| {
        b.spawn((WorldAssetRoot(assets.scene.clone()), Transform::default(), Paint(trim)));
    });
}

/// Paints each plane's trim once its model has spawned, and lights its wingtips.
fn paint_planes(
    ready: On<bevy::world_serialization::WorldInstanceReady>,
    paints: Query<&Paint>,
    assets: Res<PlaneAssets>,
    children: Query<&Children>,
    mut meshes: Query<(&mut MeshMaterial3d<StandardMaterial>, &bevy::gltf::GltfMaterialName)>,
) {
    let Ok(paint) = paints.get(ready.entity) else {
        return;
    };
    for e in children.iter_descendants(ready.entity) {
        if let Ok((mut mat, name)) = meshes.get_mut(e) {
            match name.0.as_str() {
                "Trim" => mat.0 = paint.0.clone(),
                "NavRed" => mat.0 = assets.red.clone(),
                "NavGreen" => mat.0 = assets.green.clone(),
                _ => {}
            }
        }
    }
}

/// A point to make for, somewhere over the city.
fn new_goal(rng: &mut impl Rng) -> Vec2 {
    Vec2::new(rng.random_range(-0.6..0.6), rng.random_range(-0.6..0.6)) * EDGE
}

/// The host: brings in planes that are due, from the edge of the map, keeping to the
/// density (see density.rs): more are sent for, or the furthest out leave, when it
/// changes. (Followers drop those when the host stops mentioning them.)
fn spawn_due(
    mut commands: Commands,
    time: Res<Time>,
    shared: Res<Shared>,
    density: Res<crate::density::Density>,
    assets: Res<PlaneAssets>,
    mut due: ResMut<Due>,
    planes: Query<(Entity, &Plane, &Transform)>,
) {
    if !shared.host {
        return;
    }
    let want = density.count(crate::density::PLANES);
    let count = planes.iter().count();
    if count > want {
        let mut far: Vec<(f32, Entity)> = planes.iter().map(|(e, _, tf)| (-tf.translation.xz().length(), e)).collect();
        far.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (_, e) in far.into_iter().take(count - want) {
            commands.entity(e).despawn();
        }
    }
    // Never more than wanted, coming or here; and send for any that are missing.
    due.0.truncate(want.saturating_sub(count));
    while count + due.0.len() < want {
        let wait = 1.0 + due.0.len() as f32 * 2.5;
        due.0.push(wait);
    }
    let dt = time.delta_secs();
    let mut rng = rand::rng();
    let mut used: Vec<u16> = planes.iter().map(|(_, p, _)| p.id).collect();
    let mut next = used.iter().copied().max().map_or(2, |id| id.saturating_add(1).max(2));
    due.0.retain_mut(|t| {
        *t -= dt;
        if *t > 0.0 {
            return true;
        }
        if let Some(lane) = (0..2).find(|id| !used.contains(id)) {
            let phase = if lane == 0 { 0.0 } else { 73.0 };
            let at = crate::regions::airport_position(lane, phase);
            let forward = crate::regions::airport_position(lane, phase + 0.1) - at;
            let e = spawn_plane(&mut commands, &assets, lane, at, forward.z.atan2(forward.x));
            commands.entity(e).insert(Plane { id: lane, heading: forward.z.atan2(forward.x), goal: Vec2::ZERO, target: None, airport_time: Some(phase) });
            used.push(lane);
            return false;
        }
        let a = rng.random_range(0.0..std::f32::consts::TAU);
        let at = Vec3::new(a.cos() * EDGE * 1.15, ALTITUDE + rng.random_range(-4.0..4.0), a.sin() * EDGE * 1.15);
        // Heading in, across the middle.
        let inward = (-at.xz()).normalize();
        let heading = inward.y.atan2(inward.x) + rng.random_range(-0.4..0.4);
        spawn_plane(&mut commands, &assets, next, at, heading);
        next += 1;
        false
    });
}

/// Is any part of the plane inside a building or under the ground?
pub(crate) fn crashed(city: &City, tf: &Transform) -> bool {
    PROBES.iter().any(|&p| {
        let p = tf.transform_point(p);
        p.y < ground_height(p) || city.boxes_near(p).any(|&(min, max)| p.cmpge(min).all() && p.cmple(max).all())
    })
}

#[allow(clippy::too_many_arguments)]
fn fly_planes(
    mut commands: Commands,
    time: Res<Time>,
    city: Res<City>,
    shared: Res<Shared>,
    mut colliders: ResMut<CarColliders>,
    mut planes: Query<(Entity, &mut Plane, &mut Grabbable, &mut Transform)>,
    mut crash: CrashParams,
) {
    let dt = time.delta_secs().min(0.05);
    let mut rng = rand::rng();
    let mut lost: Vec<Entity> = Vec::new();
    for (e, mut plane, mut g, mut tf) in &mut planes {
        let tug = g.tug;
        g.tug = Vec3::ZERO;
        if !shared.host {
            // Fly along, and ease onto where the host says it is.
            tf.translation += g.vel * dt;
            if let Some((pos, rot)) = plane.target {
                let off = pos - tf.translation;
                tf.translation += if off.length() > 30.0 { off } else { off * (4.0 * dt).min(1.0) };
                tf.rotation = tf.rotation.slerp(rot, (6.0 * dt).min(1.0));
            }
        } else if let Some(phase) = plane.airport_time {
            let previous = crate::regions::airport_position(plane.id, phase);
            let next_phase = (phase + dt).rem_euclid(crate::regions::FLIGHT_DURATION);
            let next = crate::regions::airport_position(plane.id, next_phase);
            let offset = tf.translation - previous;
            let wanted = next + offset * (-dt).exp() + tug * dt;
            g.vel = (wanted - tf.translation) / dt.max(1e-4);
            tf.translation = wanted;
            let direction = crate::regions::airport_position(plane.id, next_phase + 0.15) - crate::regions::airport_position(plane.id, next_phase - 0.15);
            let direction = direction.normalize_or(tf.forward().as_vec3());
            plane.heading = direction.z.atan2(direction.x);
            let rotation = Transform::default().looking_to(direction, Vec3::Y).rotation;
            tf.rotation = tf.rotation.slerp(rotation, (6.0 * dt).min(1.0));
            plane.airport_time = Some(next_phase);
            if crashed(&city, &tf) {
                lost.push(e);
            }
        } else {
            let pos = tf.translation;
            // Pick a new point to make for when it's reached, or when nearing the edge.
            let near_edge = pos.x.abs() > EDGE * 0.85 || pos.z.abs() > EDGE * 0.85;
            if plane.goal == Vec2::ZERO || pos.xz().distance(plane.goal) < 60.0 || (near_edge && plane.goal.length() > EDGE * 0.7) {
                plane.goal = new_goal(&mut rng);
            }
            let want = plane.goal - pos.xz();
            let want = want.y.atan2(want.x);
            let turn = (want - plane.heading + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI;
            let yaw_rate = turn.clamp(-TURN_RATE, TURN_RATE);
            plane.heading += yaw_rate * dt;
            let fwd = Vec3::new(plane.heading.cos(), 0.0, plane.heading.sin());
            // Climb over anything tall ahead, otherwise hold height.
            let mut height = ALTITUDE;
            for d in [20.0, 45.0, 70.0] {
                let ahead = pos + fwd * d;
                for &(_, max) in city.boxes_near(ahead) {
                    height = height.max(max.y + 12.0);
                }
            }
            let desired = fwd * SPEED + Vec3::Y * ((height - pos.y) * 0.4).clamp(-8.0, 12.0);
            // Rope pulls knock it off course; it comes back gradually.
            g.vel = g.vel.lerp(desired, 1.0 - (-RECOVER * dt).exp());
            tf.translation += g.vel * dt;
            let bank = Quat::from_rotation_z(-yaw_rate * 1.6);
            let face = Transform::default().looking_to(g.vel.normalize_or(fwd), Vec3::Y).rotation * bank;
            tf.rotation = tf.rotation.slerp(face, (3.0 * dt).min(1.0));
            if crashed(&city, &tf) {
                lost.push(e);
            }
        }
        for (offset, half) in BOXES {
            colliders.0.push(CarBox { center: tf.transform_point(offset), rot: tf.rotation, half, vel: g.vel, entity: e });
        }
    }
    // Two planes meeting.
    if shared.host {
        let all: Vec<(Entity, Vec3)> = planes.iter().map(|(e, _, _, tf)| (e, tf.translation)).collect();
        for (i, a) in all.iter().enumerate() {
            for b in &all[i + 1..] {
                if a.1.distance(b.1) < 12.0 {
                    lost.extend([a.0, b.0]);
                }
            }
        }
    }
    lost.sort();
    lost.dedup();
    for e in lost {
        if let Ok((_, plane, g, tf)) = planes.get(e) {
            destroy(&mut commands, &mut crash, e, plane.id, tf.translation, g.vel);
        }
    }
}

#[derive(bevy::ecs::system::SystemParam)]
struct CrashParams<'w, 's> {
    blasts: ResMut<'w, Blasts>,
    outbox: ResMut<'w, Outbox>,
    due: ResMut<'w, Due>,
    parts: MeshParts<'w, 's>,
    children: Query<'w, 's, &'static Children>,
    debris_assets: Res<'w, DebrisAssets>,
}

/// The host: a plane is lost. It blows up (for everyone: the blast goes out like a
/// rocket's), breaks apart, and another is sent for.
fn destroy(commands: &mut Commands, crash: &mut CrashParams, e: Entity, id: u16, at: Vec3, vel: Vec3) {
    crash.blasts.0.push(at);
    crash.outbox.0.push(NetEvent::Explode { rocket: CRASH_BLAST, at });
    crash.outbox.0.push(NetEvent::Gone { what: GONE_PLANE, id, vel });
    break_up(commands, &crash.parts, &crash.children, &crash.debris_assets, e, at, vel);
    crash.due.0.push(RESPAWN_AFTER);
}

fn break_up(commands: &mut Commands, parts: &MeshParts, children: &Query<&Children>, assets: &DebrisAssets, e: Entity, at: Vec3, vel: Vec3) {
    let mut rng = rand::rng();
    debris::shatter(commands, parts, children, e, vel * 0.6, 14.0, 0.8, &mut rng);
    debris::burst(commands, assets, None, at, vel * 0.3, 0, 0.0, &mut rng);
    commands.entity(e).despawn();
}

/// The host: rockets and rams. Anything that would wreck a car brings a plane down.
fn damage_planes(
    mut commands: Commands,
    shared: Res<Shared>,
    hits: Res<CarHits>,
    mut planes: Query<(&Plane, &mut Grabbable, &Transform)>,
    mut crash: CrashParams,
) {
    let mut lost: Vec<(Entity, u16, Vec3, Vec3)> = Vec::new();
    for &(e, impact, vel) in &hits.0 {
        let Ok((plane, mut g, tf)) = planes.get_mut(e) else {
            continue;
        };
        g.vel += vel / MASS;
        if shared.host && impact >= DESTROY_IMPACT && !lost.iter().any(|l| l.0 == e) {
            lost.push((e, plane.id, tf.translation, g.vel));
        }
    }
    for (e, id, at, vel) in lost {
        destroy(&mut commands, &mut crash, e, id, at, vel);
    }
}

/// Followers: planes the host lost. Everyone: planes someone else hijacked.
#[allow(clippy::too_many_arguments)]
fn gone_planes(
    mut commands: Commands,
    time: Res<Time>,
    mut hijacked: ResMut<Hijacked>,
    mut gone: ResMut<GoneIn>,
    planes: Query<(Entity, &Plane, &Transform)>,
    parts: MeshParts,
    children: Query<&Children>,
    assets: Res<DebrisAssets>,
) {
    let now = time.elapsed_secs();
    hijacked.0.retain(|_, t| now - *t < HIJACK_MEMORY);
    gone.0.retain(|&(what, id, vel)| {
        if what == GONE_HIJACKED {
            // Someone else is flying it now: it just leaves.
            hijacked.0.insert(id, now);
            if let Some((e, ..)) = planes.iter().find(|(_, p, _)| p.id == id) {
                commands.entity(e).despawn();
            }
            return false;
        }
        if what != GONE_PLANE {
            return true;
        }
        if let Some((e, _, tf)) = planes.iter().find(|(_, p, _)| p.id == id) {
            break_up(&mut commands, &parts, &children, &assets, e, tf.translation, vel);
        }
        false
    });
}

/// Record: kind 0, id, heading, position, rotation, velocity.
fn write_plane(p: &Plane, g: &Grabbable, tf: &Transform, w: &mut Writer) {
    w.u8(0);
    w.u16(p.id);
    w.f32(p.heading);
    w.vec3(tf.translation);
    w.quat(tf.rotation);
    w.vec3(g.vel);
    w.f32(p.airport_time.unwrap_or(-1.0));
}

fn read_plane(bytes: &[u8]) -> Option<(u16, f32, Vec3, Quat, Vec3, Option<f32>)> {
    let mut r = Reader(bytes);
    if r.u8()? != 0 {
        return None;
    }
    let (id, heading, pos, rot, vel) = (r.u16()?, r.f32()?, r.vec3()?, r.quat()?.normalize(), r.vec3()?);
    let phase = r.f32()?;
    let rec = (id, heading, pos, rot, vel, (phase.is_finite() && phase >= 0.0).then_some(phase));
    (rec.2.is_finite() && rec.4.is_finite() && rec.3.is_finite()).then_some(rec)
}

fn send_planes(
    time: Res<Time>,
    shared: Res<Shared>,
    mut extras: ResMut<Extras>,
    planes: Query<(&Plane, &Grabbable, &Transform)>,
    mut timer: Local<f32>,
) {
    *timer -= time.delta_secs();
    if !shared.host || *timer > 0.0 {
        return;
    }
    *timer = SEND_EVERY;
    for (p, g, tf) in &planes {
        let mut w = Writer::default();
        write_plane(p, g, tf, &mut w);
        extras.0.push((TAG_PLANE, w.0));
    }
}

/// Followers: the host's planes replace ours; keep our copies on course.
#[allow(clippy::too_many_arguments)]
fn mirror_planes(
    mut commands: Commands,
    time: Res<Time>,
    shared: Res<Shared>,
    assets: Res<PlaneAssets>,
    mut mirror: ResMut<Mirror>,
    mut planes: Query<(Entity, &mut Plane, &mut Grabbable)>,
    mut heard: Local<std::collections::HashMap<u16, f32>>,
    mut was_host: Local<bool>,
    hijacked: Res<Hijacked>,
) {
    let now = time.elapsed_secs();
    let mut records = Vec::new();
    mirror.extra.retain(|(tag, bytes)| {
        if *tag != TAG_PLANE {
            return true;
        }
        records.extend(read_plane(bytes));
        false
    });
    if shared.host {
        *was_host = true;
        heard.clear();
        return;
    }
    if *was_host {
        *was_host = false;
        for (e, ..) in &planes {
            commands.entity(e).despawn();
        }
        return;
    }
    for (id, heading, pos, rot, vel, airport_time) in records {
        if hijacked.0.contains_key(&id) {
            continue;
        }
        heard.insert(id, now);
        match planes.iter_mut().find(|(_, p, _)| p.id == id) {
            Some((_, mut p, mut g)) => {
                p.heading = heading;
                p.airport_time = airport_time;
                p.target = Some((pos, rot));
                g.vel = vel;
            }
            None => {
                let e = spawn_plane(&mut commands, &assets, id, pos, heading);
                commands.entity(e).insert((Transform::from_translation(pos).with_rotation(rot), Plane { id, heading, goal: Vec2::ZERO, target: Some((pos, rot)), airport_time }));
            }
        }
    }
    for (e, p, _) in &planes {
        if shared.forgotten(heard.get(&p.id), now) {
            commands.entity(e).despawn();
            heard.remove(&p.id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn airport_circuit_clears_ground() {
        let city = crate::city::test_city();
        for lane in 0..2 {
            for step in 0..1600 {
                let t = step as f32 * 0.1;
                let p = crate::regions::airport_position(lane, t);
                let dir = crate::regions::airport_position(lane, t + 0.15) - crate::regions::airport_position(lane, t - 0.15);
                let tf = Transform::from_translation(p).looking_to(dir.normalize_or(Vec3::Z), Vec3::Y);
                assert!(!crashed(&city, &tf), "lane {lane} hits terrain at {t}: {p}");
            }
        }
    }

    #[test]
    fn plane_record_round_trip() {
        let p = Plane { id: 7, heading: 1.25, goal: Vec2::ZERO, target: None, airport_time: Some(42.0) };
        let mut g = Grabbable::new(MASS, 6.5);
        g.vel = Vec3::new(30.0, 1.0, -5.0);
        let tf = Transform::from_xyz(100.0, 168.0, -40.0).looking_to(Vec3::X, Vec3::Y);
        let mut w = Writer::default();
        write_plane(&p, &g, &tf, &mut w);
        let (id, heading, pos, rot, vel, airport_time) = read_plane(&w.0).unwrap();
        assert_eq!(airport_time, p.airport_time);
        assert_eq!((id, heading, pos, vel), (7, 1.25, tf.translation, g.vel));
        assert!(rot.angle_between(tf.rotation) < 1e-3);
    }
}

/// Autopilot test "planes": looks at a plane, hooks it and rides along, then flies it
/// into a tower. Logs what happened and saves screenshots.
#[allow(clippy::too_many_arguments)]
pub fn debug_planes(
    mut commands: Commands,
    time: Res<Time>,
    city: Res<City>,
    mut rig: ResMut<crate::CamRig>,
    mut grapple: ResMut<crate::Grapple>,
    mut planes: Query<(Entity, &Plane, &mut Transform, &Grabbable), Without<crate::Player>>,
    mut player: Single<(&mut crate::Player, &mut Transform), Without<Plane>>,
    mut stage: Local<(u32, Vec3)>,
    mut exit: MessageWriter<AppExit>,
) {
    let Ok(dir) = std::env::var("GRAPPLE_AUTOPILOT") else {
        return;
    };
    if std::env::var("GRAPPLE_AUTOPILOT_TEST").as_deref() != Ok("planes") {
        return;
    }
    let shot = |commands: &mut Commands, name: &str| {
        commands
            .spawn(bevy::render::view::screenshot::Screenshot::primary_window())
            .observe(bevy::render::view::screenshot::save_to_disk(format!("{dir}/shot_{name}.png")));
    };
    let t = time.elapsed_secs();
    let (ref mut p, ref mut ptf) = *player;
    let look = |rig: &mut crate::CamRig, d: Vec3| {
        rig.yaw = (-d.x).atan2(-d.z);
        rig.pitch = -(d.y / d.length()).asin() * 0.8;
    };
    match stage.0 {
        0 if t > 5.0 => {
            let Some((e, _, tf, g)) = planes.iter().next() else {
                info!("planes test: no planes");
                stage.0 = 9;
                return;
            };
            // Hang in the air beside its path, 25 m off.
            let side = g.vel.cross(Vec3::Y).normalize();
            ptf.translation = tf.translation + g.vel.normalize() * 40.0 + side * 25.0 - Vec3::Y * 6.0;
            p.vel = Vec3::ZERO;
            look(&mut rig, tf.translation - ptf.translation);
            info!("planes test: {} planes; looking at one at {}", planes.iter().count(), tf.translation);
            shot(&mut commands, "plane");
            *grapple = crate::Grapple::Flying {
                pos: ptf.translation,
                target: tf.translation,
                body: Some(crate::tow::Hooked::new(crate::tow::Body { entity: e, kind: crate::tow::Kind::Prop, local: Vec3::ZERO, mass: MASS })),
            };
            stage.1 = ptf.translation;
            stage.0 = 1;
        }
        1 if t > 7.5 => {
            let hooked = matches!(*grapple, crate::Grapple::Attached { body: Some(_), .. });
            info!("planes test: rope on the plane: {hooked}; we've moved {:.0} m at {:.0} m/s", ptf.translation.distance(stage.1), p.vel.length());
            if let Some((_, _, tf, _)) = planes.iter().next() {
                look(&mut rig, tf.translation - ptf.translation);
            }
            shot(&mut commands, "ride");
            *grapple = crate::Grapple::Idle;
            // Put the plane into the nearest tower.
            if let Some((_, _, mut tf, _)) = planes.iter_mut().next() {
                let (min, max) = city.boxes_near(Vec3::ZERO).fold((Vec3::ZERO, Vec3::ZERO), |a, &b| if b.1.y > a.1.y { b } else { a });
                tf.translation = (min + max) * 0.5;
                info!("planes test: flying it into the tower at {}", tf.translation);
            }
            stage.0 = 2;
        }
        2 if t > 8.5 => {
            info!("planes test: planes now {}", planes.iter().count());
            stage.0 = 3;
        }
        3 if t > 16.0 => {
            info!("planes test: after waiting, planes {}", planes.iter().count());
            stage.0 = 9;
        }
        9 => {
            exit.write(AppExit::Success);
            stage.0 = 10;
        }
        _ => {}
    }
}
