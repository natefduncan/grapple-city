//! Peer-to-peer multiplayer over the local network.
//!
//! Every running game is an equal peer; there is no host. Each one sends its player's
//! state (position, velocity, pose and rope) about 30 times a second over UDP, and draws
//! everyone it hears from as another runner. The city is built from a fixed seed, so all
//! peers have the same buildings. Lost limbs and deaths are shared too.
//!
//! Traffic and pedestrians are kept in step by one game, the host (see world.rs): it
//! sends extra "world" packets carrying the state of its cars and people, and events
//! when it wrecks a car or splatters someone. Every packet says which world its game is
//! in and how long it's been there, which is how games agree on the host.
//!
//! Rockets and explosions are shared as events. Each packet repeats the sender's events
//! from the last couple of seconds, so a lost packet doesn't lose one; receivers apply
//! each event once, in order. Explosions damage buildings identically in every game.
//!
//! Damage to buildings is also kept in step for players who weren't there when it
//! happened (someone who joins late, or two games that were each played alone before
//! finding each other). Every packet carries a digest of the sender's `DamageLog`
//! (city.rs); while any peer's digest differs from ours, our packets also carry a few of
//! our logged blasts at a time, cycling through the whole log. Receivers quietly replay
//! any they haven't had (weapons.rs, `replay_damage`). Blasts can be applied in any order
//! with the same result, so everyone ends up with the union of all the damage.
//!
//! Discovery is automatic on a LAN: each game binds the first free UDP port in
//! PORT..PORT+PORT_SPAN (so several copies can run on one machine) and sends to the
//! broadcast addresses on all of those ports. Once a peer is heard from, packets also go
//! to it directly.
//!
//!   GRAPPLE_PEERS=host[:port],...  also send to these addresses, for networks that drop
//!                                  broadcasts (without a port, every port in the range)
//!   GRAPPLE_OFFLINE=1              no networking

use std::{
    collections::{HashMap, VecDeque},
    io::ErrorKind,
    net::{IpAddr, Ipv4Addr, SocketAddr, ToSocketAddrs, UdpSocket},
};

use bevy::prelude::*;

use crate::{glide::Canopy, police::CopInfo, vehicles::RideInfo};
use crate::{
    debris::{self, DebrisAssets, MeshParts},
    injury::{Injuries, Limb},
    pedestrians::{self, Pedestrian},
    tow::Kind,
    traffic::{self, Car},
    wire::{Reader, Writer},
    world::{Mirror, Shared, TowIn, TowOut},
    AvatarParts, Grapple, Player, PlayerBody,
};

const PORT: u16 = 47_777;
const PORT_SPAN: u16 = 4;
const SEND_HZ: f32 = 30.0;
/// A peer we haven't heard from for this long has left.
const TIMEOUT: f32 = 3.0;
/// Between packets, remote players keep moving along their last velocity for at most this long.
const MAX_EXTRAPOLATE: f32 = 0.25;
/// How quickly the drawn position catches up with the predicted one (1/s).
const SMOOTHING: f32 = 18.0;
/// Further off than this, jump straight there (a respawn, say) instead of gliding.
const SNAP_DIST: f32 = 12.0;

const MAGIC: [u8; 4] = *b"GRPL";
const VERSION: u8 = 13;
/// What follows the version byte: a player's state, or a batch of the host's cars and
/// pedestrians.
const KIND_PLAYER: u8 = 0;
const KIND_WORLD: u8 = 1;
/// Events are repeated in packets for this long...
const EVENT_MEMORY: f32 = 2.0;
/// ...up to this many.
const MAX_EVENTS: usize = 24;
/// Logged blasts per packet while catching someone up: 30 packets a second clears a few
/// hundred blasts' worth of damage in a few seconds.
const DAMAGE_PER_PACKET: usize = 16;
/// The host sends car and pedestrian state this often...
const WORLD_HZ: f32 = 20.0;
/// ...in up to this many packets each time, of at most this many bytes (well under the
/// usual 1500-byte network limit, so they aren't split up on the way).
const WORLD_PACKETS: usize = 4;
const MAX_PACKET: usize = 1150;
/// Cars and people flying about or loose this close to a player are sent every time.
const LIVELY_RANGE: f32 = 200.0;
/// How often the host lists every car and person it has (so followers know what's gone).
const ROSTER_EVERY: f32 = 1.0;
/// Ids per roster record.
const ROSTER_CHUNK: usize = 400;

pub struct NetPlugin;

impl Plugin for NetPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Outbox>()
            .init_resource::<Inbox>()
            .init_resource::<DamageInbox>()
            .add_systems(Update, send_world.after(send).run_if(resource_exists::<Net>))
            .add_systems(Startup, setup_net)
            .add_systems(Update, (|mut o: ResMut<Outbox>| o.0.clear()).run_if(not(resource_exists::<Net>)))
            .add_systems(Update, debug_net.before(crate::grapple_input))
        .add_systems(Update, debug_net_late.before(crate::grapple_input))
            .add_systems(
            Update,
            (
                receive,
                animate_remotes,
                remote_injuries,
                send.after(crate::update_visuals),
            )
                .chain()
                .run_if(resource_exists::<Net>),
        );
    }
}

#[derive(Resource)]
pub struct Net {
    socket: UdpSocket,
    /// Random per run, so a restarted game is a new peer and we can ignore our own echoes.
    id: u64,
    seq: u32,
    /// Broadcast and configured addresses we always send to.
    targets: Vec<SocketAddr>,
    peers: HashMap<u64, Peer>,
    send_timer: f32,
    /// Our recent events: (number, when sent, event).
    history: VecDeque<(u32, f32, NetEvent)>,
    next_event: u32,
    /// Where in our damage log the next packet's blasts start.
    damage_cursor: usize,
}

/// Something that happened in one game that every game must see.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum NetEvent {
    /// Rocket number `rocket` was fired from `from` along `dir`.
    Fire { rocket: u32, from: Vec3, dir: Vec3 },
    /// Rocket number `rocket` exploded at `at`.
    Explode { rocket: u32, at: Vec3 },
    /// The host wrecked car `car`; its pieces fly off at about `fling`.
    Wrecked { car: u16, fling: Vec3 },
    /// The host splattered pedestrian `ped`, who was moving at `vel`.
    Splatted { ped: u16, vel: Vec3 },
    /// The host destroyed shared thing `id` of kind `what` (see world::Gone), moving at `vel`.
    Gone { what: u8, id: u16, vel: Vec3 },
    /// A gun, grenade or lightsaber (arsenal::Weapon number `weapon`) was used from `from`
    /// towards `dir`. `seed` (24 bits) picks the bullets' spread; for a grenade it's its
    /// number and `dir` its velocity; for a lightsaber, which way it swung.
    Shot { weapon: u8, seed: u32, from: Vec3, dir: Vec3 },
}

