//! Stealing cars and planes.
//!
//! Walk up to a car (or one of the planes parked at the edge of the map) and press G
//! (□ on a controller) to get in; press it again to get out. A stolen vehicle is yours:
//! it leaves the traffic (or the airfield) for everyone and you drive it here, with
//! arcade physics: W/S throttle and brake, A/D steer, Space handbrake. A plane flies
//! where the camera looks; W/S for more or less throttle, and it needs speed to take
//! off. Both webs and the bazooka still work: the ropes pull on the vehicle (a little:
//! it's heavy). While inside you can't be hurt; if the vehicle is wrecked you're thrown
//! out where it was.
//!
//! In multiplayer your vehicle travels with your player (see net.rs: `RideInfo`), and
//! other players see you drawn as it. Taking a car or plane tells everyone (a
//! world::Gone event), so it disappears from their traffic or airfield too.

use std::collections::HashMap;

use bevy::prelude::*;

use crate::{
    city::City,
    debris::{self, DebrisAssets, MeshParts},
    injury::Injuries,
    minimap::MapDot,
    net::{NetEvent, Outbox, RemotePlayer},
    pad::Pad,
    planes::{self, PlaneAssets},
    regions::{self, Boat, BoatFleet},
    streets::{ground_height, push_sphere_out_of_aabb},
    traffic::{self, Car, CarAssets, CarBox, CarColliders, CarHits, CarRespawns},
    weapons::Blasts,
    world::{GoneIn, Shared, GONE_CAR, GONE_PARKED, GONE_BOAT},
    Player, PlayerBody, GRAVITY,
};

pub const RIDE_CAR: u8 = 1;
pub const RIDE_PLANE: u8 = 2;
pub const RIDE_BOAT: u8 = 3;
const BOAT_REACH: f32 = 8.0;
const BOAT_SPEED: f32 = 26.0;
const BOAT_HEALTH: f32 = 100.0;

/// How close you have to be to get in.
const CAR_REACH: f32 = 4.5;
const PLANE_REACH: f32 = 10.0;
/// Cars.
const CAR_TOP_SPEED: f32 = 36.0;
const CAR_REVERSE: f32 = 12.0;
const CAR_ACCEL: f32 = 15.0;
const CAR_BRAKE: f32 = 28.0;
const CAR_HEALTH: f32 = 100.0;
/// Planes.
const PLANE_TOP_SPEED: f32 = 62.0;
const TAKE_OFF: f32 = 26.0;
const STALL: f32 = 20.0;
const PLANE_HEALTH: f32 = 60.0;
/// A plane's wheels: its origin sits this far above the ground when parked.
const GEAR: f32 = 1.6;
/// How much of what the ropes do reaches the vehicle.
const ROPE_SHARE_CAR: f32 = 0.35;
const ROPE_SHARE_PLANE: f32 = 0.06;
/// Abandoned vehicles go when this old and nobody's near.
const ABANDONED_FOR: f32 = 90.0;
/// A parked plane is replaced this long after it's taken.
const PARKED_RETURN: f32 = 60.0;
const PARKED: [(Vec3, Vec3); 6] = crate::regions::PARKED_PLANES;

/// What other players need to draw your vehicle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RideInfo {
    pub kind: u8,
    pub model: u8,
    pub paint: u8,
    pub rot: Quat,
}

/// The vehicle we're in, if any.
#[derive(Resource, Default)]
pub struct Riding(pub Option<Ride>);

#[derive(Clone, Copy, Debug)]
pub struct Ride {
    pub entity: Entity,
    pub info: RideInfo,
    /// Where we put the player, and how fast, before the physics ran (see `absorb`).
    pos: Vec3,
    vel: Vec3,
}

impl Riding {
    pub fn info(&self) -> Option<RideInfo> {
        self.0.map(|r| r.info)
    }
    pub fn entity(&self) -> Option<Entity> {
        self.0.map(|r| r.entity)
    }
}

/// A stolen car or plane (ours: no one else has it).
#[derive(Component)]
pub struct Driven {
    kind: u8,
    model: u8,
    paint: u8,
    pub vel: Vec3,
    health: f32,
    /// Cars: half the size of the box, which sits on the street.
    half: Vec3,
    /// Cars: heading (rotation about Y; 0 faces -Z).
    yaw: f32,
    /// Planes: airspeed.
    speed: f32,
    /// Planes: the way it's flying (the model leans and lags behind this).
    dir: Vec3,
    grounded: bool,
    /// How long nobody has been in it.
    idle: f32,
}

/// A plane waiting at the edge of the map.
#[derive(Component)]
struct Parked(u8);

/// The "press G" hint.
#[derive(Component)]
struct Prompt;

pub struct VehiclesPlugin;

impl Plugin for VehiclesPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Riding>()
            .init_resource::<ParkedReturn>()
            .add_systems(Startup, setup_prompt)
            .add_systems(Update, (taken, park_planes, prompt, remote_rides))
            .add_systems(
                Update,
                (enter_exit, drive)
                    .chain()
                    .after(crate::grapple_input)
                    .after(traffic::drive_cars)
                    .after(regions::animate_boats)
                    .before(crate::simulate),
            )
            .add_systems(Update, absorb.after(crate::simulate).before(crate::pedestrians::collide))
            .add_systems(Update, damage_driven.after(crate::weapons::explode).before(traffic::damage_cars));
    }
}

/// Where the player sits, relative to the vehicle's Transform.
fn seat(kind: u8) -> Vec3 {
    match kind { RIDE_CAR | RIDE_BOAT => Vec3::Y, _ => Vec3::ZERO }
}

fn yaw_of(rot: Quat) -> f32 {
    let f = rot * Vec3::NEG_Z;
    (-f.x).atan2(-f.z)
}

fn forward(yaw: f32) -> Vec3 {
    Vec3::new(-yaw.sin(), 0.0, -yaw.cos())
}

