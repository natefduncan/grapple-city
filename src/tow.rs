//! Grappling people and cars.
//!
//! The hook can catch a person or a car as well as a building. The rope then joins two
//! bodies rather than tying you to a fixed point: when it goes taut, both ends are pulled
//! together, the lighter one more. A person is lighter than you, so you can yank them off
//! their feet, reel them in, and swing them into things; a car is much heavier, so mostly
//! it drags you (hook a passing car for a ride), though a car you pull on leaves the
//! traffic and becomes a loose body you can tow.
//!
//! `simulate` (main.rs) does the rope physics and adds up what the rope did to the other
//! end in `Hooked::tug` and `Hooked::pull`; `apply` passes that on to the person or car.
//! `track` keeps the hook stuck to them as they move, and drops it if they're destroyed.
//!
//! In multiplayer the host's copy of a car or person is the real one (see world.rs), so a
//! follower also sends its rope's pull to the host (`world::TowOut`), which applies it
//! there (`apply_remote`).

use bevy::prelude::*;

use crate::{
    city::ray_aabb,
    pedestrians::Pedestrian,
    traffic::{Car, CAR_HALF},
    world::{Shared, TowIn, TowOut},
    Grapple,
};

/// Masses relative to the player's.
const PERSON_MASS: f32 = 0.6;
const CAR_MASS: f32 = 8.0;
/// People are thin: aim at a ball this big around them.
const PERSON_AIM_RADIUS: f32 = 0.7;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Person,
    Car,
    /// Anything else with a `Grabbable`: rubble, birds, planes.
    Prop,
}

/// Something loose the hook can catch besides people and cars. Whatever moves it keeps
/// `vel` up to date, and takes the rope's pull through `tug`.
#[derive(Component, Clone, Copy, Debug)]
pub struct Grabbable {
    pub vel: Vec3,
    /// Relative to the player's.
    pub mass: f32,
    /// Aim at a ball this big round its Transform.
    pub radius: f32,
    /// What ropes did to it since its owner last looked: velocity change.
    pub tug: Vec3,
    /// For things the host keeps (planes): an id that's the same in every game, so a
    /// follower's rope can pull on the host's copy (as with cars: see world::TowOut).
    pub net: Option<u16>,
}

impl Grabbable {
    pub fn new(mass: f32, radius: f32) -> Self {
        Self { vel: Vec3::ZERO, mass, radius, tug: Vec3::ZERO, net: None }
    }
}

/// Something the hook can catch, and where on it (relative to its Transform).
#[derive(Clone, Copy, Debug)]
pub struct Body {
    pub entity: Entity,
    pub kind: Kind,
    pub local: Vec3,
    /// Relative to the player's.
    pub mass: f32,
}

/// The other end of a rope hooked onto a person or a car.
#[derive(Clone, Copy, Debug)]
pub struct Hooked {
    pub body: Body,
    /// Their velocity, kept up to date through the physics substeps.
    pub vel: Vec3,
    /// How much of a rope correction falls on the player (the rest on them).
    pub share: f32,
    /// What the rope did to them this frame: velocity change and displacement.
    pub tug: Vec3,
    pub pull: Vec3,
}

impl Hooked {
    pub fn new(body: Body) -> Self {
        Self {
            body,
            vel: Vec3::ZERO,
            share: body.mass / (1.0 + body.mass),
            tug: Vec3::ZERO,
            pull: Vec3::ZERO,
        }
    }

    pub fn label(&self) -> &'static str {
        match self.body.kind {
            Kind::Person => "got someone",
            Kind::Car => "towing",
            Kind::Prop => "hooked",
        }
    }
}

/// A person, as something to hook (for the autopilot tests).
pub fn person(entity: Entity) -> Body {
    Body { entity, kind: Kind::Person, local: Vec3::ZERO, mass: PERSON_MASS }
}