/// Events from this game, waiting to be sent.
#[derive(Resource, Default)]
pub struct Outbox(pub Vec<NetEvent>);

/// Events from other games: (who, what), in the order they happened.
#[derive(Resource, Default)]
pub struct Inbox(pub Vec<(u64, NetEvent)>);

/// Blasts from other games' damage logs: (where, radius). Many we'll have already.
#[derive(Resource, Default)]
pub struct DamageInbox(pub Vec<(Vec3, f32)>);

impl Net {
    /// Other players currently connected.
    pub fn peer_count(&self) -> usize {
        self.peers.len()
    }

    /// This game's id on the network.
    pub fn id(&self) -> u64 {
        self.id
    }

    /// Which world each other player is in, as of `now` (see world.rs).
    pub fn peer_worlds(&self, now: f32) -> Vec<PeerWorld> {
        self.peers
            .iter()
            .map(|(&id, p)| PeerWorld {
                id,
                world_id: p.world.0,
                world_age: p.world.1 + (now - p.heard),
                seniority: p.world.2 + (now - p.heard),
            })
            .collect()
    }

    /// The density settings of player `id` (see density.rs), if we've heard from them.
    pub fn peer_density(&self, id: u64) -> Option<[u16; 4]> {
        self.peers.get(&id).map(|p| p.density)
    }

    /// Only to players we've heard from: no broadcasts (for the host's big world packets).
    fn send_to_peers(&self, packet: &[u8]) {
        for p in self.peers.values() {
            let _ = self.socket.send_to(packet, p.addr);
        }
    }

    fn send_to_all(&self, packet: &[u8]) {
        // Sends can fail (no network, broadcast refused, ...); the game carries on regardless.
        for addr in self.targets.iter().chain(self.peers.values().map(|p| &p.addr)) {
            let _ = self.socket.send_to(packet, addr);
        }
    }
}

/// Another player's world, how long it's existed and how long they've been in it.
pub struct PeerWorld {
    pub id: u64,
    pub world_id: u64,
    pub world_age: f32,
    pub seniority: f32,
}

struct Peer {
    addr: SocketAddr,
    seq: u32,
    /// The newest of their events we've applied.
    events_seen: u32,
    /// Their damage log's digest, as last heard.
    damage: u64,
    /// Their world: id, age and their seniority in it, as last heard.
    world: (u64, f32, f32),
    /// Their density settings (see density.rs), as last heard.
    density: [u16; 4],
    heard: f32,
    entity: Entity,
}

/// Another player, as last reported over the network.
#[derive(Component)]
pub struct RemotePlayer {
    net_pos: Vec3,
    net_vel: Vec3,
    net_rot: Quat,
    hook: Option<Vec3>,
    /// Their second web (see web2.rs).
    hook2: Option<Vec3>,
    /// The car or plane they're in (see vehicles.rs).
    pub ride: Option<RideInfo>,
    /// Their police (see police.rs).
    pub police: Vec<CopInfo>,
    /// Their glider or parachute, if one's out (see glide.rs).
    pub canopy: Canopy,
    /// Injuries::to_bits as last received, and as currently shown on the avatar.
    injury: u8,
    shown_injury: u8,
    /// When the last packet arrived (seconds since startup).
    received: f32,
    snap: bool,
    body: Entity,
    rope: Entity,
    hook_entity: Entity,
    rope2: Entity,
    hook2_entity: Entity,
}

impl RemotePlayer {
    /// The entity the avatar hangs from (it turns to face where they're going).
    pub fn body(&self) -> Entity {
        self.body
    }

    pub fn hooked(&self) -> bool {
        self.hook.is_some()
    }

    pub fn velocity(&self) -> Vec3 {
        self.net_vel
    }

    fn apply(&mut self, s: &State, now: f32) {
        self.net_pos = s.pos;
        self.net_vel = s.vel;
        self.net_rot = s.rot;
        self.hook = s.hook;
        self.hook2 = s.hook2;
        self.ride = s.ride;
        self.police = s.police.clone();
        self.canopy = s.canopy;
        self.injury = s.injury;
        self.received = now;
    }
}

/// What one packet carries.
struct State {
    pos: Vec3,
    vel: Vec3,
    rot: Quat,
    hook: Option<Vec3>,
    hook2: Option<Vec3>,
    ride: Option<RideInfo>,
    police: Vec<CopInfo>,
    /// Injuries::to_bits.
    injury: u8,
    /// Recent events, numbered.
    events: Vec<(u32, NetEvent)>,
    /// DamageLog::digest, and some of the log's blasts: (where, radius).
    damage_digest: u64,
    damage: Vec<(Vec3, f32)>,
    /// Their world (see world.rs): id, age, and how long they've been in it.
    world: (u64, f32, f32),
    /// Their rope's pull on a car or person since the last packet (see world::TowOut).
    tow: Option<(Kind, u16, Vec3, Vec3, Vec3)>,
    /// Their density settings, in percent (see density.rs).
    density: [u16; 4],
    /// Their glider or parachute (see glide.rs).
    canopy: Canopy,
}

// ---------- wire format ----------
// MAGIC, VERSION, id u64, seq u32, pos 3xf32, vel 3xf32, rot 4xf32, hook flag u8, hook 3xf32,
// injury u8, event count u8, then per event: number u32, kind u8 (0 fire, 1 explode),
// rocket u32, 3xf32 (from / at), 3xf32 (dir; zero for explosions); then damage digest u64,
// blast count u8, and per blast 3xf32 (where) and f32 (radius); then world id u64, world
// age f32, seniority f32, tow flag u8 (0 none, 1 car, 2 person) and if set: id u16, then
// 3x3xf32 (where on it, velocity change, displacement); then the second web, the ride
// and the police (see `encode`), then the density settings, 4xu16 percent, and last the
// canopy u8 (0 none, 1 glider, 2 parachute).
// Little-endian throughout. (After the version byte comes a kind byte: 0 for this, 1 for a
// world packet: sender id u64, then records of tag u8 (0 car, 1 person, 2 car roster,
// 3 person roster), length u16 and the record: for cars and people, as traffic::write_car
// and pedestrians::write_ped write them; for a roster, a list of u16 ids.)