#[allow(clippy::too_many_arguments)]
fn enter_exit(
    mut commands: Commands,
    keys: Res<ButtonInput<KeyCode>>,
    gamepads: Query<&Gamepad>,
    shared: Res<Shared>,
    mut riding: ResMut<Riding>,
    mut outbox: ResMut<Outbox>,
    mut respawns: ResMut<CarRespawns>,
    mut returning: ResMut<ParkedReturn>,
    mut boat_fleet: ResMut<BoatFleet>,
    mut infamy: ResMut<crate::police::Infamy>,
    mut player: Single<(&mut Player, &mut Transform, &mut Injuries)>,
    mut body: Single<&mut Visibility, With<PlayerBody>>,
    cars: Query<(Entity, &Car, &Transform), Without<Player>>,
    parked: Query<(Entity, &Parked, &Transform), Without<Player>>,
    boats: Query<(Entity, &Boat, &Transform), Without<Player>>,
    mut driven: Query<(Entity, &mut Driven, &Transform), Without<Player>>,
) {
    let pressed = keys.just_pressed(KeyCode::KeyG) || gamepads.iter().any(|g| g.just_pressed(GamepadButton::West));
    if !pressed {
        return;
    }
    let (ref mut p, ref mut ptf, ref mut inj) = *player;
    if let Some(ride) = riding.0.take() {
        // Out, beside it.
        if let Ok((_, d, tf)) = driven.get(ride.entity) {
            let side = tf.rotation * Vec3::X * if d.kind == RIDE_CAR { d.half.x + 1.2 } else { 3.0 };
            ptf.translation = tf.translation + side + Vec3::Y * 1.2;
            p.vel = d.vel * 0.6;
        }
        p.grounded = false;
        inj.shield(1.0);
        **body = Visibility::Inherited;
        return;
    }
    if inj.is_dead() {
        return;
    }
    let me = ptf.translation;
    // The nearest thing to get into.
    enum Pick {
        Car(Entity),
        Parked(Entity, u8),
        Boat(Entity),
        Driven(Entity),
    }
    let mut best: Option<(f32, Pick)> = None;
    let mut consider = |d: f32, reach: f32, pick: Pick| {
        if d < reach && best.as_ref().is_none_or(|(b, _)| d < *b) {
            best = Some((d, pick));
        }
    };
    for (e, _, tf) in &cars {
        consider(tf.translation.distance(me), CAR_REACH, Pick::Car(e));
    }
    for (e, spot, tf) in &parked {
        consider(tf.translation.distance(me), PLANE_REACH, Pick::Parked(e, spot.0));
    }
    for (e, _, tf) in &boats {
        consider(tf.translation.distance(me), BOAT_REACH, Pick::Boat(e));
    }
    for (e, d, tf) in &driven {
        let reach=match d.kind { RIDE_CAR => CAR_REACH, RIDE_BOAT => BOAT_REACH, _ => PLANE_REACH };
        consider(tf.translation.distance(me), reach, Pick::Driven(e));
    }
    let Some((_, pick)) = best else {
        return;
    };
    // (`drive` puts us in the seat this frame.)
    let (entity, info) = match pick {
        Pick::Car(e) => {
            let Ok((_, car, tf)) = cars.get(e) else {
                return;
            };
            let (id, model, paint, half) = traffic::take_car(car, &mut respawns, shared.host);
            outbox.0.push(NetEvent::Gone { what: GONE_CAR, id, vel: Vec3::ZERO });
            let yaw = yaw_of(tf.rotation);
            let rot = Quat::from_rotation_y(yaw);
            commands.entity(e).remove::<Car>().insert((
                Driven { kind: RIDE_CAR, model, paint, vel: Vec3::ZERO, health: CAR_HEALTH, half, yaw, speed: 0.0, dir: Vec3::NEG_Z, grounded: true, idle: 0.0 },
                Transform::from_translation(tf.translation.with_y(ground_height(tf.translation))).with_rotation(rot),
            ));
            info!("stole car {id}");
            infamy.crime(crate::police::CRIME_STEAL);
            (e, RideInfo { kind: RIDE_CAR, model, paint, rot })
        }
        Pick::Parked(e, spot) => {
            let Ok((_, _, tf)) = parked.get(e) else {
                return;
            };
            outbox.0.push(NetEvent::Gone { what: GONE_PARKED, id: spot as u16, vel: Vec3::ZERO });
            returning.0[spot as usize % PARKED.len()] = PARKED_RETURN;
            commands.entity(e).remove::<Parked>().insert(Driven {
                kind: RIDE_PLANE,
                model: 0,
                paint: spot,
                vel: Vec3::ZERO,
                health: PLANE_HEALTH,
                half: Vec3::ZERO,
                yaw: 0.0,
                speed: 0.0,
                dir: tf.rotation * Vec3::NEG_Z,
                grounded: true,
                idle: 0.0,
            });
            info!("stole the plane parked at spot {spot}");
            infamy.crime(crate::police::CRIME_STEAL);
            (e, RideInfo { kind: RIDE_PLANE, model: 0, paint: spot, rot: tf.rotation })
        }
        Pick::Boat(e) => {
            let Ok((_,boat,tf))=boats.get(e) else { return; };
            let (id,model,paint,vel)=(boat.id,boat.model,boat.paint,boat.vel);
            boat_fleet.taken(id);
            outbox.0.push(NetEvent::Gone { what:GONE_BOAT,id,vel:Vec3::ZERO });
            commands.entity(e).remove::<Boat>().insert(Driven {
                kind:RIDE_BOAT,model,paint,vel,health:BOAT_HEALTH,half:Vec3::new(1.35,0.5,3.7),
                yaw:yaw_of(tf.rotation),speed:0.0,dir:tf.rotation*Vec3::NEG_Z,grounded:true,idle:0.0,
            });
            infamy.crime(crate::police::CRIME_STEAL);
            info!("stole boat {id}");
            (e,RideInfo { kind:RIDE_BOAT,model,paint,rot:tf.rotation })
        }
        Pick::Driven(e) => {
            let Ok((_, mut d, tf)) = driven.get_mut(e) else {
                return;
            };
            d.idle = 0.0;
            (e, RideInfo { kind: d.kind, model: d.model, paint: d.paint, rot: tf.rotation })
        }
    };
    riding.0 = Some(Ride { entity, info, pos: me, vel: Vec3::ZERO });
    **body = Visibility::Hidden;
    crate::sound::play(&mut commands, crate::sound::Sfx::Land, Some(me), 0.5);
}

