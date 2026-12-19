//! Stealing cars, bikes, planes and helicopters.
//!
//! Walk up to a car, a bike (pulling its rider off), one of the planes parked at the
//! airport or a helicopter on a helipad and press G (□ on a controller) to get in; press
//! it again to get out. Planes and helicopters can be taken in flight too: get close, or
//! hook one with the rope, and press G to climb aboard and throw the pilot out (the
//! police helicopter included). A stolen vehicle is yours: it leaves the traffic (or the
//! airfield, or the sky) for everyone and you drive it here, with arcade physics: W/S
//! throttle and brake, A/D steer, Space handbrake. A plane flies where the camera looks;
//! W/S for more or less throttle, and it needs speed to take off. A helicopter turns to
//! where the camera looks: W/S/A/D to fly about, Space to climb, Shift or Ctrl to come
//! down. Both webs and the bazooka still work: the ropes pull on the vehicle (a little:
//! it's heavy). While inside you can't be hurt; if the vehicle is wrecked you're thrown
//! out where it was.
//!
//! In multiplayer your vehicle travels with your player (see net.rs: `RideInfo`), and
//! other players see you drawn as it. Taking a car, plane, helicopter or bike tells
//! everyone (a world::Gone event), so it disappears from their traffic, airfield or sky
//! too.

use std::collections::HashMap;

use bevy::{ecs::system::SystemParam, prelude::*};

use crate::{
    city::City,
    debris::{self, DebrisAssets, MeshParts},
    injury::Injuries,
    minimap::MapDot,
    net::{NetEvent, Outbox, RemotePlayer},
    pad::Pad,
    planes::{self, Plane, PlaneAssets},
    police::{self, Heli, PoliceAssets, HELI_GEAR, POLICE_PAINT},
    regions::{self, Boat, BoatFleet},
    riders::{self, Rider, RiderAssets, RiderHit, RiderHits, RiderSpots},
    streets::{ground_height, push_sphere_out_of_aabb},
    tow::Grabbable,
    traffic::{self, Car, CarAssets, CarBox, CarColliders, CarHits, CarRespawns},
    weapons::Blasts,
    world::{GoneIn, Shared, GONE_BOAT, GONE_CAR, GONE_HIJACKED, GONE_PARKED, GONE_PARKED_HELI},
    Grapple, Player, PlayerBody, GRAVITY,
};

pub const RIDE_CAR: u8 = 1;
pub const RIDE_PLANE: u8 = 2;
pub const RIDE_BOAT: u8 = 3;
pub const RIDE_BIKE: u8 = 4;
pub const RIDE_HELI: u8 = 5;
const BOAT_REACH: f32 = 8.0;
const BOAT_SPEED: f32 = 26.0;
const BOAT_HEALTH: f32 = 100.0;

/// How close you have to be to get in.
const CAR_REACH: f32 = 4.5;
const BIKE_REACH: f32 = 3.0;
const PLANE_REACH: f32 = 10.0;
const HELI_REACH: f32 = 7.0;
/// To get into a plane or helicopter in flight (or anything on the end of your rope).
const AIR_REACH: f32 = 15.0;
/// Cars and bikes: how they handle.
struct Handling {
    top: f32,
    reverse: f32,
    accel: f32,
    brake: f32,
    /// How quickly they turn (rad/s at a modest speed).
    turn: f32,
}
const CAR: Handling = Handling { top: 36.0, reverse: 12.0, accel: 15.0, brake: 28.0, turn: 1.9 };
const MOTO: Handling = Handling { top: 34.0, reverse: 4.0, accel: 18.0, brake: 30.0, turn: 2.6 };
const BICYCLE: Handling = Handling { top: 15.0, reverse: 3.0, accel: 6.0, brake: 14.0, turn: 2.8 };
const CAR_HEALTH: f32 = 100.0;
const BIKE_HEALTH: f32 = 50.0;
/// A bike's collision box, half size.
const BIKE_HALF: Vec3 = Vec3::new(0.3, 0.7, 1.0);
/// Planes.
const PLANE_TOP_SPEED: f32 = 62.0;
const TAKE_OFF: f32 = 26.0;
const STALL: f32 = 20.0;
const PLANE_HEALTH: f32 = 60.0;
/// A plane's wheels: its origin sits this far above the ground when parked.
const GEAR: f32 = 1.6;
/// Helicopters: top speed, climb rate, how fast they turn.
const HELI_TOP_SPEED: f32 = 34.0;
const HELI_CLIMB: f32 = 14.0;
const HELI_TURN: f32 = 2.2;
const HELI_HEALTH: f32 = 70.0;
/// A helicopter's collision box, half size.
const HELI_HALF: Vec3 = Vec3::new(1.2, 1.2, 2.6);
/// How much of what the ropes do reaches the vehicle.
const ROPE_SHARE_CAR: f32 = 0.35;
const ROPE_SHARE_BIKE: f32 = 0.6;
const ROPE_SHARE_PLANE: f32 = 0.06;
const ROPE_SHARE_HELI: f32 = 0.12;
/// Abandoned vehicles go when this old and nobody's near.
const ABANDONED_FOR: f32 = 90.0;
/// A parked plane or helicopter is replaced this long after it's taken.
const PARKED_RETURN: f32 = 60.0;
const PARKED: [(Vec3, Vec3); 6] = crate::regions::PARKED_PLANES;
const HELIPADS: [(Vec3, Vec3); 3] = crate::regions::HELIPADS;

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

/// A stolen car, bike, plane or helicopter (ours: no one else has it).
#[derive(Component)]
pub struct Driven {
    kind: u8,
    model: u8,
    paint: u8,
    pub vel: Vec3,
    health: f32,
    /// Cars and bikes: half the size of the box, which sits on the street.
    half: Vec3,
    /// Cars, bikes and helicopters: heading (rotation about Y; 0 faces -Z).
    yaw: f32,
    /// Planes: airspeed.
    speed: f32,
    /// Planes: the way it's flying (the model leans and lags behind this).
    dir: Vec3,
    grounded: bool,
    /// How long nobody has been in it.
    idle: f32,
}