fn encode(id: u64, seq: u32, s: &State) -> Vec<u8> {
    let mut b = Vec::with_capacity(72);
    b.extend_from_slice(&MAGIC);
    b.push(VERSION);
    b.push(KIND_PLAYER);
    b.extend_from_slice(&id.to_le_bytes());
    b.extend_from_slice(&seq.to_le_bytes());
    let mut floats = |v: &[f32]| v.iter().for_each(|f| b.extend_from_slice(&f.to_le_bytes()));
    floats(&s.pos.to_array());
    floats(&s.vel.to_array());
    floats(&s.rot.to_array());
    let hook = s.hook.unwrap_or(Vec3::ZERO);
    b.push(s.hook.is_some() as u8);
    b.extend_from_slice(&hook.x.to_le_bytes());
    b.extend_from_slice(&hook.y.to_le_bytes());
    b.extend_from_slice(&hook.z.to_le_bytes());
    b.push(s.injury);
    b.push(s.events.len().min(255) as u8);
    for &(n, ev) in s.events.iter().take(255) {
        let (kind, rocket, a, d) = match ev {
            NetEvent::Fire { rocket, from, dir } => (0u8, rocket, from, dir),
            NetEvent::Explode { rocket, at } => (1, rocket, at, Vec3::ZERO),
            NetEvent::Wrecked { car, fling } => (2, car as u32, fling, Vec3::ZERO),
            NetEvent::Splatted { ped, vel } => (3, ped as u32, vel, Vec3::ZERO),
            NetEvent::Gone { what, id, vel } => (4, (what as u32) << 16 | id as u32, vel, Vec3::ZERO),
            NetEvent::Shot { weapon, seed, from, dir } => (5, (weapon as u32) << 24 | seed & 0xFF_FFFF, from, dir),
        };
        b.extend_from_slice(&n.to_le_bytes());
        b.push(kind);
        b.extend_from_slice(&rocket.to_le_bytes());
        for f in a.to_array().into_iter().chain(d.to_array()) {
            b.extend_from_slice(&f.to_le_bytes());
        }
    }
    b.extend_from_slice(&s.damage_digest.to_le_bytes());
    b.push(s.damage.len().min(255) as u8);
    for &(at, r) in s.damage.iter().take(255) {
        for f in [at.x, at.y, at.z, r] {
            b.extend_from_slice(&f.to_le_bytes());
        }
    }
    let mut w = Writer(b);
    w.u64(s.world.0);
    w.f32(s.world.1);
    w.f32(s.world.2);
    match s.tow {
        Some((kind, id, local, dv, pull)) => {
            w.u8(match kind {
                Kind::Car => 1,
                Kind::Person => 2,
                Kind::Prop => 3,
            });
            w.u16(id);
            w.vec3(local);
            w.vec3(dv);
            w.vec3(pull);
        }
        None => w.u8(0),
    }
    w.u8(s.hook2.is_some() as u8);
    w.vec3(s.hook2.unwrap_or(Vec3::ZERO));
    match s.ride {
        Some(r) => {
            w.u8(r.kind);
            w.u8(r.model);
            w.u8(r.paint);
            w.quat(r.rot);
        }
        None => w.u8(0),
    }
    w.u8(s.police.len().min(20) as u8);
    for c in s.police.iter().take(20) {
        w.u8(c.id);
        w.u8(c.kind);
        w.vec3(c.pos);
        w.f32(c.yaw);
    }
    s.density.iter().for_each(|&d| w.u16(d));
    w.u8(s.canopy.to_u8());
    w.0
}

fn decode(buf: &[u8]) -> Option<(u64, u32, State)> {
    let mut r = Reader(buf);
    if r.take::<4>()? != MAGIC || r.u8()? != VERSION || r.u8()? != KIND_PLAYER {
        return None;
    }
    let id = u64::from_le_bytes(r.take()?);
    let seq = u32::from_le_bytes(r.take()?);
    let pos = r.vec3()?;
    let vel = r.vec3()?;
    let rot = Quat::from_array([r.f32()?, r.f32()?, r.f32()?, r.f32()?]);
    let has_hook = r.take::<1>()?[0] != 0;
    let hook = r.vec3()?;
    let injury = r.take::<1>()?[0];
    let mut events = Vec::new();
    for _ in 0..r.take::<1>()?[0] {
        let n = u32::from_le_bytes(r.take()?);
        let kind = r.take::<1>()?[0];
        let rocket = u32::from_le_bytes(r.take()?);
        let (a, d) = (r.vec3()?, r.vec3()?);
        if !a.is_finite() || !d.is_finite() {
            return None;
        }
        events.push((
            n,
            match kind {
                0 => NetEvent::Fire { rocket, from: a, dir: d.normalize_or(Vec3::Z) },
                1 => NetEvent::Explode { rocket, at: a },
                2 => NetEvent::Wrecked { car: rocket as u16, fling: a },
                3 => NetEvent::Splatted { ped: rocket as u16, vel: a },
                4 => NetEvent::Gone { what: (rocket >> 16) as u8, id: rocket as u16, vel: a },
                5 if d.length() < 200.0 => NetEvent::Shot { weapon: (rocket >> 24) as u8, seed: rocket & 0xFF_FFFF, from: a, dir: d },
                _ => return None,
            },
        ));
    }
    let damage_digest = u64::from_le_bytes(r.take()?);
    let mut damage = Vec::new();
    for _ in 0..r.take::<1>()?[0] {
        let (at, radius) = (r.vec3()?, r.f32()?);
        if !at.is_finite() || !(0.0..50.0).contains(&radius) {
            return None;
        }
        damage.push((at, radius));
    }
    let world = (r.u64()?, r.f32()?, r.f32()?);
    let tow = match r.u8()? {
        0 => None,
        k => Some((
            match k {
                1 => Kind::Car,
                2 => Kind::Person,
                _ => Kind::Prop,
            },
            r.u16()?,
            r.vec3()?,
            r.vec3()?,
            r.vec3()?,
        )),
    };
    let has_hook2 = r.u8()? != 0;
    let hook2 = r.vec3()?;
    let ride = match r.u8()? {
        0 => None,
        kind => {
            let (model, paint, rot) = (r.u8()?, r.u8()?, r.quat()?);
            (rot.is_finite() && rot.length_squared() > 0.5).then(|| RideInfo { kind, model, paint, rot: rot.normalize() })
        }
    };
    let mut police = Vec::new();
    for _ in 0..r.u8()?.min(20) {
        let c = CopInfo { id: r.u8()?, kind: r.u8()?, pos: r.vec3()?, yaw: r.f32()? };
        if c.pos.is_finite() && c.yaw.is_finite() {
            police.push(c);
        }
    }
    let density = [r.u16()?, r.u16()?, r.u16()?, r.u16()?];
    let canopy = Canopy::from_u8(r.u8()?);
    let finite = pos.is_finite() && vel.is_finite() && rot.is_finite() && hook.is_finite() && hook2.is_finite();
    if !finite || rot.length_squared() < 0.5 {
        return None;
    }
    let state = State {
        pos,
        vel,
        rot: rot.normalize(),
        hook: has_hook.then_some(hook),
        hook2: has_hook2.then_some(hook2),
        ride,
        police,
        injury,
        events,
        damage_digest,
        damage,
        world,
        tow,
        density,
        canopy,
    };
    Some((id, seq, state))
}