/// The nearest person, car or other grabbable thing along a ray, within `reach`:
/// (distance, what was hit).
pub fn raycast_bodies(
    origin: Vec3,
    dir: Vec3,
    reach: f32,
    cars: &Query<(Entity, &Transform), With<Car>>,
    peds: &Query<(Entity, &Transform), With<Pedestrian>>,
    props: &Query<(Entity, &Transform, &Grabbable)>,
) -> Option<(f32, Body)> {
    let mut best: Option<(f32, Body)> = None;
    let mut consider = |t: f32, body: Body| {
        if t <= reach && best.is_none_or(|(b, _)| t < b) {
            best = Some((t, body));
        }
    };
    for (entity, tf) in cars {
        // The car's box, in its own frame: its Transform sits on the street.
        let inv = tf.rotation.inverse();
        let o = inv * (origin - tf.translation);
        let d = inv * dir;
        let half = CAR_HALF;
        if let Some(t) = ray_aabb(o, d, Vec3::new(-half.x, 0.0, -half.z), Vec3::new(half.x, half.y * 2.0, half.z)) {
            consider(t, Body { entity, kind: Kind::Car, local: o + d * t, mass: CAR_MASS });
        }
    }
    let ball = |centre: Vec3, r: f32| {
        let oc = origin - centre;
        let b = oc.dot(dir);
        let disc = b * b - (oc.length_squared() - r * r);
        (disc >= 0.0).then(|| -b - disc.sqrt()).filter(|&t| t > 0.0)
    };
    for (entity, tf) in peds {
        if let Some(t) = ball(tf.translation, PERSON_AIM_RADIUS) {
            consider(t, person(entity));
        }
    }
    for (entity, tf, g) in props {
        if let Some(t) = ball(tf.translation, g.radius) {
            consider(t, Body { entity, kind: Kind::Prop, local: Vec3::ZERO, mass: g.mass });
        }
    }
    best
}

/// Moves both hooks along with whoever they're in, before the physics runs. Lets go if
/// they've been destroyed.
pub fn track(
    mut grapple: ResMut<Grapple>,
    mut grapple2: ResMut<crate::web2::Grapple2>,
    peds: Query<(&Transform, &Pedestrian)>,
    cars: Query<(&Transform, &Car), Without<Pedestrian>>,
    props: Query<(&Transform, &Grabbable), (Without<Pedestrian>, Without<Car>)>,
) {
    for g in [&mut *grapple, &mut grapple2.0] {
        track_one(g, &peds, &cars, &props);
    }
}

fn track_one(
    grapple: &mut Grapple,
    peds: &Query<(&Transform, &Pedestrian)>,
    cars: &Query<(&Transform, &Car), Without<Pedestrian>>,
    props: &Query<(&Transform, &Grabbable), (Without<Pedestrian>, Without<Car>)>,
) {
    let body = match &*grapple {
        Grapple::Flying { body: Some(h), .. } | Grapple::Attached { body: Some(h), .. } => h.body,
        _ => return,
    };
    let found = match body.kind {
        Kind::Person => peds.get(body.entity).ok().map(|(tf, p)| (tf.translation + tf.rotation * body.local, p.velocity())),
        Kind::Car => cars.get(body.entity).ok().map(|(tf, c)| (tf.translation + tf.rotation * body.local, c.velocity())),
        Kind::Prop => props.get(body.entity).ok().map(|(tf, g)| (tf.translation + tf.rotation * body.local, g.vel)),
    };
    let Some((at, vel)) = found else {
        *grapple = Grapple::Idle;
        return;
    };
    match grapple {
        Grapple::Flying { target: point, body: Some(h), .. } | Grapple::Attached { anchor: point, body: Some(h), .. } => {
            *point = at;
            h.vel = vel;
            h.tug = Vec3::ZERO;
            h.pull = Vec3::ZERO;
        }
        _ => {}
    }
}

/// Hands what the ropes did this frame on to whatever is at the other end (and, if it's
/// the host's, tells the host).
pub fn apply(
    shared: Res<Shared>,
    mut out: ResMut<TowOut>,
    mut grapple: ResMut<Grapple>,
    mut grapple2: ResMut<crate::web2::Grapple2>,
    mut peds: Query<(&mut Transform, &mut Pedestrian)>,
    mut cars: Query<(&mut Transform, &mut Car), Without<Pedestrian>>,
    mut props: Query<(&mut Transform, &mut Grabbable), (Without<Pedestrian>, Without<Car>)>,
) {
    for g in [&mut *grapple, &mut grapple2.0] {
        apply_one(g, &shared, &mut out, &mut peds, &mut cars, &mut props);
    }
}

fn apply_one(
    grapple: &mut Grapple,
    shared: &Shared,
    out: &mut TowOut,
    peds: &mut Query<(&mut Transform, &mut Pedestrian)>,
    cars: &mut Query<(&mut Transform, &mut Car), Without<Pedestrian>>,
    props: &mut Query<(&mut Transform, &mut Grabbable), (Without<Pedestrian>, Without<Car>)>,
) {
    let Grapple::Attached { body: Some(h), .. } = grapple else {
        return;
    };
    if h.tug == Vec3::ZERO && h.pull == Vec3::ZERO {
        return;
    }
    let (kind, local, dv, dx) = (h.body.kind, h.body.local, h.tug, h.pull);
    let id = match kind {
        Kind::Person => peds.get_mut(h.body.entity).ok().map(|(mut tf, mut ped)| {
            tf.translation += dx;
            ped.tug(dv);
            ped.id()
        }),
        Kind::Car => cars.get_mut(h.body.entity).ok().map(|(mut tf, mut car)| {
            tf.translation += dx;
            car.tow(dv, tf.rotation * (local - Vec3::Y * CAR_HALF.y));
            car.id()
        }),
        Kind::Prop => props.get_mut(h.body.entity).ok().and_then(|(mut tf, mut g)| {
            tf.translation += dx;
            g.vel += dv;
            g.tug += dv;
            // Only the host's things need telling (the rest are ours alone).
            g.net
        }),
    };
    h.tug = Vec3::ZERO;
    h.pull = Vec3::ZERO;
    if let (Some(id), false) = (id, shared.host) {
        // Added up until the next packet goes.
        out.0 = Some(match out.0 {
            Some((k, i, _, sum_dv, sum_dx)) if k == kind && i == id => (kind, id, local, sum_dv + dv, sum_dx + dx),
            _ => (kind, id, local, dv, dx),
        });
    }
}