/// Driving and flying, ours and abandoned ones. Puts the player in the seat.
#[allow(clippy::too_many_arguments)]
fn drive(
    mut commands: Commands,
    time: Res<Time>,
    keys: Res<ButtonInput<KeyCode>>,
    pad: Res<Pad>,
    city: Res<City>,
    mut riding: ResMut<Riding>,
    mut colliders: ResMut<CarColliders>,
    mut hits: ResMut<CarHits>,
    camera: Single<&Transform, (With<Camera3d>, Without<Driven>, Without<Player>)>,
    mut player: Single<(&mut Player, &mut Transform, &mut Injuries), Without<Driven>>,
    mut body: Single<&mut Visibility, With<PlayerBody>>,
    mut driven: Query<(Entity, &mut Driven, &mut Transform)>,
    mut wreck: WreckParams,
) {
    let dt = time.delta_secs().min(0.05);
    let (ref mut p, ref mut ptf, ref mut inj) = *player;
    // Teleported (respawned) or dead: we're not in it any more.
    if let Some(ride) = riding.0 {
        let gone = !driven.contains(ride.entity) || inj.is_dead() || ptf.translation.distance(ride.pos) > 25.0;
        if gone {
            info!("ride over: exists {}, dead {}, moved {:.1} m", driven.contains(ride.entity), inj.is_dead(), ptf.translation.distance(ride.pos));
            riding.0 = None;
            **body = Visibility::Inherited;
        }
    }
    let mine = riding.entity();
    // Controls, for ours.
    let mut throttle = 0.0;
    let mut steer = 0.0;
    if keys.pressed(KeyCode::KeyW) {
        throttle += 1.0;
    }
    if keys.pressed(KeyCode::KeyS) {
        throttle -= 1.0;
    }
    if keys.pressed(KeyCode::KeyD) {
        steer += 1.0;
    }
    if keys.pressed(KeyCode::KeyA) {
        steer -= 1.0;
    }
    if throttle == 0.0 {
        throttle = pad.move_dir.y;
    }
    if steer == 0.0 {
        steer = pad.move_dir.x;
    }
    let handbrake = keys.pressed(KeyCode::Space) || pad.brake;
    let look = camera.forward().as_vec3();

    // A just-taken boat had an ambient collider earlier this frame.
    colliders.0.retain(|b| !driven.contains(b.entity));
    let others: Vec<CarBox> = colliders.0.clone();
    let mut lost = Vec::new();
    for (e, mut d, mut tf) in &mut driven {
        let ours = mine == Some(e);
        let (throttle, steer, handbrake) = if ours { (throttle, steer, handbrake) } else { (0.0, 0.0, true) };
        d.idle = if ours { 0.0 } else { d.idle + dt };
        if !ours && d.idle > ABANDONED_FOR && tf.translation.distance(ptf.translation) > 150.0 {
            commands.entity(e).despawn();
            continue;
        }
        let wrecked = if d.kind == RIDE_CAR {
            drive_car(&mut d, &mut tf, throttle, steer, handbrake, dt, &city, &others, e, &mut hits);
            colliders.0.push(CarBox { center: tf.translation + tf.rotation * Vec3::Y * d.half.y, rot: tf.rotation, half: d.half, vel: d.vel, entity: e });
            d.health <= 0.0
        } else if d.kind == RIDE_BOAT {
            drive_boat(&mut d,&mut tf,throttle,steer,handbrake,dt,&city,&others,e,&mut hits);
            regions::boat_colliders(e,&tf,d.vel,d.model,&mut colliders);
            d.health <= 0.0
        } else {
            let crashed = fly_plane(&mut d, &mut tf, if ours { Some((throttle, look)) } else { None }, dt, &city);
            for (offset, half) in planes::BOXES {
                colliders.0.push(CarBox { center: tf.transform_point(offset), rot: tf.rotation, half, vel: d.vel, entity: e });
            }
            crashed || d.health <= 0.0
        };
        if wrecked {
            info!("vehicle wrecked: kind {}, health {:.0}, at {}", d.kind, d.health, tf.translation);
            lost.push((e, d.kind, tf.translation, d.vel));
            continue;
        }
        if ours {
            let at = tf.transform_point(seat(d.kind));
            ptf.translation = at;
            p.vel = d.vel;
            p.grounded = d.grounded;
            inj.shield(0.3);
            if let Some(r) = &mut riding.0 {
                r.pos = at;
                r.vel = d.vel;
                r.info.rot = tf.rotation;
            }
        }
    }
    for (e, kind, at, vel) in lost {
        if mine == Some(e) {
            eject(&mut riding, &mut body, p, ptf, inj, at, vel);
        }
        wreck.wreck(&mut commands, e, kind, at, vel);
    }
}

fn eject(riding: &mut Riding, body: &mut Visibility, p: &mut Player, ptf: &mut Transform, inj: &mut Injuries, at: Vec3, vel: Vec3) {
    riding.0 = None;
    *body = Visibility::Inherited;
    ptf.translation = at + Vec3::Y * 1.5;
    p.vel = vel * 0.3 + Vec3::Y * 4.0;
    p.grounded = false;
    inj.shield(2.0);
}