// ---------- setup ----------

fn setup_net(mut commands: Commands) {
    // Automated test runs stay offline so they never show up in someone's game, apart
    // from the network tests and runs that ask (GRAPPLE_AUTOPILOT_NET=1).
    let net_test = std::env::var("GRAPPLE_AUTOPILOT_TEST").is_ok_and(|t| t.starts_with("net"))
        || std::env::var("GRAPPLE_AUTOPILOT_NET").is_ok();
    if std::env::var("GRAPPLE_OFFLINE").is_ok() || (std::env::var("GRAPPLE_AUTOPILOT").is_ok() && !net_test) {
        return;
    }
    let Some(socket) = (0..PORT_SPAN).find_map(|i| UdpSocket::bind((Ipv4Addr::UNSPECIFIED, PORT + i)).ok())
    else {
        warn!("multiplayer off: no free UDP port in {PORT}..{}", PORT + PORT_SPAN);
        return;
    };
    if let Err(e) = socket.set_nonblocking(true).and_then(|_| socket.set_broadcast(true)) {
        warn!("multiplayer off: {e}");
        return;
    }

    let mut hosts = vec![IpAddr::V4(Ipv4Addr::BROADCAST), IpAddr::V4(Ipv4Addr::LOCALHOST)];
    // A limited broadcast (255.255.255.255) can leave by the wrong network adapter on
    // machines with virtual ones (WSL, Hyper-V, VPNs), so also send a subnet broadcast
    // on the adapter that faces the internet, assuming the usual /24.
    if let Some(IpAddr::V4(ip)) = lan_ip() {
        let [a, b, c, _] = ip.octets();
        hosts.push(IpAddr::V4(Ipv4Addr::new(a, b, c, 255)));
    }
    let mut targets: Vec<SocketAddr> = hosts
        .iter()
        .flat_map(|&ip| (0..PORT_SPAN).map(move |i| SocketAddr::new(ip, PORT + i)))
        .collect();
    targets.extend(configured_peers());

    info!(
        "multiplayer: listening on UDP port {}, LAN address {:?}",
        socket.local_addr().map(|a| a.port()).unwrap_or(0),
        lan_ip()
    );
    commands.insert_resource(Net {
        socket,
        id: rand::random(),
        seq: 0,
        targets,
        peers: HashMap::new(),
        send_timer: 0.0,
        history: VecDeque::new(),
        next_event: 1,
        damage_cursor: 0,
    });
}

/// The address of the adapter the OS would use to reach the outside world. Connecting a
/// UDP socket sends nothing; it only picks a route.
fn lan_ip() -> Option<IpAddr> {
    let s = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    s.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?; // TEST-NET-1: never actually contacted
    let ip = s.local_addr().ok()?.ip();
    (!ip.is_unspecified() && !ip.is_loopback()).then_some(ip)
}

fn configured_peers() -> Vec<SocketAddr> {
    let Ok(list) = std::env::var("GRAPPLE_PEERS") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in list.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let resolved: Vec<SocketAddr> = if entry.contains(':') {
            entry.to_socket_addrs().map(|a| a.collect()).unwrap_or_default()
        } else {
            (0..PORT_SPAN)
                .flat_map(|i| (entry, PORT + i).to_socket_addrs().into_iter().flatten())
                .collect()
        };
        if resolved.is_empty() {
            warn!("GRAPPLE_PEERS: couldn't resolve {entry:?}");
        }
        out.extend(resolved);
    }
    out
}

// ---------- systems ----------

fn send(
    time: Res<Time>,
    mut net: ResMut<Net>,
    mut outbox: ResMut<Outbox>,
    grapple: Res<Grapple>,
    grapple2: Res<crate::web2::Grapple2>,
    riding: Res<crate::vehicles::Riding>,
    police_out: Res<crate::police::PoliceOut>,
    city: Res<crate::city::City>,
    shared: Res<Shared>,
    mut tow: ResMut<TowOut>,
    settings: Res<crate::settings::Settings>,
    gear: Res<crate::glide::Gear>,
    player: Single<(&Transform, &Player, &Injuries)>,
    body: Single<&Transform, (With<PlayerBody>, Without<Player>)>,
) {
    let now = time.elapsed_secs();
    for ev in outbox.0.drain(..) {
        let n = net.next_event;
        net.next_event += 1;
        net.history.push_back((n, now, ev));
    }
    while net.history.front().is_some_and(|&(_, t, _)| now - t > EVENT_MEMORY) || net.history.len() > MAX_EVENTS {
        net.history.pop_front();
    }
    // New events go out straight away; otherwise keep to the usual rate.
    let fresh = net.history.back().is_some_and(|&(_, t, _)| t == now);
    net.send_timer -= time.delta_secs();
    if net.send_timer > 0.0 && !fresh {
        return;
    }
    net.send_timer = (net.send_timer + 1.0 / SEND_HZ).max(0.0);
    net.seq += 1;

    let (tf, p, inj) = *player;
    let hook = match *grapple {
        Grapple::Idle => None,
        Grapple::Flying { pos, .. } => Some(pos),
        Grapple::Attached { anchor, .. } => Some(anchor),
    };
    // Someone's missing damage we have (or has damage we're missing: they'll send theirs).
    let log = &city.damage;
    let behind = net.peers.values().any(|p| p.damage != log.digest());
    let damage: Vec<(Vec3, f32)> = if behind && log.len() > 0 {
        let from = net.damage_cursor % log.len();
        net.damage_cursor = from + DAMAGE_PER_PACKET;
        log.chunk(from, DAMAGE_PER_PACKET).collect()
    } else {
        Vec::new()
    };
    let packet = encode(
        net.id,
        net.seq,
        &State {
            pos: tf.translation,
            vel: p.vel,
            rot: body.rotation,
            hook,
            hook2: crate::web2::hook_end(&grapple2.0),
            ride: riding.info(),
            police: police_out.0.clone(),
            injury: inj.to_bits(),
            events: net.history.iter().map(|&(n, _, ev)| (n, ev)).collect(),
            damage_digest: log.digest(),
            damage,
            world: (shared.world_id, shared.world_age, shared.seniority),
            tow: tow.0.take(),
            density: settings.density,
            canopy: gear.canopy,
        },
    );
    net.send_to_all(&packet);
}