/// The host: other players' ropes pulling on its cars and people.
pub fn apply_remote(
    mut tows: ResMut<TowIn>,
    mut peds: Query<(&mut Transform, &mut Pedestrian)>,
    mut cars: Query<(&mut Transform, &mut Car), Without<Pedestrian>>,
    mut props: Query<(&mut Transform, &mut Grabbable), (Without<Pedestrian>, Without<Car>)>,
) {
    for (kind, id, local, dv, dx) in tows.0.drain(..) {
        match kind {
            Kind::Person => {
                if let Some((mut tf, mut ped)) = peds.iter_mut().find(|(_, p)| p.id() == id) {
                    tf.translation += dx;
                    ped.tug(dv);
                }
            }
            Kind::Prop => {
                if let Some((mut tf, mut g)) = props.iter_mut().find(|(_, g)| g.net == Some(id)) {
                    tf.translation += dx;
                    g.vel += dv;
                    g.tug += dv;
                }
            }
            Kind::Car => {
                if let Some((mut tf, mut car)) = cars.iter_mut().find(|(_, c)| c.id() == id) {
                    tf.translation += dx;
                    let lever = tf.rotation * (local - Vec3::Y * CAR_HALF.y);
                    car.tow(dv, lever);
                }
            }
        }
    }
}