impl Driven {
    fn new(kind: u8, model: u8, paint: u8, rot: Quat, vel: Vec3) -> Self {
        let (health, half) = match kind {
            RIDE_CAR => (CAR_HEALTH, traffic::CAR_HALF),
            RIDE_BIKE => (BIKE_HEALTH, BIKE_HALF),
            RIDE_PLANE => (PLANE_HEALTH, Vec3::ZERO),
            RIDE_BOAT => (BOAT_HEALTH, Vec3::new(1.35, 0.5, 3.7)),
            _ => (HELI_HEALTH, HELI_HALF),
        };
        let dir = if vel.length() > 1.0 { vel.normalize() } else { rot * Vec3::NEG_Z };
        Driven { kind, model, paint, vel, health, half, yaw: yaw_of(rot), speed: vel.length(), dir, grounded: false, idle: 0.0 }
    }

    fn info(&self, rot: Quat) -> RideInfo {
        RideInfo { kind: self.kind, model: self.model, paint: self.paint, rot }
    }

    fn reach(&self) -> f32 {
        match self.kind {
            RIDE_CAR => CAR_REACH,
            RIDE_BIKE => BIKE_REACH,
            RIDE_BOAT => BOAT_REACH,
            _ if !self.grounded => AIR_REACH,
            RIDE_PLANE => PLANE_REACH,
            _ => HELI_REACH,
        }
    }
}

/// A plane waiting at the airport.
#[derive(Component)]
struct Parked(u8);

/// A helicopter waiting on a helipad.
#[derive(Component)]
struct ParkedHeli(u8);

/// The person on a stolen bike: shown while someone's riding it.
#[derive(Component)]
struct Seated;

/// The "press G" hint.
#[derive(Component)]
struct Prompt;

pub struct VehiclesPlugin;

impl Plugin for VehiclesPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Riding>()
            .init_resource::<ParkedReturn>()
            .add_systems(Startup, setup_prompt)
            .add_systems(Update, (taken, park_planes, park_helis, prompt, remote_rides, show_seated))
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
    match kind {
        RIDE_CAR | RIDE_BOAT => Vec3::Y,
        RIDE_BIKE => Vec3::Y * 1.3,
        _ => Vec3::ZERO,
    }
}

fn yaw_of(rot: Quat) -> f32 {
    let f = rot * Vec3::NEG_Z;
    (-f.x).atan2(-f.z)
}

fn forward(yaw: f32) -> Vec3 {
    Vec3::new(-yaw.sin(), 0.0, -yaw.cos())
}

/// Brings riderless bikes into the world (see riders.rs).
#[derive(SystemParam)]
pub(crate) struct BikeMaker<'w> {
    assets: Option<Res<'w, RiderAssets>>,
}

impl BikeMaker<'_> {
    /// A bike nobody's on, at `tf` (on the ground, facing -Z), rolling at `vel`.
    pub(crate) fn spawn(&self, commands: &mut Commands, tf: Transform, vel: Vec3, model: u8, paint: u8) -> Option<Entity> {
        let assets = self.assets.as_ref()?;
        Some(spawn_bike(commands, assets, tf, vel, model, paint))
    }
}

fn spawn_bike(commands: &mut Commands, assets: &RiderAssets, tf: Transform, vel: Vec3, model: u8, paint: u8) -> Entity {
    let rot = Quat::from_rotation_y(yaw_of(tf.rotation));
    let e = commands.spawn((Driven::new(RIDE_BIKE, model, paint, rot, vel), Transform::from_translation(tf.translation).with_rotation(rot), Visibility::default())).id();
    if let Some(person) = riders::bike_visual(commands, assets, e, model, paint, true) {
        commands.entity(person).insert((Seated, Visibility::Hidden));
    }
    e
}

/// Something to get into.
#[derive(Clone, Copy)]
enum Pick {
    Car(Entity),
    Parked(Entity, u8),
    Boat(Entity),
    ParkedHeli(Entity, u8),
    Driven(Entity),
    /// Someone on a bike.
    Rider(Entity),
    /// One of the planes flying about.
    Plane(Entity),
    /// The police helicopter.
    PoliceHeli(Entity),
}