/// The host: send the state of the cars and pedestrians (see world.rs). Whatever's
/// flying about or loose near a player goes every time; the rest take turns.
#[allow(clippy::too_many_arguments)]
fn send_world(
    time: Res<Time>,
    net: Res<Net>,
    shared: Res<Shared>,
    cars: Query<(&Car, &Transform)>,
    peds: Query<(&Pedestrian, &Transform)>,
    player: Single<&Transform, With<Player>>,
    remotes: Query<&Transform, With<RemotePlayer>>,
    mut timer: Local<f32>,
    mut cursor: Local<usize>,
    mut roster: Local<f32>,
    mut extras: ResMut<crate::world::Extras>,
) {
    if !shared.host || net.peers.is_empty() {
        extras.0.clear();
    } else if !extras.0.is_empty() {
        send_records(&net, extras.0.drain(..).collect());
    }
    *timer -= time.delta_secs();
    if !shared.host || net.peers.is_empty() || *timer > 0.0 {
        return;
    }
    // At a low frame rate, send several sends' worth at once.
    let due = ((-*timer * WORLD_HZ).floor() as usize + 1).min(4);
    *timer = (*timer + due as f32 / WORLD_HZ).max(0.0);
    let cars: Vec<(&Car, &Transform)> = cars.iter().collect();
    let peds: Vec<(&Pedestrian, &Transform)> = peds.iter().collect();

    let players: Vec<Vec3> = std::iter::once(player.translation).chain(remotes.iter().map(|t| t.translation)).collect();
    let near = |p: Vec3| players.iter().any(|q| q.distance_squared(p) < LIVELY_RANGE * LIVELY_RANGE);
    let budget = due * WORLD_PACKETS * (MAX_PACKET - 16);
    let mut size = 0;
    let mut records: Vec<(u8, Vec<u8>)> = Vec::new();
    // Everything we have, now and then.
    *roster -= due as f32 / WORLD_HZ;
    if *roster <= 0.0 {
        *roster = ROSTER_EVERY;
        let car_ids: Vec<u16> = cars.iter().map(|(c, _)| c.id()).collect();
        let ped_ids: Vec<u16> = peds.iter().map(|(p, _)| p.id()).collect();
        for (tag, ids) in [(2u8, car_ids), (3, ped_ids)] {
            for chunk in ids.chunks(ROSTER_CHUNK) {
                let mut w = Writer::default();
                chunk.iter().for_each(|&id| w.u16(id));
                size += w.len() + 3;
                records.push((tag, w.0));
            }
        }
    }
    // Adds a record; false once that's as much as we'll send.
    fn add(tag: u8, w: Writer, records: &mut Vec<(u8, Vec<u8>)>, size: &mut usize, budget: usize) -> bool {
        *size += w.len() + 3;
        records.push((tag, w.0));
        *size < budget
    }
    for &(car, tf) in cars.iter().filter(|(c, t)| c.lively() && near(t.translation)) {
        let mut w = Writer::default();
        traffic::write_car(car, tf, &mut w);
        add(0, w, &mut records, &mut size, budget);
    }
    for &(ped, tf) in peds.iter().filter(|(p, t)| p.lively() && near(t.translation)) {
        let mut w = Writer::default();
        pedestrians::write_ped(ped, tf, &mut w);
        add(1, w, &mut records, &mut size, budget);
    }
    // Then everything else in turn.
    let total = cars.len() + peds.len();
    let mut sent = 0;
    while sent < total && size < budget {
        let i = *cursor % total.max(1);
        *cursor = i + 1;
        sent += 1;
        let mut w = Writer::default();
        let tag = if let Some(&(car, tf)) = cars.get(i) {
            if car.lively() && near(tf.translation) {
                continue;
            }
            traffic::write_car(car, tf, &mut w);
            0
        } else if let Some(&(ped, tf)) = peds.get(i - cars.len()) {
            if ped.lively() && near(tf.translation) {
                continue;
            }
            pedestrians::write_ped(ped, tf, &mut w);
            1
        } else {
            continue;
        };
        if !add(tag, w, &mut records, &mut size, budget) {
            break;
        }
    }

    send_records(&net, records);
}

/// Packs world records into packets and sends them to everyone we've heard from.
fn send_records(net: &Net, records: Vec<(u8, Vec<u8>)>) {
    // Packed into packets.
    let header = |w: &mut Writer| {
        w.0.extend_from_slice(&MAGIC);
        w.u8(VERSION);
        w.u8(KIND_WORLD);
        w.u64(net.id);
    };
    let mut packet = Writer::default();
    header(&mut packet);
    for (tag, bytes) in records {
        if packet.len() + bytes.len() + 3 > MAX_PACKET {
            net.send_to_peers(&packet.0);
            packet = Writer::default();
            header(&mut packet);
        }
        packet.u8(tag);
        packet.u16(bytes.len() as u16);
        packet.0.extend_from_slice(&bytes);
    }
    if packet.len() > 14 {
        net.send_to_peers(&packet.0);
    }
}

/// Splits a world packet into car and pedestrian records (`None` if it isn't one).
fn decode_world(buf: &[u8]) -> Option<(u64, Vec<(u8, &[u8])>)> {
    let mut r = Reader(buf);
    if r.take::<4>()? != MAGIC || r.u8()? != VERSION || r.u8()? != KIND_WORLD {
        return None;
    }
    let id = r.u64()?;
    let mut records = Vec::new();
    while !r.is_empty() {
        let tag = r.u8()?;
        let len = r.u16()? as usize;
        if r.0.len() < len {
            return None;
        }
        let (rec, rest) = r.0.split_at(len);
        records.push((tag, rec));
        r.0 = rest;
    }
    Some((id, records))
}