/// Arcade car physics. Returns nothing: damage goes into `health`.
#[allow(clippy::too_many_arguments)]
fn drive_car(
    d: &mut Driven,
    tf: &mut Transform,
    throttle: f32,
    steer: f32,
    handbrake: bool,
    dt: f32,
    city: &City,
    others: &[CarBox],
    me: Entity,
    hits: &mut CarHits,
) {
    let fwd = forward(d.yaw);
    let right = Vec3::new(-fwd.z, 0.0, fwd.x);
    let mut v_f = d.vel.dot(fwd);
    let mut v_s = d.vel.dot(right);
    let mut v_y = d.vel.y;
    if d.grounded {
        let toward = |v: f32, target: f32, rate: f32| v + (target - v).clamp(-rate * dt, rate * dt);
        v_f = if throttle > 0.05 {
            if v_f < -0.5 { toward(v_f, 0.0, CAR_BRAKE) } else { toward(v_f, CAR_TOP_SPEED * throttle, CAR_ACCEL) }
        } else if throttle < -0.05 {
            if v_f > 0.5 { toward(v_f, 0.0, CAR_BRAKE) } else { toward(v_f, -CAR_REVERSE, CAR_ACCEL * 0.6) }
        } else {
            toward(v_f, 0.0, if handbrake { 18.0 } else { 3.0 })
        };
        v_s *= (-(if handbrake { 1.2 } else { 9.0 }) * dt).exp();
        // Turning: faster the faster you go (up to a point), backwards in reverse.
        let rate = (v_f / 5.0).clamp(-1.0, 1.0) * (1.9 - v_f.abs() / CAR_TOP_SPEED * 0.8);
        d.yaw -= steer * rate * dt * if handbrake { 1.5 } else { 1.0 };
    }
    v_y -= GRAVITY * dt;
    let fwd = forward(d.yaw);
    let right = Vec3::new(-fwd.z, 0.0, fwd.x);
    d.vel = fwd * v_f + right * v_s + Vec3::Y * v_y;
    let mut pos = tf.translation + d.vel * dt;

    // Buildings: two balls along the car.
    let r = d.half.x + 0.1;
    let reach = (d.half.z - r).max(0.0);
    let mut damage = 0.0;
    for k in [-1.0, 1.0] {
        let mut c = pos + Vec3::Y * d.half.y + fwd * reach * k;
        for &(min, max) in city.boxes_near(c) {
            if let Some((fixed, n)) = push_sphere_out_of_aabb(c, r, min, max) {
                pos += fixed - c;
                c = fixed;
                let into = d.vel.dot(n);
                if into < 0.0 {
                    damage += (-into - 10.0).max(0.0) * 3.0;
                    d.vel -= n * into * if n.y > 0.7 { 1.0 } else { 1.3 };
                }
            }
        }
        // Other cars: shove them and take a knock (the host decides their damage).
        for other in others.iter().filter(|o| o.entity != me) {
            if let Some((fixed, n)) = other.push_sphere(c, r) {
                pos += fixed - c;
                c = fixed;
                let into = (d.vel - other.vel).dot(n);
                if into < 0.0 {
                    hits.0.push((other.entity, -into, d.vel));
                    damage += (-into - 12.0).max(0.0) * 2.0;
                    d.vel -= n * into * 0.8;
                }
            }
        }
    }
    let floor = ground_height(pos);
    let was_grounded = d.grounded;
    d.grounded = pos.y <= floor + 0.05;
    if pos.y < floor {
        damage += (-d.vel.y - 14.0).max(0.0) * 3.0;
        pos.y = floor;
        // Carry the uphill velocity over a ramp crest so a fast car can jump.
        let slope = (floor - ground_height(tf.translation)) / dt.max(1e-4);
        d.vel.y = if was_grounded && !crate::regions::in_city(pos.xz()) { slope.clamp(0.0, 14.0) } else { 0.0 };
        d.grounded = true;
    }
    d.health -= damage;
    tf.translation = pos;
    // Level on the ground; nose follows the fall in the air.
    let pitch = if d.grounded { 0.0 } else { (d.vel.y / d.vel.length().max(1.0)).clamp(-0.5, 0.5) * 0.5 };
    tf.rotation = tf.rotation.slerp(Quat::from_rotation_y(d.yaw) * Quat::from_rotation_x(pitch), (10.0 * dt).min(1.0));
}

/// Enough water beneath the entire hull, including when passing under a bridge.
fn navigable(pos: Vec3, rot: Quat) -> bool {
    const PROBES: [Vec3; 6] = [
        Vec3::ZERO,
        Vec3::new(0.0, 0.0, -4.7),
        Vec3::new(-1.5, 0.0, -1.5),
        Vec3::new(1.5, 0.0, -1.5),
        Vec3::new(-1.35, 0.0, 3.4),
        Vec3::new(1.35, 0.0, 3.4),
    ];
    PROBES
        .iter()
        .all(|p| regions::water_depth((pos + rot * p).xz()) > 0.65)
}