/// Autopilot test "tow" (GRAPPLE_AUTOPILOT_TEST=tow): hooks a person and swings them
/// about, then hooks a passing car and pulls on it. Logs what happened and saves
/// screenshots.
#[allow(clippy::too_many_arguments)]
pub fn debug_tow(
    mut commands: Commands,
    time: Res<Time>,
    mut rig: ResMut<crate::CamRig>,
    mut grapple: ResMut<Grapple>,
    peds: Query<(Entity, &Transform, &Pedestrian), Without<crate::Player>>,
    cars: Query<(Entity, &Transform, &Car), (Without<crate::Player>, Without<Pedestrian>)>,
    mut player: Single<(&mut crate::Player, &mut Transform), (Without<Pedestrian>, Without<Car>)>,
    mut picked: Local<Option<(Entity, Vec3)>>,
    mut stage: Local<u32>,
    mut exit: MessageWriter<AppExit>,
) {
    let Ok(dir) = std::env::var("GRAPPLE_AUTOPILOT") else {
        return;
    };
    if std::env::var("GRAPPLE_AUTOPILOT_TEST").as_deref() != Ok("tow") {
        return;
    }
    let shot = |commands: &mut Commands, name: &str| {
        commands
            .spawn(bevy::render::view::screenshot::Screenshot::primary_window())
            .observe(bevy::render::view::screenshot::save_to_disk(format!("{dir}/shot_{name}.png")));
    };
    let t = time.elapsed_secs();
    let (ref mut p, ref mut tf) = *player;
    let look_at = |rig: &mut crate::CamRig, from: Vec3, at: Vec3| {
        let look = at - from;
        rig.yaw = (-look.x).atan2(-look.z);
        rig.pitch = 0.2;
    };
    match *stage {
        0 if t > 1.5 => {
            // Someone walking on a sidewalk near the middle of the city.
            let Some((e, ptf, _)) = peds
                .iter()
                .filter(|(_, _, p)| p.velocity() == Vec3::ZERO)
                .min_by(|a, b| a.1.translation.length().total_cmp(&b.1.translation.length()))
            else {
                info!("tow test: nobody to hook");
                *stage = 20;
                return;
            };
            let at = ptf.translation;
            // Stand in the street beside them, 12 m off.
            let side = if at.x.rem_euclid(crate::BLOCK_SIZE) < crate::BLOCK_SIZE * 0.5 { -1.0 } else { 1.0 };
            tf.translation = Vec3::new(at.x + side * 12.0, 1.0, at.z);
            p.vel = Vec3::ZERO;
            look_at(&mut rig, tf.translation, at);
            *grapple = Grapple::Flying {
                pos: tf.translation + Vec3::Y * 0.8,
                target: at,
                body: Some(Hooked::new(person(e))),
            };
            *picked = Some((e, at));
            info!("tow test: hooking the person at {at} from {}", tf.translation);
            *stage = 1;
        }
        1 if t > 2.2 => {
            let (e, start) = picked.unwrap();
            let Ok((_, ptf, ped)) = peds.get(e) else {
                info!("tow test: the person is gone");
                *stage = 20;
                return;
            };
            let state = match *grapple {
                Grapple::Attached { body: Some(_), .. } => "attached to them",
                Grapple::Attached { .. } => "attached to something else",
                Grapple::Flying { .. } => "still flying",
                Grapple::Idle => "idle",
            };
            info!(
                "tow test: after the hook hit: hook {state}, person moved {:.1} m towards us, speed {:.1}",
                start.distance(tf.translation) - ptf.translation.distance(tf.translation),
                ped.velocity().length()
            );
            shot(&mut commands, "yank");
            // Leap up and sideways: they should come along.
            p.vel = Vec3::new(0.0, 22.0, 18.0);
            p.grounded = false;
            *picked = Some((e, ptf.translation));
            *stage = 2;
        }
        2 if t > 3.4 => {
            let (e, start) = picked.unwrap();
            if let Ok((_, ptf, ped)) = peds.get(e) {
                info!(
                    "tow test: after leaping: person moved {:.1} m (now {:.1} m from us), speed {:.1}",
                    ptf.translation.distance(start),
                    ptf.translation.distance(tf.translation),
                    ped.velocity().length()
                );
                look_at(&mut rig, tf.translation, ptf.translation);
            } else {
                info!("tow test: after leaping: the person came apart");
            }
            shot(&mut commands, "swing");
            *grapple = Grapple::Idle;
            *stage = 3;
        }
        3 if t > 5.0 => {
            // A car driving along near the middle of the city.
            let Some((e, ctf, car)) = cars
                .iter()
                .filter(|(_, _, c)| c.velocity().length() > 8.0)
                .min_by(|a, b| a.1.translation.length().total_cmp(&b.1.translation.length()))
            else {
                info!("tow test: no car to hook");
                *stage = 20;
                return;
            };
            let heading = car.velocity().normalize();
            let at = ctf.translation;
            // Stand behind it, on the road.
            tf.translation = at - heading * 9.0 + Vec3::Y * 1.0;
            p.vel = Vec3::ZERO;
            look_at(&mut rig, tf.translation, at);
            let rear = Vec3::new(0.0, CAR_HALF.y, CAR_HALF.z);
            *grapple = Grapple::Flying {
                pos: tf.translation + Vec3::Y * 0.8,
                target: ctf.translation + ctf.rotation * rear,
                body: Some(Hooked::new(Body { entity: e, kind: Kind::Car, local: rear, mass: CAR_MASS })),
            };
            *picked = Some((e, tf.translation));
            info!("tow test: hooking the car at {at} doing {:.1} m/s", car.velocity().length());
            *stage = 4;
        }
        4 if t > 6.5 => {
            let (e, start) = picked.unwrap();
            let car = cars.get(e).ok();
            info!(
                "tow test: hooked on the car: we've been dragged {:.1} m, car at {:.1} m/s, rope {}",
                tf.translation.distance(start),
                car.map_or(0.0, |c| c.2.velocity().length()),
                match *grapple {
                    Grapple::Attached { body: Some(_), .. } => "on the car",
                    _ => "not on the car",
                }
            );
            if let Some((_, ctf, _)) = car {
                look_at(&mut rig, tf.translation, ctf.translation);
                // Haul back on it hard.
                let back = (tf.translation - ctf.translation).normalize_or(Vec3::X);
                p.vel = back * 40.0 + Vec3::Y * 12.0;
                p.grounded = false;
                *picked = Some((e, ctf.translation));
            }
            shot(&mut commands, "ride");
            *stage = 5;
        }
        5 if t > 8.0 => {
            let (e, start) = picked.unwrap();
            if let Ok((_, ctf, car)) = cars.get(e) {
                info!(
                    "tow test: after hauling: car moved {:.1} m, now {:.1} m/s, tilted {:.0} deg",
                    ctf.translation.distance(start),
                    car.velocity().length(),
                    (ctf.rotation * Vec3::Y).angle_between(Vec3::Y).to_degrees()
                );
                look_at(&mut rig, tf.translation, ctf.translation);
            } else {
                info!("tow test: after hauling: the car was wrecked");
            }
            shot(&mut commands, "tow");
            *stage = 6;
        }
        6 if t > 9.0 => {
            exit.write(AppExit::Success);
            *stage = 21;
        }
        20 => {
            exit.write(AppExit::Success);
            *stage = 21;
        }
        _ => {}
    }
}