fn receive(
    mut commands: Commands,
    time: Res<Time>,
    mut net: ResMut<Net>,
    mut inbox: ResMut<Inbox>,
    mut damage: ResMut<DamageInbox>,
    (shared, mut mirror, mut tows): (Res<Shared>, ResMut<Mirror>, ResMut<TowIn>),
    parts: Res<AvatarParts>,
    mut remotes: Query<&mut RemotePlayer>,
) {
    let now = time.elapsed_secs();
    let net = &mut *net;
    let mut buf = [0u8; 2048];
    loop {
        let (len, from) = match net.socket.recv_from(&mut buf) {
            Ok(r) => r,
            Err(e) if e.kind() == ErrorKind::WouldBlock => break,
            // Windows reports an earlier send to a closed port this way; harmless.
            Err(e) if e.kind() == ErrorKind::ConnectionReset => continue,
            Err(e) => {
                warn!("multiplayer: receive failed: {e}");
                break;
            }
        };
        if let Some((id, records)) = decode_world(&buf[..len]) {
            // Only the host's word counts, and the host has no need of anyone's.
            if id == shared.host_id && id != net.id && !shared.host {
                for (tag, rec) in records {
                    match tag {
                        0 => mirror.cars.push(rec.to_vec()),
                        1 => mirror.peds.push(rec.to_vec()),
                        4.. => mirror.extra.push((tag, rec.to_vec())),
                        _ => {
                            let ids = rec.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]]));
                            let list = if tag == 2 { &mut mirror.car_roster } else { &mut mirror.ped_roster };
                            list.extend(ids);
                        }
                    }
                }
            }
            continue;
        }
        let Some((id, seq, state)) = decode(&buf[..len]) else {
            continue;
        };
        if id == net.id {
            continue; // our own broadcast coming back
        }
        match net.peers.get_mut(&id) {
            Some(peer) => {
                // The same packet often arrives twice (broadcast and direct); keep the newest.
                if seq <= peer.seq {
                    continue;
                }
                peer.seq = seq;
                peer.addr = from;
                peer.heard = now;
                peer.damage = state.damage_digest;
                peer.world = state.world;
                peer.density = state.density;
                damage.0.extend_from_slice(&state.damage);
                if shared.host {
                    tows.0.extend(state.tow);
                }
                if let Ok(mut r) = remotes.get_mut(peer.entity) {
                    r.apply(&state, now);
                }
                for &(n, ev) in &state.events {
                    if n > peer.events_seen {
                        peer.events_seen = n;
                        inbox.0.push((id, ev));
                    }
                }
            }
            None => {
                info!("multiplayer: player joined from {from}");
                let entity = spawn_remote(&mut commands, &parts, id, &state, now);
                let events_seen = state.events.iter().map(|e| e.0).max().unwrap_or(0);
                inbox.0.extend(state.events.iter().map(|&(_, ev)| (id, ev)));
                damage.0.extend_from_slice(&state.damage);
                net.peers.insert(
                    id,
                    Peer {
                        addr: from,
                        seq,
                        events_seen,
                        damage: state.damage_digest,
                        world: state.world,
                        density: state.density,
                        heard: now,
                        entity,
                    },
                );
            }
        }
    }

    net.peers.retain(|_, peer| {
        let alive = now - peer.heard < TIMEOUT;
        if !alive {
            info!("multiplayer: player at {} left", peer.addr);
            if let Ok(r) = remotes.get(peer.entity) {
                commands.entity(r.rope).despawn();
                commands.entity(r.hook_entity).despawn();
                commands.entity(r.rope2).despawn();
                commands.entity(r.hook2_entity).despawn();
            }
            commands.entity(peer.entity).despawn();
        }
        alive
    });
}

fn spawn_remote(
    commands: &mut Commands,
    parts: &AvatarParts,
    id: u64,
    s: &State,
    now: f32,
) -> Entity {
    // A skin colour of their own, steering clear of the local player's teal.
    let hue = (200.0 + (id % 280) as f32) % 360.0;
    let skin = Color::hsl(hue, 0.65, 0.45);
    let rope = commands
        .spawn((Mesh3d(parts.rope.clone()), MeshMaterial3d(parts.rope_mat.clone()), Transform::default(), Visibility::Hidden))
        .id();
    let hook_entity = commands
        .spawn((Mesh3d(parts.hook.clone()), MeshMaterial3d(parts.dark.clone()), Transform::default(), Visibility::Hidden))
        .id();
    let rope2 = commands
        .spawn((Mesh3d(parts.rope.clone()), MeshMaterial3d(parts.rope_mat.clone()), Transform::default(), Visibility::Hidden))
        .id();
    let hook2_entity = commands
        .spawn((Mesh3d(parts.hook.clone()), MeshMaterial3d(parts.dark.clone()), Transform::default(), Visibility::Hidden))
        .id();
    let mut root = commands.spawn((Transform::from_translation(s.pos), Visibility::default()));
    let mut body = Entity::PLACEHOLDER;
    root.with_children(|p| {
        let mut b = p.spawn((Transform::from_rotation(s.rot), Visibility::default()));
        b.with_children(|b| crate::spawn_avatar(b, parts, Some(skin)));
        body = b.id();
    });
    root.insert(RemotePlayer {
        net_pos: s.pos,
        net_vel: s.vel,
        net_rot: s.rot,
        hook: s.hook,
        hook2: s.hook2,
        ride: s.ride,
        police: s.police.clone(),
        canopy: s.canopy,
        injury: s.injury,
        shown_injury: 0,
        received: now,
        snap: true,
        body,
        rope,
        hook_entity,
        rope2,
        hook2_entity,
    });
    root.id()
}

/// With GRAPPLE_AUTOPILOT=<dir> GRAPPLE_AUTOPILOT_TEST=net: (with another copy of the
/// game running nearby) step back from the spawn point, look at it, log who we can see
/// and save <dir>/shot_net.png.
fn debug_net(
    mut commands: Commands,
    time: Res<Time>,
    net: Option<Res<Net>>,
    mut rig: ResMut<crate::CamRig>,
    mut player: Single<(&mut Player, &mut Transform)>,
    remotes: Query<&Transform, (With<RemotePlayer>, Without<Player>)>,
    mut stage: Local<u32>,
    mut exit: MessageWriter<AppExit>,
) {
    let Ok(dir) = std::env::var("GRAPPLE_AUTOPILOT") else {
        return;
    };
    if std::env::var("GRAPPLE_AUTOPILOT_TEST").as_deref() != Ok("net") {
        return;
    }
    let t = time.elapsed_secs();
    match *stage {
        0 if t > 1.0 => {
            let (ref mut p, ref mut tf) = *player;
            tf.translation = crate::SPAWN + Vec3::new(0.0, crate::PLAYER_RADIUS, 9.0);
            p.vel = Vec3::ZERO;
            rig.yaw = 0.0; // look towards -z, back at the spawn point
            rig.pitch = -0.2;
            *stage = 1;
        }
        1 if t > 4.0 => {
            let seen: Vec<String> = remotes.iter().map(|r| format!("{:.1}", r.translation)).collect();
            info!(
                "net test: online={} peers={} remote players at {:?}",
                net.is_some(),
                net.map_or(0, |n| n.peer_count()),
                seen
            );
            commands
                .spawn(bevy::render::view::screenshot::Screenshot::primary_window())
                .observe(bevy::render::view::screenshot::save_to_disk(format!("{dir}/shot_net.png")));
            *stage = 2;
        }
        2 if t > 7.0 => {
            exit.write(AppExit::Success);
            *stage = 3;
        }
        _ => {}
    }
}