#[allow(clippy::too_many_arguments)]
fn drive_boat(
    d: &mut Driven,
    tf: &mut Transform,
    throttle: f32,
    steer: f32,
    brake: bool,
    dt: f32,
    city: &City,
    others: &[CarBox],
    entity: Entity,
    hits: &mut CarHits,
) {
    let fwd = forward(d.yaw);
    let mut speed = d.vel.dot(fwd);
    let target = if brake {
        0.0
    } else if throttle >= 0.0 {
        BOAT_SPEED * throttle
    } else {
        8.0 * throttle
    };
    let rate = if brake {
        16.0
    } else if throttle.abs() > 0.01 {
        9.0
    } else {
        3.0
    };
    speed += (target - speed).clamp(-rate * dt, rate * dt);
    let old_yaw = d.yaw;
    let turn = (speed.abs() / 8.0).clamp(0.2, 1.0) * 1.15;
    d.yaw -= steer * turn * dt * if speed < -0.2 { -1.0 } else { 1.0 };
    let rot = Quat::from_rotation_y(d.yaw);
    if !navigable(tf.translation, rot) {
        d.yaw = old_yaw;
    }
    let rot = Quat::from_rotation_y(d.yaw);
    let fwd = forward(d.yaw);
    // Water resistance quickly damps sideways drift while allowing smooth turns.
    let sideways = d.vel - fwd * d.vel.dot(fwd);
    d.vel = fwd * speed + sideways.with_y(0.0) * (-4.0 * dt).exp();
    let next = (tf.translation + d.vel * dt).with_y(regions::WATER);
    if !navigable(next, rot) {
        d.health -= (speed.abs() - 8.0).max(0.0) * 1.2;
        d.vel = Vec3::ZERO;
        // Stay afloat and permit reversing/turning away from the bank.
        tf.rotation = rot;
        return;
    }
    // Test the hull's ends against other vehicles and solid structures that reach it.
    let mut pos = next;
    for offset in [-2.6, 0.0, 2.6] {
        let c = pos + fwd * offset + Vec3::Y * 0.15;
        for &(lo, hi) in city.boxes_near(c) {
            // A bridge deck high above the water is safe to sail underneath.
            if hi.y < c.y - 0.45 || lo.y > c.y + 0.5 {
                continue;
            }
            if let Some((fixed, n)) = push_sphere_out_of_aabb(c, 1.25, lo, hi) {
                let into = d.vel.dot(n.with_y(0.0));
                if into < 0.0 {
                    d.health -= (-into - 7.0).max(0.0) * 2.0;
                    d.vel -= n.with_y(0.0) * into;
                }
                pos += (fixed - c).with_y(0.0);
            }
        }
        for other in others
            .iter()
            .filter(|b| b.entity != entity && b.center.y < regions::WATER + 2.0)
        {
            if let Some((fixed, n)) = other.push_sphere(c, 1.25) {
                let horizontal = n.with_y(0.0).normalize_or_zero();
                let into = (d.vel - other.vel).dot(horizontal);
                if into < 0.0 {
                    hits.0.push((other.entity, -into, d.vel));
                    d.health -= (-into - 8.0).max(0.0) * 2.0;
                    d.vel -= horizontal * into;
                }
                pos += (fixed - c).with_y(0.0);
            }
        }
    }
    if navigable(pos, rot) {
        tf.translation = pos.with_y(regions::WATER);
    } else {
        d.vel = Vec3::ZERO;
    }
    tf.rotation = rot;
    d.grounded = true;
}

/// Arcade flight: heads where the camera looks. Returns whether it crashed.
fn fly_plane(d: &mut Driven, tf: &mut Transform, control: Option<(f32, Vec3)>, dt: f32, city: &City) -> bool {
    let mut dir = d.dir.normalize_or(tf.rotation * Vec3::NEG_Z);
    let throttle = control.map_or(0.0, |c| c.0);
    // Throttle: W for more, S for less; with nobody at the controls it winds down.
    let top = if control.is_some() { PLANE_TOP_SPEED } else { 0.0 };
    if throttle > 0.05 {
        d.speed = (d.speed + 14.0 * throttle * dt).min(top);
    } else if throttle < -0.05 {
        d.speed = (d.speed + 14.0 * throttle * dt).max(0.0);
    } else if control.is_none() {
        d.speed = (d.speed - if d.grounded { 8.0 } else { 1.5 } * dt).max(0.0);
    }
    let turn = |from: Vec3, to: Vec3, rate: f32| -> Vec3 {
        let angle = from.angle_between(to);
        if angle < 1e-4 { from } else { from.slerp(to, (rate * dt / angle).min(1.0)).normalize() }
    };
    let prev = dir;
    match control {
        Some((_, look)) => {
            let mut want = look;
            if d.grounded && d.speed < TAKE_OFF {
                want.y = 0.0; // taxiing: it can't lift yet
            }
            // Snappy: the further off the nose is, the faster it swings round.
            let want = want.normalize_or(dir);
            let rate = if d.grounded { 1.6 } else { (1.6 + 2.2 * dir.angle_between(want)).min(3.4) };
            dir = turn(dir, want, rate);
        }
        // Nobody flying: the nose slowly drops.
        None if !d.grounded => dir = turn(dir, (dir - Vec3::Y * 0.5).normalize(), 0.15),
        None => {}
    }
    if d.grounded {
        dir.y = dir.y.max(0.0);
        dir = dir.normalize_or(prev);
    }
    d.dir = dir;
    d.vel = dir * d.speed;
    if !d.grounded && d.speed < STALL {
        // Too slow to fly: sinking.
        d.vel.y -= GRAVITY * (1.0 - d.speed / STALL) * 2.0;
    }
    let mut pos = tf.translation + d.vel * dt;
    let floor = ground_height(pos) + GEAR;
    d.grounded = false;
    if pos.y <= floor {
        if d.vel.y < -9.0 {
            return true; // came down too hard
        }
        pos.y = floor;
        d.vel.y = 0.0;
        d.grounded = true;
    }
    tf.translation = pos;
    let flat = Vec3::new(d.vel.x, 0.0, d.vel.z);
    let face = if d.vel.length() > 1.0 { d.vel.normalize() } else { dir };
    let face = if d.grounded { face.with_y(0.0).normalize_or(Vec3::NEG_Z) } else { face };
    let yaw_rate = prev.with_y(0.0).normalize_or_zero().cross(flat.normalize_or_zero()).y / dt.max(1e-3);
    // (Level on the ground: a banked wing would dig in.)
    let bank = if d.grounded { Quat::IDENTITY } else { Quat::from_rotation_z((yaw_rate * 0.4).clamp(-1.0, 1.0)) };
    let target = Transform::default().looking_to(face, Vec3::Y).rotation * bank;
    tf.rotation = tf.rotation.slerp(target, (9.0 * dt).min(1.0));
    // Hitting a building at any speed is the end of it.
    d.speed > 3.0 && planes::crashed(city, tf)
}

