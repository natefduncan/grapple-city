//! The shared world: cars and pedestrians kept in step between players.
//!
//! Every game simulates traffic and pedestrians, but in multiplayer one game, the host,
//! is in charge of them. The host's word is final: it alone damages, wrecks and
//! splatters them and brings in replacements, and it streams the full state of every
//! car and person to the others (net.rs, `send_world`), cycling through them all a
//! couple of times a second, and everything that's flying about or loose more often.
//! The others (followers) carry on simulating between updates, so what they see keeps
//! moving smoothly and reacts at once when they run into things, and overwrite it with
//! the host's state whenever some arrives (`mirror_cars` in traffic.rs and
//! `mirror_peds` in pedestrians.rs). Each car and person makes its random choices (which
//! way to turn, which corner to walk to) from a generator seeded by its id and how many
//! choices it has made, so host and followers make the same ones and rarely drift apart.
//!
//! Who hosts: each game belongs to a world (a random id, made at startup). When games
//! meet, the older world wins and the others join it, throwing away their own cars and
//! pedestrians for the host's. Within a world, the member that has been in it longest
//! hosts, so when the host leaves, the next oldest takes over seamlessly: it already has
//! the world's state.
//!
//! What followers send the host: nothing for knocking people over or ramming cars (the
//! host sees each player run into things, as it does its own), but the pull of a rope
//! they've hooked into someone (`TowOut`), as only they know where their rope is. The
//! host sends events when it wrecks a car or splatters someone, so every game shows the
//! debris.

use std::collections::HashMap;

use bevy::prelude::*;
use rand::{rngs::StdRng, SeedableRng};

use crate::{net::Net, tow::Kind};

/// Worlds whose ages are closer than this count as the same age (lower id wins).
const AGE_SLACK: f32 = 2.0;
/// Members whose time in the world is closer than this count as joining together.
const SENIORITY_SLACK: f32 = 0.5;
/// A follower drops a car or person the host hasn't mentioned for this long.
pub const FORGET_AFTER: f32 = 5.0;

pub struct WorldPlugin;

impl Plugin for WorldPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(Shared::new())
            .init_resource::<Mirror>()
            .init_resource::<Shattered>()
            .init_resource::<TowOut>()
            .init_resource::<TowIn>()
            .init_resource::<Extras>()
            .init_resource::<GoneIn>()
            .add_systems(PreUpdate, elect)
            .add_systems(Update, debug_shared.before(crate::simulate));
    }
}

/// This game's place in the shared world.
#[derive(Resource)]
pub struct Shared {
    /// Whether we're in charge of the cars and pedestrians.
    pub host: bool,
    /// The game that's hosting (ours, when we are).
    pub host_id: u64,
    pub world_id: u64,
    /// How long this world has existed, and how long we've been in it.
    pub world_age: f32,
    pub seniority: f32,
    /// When we last joined a world (seconds since startup).
    pub joined: f32,
    /// When the host last told us about each car and person (or said it still has
    /// them), by id.
    pub heard_cars: HashMap<u16, f32>,
    pub heard_peds: HashMap<u16, f32>,
    /// Ids for new cars and people, when we're the host.
    pub next_car: u16,
    pub next_ped: u16,
    /// How far the host's updates moved our copies: total, count and largest (metres),
    /// for seeing how well we keep in step.
    pub drift: (f32, u32, f32),
}

impl Shared {
    fn new() -> Self {
        Self {
            host: true,
            host_id: 0,
            world_id: rand::random(),
            world_age: 0.0,
            seniority: 0.0,
            joined: 0.0,
            heard_cars: HashMap::new(),
            heard_peds: HashMap::new(),
            next_car: 0,
            next_ped: 0,
            drift: (0.0, 0, 0.0),
        }
    }

    pub fn record_drift(&mut self, d: f32) {
        self.drift.0 += d;
        self.drift.1 += 1;
        self.drift.2 = self.drift.2.max(d);
    }

