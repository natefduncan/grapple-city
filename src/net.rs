//! Peer-to-peer multiplayer over the local network.
//!
//! Every running game is an equal peer; there is no host. Each one sends its player's
//! state (position, velocity, pose and rope) about 30 times a second over UDP, and draws
//! everyone it hears from as another runner. The city is built from a fixed seed, so all
//! peers have the same buildings. Traffic and pedestrians are simulated by each game on
//! its own and are not kept in step, though other players still bowl pedestrians over
//! on your screen. Lost limbs and deaths are shared too; wrecked cars and splattered
//! pedestrians are not.
//!
//! Rockets and explosions are shared as events. Each packet repeats the sender's events
//! from the last couple of seconds, so a lost packet doesn't lose one; receivers apply
//! each event once, in order. Explosions damage buildings identically in every game, so
//! the city stays the same for everyone (except for someone who joins after the damage
//! was done: they see it undamaged).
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

use crate::{
    debris::{self, DebrisAssets, MeshParts},
    injury::{Injuries, Limb},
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
const VERSION: u8 = 3;
/// Events are repeated in packets for this long...
const EVENT_MEMORY: f32 = 2.0;
/// ...up to this many.
const MAX_EVENTS: usize = 16;

pub struct NetPlugin;

impl Plugin for NetPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Outbox>()
            .init_resource::<Inbox>()
            .add_systems(Startup, setup_net)
            .add_systems(Update, (|mut o: ResMut<Outbox>| o.0.clear()).run_if(not(resource_exists::<Net>)))
            .add_systems(Update, debug_net.before(crate::grapple_input))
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
}

/// Something that happened in one game that every game must see.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum NetEvent {
    /// Rocket number `rocket` was fired from `from` along `dir`.
    Fire { rocket: u32, from: Vec3, dir: Vec3 },
    /// Rocket number `rocket` exploded at `at`.
    Explode { rocket: u32, at: Vec3 },
}

/// Events from this game, waiting to be sent.
#[derive(Resource, Default)]
pub struct Outbox(pub Vec<NetEvent>);

/// Events from other games: (who, what), in the order they happened.
#[derive(Resource, Default)]
pub struct Inbox(pub Vec<(u64, NetEvent)>);

impl Net {
    /// Other players currently connected.
    pub fn peer_count(&self) -> usize {
        self.peers.len()
    }
}

struct Peer {
    addr: SocketAddr,
    seq: u32,
    /// The newest of their events we've applied.
    events_seen: u32,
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
    /// Injuries::to_bits as last received, and as currently shown on the avatar.
    injury: u8,
    shown_injury: u8,
    /// When the last packet arrived (seconds since startup).
    received: f32,
    snap: bool,
    body: Entity,
    rope: Entity,
    hook_entity: Entity,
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
    /// Injuries::to_bits.
    injury: u8,
    /// Recent events, numbered.
    events: Vec<(u32, NetEvent)>,
}

// ---------- wire format ----------
// MAGIC, VERSION, id u64, seq u32, pos 3xf32, vel 3xf32, rot 4xf32, hook flag u8, hook 3xf32,
// injury u8, event count u8, then per event: number u32, kind u8 (0 fire, 1 explode),
// rocket u32, 3xf32 (from / at), 3xf32 (dir; zero for explosions).
// Little-endian throughout.

fn encode(id: u64, seq: u32, s: &State) -> Vec<u8> {
    let mut b = Vec::with_capacity(72);
    b.extend_from_slice(&MAGIC);
    b.push(VERSION);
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
        };
        b.extend_from_slice(&n.to_le_bytes());
        b.push(kind);
        b.extend_from_slice(&rocket.to_le_bytes());
        for f in a.to_array().into_iter().chain(d.to_array()) {
            b.extend_from_slice(&f.to_le_bytes());
        }
    }
    b
}

fn decode(buf: &[u8]) -> Option<(u64, u32, State)> {
    let mut r = Reader(buf);
    if r.take::<4>()? != MAGIC || r.take::<1>()?[0] != VERSION {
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
                _ => return None,
            },
        ));
    }
    let finite = pos.is_finite() && vel.is_finite() && rot.is_finite() && hook.is_finite();
    if !finite || rot.length_squared() < 0.5 {
        return None;
    }
    let state = State {
        pos,
        vel,
        rot: rot.normalize(),
        hook: has_hook.then_some(hook),
        injury,
        events,
    };
    Some((id, seq, state))
}

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (head, rest) = self.0.split_first_chunk::<N>()?;
        self.0 = rest;
        Some(*head)
    }

    fn f32(&mut self) -> Option<f32> {
        self.take().map(f32::from_le_bytes)
    }

    fn vec3(&mut self) -> Option<Vec3> {
        Some(Vec3::new(self.f32()?, self.f32()?, self.f32()?))
    }
}

// ---------- setup ----------

fn setup_net(mut commands: Commands) {
    let net_test = std::env::var("GRAPPLE_AUTOPILOT_TEST").as_deref() == Ok("net");
    if std::env::var("GRAPPLE_OFFLINE").is_ok() || (std::env::var("GRAPPLE_AUTOPILOT").is_ok() && !net_test) {
        // Automated test runs stay offline so they never show up in someone's game.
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
    let packet = encode(
        net.id,
        net.seq,
        &State {
            pos: tf.translation,
            vel: p.vel,
            rot: body.rotation,
            hook,
            injury: inj.to_bits(),
            events: net.history.iter().map(|&(n, _, ev)| (n, ev)).collect(),
        },
    );
    // Sends can fail (no network, broadcast refused, ...); the game carries on regardless.
    for addr in net.targets.iter().chain(net.peers.values().map(|p| &p.addr)) {
        let _ = net.socket.send_to(&packet, addr);
    }
}

fn receive(
    mut commands: Commands,
    time: Res<Time>,
    mut net: ResMut<Net>,
    mut inbox: ResMut<Inbox>,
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
                net.peers.insert(id, Peer { addr: from, seq, events_seen, heard: now, entity });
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
        injury: s.injury,
        shown_injury: 0,
        received: now,
        snap: true,
        body,
        rope,
        hook_entity,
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
fn animate_remotes(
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
            injury: 0b1_0101,
            events: vec![
                (7, NetEvent::Fire { rocket: 3, from: Vec3::new(1.0, 2.0, 3.0), dir: Vec3::X }),
                (8, NetEvent::Explode { rocket: 3, at: Vec3::new(-4.0, 5.5, 6.0) }),
            ],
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

        let none = encode(1, 1, &State { hook: None, ..s });
        assert_eq!(decode(&none).unwrap().2.hook, None);
    }

    #[test]
    fn rejects_garbage() {
        assert!(decode(b"hello").is_none());
        let mut bytes = encode(1, 1, &State { pos: Vec3::ZERO, vel: Vec3::ZERO, rot: Quat::IDENTITY, hook: None, injury: 0, events: Vec::new() });
        bytes[4] = VERSION + 1;
        assert!(decode(&bytes).is_none());
        let truncated = &encode(1, 1, &State { pos: Vec3::ZERO, vel: Vec3::ZERO, rot: Quat::IDENTITY, hook: None, injury: 0, events: Vec::new() })[..30];
        assert!(decode(truncated).is_none());
    }
}