/// What the ropes did to the player this frame goes (in part) to the vehicle.
fn absorb(
    riding: Res<Riding>,
    player: Single<(&Player, &Transform)>,
    mut driven: Query<(&mut Driven, &mut Transform), Without<Player>>,
) {
    let Some(ride) = riding.0 else {
        return;
    };
    let Ok((mut d, mut tf)) = driven.get_mut(ride.entity) else {
        return;
    };
    let (p, ptf) = *player;
    let share = match d.kind { RIDE_CAR => ROPE_SHARE_CAR, RIDE_BOAT => 0.14, _ => ROPE_SHARE_PLANE };
    let dv = p.vel - ride.vel;
    let dx = ptf.translation - ride.pos;
    d.vel += dv * share;
    if d.kind == RIDE_BOAT {
        let next=tf.translation+dx.with_y(0.0)*share;
        if navigable(next,tf.rotation) { tf.translation=next; }
        d.vel.y=0.0;
    } else {
        tf.translation += dx * share;
    }
    if d.kind == RIDE_PLANE {
        d.speed = d.vel.length();
    } else if dv.y * share > 2.0 {
        d.grounded = false;
    }
}

/// Rockets, rams and crashes from elsewhere (as cars count them).
fn damage_driven(
    mut commands: Commands,
    hits: Res<CarHits>,
    mut riding: ResMut<Riding>,
    mut player: Single<(&mut Player, &mut Transform, &mut Injuries), Without<Driven>>,
    mut body: Single<&mut Visibility, With<PlayerBody>>,
    mut driven: Query<(Entity, &mut Driven, &Transform)>,
    mut wreck: WreckParams,
) {
    let mut lost = Vec::new();
    for &(e, impact, vel) in &hits.0 {
        let Ok((_, mut d, tf)) = driven.get_mut(e) else {
            continue;
        };
        if d.health <= 0.0 {
            continue;
        }
        let k = match d.kind { RIDE_CAR => 0.1, RIDE_BOAT => 0.05, _ => 0.02 };
        d.vel += vel * k;
        d.health -= (impact - 8.0).max(0.0) * 2.5;
        if d.health <= 0.0 {
            lost.push((e, d.kind, tf.translation, d.vel));
        }
    }
    let (ref mut p, ref mut ptf, ref mut inj) = *player;
    for (e, kind, at, vel) in lost {
        if riding.entity() == Some(e) {
            eject(&mut riding, &mut body, p, ptf, inj, at, vel);
        }
        wreck.wreck(&mut commands, e, kind, at, vel);
    }
}

#[derive(bevy::ecs::system::SystemParam)]
struct WreckParams<'w, 's> {
    blasts: ResMut<'w, Blasts>,
    outbox: ResMut<'w, Outbox>,
    parts: MeshParts<'w, 's>,
    children: Query<'w, 's, &'static Children>,
    debris_assets: Res<'w, DebrisAssets>,
}

impl WreckParams<'_, '_> {
    /// A stolen car comes apart; a plane blows up (for everyone, like a rocket).
    fn wreck(&mut self, commands: &mut Commands, e: Entity, kind: u8, at: Vec3, vel: Vec3) {
        if kind == RIDE_CAR {
            traffic::wreck_stolen(commands, &self.parts, &self.children, &self.debris_assets, e, vel + Vec3::Y * 7.0);
        } else {
            self.blasts.0.push(at);
            self.outbox.0.push(NetEvent::Explode { rocket: planes::CRASH_BLAST, at });
            debris::shatter(commands, &self.parts, &self.children, e, vel * 0.6, 14.0, 0.8, &mut rand::rng());
            commands.entity(e).despawn();
        }
    }
}

/// Cars and planes other players took.
fn taken(
    mut commands: Commands,
    shared: Res<Shared>,
    mut gone: ResMut<GoneIn>,
    mut respawns: ResMut<CarRespawns>,
    cars: Query<(Entity, &Car)>,
    parked: Query<(Entity, &Parked)>,
    mut returning: ResMut<ParkedReturn>,
) {
    gone.0.retain(|&(what, id, _)| match what {
        GONE_CAR => {
            traffic::car_taken(&mut commands, &cars, &mut respawns, shared.host, id);
            false
        }
        GONE_PARKED => {
            for (e, spot) in &parked {
                if spot.0 as u16 == id {
                    commands.entity(e).despawn();
                }
            }
            if let Some(t) = returning.0.get_mut(id as usize) {
                *t = PARKED_RETURN;
            }
            false
        }
        _ => true,
    });
}

/// Seconds until each parking spot gets a plane again (0: it has one, or should).
#[derive(Resource, Default)]
struct ParkedReturn([f32; PARKED.len()]);

/// Keeps a plane in each parking spot (a while after one is taken).
fn park_planes(
    mut commands: Commands,
    time: Res<Time>,
    assets: Option<Res<PlaneAssets>>,
    mut returning: ResMut<ParkedReturn>,
    parked: Query<&Parked>,
) {
    let Some(assets) = assets else {
        return;
    };
    let dt = time.delta_secs();
    for (i, &(at, face)) in PARKED.iter().enumerate() {
        let t = &mut returning.0[i];
        if *t > 0.0 {
            *t -= dt;
            continue;
        }
        if parked.iter().any(|p| p.0 as usize == i) {
            continue;
        }
        let e = commands
            .spawn((
                Parked(i as u8),
                MapDot { color: Color::srgb(0.25, 0.55, 0.7), size: 8.0 },
                Transform::from_translation(at + Vec3::Y * GEAR).looking_to(face, Vec3::Y),
                Visibility::default(),
            ))
            .id();
        planes::plane_visual(&mut commands, &assets, e, i as u8);
    }
}