/// Everything near enough to get into.
#[derive(SystemParam)]
#[allow(clippy::type_complexity)]
struct Nearby<'w, 's> {
    cars: Query<'w, 's, (Entity, &'static Car, &'static Transform), Without<Player>>,
    parked: Query<'w, 's, (Entity, &'static Parked, &'static Transform), Without<Player>>,
    helipads: Query<'w, 's, (Entity, &'static ParkedHeli, &'static Transform), Without<Player>>,
    boats: Query<'w, 's, (Entity, &'static Boat, &'static Transform), Without<Player>>,
    driven: Query<'w, 's, (Entity, &'static Driven, &'static Transform), Without<Player>>,
    planes: Query<'w, 's, (Entity, &'static Plane, &'static Transform, &'static Grabbable), Without<Player>>,
    police: Query<'w, 's, (Entity, &'static Transform, &'static Grabbable), (With<Heli>, Without<Player>)>,
    spots: Res<'w, RiderSpots>,
    riders: Query<'w, 's, &'static Rider>,
}

impl Nearby<'_, '_> {
    /// The nearest thing to get into from `me`; `roped` is whatever's on the end of
    /// our rope (that's close enough wherever it is).
    fn pick(&self, me: Vec3, roped: Option<Entity>) -> Option<Pick> {
        let mut best: Option<(f32, Pick)> = None;
        let mut consider = |e: Entity, at: Vec3, reach: f32, pick: Pick| {
            let d = if roped == Some(e) { 0.0 } else { at.distance(me) };
            if d < reach && best.as_ref().is_none_or(|(b, _)| d < *b) {
                best = Some((d, pick));
            }
        };
        for (e, _, tf) in &self.cars {
            consider(e, tf.translation, CAR_REACH, Pick::Car(e));
        }
        for (e, spot, tf) in &self.parked {
            consider(e, tf.translation, PLANE_REACH, Pick::Parked(e, spot.0));
        }
        for (e, _, tf) in &self.boats {
            consider(e, tf.translation, BOAT_REACH, Pick::Boat(e));
        }
        for (e, spot, tf) in &self.helipads {
            consider(e, tf.translation, HELI_REACH, Pick::ParkedHeli(e, spot.0));
        }
        for (e, d, tf) in &self.driven {
            consider(e, tf.translation, d.reach(), Pick::Driven(e));
        }
        for (e, _, tf, _) in &self.planes {
            consider(e, tf.translation, AIR_REACH, Pick::Plane(e));
        }
        for (e, tf, _) in &self.police {
            consider(e, tf.translation, AIR_REACH, Pick::PoliceHeli(e));
        }
        for &(e, at, _) in &self.spots.0 {
            if self.riders.get(e).is_ok_and(|r| r.bike().is_some()) {
                consider(e, at, BIKE_REACH + 0.5, Pick::Rider(e));
            }
        }
        best.map(|b| b.1)
    }
}

/// What the rope (either one) is hooked into, if anything.
fn roped(grapple: &Grapple) -> Option<Entity> {
    match grapple {
        Grapple::Attached { body: Some(h), .. } | Grapple::Flying { body: Some(h), .. } => Some(h.body.entity),
        _ => None,
    }
}

/// Bits of the world `enter_exit` takes things from.
#[derive(SystemParam)]
struct Taking<'w> {
    outbox: ResMut<'w, Outbox>,
    respawns: ResMut<'w, CarRespawns>,
    returning: ResMut<'w, ParkedReturn>,
    boat_fleet: ResMut<'w, BoatFleet>,
    infamy: ResMut<'w, police::Infamy>,
    hijacked: ResMut<'w, planes::Hijacked>,
    rider_hits: ResMut<'w, RiderHits>,
    bikes: BikeMaker<'w>,
    grapple: ResMut<'w, Grapple>,
    time: Res<'w, Time>,
}