    pub fn new_car_id(&mut self) -> u16 {
        let id = self.next_car;
        self.next_car = self.next_car.wrapping_add(1);
        id
    }

    pub fn new_ped_id(&mut self) -> u16 {
        let id = self.next_ped;
        self.next_ped = self.next_ped.wrapping_add(1);
        id
    }

    /// Whether a follower should drop something the host last mentioned at `heard`.
    pub fn forgotten(&self, heard: Option<&f32>, now: f32) -> bool {
        !self.host && now - self.joined > FORGET_AFTER && heard.is_none_or(|&t| now - t > FORGET_AFTER)
    }
}

/// A run condition: we're the host (or playing alone).
pub fn hosting(shared: Res<Shared>) -> bool {
    shared.host
}

/// The `n`th random choice of car or person `id`: the same in every game.
pub fn decision_rng(kind: u64, id: u16, n: u32) -> StdRng {
    StdRng::seed_from_u64(kind << 48 ^ (id as u64) << 32 ^ n as u64)
}

/// Car and pedestrian state from the host, waiting to be applied (raw records: see
/// traffic.rs and pedestrians.rs for what's in them).
#[derive(Resource, Default)]
pub struct Mirror {
    pub cars: Vec<Vec<u8>>,
    pub peds: Vec<Vec<u8>>,
    /// Ids of cars and people the host says it still has.
    pub car_roster: Vec<u16>,
    pub ped_roster: Vec<u16>,
    /// Records for everything else the host shares (birds, planes, police): (tag, bytes).
    pub extra: Vec<(u8, Vec<u8>)>,
}

/// Tags of the extra world records (see `Extras`).
pub const TAG_BIRD: u8 = 4;
pub const TAG_PLANE: u8 = 5;

/// What a `Gone` is about.
pub const GONE_BIRD: u8 = 1;
pub const GONE_PLANE: u8 = 2;
/// Someone stole a car (id) or a parked plane (spot) (see vehicles.rs).
pub const GONE_CAR: u8 = 4;
pub const GONE_PARKED: u8 = 5;
/// A player smashed through a tree (id: its index in foliage::TreeSpots).
pub const GONE_TREE: u8 = 6;
/// A player took a boat from the shared fleet.
pub const GONE_BOAT: u8 = 7;
/// A rider came off (id: riders::Rider::id), leaving their bike; or someone took it.
pub const GONE_RIDER: u8 = 8;
pub const GONE_RIDER_TAKEN: u8 = 9;
/// Someone took over one of the host's planes in flight (id: the plane's).
pub const GONE_HIJACKED: u8 = 11;
/// Someone took the helicopter off a helipad (id: its pad).
pub const GONE_PARKED_HELI: u8 = 12;

/// The host's records of birds, planes and police, waiting to go out: (tag, bytes).
/// Each module decides how often to send its own.
#[derive(Resource, Default)]
pub struct Extras(pub Vec<(u8, Vec<u8>)>);

/// Birds, planes and police the host destroyed: (what, id, velocity).
#[derive(Resource, Default)]
pub struct GoneIn(pub Vec<(u8, u16, Vec3)>);

/// Cars the host wrecked and people it splattered: (what, id, how fast the pieces fly).
#[derive(Resource, Default)]
pub struct Shattered(pub Vec<(Kind, u16, Vec3)>);

/// A follower's rope pulling on a car or person, added up until the next packet:
/// (what, id, where on it, velocity change, displacement).
#[derive(Resource, Default)]
pub struct TowOut(pub Option<(Kind, u16, Vec3, Vec3, Vec3)>);

/// Followers' ropes pulling on cars and people, for the host to apply.
#[derive(Resource, Default)]
pub struct TowIn(pub Vec<(Kind, u16, Vec3, Vec3, Vec3)>);