fn setup_prompt(mut commands: Commands) {
    commands
        .spawn(Node {
            position_type: PositionType::Absolute,
            bottom: Val::Px(70.0),
            width: Val::Percent(100.0),
            justify_content: JustifyContent::Center,
            ..default()
        })
        .with_children(|c| {
            c.spawn((
                Prompt,
                Text::new(""),
                TextFont { font_size: FontSize::Px(18.0), ..default() },
                TextColor(Color::srgba(1.0, 1.0, 1.0, 0.9)),
                TextShadow::default(),
            ));
        });
}

/// "G: steal car" when there's one to hand, "G: get out" when in one.
fn prompt(
    riding: Res<Riding>,
    player: Single<&Transform, With<Player>>,
    cars: Query<&Transform, With<Car>>,
    parked: Query<&Transform, With<Parked>>,
    boats: Query<&Transform, With<Boat>>,
    driven: Query<(&Transform, &Driven)>,
    mut text: Single<&mut Text, With<Prompt>>,
) {
    let me = player.translation;
    let want = if let Some(r) = riding.info() {
        if r.kind == RIDE_CAR {
            "G / Square: get out   |   W/S drive, A/D steer, Space handbrake"
        } else if r.kind == RIDE_BOAT {
            "G / Square: get out   |   W/S throttle, A/D steer, Space brake"
        } else {
            "G / Square: get out   |   W/S throttle, fly where you look"
        }
    } else if cars.iter().any(|t| t.translation.distance(me) < CAR_REACH)
        || driven.iter().any(|(t, d)| d.kind == RIDE_CAR && t.translation.distance(me) < CAR_REACH)
    {
        "G / Square: steal car"
    } else if parked.iter().chain(driven.iter().filter(|(_, d)| d.kind == RIDE_PLANE).map(|(t, _)| t)).any(|t| t.translation.distance(me) < PLANE_REACH) {
        "G / Square: steal plane"
    } else if boats.iter().chain(driven.iter().filter(|(_,d)| d.kind==RIDE_BOAT).map(|(t,_)| t)).any(|t| t.translation.distance(me)<BOAT_REACH) {
        "G / Square: drive boat"
    } else {
        ""
    };
    if text.0 != want {
        text.0 = want.to_string();
    }
}

/// Other players in vehicles: draw the vehicle instead of them.
fn remote_rides(
    mut commands: Commands,
    car_assets: Option<Res<CarAssets>>,
    plane_assets: Option<Res<PlaneAssets>>,
    boat_assets: Option<Res<BoatFleet>>,
    remotes: Query<(Entity, &RemotePlayer, &Transform)>,
    mut visuals: Query<&mut Transform, (With<RideVisual>, Without<RemotePlayer>)>,
    mut bodies: Query<&mut Visibility, Without<RideVisual>>,
    mut shown: Local<HashMap<Entity, (Entity, RideInfo)>>,
) {
    // Gone, or changed vehicle (or got out).
    shown.retain(|remote, (visual, info)| {
        let keep = remotes.get(*remote).ok().and_then(|(_, r, _)| r.ride).is_some_and(|now| now.kind == info.kind && now.model == info.model && now.paint == info.paint);
        if !keep {
            commands.entity(*visual).despawn();
            if let Ok((_, r, _)) = remotes.get(*remote) {
                if let Ok(mut v) = bodies.get_mut(r.body()) {
                    *v = Visibility::Inherited;
                }
            }
        }
        keep
    });
    for (e, r, tf) in &remotes {
        let Some(info) = r.ride else {
            continue;
        };
        let at = tf.translation - info.rot * seat(info.kind);
        match shown.get(&e) {
            Some((visual, _)) => {
                if let Ok(mut vtf) = visuals.get_mut(*visual) {
                    vtf.translation = at;
                    vtf.rotation = vtf.rotation.slerp(info.rot, 0.3);
                }
            }
            None => {
                let visual = commands.spawn((RideVisual, Transform::from_translation(at).with_rotation(info.rot), Visibility::default())).id();
                let ok = if info.kind == RIDE_CAR {
                    car_assets.as_ref().is_some_and(|a| traffic::car_visual(&mut commands, a, visual, info.model, info.paint))
                } else if info.kind == RIDE_BOAT {
                    if let Some(a)=&boat_assets { a.visual(&mut commands,visual,info.model,info.paint); true } else { false }
                } else if let Some(a) = &plane_assets {
                    planes::plane_visual(&mut commands, a, visual, info.paint);
                    true
                } else {
                    false
                };
                if !ok {
                    commands.entity(visual).despawn();
                    continue;
                }
                commands.entity(visual).insert(MapDot { color: Color::srgb(1.0, 0.6, 0.2), size: 8.0 });
                if let Ok(mut v) = bodies.get_mut(r.body()) {
                    *v = Visibility::Hidden;
                }
                shown.insert(e, (visual, info));
            }
        }
    }
}

#[derive(Component)]
struct RideVisual;