#[allow(clippy::too_many_arguments)]
fn enter_exit(
    mut commands: Commands,
    keys: Res<ButtonInput<KeyCode>>,
    gamepads: Query<&Gamepad>,
    shared: Res<Shared>,
    mut riding: ResMut<Riding>,
    mut take: Taking,
    mut player: Single<(&mut Player, &mut Transform, &mut Injuries)>,
    mut body: Single<&mut Visibility, With<PlayerBody>>,
    near: Nearby,
) {
    let pressed = keys.just_pressed(KeyCode::KeyG) || gamepads.iter().any(|g| g.just_pressed(GamepadButton::West));
    if !pressed {
        return;
    }
    let (ref mut p, ref mut ptf, ref mut inj) = *player;
    if let Some(ride) = riding.0.take() {
        // Out, beside it.
        if let Ok((_, d, tf)) = near.driven.get(ride.entity) {
            let side = tf.rotation
                * Vec3::X
                * match d.kind {
                    RIDE_CAR => d.half.x + 1.2,
                    RIDE_BIKE => 1.0,
                    _ => 3.0,
                };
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
    let on_rope = roped(&take.grapple);
    let Some(pick) = near.pick(me, on_rope) else {
        return;
    };
    // (`drive` puts us in the seat this frame.)
    let (entity, info) = match pick {
        Pick::Car(e) => {
            let Ok((_, car, tf)) = near.cars.get(e) else {
                return;
            };
            let (id, model, paint, half) = traffic::take_car(car, &mut take.respawns, shared.host);
            take.outbox.0.push(NetEvent::Gone { what: GONE_CAR, id, vel: Vec3::ZERO });
            let rot = Quat::from_rotation_y(yaw_of(tf.rotation));
            let mut d = Driven::new(RIDE_CAR, model, paint, rot, Vec3::ZERO);
            d.half = half;
            d.grounded = true;
            commands.entity(e).remove::<Car>().insert((d, Transform::from_translation(tf.translation.with_y(ground_height(tf.translation))).with_rotation(rot)));
            info!("stole car {id}");
            take.infamy.crime(police::CRIME_STEAL);
            (e, RideInfo { kind: RIDE_CAR, model, paint, rot })
        }
        Pick::Parked(e, spot) => {
            let Ok((_, _, tf)) = near.parked.get(e) else {
                return;
            };
            take.outbox.0.push(NetEvent::Gone { what: GONE_PARKED, id: spot as u16, vel: Vec3::ZERO });
            take.returning.planes[spot as usize % PARKED.len()] = PARKED_RETURN;
            let mut d = Driven::new(RIDE_PLANE, 0, spot, tf.rotation, Vec3::ZERO);
            d.grounded = true;
            let info = d.info(tf.rotation);
            commands.entity(e).remove::<Parked>().insert(d);
            info!("stole the plane parked at spot {spot}");
            take.infamy.crime(police::CRIME_STEAL);
            (e, info)
        }
        Pick::Boat(e) => {
            let Ok((_, boat, tf)) = near.boats.get(e) else {
                return;
            };
            let (id, model, paint, vel) = (boat.id, boat.model, boat.paint, boat.vel);
            take.boat_fleet.taken(id);
            take.outbox.0.push(NetEvent::Gone { what: GONE_BOAT, id, vel: Vec3::ZERO });
            let mut d = Driven::new(RIDE_BOAT, model, paint, tf.rotation, vel);
            d.grounded = true;
            d.speed = 0.0;
            d.dir = tf.rotation * Vec3::NEG_Z;
            commands.entity(e).remove::<Boat>().insert(d);
            take.infamy.crime(police::CRIME_STEAL);
            info!("stole boat {id}");
            (e, RideInfo { kind: RIDE_BOAT, model, paint, rot: tf.rotation })
        }
        Pick::ParkedHeli(e, spot) => {
            let Ok((_, _, tf)) = near.helipads.get(e) else {
                return;
            };
            take.outbox.0.push(NetEvent::Gone { what: GONE_PARKED_HELI, id: spot as u16, vel: Vec3::ZERO });
            take.returning.helis[spot as usize % HELIPADS.len()] = PARKED_RETURN;
            let mut d = Driven::new(RIDE_HELI, 0, spot, tf.rotation, Vec3::ZERO);
            d.grounded = true;
            let info = d.info(tf.rotation);
            commands.entity(e).remove::<ParkedHeli>().insert(d);
            info!("stole the helicopter on helipad {spot}");
            take.infamy.crime(police::CRIME_STEAL);
            (e, info)
        }
        Pick::Plane(e) => {
            let Ok((_, plane, tf, g)) = near.planes.get(e) else {
                return;
            };
            let id = plane.id();
            take.hijacked.0.insert(id, take.time.elapsed_secs());
            take.outbox.0.push(NetEvent::Gone { what: GONE_HIJACKED, id, vel: g.vel });
            let d = Driven::new(RIDE_PLANE, 0, id as u8, tf.rotation, g.vel);
            let info = d.info(tf.rotation);
            commands.entity(e).remove::<(Plane, Grabbable)>().insert(d);
            info!("hijacked plane {id} at {:.0} m, {:.0} m/s", tf.translation.y, g.vel.length());
            take.infamy.crime(police::CRIME_STEAL);
            (e, info)
        }
        Pick::PoliceHeli(e) => {
            let Ok((_, tf, g)) = near.police.get(e) else {
                return;
            };
            let d = Driven::new(RIDE_HELI, 0, POLICE_PAINT, tf.rotation, g.vel);
            let info = d.info(tf.rotation);
            commands.entity(e).remove::<(Heli, Grabbable)>().insert((d, MapDot { color: Color::srgb(0.25, 0.55, 0.7), size: 8.0 }));
            info!("hijacked the police helicopter");
            take.infamy.crime(police::CRIME_STEAL * 2.0);
            (e, info)
        }
        Pick::Rider(e) => {
            let (Ok(rider), Some(&(_, at, vel))) = (near.riders.get(e), near.spots.0.iter().find(|s| s.0 == e)) else {
                return;
            };
            let Some(model) = rider.bike() else {
                return;
            };
            // Off they come.
            let off = (at - me).with_y(0.0).normalize_or(Vec3::X);
            take.rider_hits.0.push(RiderHit { rider: e, fling: off * 5.0 + Vec3::Y * 3.0, ours: true, stolen: true });
            let tf = Transform::from_translation(at.with_y(ground_height(at))).looking_to(vel.with_y(0.0).normalize_or(off.cross(Vec3::Y)), Vec3::Y);
            let Some(bike) = take.bikes.spawn(&mut commands, tf, vel, model, rider.paint()) else {
                return;
            };
            info!("took rider {}'s bike", rider.id());
            take.infamy.crime(police::CRIME_STEAL);
            (bike, RideInfo { kind: RIDE_BIKE, model, paint: rider.paint(), rot: tf.rotation })
        }
        Pick::Driven(e) => {
            let Ok((_, d, tf)) = near.driven.get(e) else {
                return;
            };
            (e, d.info(tf.rotation))
        }
    };
    if on_rope == Some(entity) || matches!(pick, Pick::Plane(_) | Pick::PoliceHeli(_)) {
        // Climbed aboard: let go of the rope.
        *take.grapple = Grapple::Idle;
    }
    riding.0 = Some(Ride { entity, info, pos: me, vel: Vec3::ZERO });
    **body = Visibility::Hidden;
    crate::sound::play(&mut commands, crate::sound::Sfx::Land, Some(me), 0.5);
}

/// What the player's asking a helicopter to do.
struct HeliControl {
    forward: f32,
    side: f32,
    lift: f32,
    /// Where the camera looks (yaw).
    yaw: f32,
}

/// Driving and flying, ours and abandoned ones. Puts the player in the seat.
#[allow(clippy::too_many_arguments)]
fn drive(
    mut commands: Commands,
    time: Res<Time>,
    keys: Res<ButtonInput<KeyCode>>,
    pad: Res<Pad>,
    gamepads: Query<&Gamepad>,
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
    // Helicopters: up and down too.
    let up = keys.pressed(KeyCode::Space) || gamepads.iter().any(|g| g.pressed(GamepadButton::South));
    let down = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ControlLeft, KeyCode::KeyC]) || pad.sprint;
    let lift = up as i32 as f32 - down as i32 as f32;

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
        let wrecked = match d.kind {
            RIDE_CAR | RIDE_BIKE => {
                let handling = match (d.kind, d.model) {
                    (RIDE_CAR, _) => &CAR,
                    (_, riders::MOTO) => &MOTO,
                    _ => &BICYCLE,
                };
                drive_car(&mut d, &mut tf, handling, throttle, steer, handbrake, dt, &city, &others, e, &mut hits);
                colliders.0.push(CarBox { center: tf.translation + tf.rotation * Vec3::Y * d.half.y, rot: tf.rotation, half: d.half, vel: d.vel, entity: e });
                d.health <= 0.0
            }
            RIDE_BOAT => {
                drive_boat(&mut d, &mut tf, throttle, steer, handbrake, dt, &city, &others, e, &mut hits);
                regions::boat_colliders(e, &tf, d.vel, d.model, &mut colliders);
                d.health <= 0.0
            }
            RIDE_PLANE => {
                let crashed = fly_plane(&mut d, &mut tf, if ours { Some((throttle, look)) } else { None }, dt, &city);
                for (offset, half) in planes::BOXES {
                    colliders.0.push(CarBox { center: tf.transform_point(offset), rot: tf.rotation, half, vel: d.vel, entity: e });
                }
                crashed || d.health <= 0.0
            }
            _ => {
                let control = ours.then(|| HeliControl { forward: throttle, side: steer, lift, yaw: yaw_of(camera.rotation) });
                let crashed = fly_heli(&mut d, &mut tf, control, dt, &city);
                colliders.0.push(CarBox { center: tf.translation, rot: tf.rotation, half: d.half, vel: d.vel, entity: e });
                crashed || d.health <= 0.0
            }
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

/// Arcade car (and bike) physics. Returns nothing: damage goes into `health`.
#[allow(clippy::too_many_arguments)]
fn drive_car(
    d: &mut Driven,
    tf: &mut Transform,
    h: &Handling,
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
            if v_f < -0.5 { toward(v_f, 0.0, h.brake) } else { toward(v_f, h.top * throttle, h.accel) }
        } else if throttle < -0.05 {
            if v_f > 0.5 { toward(v_f, 0.0, h.brake) } else { toward(v_f, -h.reverse, h.accel * 0.6) }
        } else {
            toward(v_f, 0.0, if handbrake { 18.0 } else { 3.0 })
        };
        v_s *= (-(if handbrake { 1.2 } else { 9.0 }) * dt).exp();
        // Turning: faster the faster you go (up to a point), backwards in reverse.
        let rate = (v_f / 5.0).clamp(-1.0, 1.0) * (h.turn - v_f.abs() / h.top * 0.8);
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
    // Level on the ground; nose follows the fall in the air. Bikes lean into turns.
    let pitch = if d.grounded { 0.0 } else { (d.vel.y / d.vel.length().max(1.0)).clamp(-0.5, 0.5) * 0.5 };
    let lean = if d.kind == RIDE_BIKE { -steer * (v_f / 12.0).clamp(0.0, 1.0) * 0.4 } else { 0.0 };
    let want = Quat::from_rotation_y(d.yaw) * Quat::from_rotation_x(pitch) * Quat::from_rotation_z(lean);
    tf.rotation = tf.rotation.slerp(want, (10.0 * dt).min(1.0));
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

/// Arcade helicopter: turns to face where the camera looks, flies forward, back and
/// sideways, climbs and sinks. With nobody at the controls it sinks gently to the
/// ground. Returns whether it crashed (came down much too hard).
fn fly_heli(d: &mut Driven, tf: &mut Transform, control: Option<HeliControl>, dt: f32, city: &City) -> bool {
    let fwd = forward(d.yaw);
    let right = Vec3::new(-fwd.z, 0.0, fwd.x);
    let (want_flat, want_up) = match &control {
        Some(c) => {
            let turn = (c.yaw - d.yaw + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI;
            d.yaw += turn.clamp(-HELI_TURN * dt, HELI_TURN * dt);
            let fwd = forward(d.yaw);
            let right = Vec3::new(-fwd.z, 0.0, fwd.x);
            let flat = (fwd * c.forward + right * c.side).clamp_length_max(1.0) * HELI_TOP_SPEED;
            // On the ground it can only go up.
            (if d.grounded && c.lift <= 0.0 { Vec3::ZERO } else { flat }, c.lift * HELI_CLIMB)
        }
        None => (Vec3::ZERO, if d.grounded { 0.0 } else { -6.0 }),
    };
    let flat = d.vel.with_y(0.0).lerp(want_flat, 1.0 - (-1.4 * dt).exp());
    let up = d.vel.y + (want_up - d.vel.y) * (1.0 - (-3.0 * dt).exp());
    d.vel = flat + Vec3::Y * up;
    let mut pos = tf.translation + d.vel * dt;
    // Buildings: the cabin and the tail.
    let mut damage = 0.0;
    for (back, r) in [(0.0, 2.4), (5.2, 1.0)] {
        let c = pos - fwd * back;
        for &(min, max) in city.boxes_near(c) {
            if let Some((fixed, n)) = push_sphere_out_of_aabb(c, r, min, max) {
                pos += fixed - c;
                let into = d.vel.dot(n);
                if into < 0.0 {
                    damage += (-into - 8.0).max(0.0) * 4.0;
                    d.vel -= n * into * 1.2;
                }
            }
        }
    }
    let floor = ground_height(pos) + HELI_GEAR;
    d.grounded = false;
    if pos.y <= floor {
        if d.vel.y < -13.0 {
            return true; // came down much too hard
        }
        pos.y = floor;
        d.vel.y = d.vel.y.max(0.0);
        d.grounded = d.vel.y < 0.5;
        if d.grounded {
            let flat = d.vel.with_y(0.0) * (-4.0 * dt).exp();
            d.vel = flat + Vec3::Y * d.vel.y;
        }
    }
    d.health -= damage;
    tf.translation = pos;
    // Nose down to go forward, lean into sideways flight.
    let (along, across) = (d.vel.dot(fwd), d.vel.dot(right));
    let pitch = -(along * 0.012).clamp(-0.3, 0.3);
    let roll = -(across * 0.015).clamp(-0.35, 0.35);
    let want = Quat::from_rotation_y(d.yaw) * Quat::from_rotation_x(pitch) * Quat::from_rotation_z(roll);
    tf.rotation = tf.rotation.slerp(want, (6.0 * dt).min(1.0));
    false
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
    let share = match d.kind {
        RIDE_CAR => ROPE_SHARE_CAR,
        RIDE_BIKE => ROPE_SHARE_BIKE,
        RIDE_PLANE => ROPE_SHARE_PLANE,
        RIDE_BOAT => 0.14,
        _ => ROPE_SHARE_HELI,
    };
    let dv = p.vel - ride.vel;
    let dx = ptf.translation - ride.pos;
    d.vel += dv * share;
    if d.kind == RIDE_BOAT {
        let next = tf.translation + dx.with_y(0.0) * share;
        if navigable(next, tf.rotation) {
            tf.translation = next;
        }
        d.vel.y = 0.0;
    } else {
        tf.translation += dx * share;
    }
    if d.kind == RIDE_PLANE {
        d.speed = d.vel.length();
    } else if matches!(d.kind, RIDE_CAR | RIDE_BIKE) && dv.y * share > 2.0 {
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
        let k = match d.kind {
            RIDE_CAR => 0.1,
            RIDE_BIKE => 0.3,
            RIDE_PLANE => 0.02,
            RIDE_BOAT => 0.05,
            _ => 0.05,
        };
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

#[derive(SystemParam)]
struct WreckParams<'w, 's> {
    blasts: ResMut<'w, Blasts>,
    outbox: ResMut<'w, Outbox>,
    parts: MeshParts<'w, 's>,
    children: Query<'w, 's, &'static Children>,
    debris_assets: Res<'w, DebrisAssets>,
}

impl WreckParams<'_, '_> {
    /// A stolen car or bike comes apart; a plane or helicopter blows up (for everyone,
    /// like a rocket).
    fn wreck(&mut self, commands: &mut Commands, e: Entity, kind: u8, at: Vec3, vel: Vec3) {
        match kind {
            RIDE_CAR => traffic::wreck_stolen(commands, &self.parts, &self.children, &self.debris_assets, e, vel + Vec3::Y * 7.0),
            RIDE_BIKE => {
                debris::shatter(commands, &self.parts, &self.children, e, vel * 0.5 + Vec3::Y * 5.0, 6.0, 0.25, &mut rand::rng());
                crate::sound::play(commands, crate::sound::Sfx::CarCrunch, Some(at), 0.8);
                commands.entity(e).despawn();
            }
            _ => {
                self.blasts.0.push(at);
                self.outbox.0.push(NetEvent::Explode { rocket: planes::CRASH_BLAST, at });
                debris::shatter(commands, &self.parts, &self.children, e, vel * 0.6, 14.0, 0.8, &mut rand::rng());
                commands.entity(e).despawn();
            }
        }
    }
}

/// Cars, planes and helicopters other players took.
#[allow(clippy::too_many_arguments)]
fn taken(
    mut commands: Commands,
    shared: Res<Shared>,
    mut gone: ResMut<GoneIn>,
    mut respawns: ResMut<CarRespawns>,
    cars: Query<(Entity, &Car)>,
    parked: Query<(Entity, &Parked)>,
    helipads: Query<(Entity, &ParkedHeli)>,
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
            if let Some(t) = returning.planes.get_mut(id as usize) {
                *t = PARKED_RETURN;
            }
            false
        }
        GONE_PARKED_HELI => {
            for (e, spot) in &helipads {
                if spot.0 as u16 == id {
                    commands.entity(e).despawn();
                }
            }
            if let Some(t) = returning.helis.get_mut(id as usize) {
                *t = PARKED_RETURN;
            }
            false
        }
        _ => true,
    });
}

/// Seconds until each parking spot (and helipad) gets its aircraft back (0: it has one,
/// or should).
#[derive(Resource, Default)]
struct ParkedReturn {
    planes: [f32; PARKED.len()],
    helis: [f32; HELIPADS.len()],
}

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
        let t = &mut returning.planes[i];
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

/// Keeps a helicopter on each helipad (a while after one is taken).
fn park_helis(
    mut commands: Commands,
    time: Res<Time>,
    assets: Option<Res<PoliceAssets>>,
    mut returning: ResMut<ParkedReturn>,
    parked: Query<&ParkedHeli>,
) {
    let Some(assets) = assets else {
        return;
    };
    let dt = time.delta_secs();
    for (i, &(at, face)) in HELIPADS.iter().enumerate() {
        let t = &mut returning.helis[i];
        if *t > 0.0 {
            *t -= dt;
            continue;
        }
        if parked.iter().any(|p| p.0 as usize == i) {
            continue;
        }
        let e = commands
            .spawn((
                ParkedHeli(i as u8),
                MapDot { color: Color::srgb(0.25, 0.55, 0.7), size: 8.0 },
                Transform::from_translation(at + Vec3::Y * HELI_GEAR).looking_to(face, Vec3::Y),
                Visibility::default(),
            ))
            .id();
        police::civil_heli_visual(&mut commands, &assets, e, i as u8);
    }
}

/// Shows the rider on a stolen bike while someone's on it.
fn show_seated(riding: Res<Riding>, mut seated: Query<(&ChildOf, &mut Visibility), With<Seated>>) {
    for (parent, mut vis) in &mut seated {
        let want = if riding.entity() == Some(parent.parent()) { Visibility::Inherited } else { Visibility::Hidden };
        if *vis != want {
            *vis = want;
        }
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
    grapple: Res<Grapple>,
    player: Single<&Transform, With<Player>>,
    near: Nearby,
    mut text: Single<&mut Text, With<Prompt>>,
) {
    let want = if let Some(r) = riding.info() {
        match r.kind {
            RIDE_CAR => "G / Square: get out   |   W/S drive, A/D steer, Space handbrake",
            RIDE_BIKE => "G / Square: get off   |   W/S ride, A/D steer, Space brake",
            RIDE_BOAT => "G / Square: get out   |   W/S throttle, A/D steer, Space brake",
            RIDE_PLANE => "G / Square: get out   |   W/S throttle, fly where you look",
            _ => "G / Square: get out   |   turn with the camera, W/A/S/D fly, Space up, Shift/Ctrl down",
        }
    } else {
        match near.pick(player.translation, roped(&grapple)) {
            Some(Pick::Car(_)) => "G / Square: steal car",
            Some(Pick::Rider(_)) => "G / Square: steal bike",
            Some(Pick::Parked(..)) => "G / Square: steal plane",
            Some(Pick::Boat(_)) => "G / Square: drive boat",
            Some(Pick::ParkedHeli(..)) => "G / Square: steal helicopter",
            Some(Pick::Plane(_)) => "G / Square: hijack plane",
            Some(Pick::PoliceHeli(_)) => "G / Square: hijack police helicopter",
            Some(Pick::Driven(e)) => match near.driven.get(e).map(|(_, d, _)| (d.kind, d.grounded)) {
                Ok((RIDE_CAR, _)) => "G / Square: steal car",
                Ok((RIDE_BIKE, _)) => "G / Square: get on bike",
                Ok((RIDE_BOAT, _)) => "G / Square: drive boat",
                Ok((RIDE_PLANE, true)) => "G / Square: steal plane",
                Ok((RIDE_PLANE, false)) => "G / Square: hijack plane",
                Ok((_, true)) => "G / Square: steal helicopter",
                _ => "G / Square: hijack helicopter",
            },
            None => "",
        }
    };
    if text.0 != want {
        text.0 = want.to_string();
    }
}

/// Other players in vehicles: draw the vehicle instead of them.
#[allow(clippy::too_many_arguments)]
fn remote_rides(
    mut commands: Commands,
    car_assets: Option<Res<CarAssets>>,
    plane_assets: Option<Res<PlaneAssets>>,
    heli_assets: Option<Res<PoliceAssets>>,
    bike_assets: Option<Res<RiderAssets>>,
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
                let ok = match info.kind {
                    RIDE_CAR => car_assets.as_ref().is_some_and(|a| traffic::car_visual(&mut commands, a, visual, info.model, info.paint)),
                    RIDE_PLANE => plane_assets.as_ref().map(|a| planes::plane_visual(&mut commands, a, visual, info.paint)).is_some(),
                    RIDE_BOAT => boat_assets.as_ref().map(|a| a.visual(&mut commands, visual, info.model, info.paint)).is_some(),
                    RIDE_BIKE => bike_assets.as_ref().map(|a| riders::bike_visual(&mut commands, a, visual, info.model, info.paint, true)).is_some(),
                    RIDE_HELI => heli_assets.as_ref().map(|a| police::civil_heli_visual(&mut commands, a, visual, info.paint)).is_some(),
                    _ => false,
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

/// Autopilot test "hijack": looks at each kind of rider, takes a cyclist's bike and
/// rides it, takes a helicopter off a helipad and flies it out over the countryside,
/// hijacks a plane in flight, then the police helicopter. Logs what happened and saves
/// screenshots.
#[allow(clippy::too_many_arguments)]
pub fn debug_hijack(
    mut commands: Commands,
    time: Res<Time>,
    mut keys: ResMut<ButtonInput<KeyCode>>,
    mut rig: ResMut<crate::CamRig>,
    riding: Res<Riding>,
    spots: Res<RiderSpots>,
    riders: Query<&Rider>,
    flying: Query<&Transform, (Or<(With<Plane>, With<Heli>)>, Without<Player>)>,
    planes: Query<Entity, With<Plane>>,
    helis: Query<Entity, With<Heli>>,
    mut infamy: ResMut<police::Infamy>,
    driven: Query<(&Driven, &Transform), Without<Player>>,
    mut player: Single<(&mut Player, &mut Transform)>,
    mut body: Single<&mut Visibility, With<PlayerBody>>,
    mut stage: Local<(u32, f32, Vec3)>,
    mut exit: MessageWriter<AppExit>,
) {
    let Ok(dir) = std::env::var("GRAPPLE_AUTOPILOT") else {
        return;
    };
    if std::env::var("GRAPPLE_AUTOPILOT_TEST").as_deref() != Ok("hijack") {
        return;
    }
    let shot = |commands: &mut Commands, name: &str| {
        commands
            .spawn(bevy::render::view::screenshot::Screenshot::primary_window())
            .observe(bevy::render::view::screenshot::save_to_disk(format!("{dir}/shot_{name}.png")));
    };
    let look = |rig: &mut crate::CamRig, d: Vec3| {
        rig.yaw = (-d.x).atan2(-d.z);
        rig.pitch = -(d.y / d.length().max(0.1)).asin() * 0.8;
    };
    let t = time.elapsed_secs();
    let (ref mut p, ref mut ptf) = *player;
    let ride = || riding.entity().and_then(|e| driven.get(e).ok());
    let nearest_rider = |kind: u8, from: Vec3| {
        spots.0.iter().filter(|(e, ..)| riders.get(*e).is_ok_and(|r| r.kind == kind)).min_by(|a, b| a.1.distance(from).total_cmp(&b.1.distance(from))).copied()
    };
    keys.release(KeyCode::KeyG);
    let since = t - stage.1;
    let next = |stage: &mut (u32, f32, Vec3)| {
        stage.0 += 1;
        stage.1 = t;
    };
    match stage.0 {
        // Look at someone on the track, a skier and someone on the lift.
        0 | 2 | 4 if since > 2.5 || (stage.0 == 0 && t > 4.0) => {
            let kind = [riders::TRACK, riders::SKI, riders::LIFT][stage.0 as usize / 2];
            match nearest_rider(kind, Vec3::ZERO) {
                Some((_, at, vel)) => {
                    let side = vel.with_y(0.0).normalize_or(Vec3::X).cross(Vec3::Y);
                    ptf.translation = at + side * 9.0 + vel * 0.6 + Vec3::Y * 2.0;
                    p.vel = Vec3::ZERO;
                    info!("hijack test: {} riders of kind {kind}; looking at one at {at}", spots.0.iter().filter(|s| riders.get(s.0).is_ok_and(|r| r.kind == kind)).count());
                    stage.2 = at;
                }
                None => info!("hijack test: nobody of kind {kind} about"),
            }
            next(&mut stage);
        }
        1 | 3 | 5 => {
            // Hang beside them (out of the way of the camera) and watch.
            p.vel = Vec3::ZERO;
            **body = Visibility::Hidden;
            let kind = [riders::TRACK, riders::SKI, riders::LIFT][stage.0 as usize / 2];
            if let Some((_, at, vel)) = nearest_rider(kind, stage.2) {
                let side = vel.with_y(0.0).normalize_or(Vec3::X).cross(Vec3::Y);
                ptf.translation = at + side * 7.0 + Vec3::Y * 3.0;
                look(&mut rig, at - ptf.translation);
                stage.2 = at;
            }
            if since > 1.0 {
                shot(&mut commands, ["track", "ski", "lift"][stage.0 as usize / 2]);
                next(&mut stage);
            }
        }
        // A cyclist: take their bike.
        6 if since > 1.0 => {
            **body = Visibility::Inherited;
            let Some((_, at, vel)) = nearest_rider(riders::CITY, Vec3::ZERO) else {
                info!("hijack test: no cyclists");
                stage.0 = 99;
                return;
            };
            let side = vel.with_y(0.0).normalize_or(Vec3::X).cross(Vec3::Y);
            ptf.translation = at + side * 1.6 + vel * 0.05;
            p.vel = vel;
            look(&mut rig, vel.with_y(0.0).normalize_or(Vec3::X) * 5.0 - side * 3.0);
            shot(&mut commands, "cyclist");
            keys.press(KeyCode::KeyG);
            next(&mut stage);
        }
        7 if since > 0.3 => {
            info!("hijack test: on a bike: {}", ride().is_some_and(|(d, _)| d.kind == RIDE_BIKE));
            stage.2 = ride().map_or(Vec3::ZERO, |(_, tf)| tf.translation);
            keys.press(KeyCode::KeyW);
            next(&mut stage);
        }
        8 if since > 2.5 => {
            if let Some((d, tf)) = ride() {
                rig.yaw = yaw_of(tf.rotation);
                rig.pitch = -0.2;
                info!("hijack test: rode {:.0} m, now {:.1} m/s, health {:.0}", tf.translation.distance(stage.2), d.vel.length(), d.health);
            }
            shot(&mut commands, "bike");
            keys.release(KeyCode::KeyW);
            keys.press(KeyCode::KeyG);
            next(&mut stage);
        }
        // A helicopter off a helipad, and out over the countryside.
        9 if since > 0.5 => {
            info!("hijack test: off the bike: {}", riding.0.is_none());
            let (at, _) = HELIPADS[0];
            ptf.translation = at + Vec3::new(0.0, 1.0, -4.0);
            p.vel = Vec3::ZERO;
            next(&mut stage);
        }
        10 if since > 1.0 => {
            keys.press(KeyCode::KeyG);
            next(&mut stage);
        }
        11 => {
            info!("hijack test: in a helicopter: {}", ride().is_some_and(|(d, _)| d.kind == RIDE_HELI));
            keys.press(KeyCode::Space);
            rig.yaw = yaw_of(Quat::from_rotation_arc(Vec3::NEG_Z, Vec3::X));
            rig.pitch = -0.25;
            next(&mut stage);
        }
        12 if since > 3.0 => {
            keys.release(KeyCode::Space);
            keys.press(KeyCode::KeyW);
            if let Some((_, tf)) = ride() {
                info!("hijack test: helicopter up to {:.0} m", tf.translation.y);
            }
            next(&mut stage);
        }
        13 if since > 8.0 => {
            if let Some((d, tf)) = ride() {
                info!("hijack test: helicopter at {} ({:.0} m/s, health {:.0}), in the city: {}", tf.translation, d.vel.length(), d.health, crate::regions::in_city(tf.translation.xz()));
            } else {
                info!("hijack test: not in the helicopter any more (crashed?)");
            }
            shot(&mut commands, "heli");
            keys.release(KeyCode::KeyW);
            keys.press(KeyCode::KeyG);
            next(&mut stage);
        }
        // A plane in flight.
        14 if since > 0.5 => {
            let plane = planes.iter().filter_map(|e| flying.get(e).ok()).find(|tf| tf.translation.y > 40.0).or_else(|| planes.iter().filter_map(|e| flying.get(e).ok()).next());
            let Some(tf) = plane else {
                info!("hijack test: no planes flying");
                stage.0 = 16;
                return;
            };
            ptf.translation = tf.translation + tf.rotation * Vec3::new(9.0, 0.0, 0.0);
            p.vel = tf.rotation * Vec3::NEG_Z * 30.0;
            stage.2 = tf.translation;
            keys.press(KeyCode::KeyG);
            next(&mut stage);
        }
        15 if since > 0.3 => {
            match ride() {
                Some((d, tf)) => {
                    info!("hijack test: hijacked a plane: {} at {:.0} m, {:.0} m/s, grounded {}", d.kind == RIDE_PLANE, tf.translation.y, d.speed, d.grounded);
                    rig.yaw = yaw_of(tf.rotation);
                    rig.pitch = -0.1;
                }
                None => info!("hijack test: didn't get the plane"),
            }
            shot(&mut commands, "hijack");
            next(&mut stage);
        }
        // The police helicopter.
        16 if since > 2.0 => {
            if riding.0.is_some() {
                keys.press(KeyCode::KeyG);
            }
            ptf.translation = Vec3::new(10.0, 2.0, 10.0);
            p.vel = Vec3::ZERO;
            infamy.crime(5.99);
            next(&mut stage);
        }
        17 => {
            p.vel = Vec3::ZERO;
            let Some(tf) = helis.iter().find_map(|e| flying.get(e).ok()) else {
                if since > 20.0 {
                    info!("hijack test: the police helicopter never came");
                    stage.0 = 99;
                }
                return;
            };
            if since > 3.0 {
                info!("hijack test: police helicopter at {}", tf.translation);
                ptf.translation = tf.translation + Vec3::new(4.0, 0.0, 0.0);
                keys.press(KeyCode::KeyG);
                next(&mut stage);
            }
        }
        18 if since > 0.3 => {
            info!(
                "hijack test: in the police helicopter: {}; police helicopters left {}",
                ride().is_some_and(|(d, _)| d.kind == RIDE_HELI && d.paint == POLICE_PAINT),
                helis.iter().count()
            );
            shot(&mut commands, "police");
            stage.0 = 99;
        }
        99 => {
            stage.0 = 100;
            stage.1 = t;
        }
        100 if since > 1.0 => {
            exit.write(AppExit::Success);
            stage.0 = 101;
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