/// With GRAPPLE_AUTOPILOT=<dir> GRAPPLE_AUTOPILOT_TEST=net_late: join a game that has
/// already wrecked a building (the "bazooka" test, run with GRAPPLE_AUTOPILOT_NET=1 and
/// GRAPPLE_AUTOPILOT_LINGER), wait for its damage to arrive, log our damage log and
/// save <dir>/shot_late.png looking at the building.
#[allow(clippy::too_many_arguments)]
fn debug_net_late(
    mut commands: Commands,
    time: Res<Time>,
    net: Option<Res<Net>>,
    city: Res<crate::city::City>,
    mut rig: ResMut<crate::CamRig>,
    mut player: Single<(&mut Player, &mut Transform)>,
    mut last: Local<(usize, f32)>,
    mut stage: Local<u32>,
    mut exit: MessageWriter<AppExit>,
) {
    let Ok(dir) = std::env::var("GRAPPLE_AUTOPILOT") else {
        return;
    };
    if std::env::var("GRAPPLE_AUTOPILOT_TEST").as_deref() != Ok("net_late") {
        return;
    }
    let t = time.elapsed_secs();
    let (ref mut p, ref mut tf) = *player;
    match *stage {
        0 if t > 1.0 => {
            // Where the bazooka test stands, looking at the building it brings down.
            let (min, max) = (Vec3::new(23.75, 0.0, -38.0), Vec3::new(38.0, 47.8, -8.0));
            tf.translation = Vec3::new(max.x + 22.0, 1.2, max.z + 6.0);
            p.vel = Vec3::ZERO;
            let look = Vec3::new(max.x, 0.0, (min.z + max.z) * 0.5) - tf.translation;
            rig.yaw = (-look.x).atan2(-look.z);
            rig.pitch = 0.45;
            info!("net_late test: online={} damage log {} blasts", net.is_some(), city.damage.len());
            *stage = 1;
        }
        1 => {
            p.vel = Vec3::ZERO;
            let n = city.damage.len();
            if n != last.0 {
                info!("net_late test: t={t:.1} damage log {n} blasts, {} peers", net.as_ref().map_or(0, |n| n.peer_count()));
                *last = (n, t);
            }
            // Done once some damage has come in and nothing new for a few seconds.
            if (n > 0 && t - last.1 > 3.0) || t > 45.0 {
                info!(
                    "net_late test: damage log {n} blasts, digest {:016x}, {} boxes in the city",
                    city.damage.digest(),
                    city.boxes.len()
                );
                commands
                    .spawn(bevy::render::view::screenshot::Screenshot::primary_window())
                    .observe(bevy::render::view::screenshot::save_to_disk(format!("{dir}/shot_late.png")));
                *stage = 2;
                last.1 = t;
            }
        }
        2 if t > last.1 + 1.5 => {
            exit.write(AppExit::Success);
            *stage = 3;
        }
        _ => {}
    }
}

/// Show other players' lost limbs and deaths: break the pieces off when they happen,
/// and put them back when the player respawns.
fn remote_injuries(
    mut commands: Commands,
    mut remotes: Query<&mut RemotePlayer>,
    limbs: Query<(Entity, &Limb)>,
    parents: Query<&ChildOf>,
    globals: Query<&GlobalTransform>,
    avatar: Res<AvatarParts>,
    mut visibility: Query<&mut Visibility>,
    parts: MeshParts,
    children: Query<&Children>,
    assets: Res<DebrisAssets>,
) {
    const DEAD: u8 = 1 << 4;
    let mut rng = rand::rng();
    for mut r in &mut remotes {
        let (before, now) = (r.shown_injury, r.injury);
        if before == now {
            continue;
        }
        r.shown_injury = now;
        let mut show = |e: Entity, on: bool| {
            if let Ok(mut v) = visibility.get_mut(e) {
                *v = if on { Visibility::Inherited } else { Visibility::Hidden };
            }
        };
        let at = globals.get(r.body).map(|g| g.translation()).unwrap_or(r.net_pos);
        if now & DEAD != 0 {
            if before & DEAD == 0 {
                let pieces = debris::shatter(&mut commands, &parts, &children, r.body, r.net_vel * 0.6, 9.0, 0.25, &mut rng);
                if pieces.is_empty() {
                    if let Ok(at) = globals.get(r.body) {
                        let left = (0..4u8).filter(|l| before & (1 << l) == 0);
                        crate::pip_pieces(&mut commands, &avatar, at, left, r.net_vel * 0.6, 9.0, &mut rng);
                    }
                }
                debris::burst(&mut commands, &assets, None, at, r.net_vel * 0.4, 24, 10.0, &mut rng);
                show(r.body, false);
            }
            continue;
        }
        show(r.body, true);
        for (e, limb) in &limbs {
            if !crate::is_under(e, r.body, &parents) {
                continue;
            }
            let bit = 1 << limb.0;
            let lost = now & bit != 0;
            if lost && before & bit == 0 && before & DEAD == 0 {
                let fling = r.net_vel * 0.8 + Vec3::Y * 4.0;
                if debris::break_off(&mut commands, &parts, e, fling, 7.0, 0.2, &mut rng).is_none() {
                    if let Ok(at) = globals.get(e) {
                        crate::limb_debris(&mut commands, &avatar, limb.0, at, fling, &mut rng);
                    }
                }
                debris::burst(&mut commands, &assets, None, at, r.net_vel * 0.5, 8, 6.0, &mut rng);
            }
            show(e, !lost);
        }
    }
}