/// Autopilot test "steal": steals the nearest car and drives it about, gets out, then
/// steals a parked plane and takes off. Logs what happened and saves screenshots.
#[allow(clippy::too_many_arguments)]
pub fn debug_steal(
    mut commands: Commands,
    time: Res<Time>,
    mut keys: ResMut<ButtonInput<KeyCode>>,
    mut rig: ResMut<crate::CamRig>,
    riding: Res<Riding>,
    cars: Query<&Transform, (With<Car>, Without<Player>)>,
    driven: Query<(&Driven, &Transform), Without<Player>>,
    camera: Single<&Transform, (With<Camera3d>, Without<Player>, Without<Driven>, Without<Car>)>,
    mut player: Single<(&mut Player, &mut Transform)>,
    mut stage: Local<(u32, Vec3)>,
    mut exit: MessageWriter<AppExit>,
) {
    let Ok(dir) = std::env::var("GRAPPLE_AUTOPILOT") else {
        return;
    };
    if std::env::var("GRAPPLE_AUTOPILOT_TEST").as_deref() != Ok("steal") {
        return;
    }
    let shot = |commands: &mut Commands, name: &str| {
        commands
            .spawn(bevy::render::view::screenshot::Screenshot::primary_window())
            .observe(bevy::render::view::screenshot::save_to_disk(format!("{dir}/shot_{name}.png")));
    };
    let t = time.elapsed_secs();
    let (ref mut p, ref mut ptf) = *player;
    let ride = || riding.entity().and_then(|e| driven.get(e).ok());
    keys.release(KeyCode::KeyG);
    match stage.0 {
        0 if t > 3.0 => {
            let Some(ctf) = cars.iter().min_by(|a, b| a.translation.length().total_cmp(&b.translation.length())) else {
                info!("steal test: no cars");
                stage.0 = 9;
                return;
            };
            ptf.translation = ctf.translation + ctf.rotation * Vec3::X * 2.5 + Vec3::Y;
            p.vel = Vec3::ZERO;
            keys.press(KeyCode::KeyG);
            stage.0 = 1;
        }
        1 => {
            info!("steal test: in a car: {}", ride().is_some_and(|(d, _)| d.kind == RIDE_CAR));
            stage.1 = ride().map_or(Vec3::ZERO, |(_, tf)| tf.translation);
            keys.press(KeyCode::KeyW);
            stage.0 = 2;
        }
        2 if t > 5.0 => {
            keys.press(KeyCode::KeyD);
            stage.0 = 3;
        }
        3 if t > 6.0 => {
            keys.release(KeyCode::KeyD);
            if let Some((d, tf)) = ride() {
                rig.yaw = yaw_of(tf.rotation);
                info!("steal test: drove {:.0} m, now {:.0} m/s, health {:.0}", tf.translation.distance(stage.1), d.vel.length(), d.health);
            }
            shot(&mut commands, "drive");
            stage.0 = 4;
        }
        4 if t > 6.5 => {
            keys.release(KeyCode::KeyW);
            keys.press(KeyCode::KeyG);
            stage.0 = 5;
        }
        5 => {
            info!("steal test: got out: {}, player at {}", riding.0.is_none(), ptf.translation);
            // Over to the first parked plane.
            let (at, face) = PARKED[0];
            ptf.translation = at - face * 9.0 + Vec3::Y;
            p.vel = Vec3::ZERO;
            stage.0 = 6;
        }
        6 if t > 8.0 => {
            keys.press(KeyCode::KeyG);
            stage.0 = 7;
        }
        7 => {
            info!("steal test: in a plane: {}", ride().is_some_and(|(d, _)| d.kind == RIDE_PLANE));
            keys.press(KeyCode::KeyW);
            if let Some((_, tf)) = ride() {
                rig.yaw = yaw_of(tf.rotation);
            }
            stage.0 = 8;
        }
        8 if t > 11.0 => {
            // Pull up.
            rig.pitch = 0.35;
            stage.0 = 10;
        }
        10 if t > 15.0 => {
            if let Some((d, tf)) = ride() {
                info!(
                    "steal test: plane at height {:.0} m, {:.0} m/s, grounded {}, camera looks {:.2} up",
                    tf.translation.y,
                    d.speed,
                    d.grounded,
                    camera.forward().y
                );
            } else {
                info!("steal test: not in the plane any more (crashed?)");
            }
            shot(&mut commands, "fly");
            stage.0 = 9;
        }
        9 => {
            exit.write(AppExit::Success);
            stage.0 = 11;
        }
        _ => {}
    }
}

#[cfg(test)]
mod boat_tests {
    use super::*;

    #[test]
    fn boat_floats_through_city_bridges_and_stops_at_banks() {
        let straight = Quat::IDENTITY;
        for i in 0..=crate::BLOCKS {
            let z = crate::streets::street_line(i);
            assert!(navigable(
                Vec3::new(regions::RIVER_X, regions::WATER, z),
                straight
            ));
        }
        assert!(!navigable(
            Vec3::new(regions::RIVER_X + 14.0, regions::WATER, 0.0),
            straight
        ));
        assert!(!navigable(Vec3::new(0.0, regions::WATER, 0.0), straight));
        let city = crate::city::test_city();
        let mut d = Driven {
            kind: RIDE_BOAT,
            model: 0,
            paint: 0,
            vel: Vec3::ZERO,
            health: BOAT_HEALTH,
            half: Vec3::new(1.35, 0.5, 3.7),
            yaw: 0.0,
            speed: 0.0,
            dir: Vec3::NEG_Z,
            grounded: true,
            idle: 0.0,
        };
        let mut tf = Transform::from_xyz(regions::RIVER_X, regions::WATER, 100.0);
        let mut hits = CarHits::default();
        for _ in 0..300 {
            drive_boat(
                &mut d,
                &mut tf,
                1.0,
                0.0,
                false,
                0.02,
                &city,
                &[],
                Entity::PLACEHOLDER,
                &mut hits,
            );
        }
        assert!(tf.translation.z < 20.0 && d.vel.length() > 20.0);
        assert_eq!(tf.translation.y, regions::WATER);
        for _ in 0..180 {
            drive_boat(
                &mut d,
                &mut tf,
                0.0,
                0.0,
                true,
                0.02,
                &city,
                &[],
                Entity::PLACEHOLDER,
                &mut hits,
            );
        }
        assert!(d.vel.length() < 0.1);
    }
}