/// Works out which world we're in and who hosts it.
pub(crate) fn elect(time: Res<Time>, mut shared: ResMut<Shared>, net: Option<Res<Net>>) {
    let now = time.elapsed_secs();
    let dt = time.delta_secs();
    shared.world_age += dt;
    shared.seniority += dt;
    let Some(net) = net else {
        shared.host = true;
        return;
    };
    let me = net.id();
    let peers = net.peer_worlds(now);

    // The oldest world wins (lower id breaks a near tie).
    let older = |a: (f32, u64), b: (f32, u64)| {
        if (a.0 - b.0).abs() > AGE_SLACK {
            a.0 > b.0
        } else {
            a.1 < b.1
        }
    };
    let mut best = (shared.world_age, shared.world_id);
    for p in &peers {
        if older((p.world_age, p.world_id), best) {
            best = (p.world_age, p.world_id);
        }
    }
    if best.1 != shared.world_id {
        info!("shared world: joining the world of an older game");
        shared.world_id = best.1;
        shared.world_age = best.0;
        shared.seniority = 0.0;
        shared.joined = now;
        shared.heard_cars.clear();
        shared.heard_peds.clear();
    }

    // Within it, the longest-standing member hosts (lower id breaks a near tie).
    let senior = |a: (f32, u64), b: (f32, u64)| {
        if (a.0 - b.0).abs() > SENIORITY_SLACK {
            a.0 > b.0
        } else {
            a.1 < b.1
        }
    };
    let mut host = (shared.seniority, me);
    for p in peers.iter().filter(|p| p.world_id == shared.world_id) {
        if senior((p.seniority, p.id), host) {
            host = (p.seniority, p.id);
        }
    }
    let hosting = host.1 == me;
    if hosting != shared.host {
        info!("shared world: {}", if hosting { "now hosting the cars and pedestrians" } else { "following the host" });
        if !hosting {
            shared.joined = now;
        }
    }
    shared.host = hosting;
    shared.host_id = host.1;
}