/// Glide each remote player towards where they probably are now, and draw their rope.
pub(crate) fn animate_remotes(
    time: Res<Time>,
    mut remotes: Query<(&mut RemotePlayer, &mut Transform)>,
    mut parts: Query<(&mut Transform, &mut Visibility), Without<RemotePlayer>>,
    avatars: Query<(&ChildOf, &crate::anim::PipAvatar)>,
) {
    let now = time.elapsed_secs();
    let k = 1.0 - (-SMOOTHING * time.delta_secs()).exp();
    for (mut r, mut tf) in &mut remotes {
        let age = (now - r.received).clamp(0.0, MAX_EXTRAPOLATE);
        let predicted = r.net_pos + r.net_vel * age;
        if r.snap || tf.translation.distance(predicted) > SNAP_DIST {
            tf.translation = predicted;
            r.snap = false;
        } else {
            tf.translation = tf.translation.lerp(predicted, k);
        }
        if let Ok((mut body, _)) = parts.get_mut(r.body) {
            body.rotation = body.rotation.slerp(r.net_rot, k);
        }

        let body_local = parts.get(r.body).map(|(t, _)| *t).unwrap_or_default();
        let pip = avatars.iter().find(|(c, _)| c.parent() == r.body).map(|(_, a)| a);
        let hand = crate::pip_hand(&tf.mul_transform(body_local), pip);
        if let Ok((mut rope_tf, mut vis)) = parts.get_mut(r.rope) {
            match r.hook {
                Some(end) => {
                    *rope_tf = crate::rope_transform(hand, end);
                    *vis = Visibility::Visible;
                }
                None => *vis = Visibility::Hidden,
            }
        }
        if let Ok((mut hook_tf, mut vis)) = parts.get_mut(r.hook_entity) {
            match r.hook {
                Some(end) => {
                    hook_tf.translation = end;
                    *vis = Visibility::Visible;
                }
                None => *vis = Visibility::Hidden,
            }
        }
        if let Ok((mut rope_tf, mut vis)) = parts.get_mut(r.rope2) {
            match r.hook2 {
                Some(end) => {
                    *rope_tf = crate::rope_transform(hand, end);
                    *vis = Visibility::Visible;
                }
                None => *vis = Visibility::Hidden,
            }
        }
        if let Ok((mut hook_tf, mut vis)) = parts.get_mut(r.hook2_entity) {
            match r.hook2 {
                Some(end) => {
                    hook_tf.translation = end;
                    *vis = Visibility::Visible;
                }
                None => *vis = Visibility::Hidden,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packet_round_trip() {
        let s = State {
            pos: Vec3::new(1.0, 2.0, -3.5),
            vel: Vec3::new(10.0, -4.0, 0.25),
            rot: Quat::from_rotation_y(1.2),
            hook: Some(Vec3::new(5.0, 60.0, 7.0)),
            hook2: Some(Vec3::new(-5.0, 40.0, 2.0)),
            ride: Some(RideInfo { kind: 1, model: 3, paint: 2, rot: Quat::from_rotation_y(0.5) }),
            police: vec![CopInfo { id: 3, kind: 0, pos: Vec3::new(1.0, 0.0, 2.0), yaw: 0.5 }],
            injury: 0b1_0101,
            events: vec![
                (7, NetEvent::Fire { rocket: 3, from: Vec3::new(1.0, 2.0, 3.0), dir: Vec3::X }),
                (8, NetEvent::Explode { rocket: 3, at: Vec3::new(-4.0, 5.5, 6.0) }),
                (9, NetEvent::Shot { weapon: 5, seed: 0xABCDEF, from: Vec3::new(1.0, 2.0, 3.0), dir: Vec3::new(0.0, 4.0, -20.0) }),
            ],
            damage_digest: 0x1234_5678_9ABC_DEF0,
            damage: vec![(Vec3::new(38.0, 7.0, -30.5), 3.5), (Vec3::new(-2.0, 50.0, 1.0), 3.5)],
            world: (99, 12.5, 3.25),
            tow: Some((Kind::Car, 17, Vec3::new(0.0, 0.8, 2.2), Vec3::X, Vec3::new(0.0, 0.1, 0.0))),
            density: [30, 400, 0, 250],
            canopy: Canopy::Chute,
        };
        let bytes = encode(0xDEAD_BEEF, 42, &s);
        let (id, seq, d) = decode(&bytes).expect("decodes");
        assert_eq!((id, seq), (0xDEAD_BEEF, 42));
        assert_eq!(d.pos, s.pos);
        assert_eq!(d.vel, s.vel);
        assert!(d.rot.angle_between(s.rot) < 1e-5);
        assert_eq!(d.hook, s.hook);
        assert_eq!(d.injury, s.injury);
        assert_eq!(d.events, s.events);
        assert_eq!(d.damage_digest, s.damage_digest);
        assert_eq!(d.damage, s.damage);
        assert_eq!(d.world, s.world);
        assert_eq!(d.tow, s.tow);
        assert_eq!(d.density, s.density);
        assert_eq!(d.canopy, s.canopy);

        let boat = State {
            ride: Some(RideInfo { kind: crate::vehicles::RIDE_BOAT, model: 1, paint: 3, rot: Quat::IDENTITY }),
            events: vec![
                (10, NetEvent::Shot { weapon: crate::arsenal::Weapon::Bow as u8, seed: 0, from: Vec3::Y, dir: Vec3::Z * 97.0 }),
                (11, NetEvent::Gone { what: crate::world::GONE_BOAT, id: 12, vel: Vec3::ZERO }),
            ],
            ..s
        };
        let decoded = decode(&encode(1,2,&boat)).unwrap().2;
        assert_eq!(decoded.ride,boat.ride);
        assert_eq!(decoded.events,boat.events);
        let none = encode(1, 1, &State { hook: None, tow: None, ..boat });
        assert_eq!(decode(&none).unwrap().2.hook, None);
    }

    #[test]
    fn rejects_garbage() {
        assert!(decode(b"hello").is_none());
        let mut bytes = encode(1, 1, &State { pos: Vec3::ZERO, vel: Vec3::ZERO, rot: Quat::IDENTITY, hook: None, hook2: None, ride: None, police: Vec::new(), injury: 0, events: Vec::new(), damage_digest: 0, damage: Vec::new(), world: (0, 0.0, 0.0), tow: None, density: [100; 4], canopy: Canopy::None });
        bytes[4] = VERSION + 1;
        assert!(decode(&bytes).is_none());
        bytes[4] = VERSION;
        bytes[5] = KIND_WORLD;
        assert!(decode(&bytes).is_none());
        let truncated = &encode(1, 1, &State { pos: Vec3::ZERO, vel: Vec3::ZERO, rot: Quat::IDENTITY, hook: None, hook2: None, ride: None, police: Vec::new(), injury: 0, events: Vec::new(), damage_digest: 0, damage: Vec::new(), world: (0, 0.0, 0.0), tow: None, density: [100; 4], canopy: Canopy::None })[..30];
        assert!(decode(truncated).is_none());
    }
}