/// Two-game test of the shared world. Run the host first with GRAPPLE_AUTOPILOT_TEST=
/// net_host, then a second game with net_follow. The host waits for the follower, then
/// wrecks car 5 and splatters pedestrian 3; the follower logs who's hosting, how far
/// the host's updates move its copies, and whether car 5 and pedestrian 3 went.
#[allow(clippy::too_many_arguments)]
pub fn debug_shared(
    mut commands: Commands,
    time: Res<Time>,
    mut shared: ResMut<Shared>,
    net: Option<Res<Net>>,
    mayhem: Res<crate::debris::Mayhem>,
    mut hits: ResMut<crate::traffic::CarHits>,
    cars: Query<(Entity, &crate::traffic::Car)>,
    cars_tf: Query<(&crate::traffic::Car, &Transform)>,
    mut peds: Query<&mut crate::pedestrians::Pedestrian>,
    mut stage: Local<u32>,
    mut mark: Local<f32>,
    mut exit: MessageWriter<AppExit>,
) {
    let Ok(dir) = std::env::var("GRAPPLE_AUTOPILOT") else {
        return;
    };
    let test = std::env::var("GRAPPLE_AUTOPILOT_TEST").unwrap_or_default();
    if test != "net_host" && test != "net_follow" {
        return;
    }
    let t = time.elapsed_secs();
    let peers = net.as_ref().map_or(0, |n| n.peer_count());
    let has_car = |id: u16| cars.iter().any(|(_, c)| c.id() == id);
    let has_ped = |id: u16, peds: &Query<&mut crate::pedestrians::Pedestrian>| peds.iter().any(|p| p.id() == id);
    match (test.as_str(), *stage) {
        // Host: wait for the follower to turn up and settle in.
        ("net_host", 0) if peers > 0 => {
            info!("shared test (host): follower arrived at t={t:.1}; hosting={}", shared.host);
            *mark = t;
            *stage = 1;
        }
        ("net_host", 1) if t > *mark + 8.0 => {
            if let Some((e, _)) = cars.iter().find(|(_, c)| c.id() == 5) {
                hits.0.push((e, 500.0, Vec3::new(0.0, 10.0, 30.0)));
            }
            if let Some(mut p) = peds.iter_mut().find(|p| p.id() == 3) {
                p.knock(Vec3::new(5.0, 15.0, 0.0), 100.0);
            }
            info!("shared test (host): wrecking car 5 and splattering pedestrian 3");
            *stage = 2;
        }
        ("net_host", 2) if t > *mark + 10.0 => {
            let mut have: Vec<u16> = cars.iter().map(|(_, c)| c.id()).collect();
            have.sort();
            info!("shared test (host): car ids {have:?}");
            let bad: Vec<String> = cars_tf
                .iter()
                .filter_map(|(c, tf)| {
                    let mut w = crate::wire::Writer::default();
                    crate::traffic::write_car(c, tf, &mut w);
                    crate::traffic::read_car(&w.0).is_none().then(|| format!("{} ({} bytes): {:?}", c.id(), w.0.len(), c.debug()))
                })
                .collect();
            info!("shared test (host): cars that don't read back: {bad:?}");
            let loose: Vec<u16> = cars_tf.iter().filter(|(c, _)| c.lively()).map(|(c, _)| c.id()).collect();
            info!("shared test (host): loose cars {loose:?}");
            info!(
                "shared test (host): car 5 {}, pedestrian 3 {}; wrecked {} splattered {}",
                if has_car(5) { "still here" } else { "gone" },
                if has_ped(3, &peds) { "still here" } else { "gone" },
                mayhem.wrecked,
                mayhem.splattered
            );
            *stage = 3;
        }
        // (The host stays until the follower has finished.)
        ("net_host", 3) if peers == 0 && t > *mark + 14.0 => {
            exit.write(AppExit::Success);
            *stage = 9;
        }

        // Follower: once following, measure drift over a few seconds.
        ("net_follow", 0) if !shared.host && peers > 0 && t > shared.joined + 8.0 => {
            info!(
                "shared test (follow): following since t={:.1}; {} cars, {} pedestrians",
                shared.joined,
                cars.iter().len(),
                peds.iter().len()
            );
            shared.drift = (0.0, 0, 0.0);
            *mark = t;
            *stage = 1;
        }
        ("net_follow", 1) if t > *mark + 4.0 => {
            let (sum, n, max) = shared.drift;
            let recent = |m: &HashMap<u16, f32>| m.values().filter(|&&h| t - h < 2.0).count();
            let mut have: Vec<u16> = cars.iter().map(|(_, c)| c.id()).collect();
            have.sort();
            info!(
                "shared test (follow): heard from the host in the last 2 s: {} cars, {} pedestrians; car ids here {:?}",
                recent(&shared.heard_cars),
                recent(&shared.heard_peds),
                have
            );
            info!(
                "shared test (follow): {n} updates in 4 s, average correction {:.3} m, largest {:.2} m; {} cars, {} pedestrians",
                sum / n.max(1) as f32,
                max,
                cars.iter().len(),
                peds.iter().len()
            );
            *stage = 2;
        }
        ("net_follow", 2) if t > *mark + 10.0 => {
            info!(
                "shared test (follow): car 5 {}, pedestrian 3 {}; wrecked {} splattered {}",
                if has_car(5) { "still here" } else { "gone" },
                if has_ped(3, &peds) { "still here" } else { "gone" },
                mayhem.wrecked,
                mayhem.splattered
            );
            commands
                .spawn(bevy::render::view::screenshot::Screenshot::primary_window())
                .observe(bevy::render::view::screenshot::save_to_disk(format!("{dir}/shot_follow.png")));
            *stage = 3;
        }
        ("net_follow", 3) if t > *mark + 11.5 => {
            exit.write(AppExit::Success);
            *stage = 9;
        }
        _ => {}
    }
    if t > 120.0 && *stage < 9 {
        info!("shared test: timed out at stage {}", *stage);
        exit.write(AppExit::Success);
        *stage = 9;
    }
}
