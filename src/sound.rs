//! Sound. Every effect is synthesised from noise and sine waves when the game starts
//! (see `synth` below), so there are no audio files to ship or load.
//!
//! Other modules call `play` for one-off events (rockets, explosions, wrecks, splats,
//! jumps). This module also listens for the player's own goings-on (the hook, footsteps,
//! landings and crashes, lost limbs, rushing wind, the rope being reeled in) by watching
//! their state change from frame to frame.
//!
//! Sounds out in the world are positional: they pan with the camera and fade with
//! distance. The player's own sounds are not. M mutes and unmutes; GRAPPLE_MUTE=1 starts
//! muted.

use std::sync::Arc;

use bevy::{
    audio::{AddAudioSource, ChannelCount, SampleRate, Source, SpatialScale, Volume},
    prelude::*,
};

use crate::{injury::Injuries, pedestrians::KnockCount, Grapple, Player, MAX_SPEED, REEL_SPEED};

const RATE: u32 = 44_100;
/// Overall loudness. Sounds overlap a lot (an explosion, the crumble, debris), so the
/// individual volumes below leave headroom.
const MASTER: f32 = 0.8;
/// Impacts slower than this (equivalent side-on m/s, see injury.rs) make no sound.
const IMPACT_QUIET: f32 = 4.0;

pub struct SoundPlugin;

impl Plugin for SoundPlugin {
    fn build(&self, app: &mut App) {
        app.add_audio_source::<Clip>()
            .insert_resource(Muted(std::env::var("GRAPPLE_MUTE").is_ok()))
            .add_systems(Startup, setup_sounds)
            .add_systems(
                Update,
                impact_sounds.after(crate::pedestrians::collide).before(crate::injury::apply_injuries),
            )
            .add_systems(Update, (player_sounds, toggle_mute).after(crate::injury::apply_injuries))
            .add_systems(Update, expire);
    }
}

/// The effects. Each one is rendered once at startup (see `Sfx::render`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Sfx {
    Wind,
    Reel,
    RocketHiss,
    GrappleFire,
    GrappleHit,
    RopeRelease,
    Jump,
    Footstep,
    Land,
    Crash,
    LimbOff,
    Death,
    Respawn,
    Knock,
    Splat,
    RocketLaunch,
    Explosion,
    Crumble,
    CarCrunch,
    Wreck,
    Pistol,
    Shotgun,
    MachineGun,
    Sniper,
    Clink,
    SaberHum,
    SaberSwing,
    SaberHit,
    Canopy,
    BowRelease,
}

impl Sfx {
    const ALL: [Sfx; 30] = [
        Sfx::Wind,
        Sfx::Reel,
        Sfx::RocketHiss,
        Sfx::GrappleFire,
        Sfx::GrappleHit,
        Sfx::RopeRelease,
        Sfx::Jump,
        Sfx::Footstep,
        Sfx::Land,
        Sfx::Crash,
        Sfx::LimbOff,
        Sfx::Death,
        Sfx::Respawn,
        Sfx::Knock,
        Sfx::Splat,
        Sfx::RocketLaunch,
        Sfx::Explosion,
        Sfx::Crumble,
        Sfx::CarCrunch,
        Sfx::Wreck,
        Sfx::Pistol,
        Sfx::Shotgun,
        Sfx::MachineGun,
        Sfx::Sniper,
        Sfx::Clink,
        Sfx::SaberHum,
        Sfx::SaberSwing,
        Sfx::SaberHit,
        Sfx::Canopy,
        Sfx::BowRelease,
    ];

    /// How far away (m) a positional sound stays at full volume; beyond that it falls off
    /// with the square of the distance.
    fn reach(self) -> f32 {
        match self {
            Sfx::Sniper => 60.0,
            Sfx::Shotgun => 40.0,
            Sfx::Pistol | Sfx::MachineGun => 30.0,
            Sfx::Clink => 8.0,
            Sfx::Explosion => 40.0,
            Sfx::Crumble => 45.0,
            Sfx::Wreck => 25.0,
            Sfx::RocketLaunch | Sfx::CarCrunch => 18.0,
            Sfx::Splat => 15.0,
            Sfx::RocketHiss => 10.0,
            _ => 12.0,
        }
    }

    /// How much playback speed (and so pitch) varies from one play to the next.
    fn wobble(self) -> f32 {
        match self {
            Sfx::Footstep => 0.12,
            Sfx::Respawn | Sfx::Wind | Sfx::Reel | Sfx::RocketHiss | Sfx::SaberHum => 0.0,
            Sfx::MachineGun | Sfx::Clink => 0.1,
            _ => 0.06,
        }
    }

    fn render(self) -> Vec<f32> {
        use synth::*;
        match self {
            Sfx::Wind => wind(),
            Sfx::Reel => reel(),
            Sfx::RocketHiss => rocket_hiss(),
            Sfx::GrappleFire => grapple_fire(),
            Sfx::GrappleHit => grapple_hit(),
            Sfx::RopeRelease => rope_release(),
            Sfx::Jump => jump(),
            Sfx::Footstep => footstep(),
            Sfx::Land => land(),
            Sfx::Crash => crash(),
            Sfx::LimbOff => limb_off(),
            Sfx::Death => death(),
            Sfx::Respawn => respawn(),
            Sfx::Knock => knock(),
            Sfx::Splat => splat(),
            Sfx::RocketLaunch => rocket_launch(),
            Sfx::Explosion => explosion(),
            Sfx::Crumble => crumble(),
            Sfx::CarCrunch => car_crunch(),
            Sfx::Wreck => wreck(),
            Sfx::Pistol => pistol(),
            Sfx::Shotgun => shotgun(),
            Sfx::MachineGun => machine_gun(),
            Sfx::Sniper => sniper(),
            Sfx::Clink => clink(),
            Sfx::SaberHum => saber_hum(),
            Sfx::SaberSwing => saber_swing(),
            Sfx::SaberHit => saber_hit(),
            Sfx::Canopy => canopy(),
            Sfx::BowRelease => bow_release(),
        }
    }
}

/// A rendered effect: mono samples at `RATE`.
#[derive(Asset, TypePath)]
pub struct Clip(Arc<[f32]>);

pub struct ClipDecoder {
    samples: Arc<[f32]>,
    at: usize,
}

impl Iterator for ClipDecoder {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        let s = self.samples.get(self.at).copied();
        self.at += 1;
        s
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let left = self.samples.len().saturating_sub(self.at);
        (left, Some(left))
    }
}

impl Source for ClipDecoder {
    fn current_span_len(&self) -> Option<usize> {
        Some(self.samples.len().saturating_sub(self.at))
    }

    fn channels(&self) -> ChannelCount {
        ChannelCount::new(1).unwrap()
    }

    fn sample_rate(&self) -> SampleRate {
        SampleRate::new(RATE).unwrap()
    }

    fn total_duration(&self) -> Option<std::time::Duration> {
        Some(std::time::Duration::from_secs_f32(self.samples.len() as f32 / RATE as f32))
    }
}

impl bevy::audio::Decodable for Clip {
    type Decoder = ClipDecoder;

    fn decoder(&self) -> ClipDecoder {
        ClipDecoder { samples: self.0.clone(), at: 0 }
    }
}

/// Each effect's clip, and its length in seconds.
#[derive(Resource)]
struct SoundBank(Vec<(Handle<Clip>, f32)>);

impl SoundBank {
    fn get(&self, sfx: Sfx) -> Handle<Clip> {
        self.0[sfx as usize].0.clone()
    }

    fn secs(&self, sfx: Sfx) -> f32 {
        self.0[sfx as usize].1
    }
}

/// When a one-off sound's entity goes, if Bevy hasn't already removed it for finishing.
/// Without an audio device (WSL, say) nothing ever finishes, so this stops them piling up.
#[derive(Component)]
struct Expires(f32);

fn expire(mut commands: Commands, time: Res<Time>, mut sounds: Query<(Entity, &mut Expires)>) {
    for (e, mut left) in &mut sounds {
        left.0 -= time.delta_secs();
        if left.0 <= 0.0 {
            commands.entity(e).despawn();
        }
    }
}

#[derive(Resource)]
struct Muted(bool);

/// The looping sounds that follow the player, faded in and out by `player_sounds`.
#[derive(Component)]
struct PlayerLoop(Sfx);

fn setup_sounds(mut commands: Commands, mut clips: ResMut<Assets<Clip>>, muted: Res<Muted>) {
    let bank = SoundBank(
        Sfx::ALL
            .iter()
            .map(|s| {
                let samples = s.render();
                let secs = samples.len() as f32 / RATE as f32;
                (clips.add(Clip(samples.into())), secs)
            })
            .collect(),
    );
    // The player's loops run all the time, silent until `player_sounds` turns them up.
    for sfx in [Sfx::Wind, Sfx::Reel] {
        let mut settings = PlaybackSettings::LOOP.with_volume(Volume::Linear(0.0));
        settings.muted = muted.0;
        commands.spawn((PlayerLoop(sfx), AudioPlayer(bank.get(sfx)), settings));
    }
    commands.insert_resource(bank);
}

/// Plays `sfx` once. `at` places it in the world (it pans and fades with distance);
/// `None` plays it as the player's own sound. `volume` is 0..1-ish.
pub fn play(commands: &mut Commands, sfx: Sfx, at: Option<Vec3>, volume: f32) {
    commands.queue(move |world: &mut World| {
        let Some(bank) = world.get_resource::<SoundBank>() else {
            return;
        };
        let handle = bank.get(sfx);
        let w = sfx.wobble();
        let speed = if w > 0.0 { rand::random_range(1.0 - w..1.0 + w) } else { 1.0 };
        let mut settings = PlaybackSettings::DESPAWN
            .with_volume(Volume::Linear(volume.max(0.0) * MASTER))
            .with_speed(speed);
        settings.muted = world.resource::<Muted>().0;
        let expires = Expires(bank.secs(sfx) / speed + 0.5);
        match at {
            Some(at) => {
                let settings = settings.with_spatial(true).with_spatial_scale(SpatialScale::new(1.0 / sfx.reach()));
                world.spawn((AudioPlayer(handle), settings, expires, Transform::from_translation(at)));
            }
            None => {
                world.spawn((AudioPlayer(handle), settings, expires));
            }
        }
    });
}

/// Plays speech: mono `samples` at `rate` Hz, from `by` (it follows them about), or as
/// the player's own voice if `None`. `pitch` above 1 speeds it up and raises it.
pub fn speak(commands: &mut Commands, samples: Vec<f32>, rate: u32, by: Option<Entity>, volume: f32, pitch: f32) {
    commands.queue(move |world: &mut World| {
        if by.is_some_and(|e| world.get_entity(e).is_err()) {
            return;
        }
        // Clips play at RATE, so the speed also converts from the speech's own rate.
        let speed = pitch * rate as f32 / RATE as f32;
        let secs = samples.len() as f32 / rate as f32 / pitch;
        let handle = world.resource_mut::<Assets<Clip>>().add(Clip(samples.into()));
        let mut settings = PlaybackSettings::DESPAWN
            .with_volume(Volume::Linear(volume.max(0.0) * MASTER))
            .with_speed(speed);
        settings.muted = world.resource::<Muted>().0;
        let expires = Expires(secs + 0.5);
        match by {
            Some(parent) => {
                let settings = settings.with_spatial(true).with_spatial_scale(SpatialScale::new(1.0 / 16.0));
                world.spawn((AudioPlayer(handle), settings, expires, Transform::from_xyz(0.0, 1.0, 0.0), ChildOf(parent)));
            }
            None => {
                world.spawn((AudioPlayer(handle), settings, expires));
            }
        }
    });
}

/// Loops `sfx` on `parent` (say, a rocket) until the parent is despawned.
pub fn attach_loop(commands: &mut Commands, parent: Entity, sfx: Sfx, volume: f32) {
    commands.queue(move |world: &mut World| {
        if world.get_entity(parent).is_err() {
            return;
        }
        let Some(bank) = world.get_resource::<SoundBank>() else {
            return;
        };
        let handle = bank.get(sfx);
        let mut settings = PlaybackSettings::LOOP
            .with_volume(Volume::Linear(volume * MASTER))
            .with_spatial(true)
            .with_spatial_scale(SpatialScale::new(1.0 / sfx.reach()));
        settings.muted = world.resource::<Muted>().0;
        world.spawn((AudioPlayer(handle), settings, Transform::default(), ChildOf(parent)));
    });
}

/// Thuds for hitting things: landings, walls, cars, people. Reads this frame's worst
/// impact before injury.rs uses it up.
fn impact_sounds(
    mut commands: Commands,
    time: Res<Time>,
    impacts: Res<crate::injury::Impacts>,
    mut cooldown: Local<f32>,
) {
    *cooldown = (*cooldown - time.delta_secs()).max(0.0);
    let (speed, landing) = impacts.worst();
    if speed < IMPACT_QUIET || *cooldown > 0.0 {
        return;
    }
    *cooldown = 0.15;
    let hard = (speed / crate::injury::LIMB_SPEED).clamp(0.0, 1.0);
    if hard > 0.7 {
        play(&mut commands, Sfx::Crash, None, 0.5 + 0.4 * hard);
    } else if landing {
        play(&mut commands, Sfx::Land, None, 0.25 + 0.6 * hard);
    } else {
        // Walls, cars and people from the side: a heavier thump.
        play(&mut commands, Sfx::Land, None, 0.35 + 0.6 * hard);
        if hard > 0.35 {
            play(&mut commands, Sfx::Knock, None, 0.4 * hard);
        }
    }
}

#[derive(Default)]
struct Watch {
    started: bool,
    /// 0 idle, 1 hook flying, 2 attached.
    grapple: u8,
    rope: Option<f32>,
    reel: f32,
    lost: u8,
    dead: bool,
    knocks: u32,
    stride: f32,
}

/// Sounds for the player, found by watching their state change.
#[allow(clippy::too_many_arguments)]
fn player_sounds(
    mut commands: Commands,
    time: Res<Time>,
    grapple: Res<Grapple>,
    knocks: Res<KnockCount>,
    player: Single<(&Player, &Injuries)>,
    mut loops: Query<(&PlayerLoop, &mut AudioSink)>,
    mut was: Local<Watch>,
) {
    let (p, inj) = *player;
    let dt = time.delta_secs().max(1e-4);
    let dead = inj.is_dead();

    // The hook.
    let (state, rope) = match *grapple {
        Grapple::Idle => (0, None),
        Grapple::Flying { .. } => (1, None),
        Grapple::Attached { length, .. } => (2, Some(length)),
    };
    if was.started && state != was.grapple {
        match (was.grapple, state) {
            (_, 1) => play(&mut commands, Sfx::GrappleFire, None, 0.45),
            (1, 2) => play(&mut commands, Sfx::GrappleHit, None, 0.55),
            (_, 0) if !dead => play(&mut commands, Sfx::RopeRelease, None, 0.3),
            _ => {}
        }
    }
    // Reeling: how fast the rope is getting shorter.
    let reel_rate = match (was.rope, rope) {
        (Some(before), Some(now)) if now < before => ((before - now) / dt / REEL_SPEED).min(1.0),
        _ => 0.0,
    };
    was.reel += (reel_rate - was.reel) * (15.0 * dt).min(1.0);

    // Footsteps while running, on the ground or along a wall.
    let horiz = Vec3::new(p.vel.x - p.ground_vel.x, 0.0, p.vel.z - p.ground_vel.z).length();
    let wall_running = p.wall.running_on().is_some();
    if !dead && (p.grounded || wall_running) && horiz > 1.5 && inj.legs() > 0 {
        // Steps per second, quicker the faster you go.
        let cadence = 1.6 + horiz * 0.14 + if wall_running { 1.5 } else { 0.0 };
        was.stride += cadence * dt;
        if was.stride >= 1.0 {
            was.stride -= 1.0;
            let loud = (0.12 + horiz / 60.0).min(0.35);
            play(&mut commands, Sfx::Footstep, None, loud);
        }
    } else {
        was.stride = 0.7; // the first step comes soon after you start moving
    }

    // Injuries.
    if was.started {
        let newly_lost = inj.lost & !was.lost;
        if newly_lost != 0 && !dead {
            play(&mut commands, Sfx::LimbOff, None, 0.8);
        }
        if dead && !was.dead {
            play(&mut commands, Sfx::Death, None, 0.95);
        }
        // Back in one piece, by respawning (after dying, or with R).
        if !dead && (was.dead || (inj.lost == 0 && was.lost != 0)) {
            play(&mut commands, Sfx::Respawn, None, 0.35);
        }
        if knocks.0 > was.knocks {
            play(&mut commands, Sfx::Knock, None, 0.5);
        }
    }

    // The loops: wind rises with speed; the ratchet runs while the rope is reeled in.
    let speed = if dead { 0.0 } else { p.vel.length() };
    let gust = ((speed - 8.0) / (MAX_SPEED - 8.0)).clamp(0.0, 1.0);
    for (l, mut sink) in &mut loops {
        let (want, pitch) = match l.0 {
            Sfx::Wind => (gust.powf(1.3) * 0.55, 0.7 + 0.8 * gust),
            Sfx::Reel => (if dead { 0.0 } else { was.reel * 0.35 }, 0.8 + 0.4 * was.reel),
            _ => continue,
        };
        let now = sink.volume().to_linear() / MASTER;
        let next = now + (want - now) * (8.0 * dt).min(1.0);
        sink.set_volume(Volume::Linear(next * MASTER));
        sink.set_speed(pitch);
    }

    was.started = true;
    was.grapple = state;
    was.rope = rope;
    was.lost = inj.lost;
    was.dead = dead;
    was.knocks = knocks.0;
}

fn toggle_mute(
    keys: Res<ButtonInput<KeyCode>>,
    mut muted: ResMut<Muted>,
    mut sinks: Query<&mut AudioSink>,
    mut spatial: Query<&mut SpatialAudioSink>,
) {
    if !keys.just_pressed(KeyCode::KeyM) {
        return;
    }
    muted.0 = !muted.0;
    for mut s in &mut sinks {
        if muted.0 { s.mute() } else { s.unmute() }
    }
    for mut s in &mut spatial {
        if muted.0 { s.mute() } else { s.unmute() }
    }
    info!("sound {}", if muted.0 { "muted" } else { "on" });
}

/// The effects themselves, built from a few simple parts: white noise, filters, sine
/// sweeps and decaying envelopes.
mod synth {
    use std::f32::consts::TAU;

    use super::RATE;

    const SR: f32 = RATE as f32;

    /// Deterministic white noise (xorshift), so every run sounds the same.
    pub struct Noise(u32);

    impl Noise {
        pub fn new(seed: u32) -> Self {
            Noise(seed.max(1))
        }

        /// -1..1
        pub fn next(&mut self) -> f32 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            self.0 = x;
            (x as f32 / u32::MAX as f32) * 2.0 - 1.0
        }

        /// 0..1
        pub fn unit(&mut self) -> f32 {
            self.next() * 0.5 + 0.5
        }
    }

    /// State-variable filter: low, band and high pass outputs at once.
    #[derive(Default)]
    pub struct Svf {
        low: f32,
        band: f32,
    }

    impl Svf {
        /// Returns (low, band, high). `q` above ~0.7 rings.
        pub fn run(&mut self, x: f32, cutoff: f32, q: f32) -> (f32, f32, f32) {
            let f = 2.0 * (std::f32::consts::PI * cutoff.clamp(10.0, SR / 6.0) / SR).sin();
            let high = x - self.low - self.band / q;
            self.band += f * high;
            self.low += f * self.band;
            (self.low, self.band, high)
        }

        pub fn low(&mut self, x: f32, cutoff: f32) -> f32 {
            self.run(x, cutoff, 0.7).0
        }

        pub fn band(&mut self, x: f32, centre: f32, q: f32) -> f32 {
            self.run(x, centre, q).1
        }
    }

    /// A sine oscillator whose frequency can change every sample.
    #[derive(Default)]
    pub struct Osc(f32);

    impl Osc {
        pub fn run(&mut self, freq: f32) -> f32 {
            self.0 = (self.0 + freq / SR).fract();
            (self.0 * TAU).sin()
        }
    }

    /// `secs` of sound from `f(t)`, scaled so the loudest sample is 0.9, with a few
    /// milliseconds of fade at each end so it starts and stops without a click.
    fn render(secs: f32, mut f: impl FnMut(f32) -> f32) -> Vec<f32> {
        let n = (secs * SR) as usize;
        let mut out: Vec<f32> = (0..n).map(|i| f(i as f32 / SR)).collect();
        let fade = (0.003 * SR) as usize;
        for i in 0..fade.min(n) {
            let k = i as f32 / fade as f32;
            out[i] *= k;
            out[n - 1 - i] *= k;
        }
        normalise(&mut out);
        out
    }

    /// Like `render`, but the result loops seamlessly: the tail is crossfaded into the head.
    fn render_loop(secs: f32, overlap: f32, mut f: impl FnMut(f32) -> f32) -> Vec<f32> {
        let n = (secs * SR) as usize;
        let m = (overlap * SR) as usize;
        let raw: Vec<f32> = (0..n + m).map(|i| f(i as f32 / SR)).collect();
        let mut out = raw[..n].to_vec();
        for i in 0..m {
            // Equal-power crossfade from the tail (which continues past the end) into the head.
            let k = i as f32 / m as f32;
            let a = (k * std::f32::consts::FRAC_PI_2).sin();
            let b = (k * std::f32::consts::FRAC_PI_2).cos();
            out[i] = raw[i] * a + raw[n + i] * b;
        }
        normalise(&mut out);
        out
    }

    fn normalise(s: &mut [f32]) {
        let peak = s.iter().fold(0.0f32, |m, x| m.max(x.abs()));
        if peak > 0.0 {
            for x in s {
                *x *= 0.9 / peak;
            }
        }
    }

    fn decay(t: f32, rate: f32) -> f32 {
        (-t * rate).exp()
    }

    /// Rises over `attack` seconds, then decays at `rate`.
    fn swell(t: f32, attack: f32, rate: f32) -> f32 {
        if t < attack { t / attack } else { decay(t - attack, rate) }
    }

    /// Exponential sweep from `a` to `b` Hz with time constant `rate`.
    fn sweep(t: f32, a: f32, b: f32, rate: f32) -> f32 {
        b + (a - b) * decay(t, rate)
    }

    // ---------- loops ----------

    /// Rushing air: noise through a slowly wandering low pass, with a faint whistle.
    pub fn wind() -> Vec<f32> {
        let (mut n, mut lp, mut bp) = (Noise::new(11), Svf::default(), Svf::default());
        render_loop(3.0, 0.6, |t| {
            let x = n.next();
            let wander = 0.5 + 0.3 * (t * TAU * 0.33).sin() + 0.2 * (t * TAU * 0.71).sin();
            let body = lp.low(x, 250.0 + 500.0 * wander);
            let whistle = bp.band(x, 900.0 + 400.0 * wander, 6.0) * 0.25;
            body + whistle
        })
    }

    /// A ratchet: eight crisp clicks per quarter second.
    pub fn reel() -> Vec<f32> {
        let (mut n, mut bp, mut osc) = (Noise::new(23), Svf::default(), Osc::default());
        render(0.25, |t| {
            let since = t % (0.25 / 8.0);
            let env = decay(since, 400.0);
            let click = bp.band(n.next(), 3200.0, 3.0) * env;
            click + osc.run(1900.0) * env * 0.3
        })
    }

    /// The hiss and crackle of a rocket motor.
    pub fn rocket_hiss() -> Vec<f32> {
        let (mut n, mut lp, mut c) = (Noise::new(37), Svf::default(), Noise::new(41));
        render_loop(1.0, 0.25, |_| {
            let hiss = lp.low(n.next(), 2200.0);
            let crackle = if c.unit() > 0.997 { c.next() * 2.0 } else { 0.0 };
            hiss + crackle * 0.5
        })
    }

    // ---------- the hook ----------

    /// "Thwip": a falling chirp over a puff of air.
    pub fn grapple_fire() -> Vec<f32> {
        let (mut n, mut bp, mut osc) = (Noise::new(51), Svf::default(), Osc::default());
        render(0.2, |t| {
            let chirp = osc.run(sweep(t, 2200.0, 450.0, 22.0)) * swell(t, 0.002, 22.0);
            let air = bp.band(n.next(), sweep(t, 4000.0, 1200.0, 15.0), 1.2) * swell(t, 0.004, 18.0);
            chirp * 0.6 + air
        })
    }

    /// The hook biting into something: a click, a metallic ping and a thunk.
    pub fn grapple_hit() -> Vec<f32> {
        let (mut n, mut lp) = (Noise::new(61), Svf::default());
        let mut pings: Vec<Osc> = (0..3).map(|_| Osc::default()).collect();
        let mut thunk = Osc::default();
        render(0.3, |t| {
            let click = lp.low(n.next(), 5000.0) * decay(t, 300.0);
            let metal: f32 = [1150.0, 1720.0, 2630.0]
                .iter()
                .zip(pings.iter_mut())
                .enumerate()
                .map(|(i, (f, o))| o.run(*f) * decay(t, 25.0 + 12.0 * i as f32) / (1.0 + i as f32))
                .sum();
            let body = thunk.run(sweep(t, 220.0, 120.0, 30.0)) * decay(t, 35.0);
            click * 1.5 + metal * 0.5 + body
        })
    }

    /// A quick flick as the rope lets go.
    pub fn rope_release() -> Vec<f32> {
        let (mut n, mut bp, mut osc) = (Noise::new(71), Svf::default(), Osc::default());
        render(0.12, |t| {
            let flick = osc.run(sweep(t, 900.0, 280.0, 35.0)) * decay(t, 35.0);
            flick + bp.band(n.next(), 2500.0, 1.0) * decay(t, 60.0) * 0.7
        })
    }

    /// A glider or parachute popping open: a rustle of fabric, then a deep whump as it
    /// catches the air.
    pub fn canopy() -> Vec<f32> {
        let (mut n, mut bp, mut lp, mut osc) = (Noise::new(131), Svf::default(), Svf::default(), Osc::default());
        render(0.5, |t| {
            let rustle = bp.band(n.next(), 1800.0, 0.8) * swell(t, 0.05, 18.0) * 0.6;
            let catch = (t - 0.08).max(0.0);
            let whump = lp.low(n.next(), 400.0) * swell(catch, 0.02, 9.0) * 2.5 * (t > 0.08) as u8 as f32;
            rustle + whump + osc.run(sweep(catch, 95.0, 55.0, 8.0)) * swell(catch, 0.02, 10.0) * 0.5 * (t > 0.08) as u8 as f32
        })
    }

    /// A plucked string and a short rush of the arrow.
    pub fn bow_release() -> Vec<f32> {
        let (mut n, mut bp, mut osc, mut harmonic) = (Noise::new(139), Svf::default(), Osc::default(), Osc::default());
        render(0.22, |t| {
            let pluck = osc.run(sweep(t, 260.0, 180.0, 40.0)) * decay(t, 21.0);
            let ring = harmonic.run(720.0) * decay(t, 38.0) * 0.32;
            pluck * 0.8 + ring + bp.band(n.next(), 3400.0, 0.8) * decay(t, 40.0) * 0.7
        })
    }

    // ---------- moving about ----------

    /// A short breathy push off the ground.
    pub fn jump() -> Vec<f32> {
        let (mut n, mut lp, mut osc) = (Noise::new(81), Svf::default(), Osc::default());
        render(0.18, |t| {
            let puff = lp.low(n.next(), 900.0) * swell(t, 0.01, 22.0);
            puff + osc.run(sweep(t, 190.0, 110.0, 25.0)) * decay(t, 30.0) * 0.6
        })
    }

    pub fn footstep() -> Vec<f32> {
        let (mut n, mut lp, mut osc) = (Noise::new(91), Svf::default(), Osc::default());
        render(0.09, |t| {
            let scuff = lp.low(n.next(), 2200.0) * decay(t, 70.0);
            scuff * 2.0 + osc.run(150.0) * decay(t, 45.0) * 0.25
        })
    }

    /// A low thump.
    pub fn land() -> Vec<f32> {
        let (mut n, mut lp, mut osc) = (Noise::new(101), Svf::default(), Osc::default());
        render(0.4, |t| {
            let thump = osc.run(sweep(t, 150.0, 70.0, 10.0)) * decay(t, 11.0);
            thump * 0.5 + lp.low(n.next(), 1000.0) * decay(t, 22.0) * 2.5
        })
    }

    /// A heavy crunching smack.
    pub fn crash() -> Vec<f32> {
        let (mut n, mut lp, mut bp, mut gate, mut osc) =
            (Noise::new(111), Svf::default(), Svf::default(), Noise::new(113), Osc::default());
        render(0.7, |t| {
            let thump = osc.run(sweep(t, 130.0, 60.0, 8.0)) * decay(t, 7.0);
            let x = n.next();
            let smack = lp.low(x, 1200.0) * decay(t, 25.0);
            // Crunch: band-passed noise, chopped up at random.
            let crunch = bp.band(x, 1300.0, 1.5) * if gate.unit() > 0.6 { 1.0 } else { 0.2 } * decay(t, 7.0);
            thump * 0.35 + smack * 2.0 + crunch * 2.5
        })
    }

    /// Something snapping off, wetly.
    pub fn limb_off() -> Vec<f32> {
        let (mut n, mut bp, mut gate, mut osc) = (Noise::new(121), Svf::default(), Noise::new(127), Osc::default());
        render(0.5, |t| {
            let crack = n.next() * decay(t, 250.0);
            let chop = if gate.unit() > 0.5 { 1.0 } else { 0.0 };
            let gristle = bp.band(n.next(), 750.0, 2.0) * chop * decay(t, 9.0);
            let squelch = osc.run(sweep(t, 420.0, 140.0, 9.0) * (1.0 + 0.3 * n.next())) * decay(t, 12.0);
            crack * 1.2 + gristle + squelch * 0.5
        })
    }

    /// Coming apart: a big smack, a splatter and a bassy drop.
    pub fn death() -> Vec<f32> {
        let mut crash = crash();
        let splat = splat();
        let mut osc = Osc::default();
        crash.resize((1.2 * SR) as usize, 0.0);
        for (i, s) in crash.iter_mut().enumerate() {
            let t = i as f32 / SR;
            let late = (i as isize - (0.05 * SR) as isize).max(0) as usize;
            *s += splat.get(late).copied().unwrap_or(0.0) * 0.8;
            *s += osc.run(sweep(t, 180.0, 60.0, 3.0)) * decay(t, 3.5) * 0.3;
        }
        let n = crash.len();
        let fade = (0.01 * SR) as usize;
        for i in 0..fade {
            crash[n - 1 - i] *= i as f32 / fade as f32;
        }
        normalise(&mut crash);
        crash
    }

    /// Two rising notes: all limbs back.
    pub fn respawn() -> Vec<f32> {
        let (mut a, mut b) = (Osc::default(), Osc::default());
        render(0.6, |t| {
            let first = a.run(660.0) * swell(t, 0.005, 9.0);
            let second = if t > 0.09 { b.run(990.0) * swell(t - 0.09, 0.005, 7.0) } else { 0.0 };
            first * 0.7 + second
        })
    }

    /// Somebody getting bowled over: a thump and a grunt-like burst.
    pub fn knock() -> Vec<f32> {
        let (mut n, mut f1, mut f2, mut osc) = (Noise::new(131), Svf::default(), Svf::default(), Osc::default());
        render(0.25, |t| {
            let thump = osc.run(sweep(t, 130.0, 80.0, 18.0)) * decay(t, 20.0);
            let x = n.next();
            // Two vowel-ish resonances make it sound vaguely like an "oof".
            let oof = (f1.band(x, 500.0, 5.0) + f2.band(x, 900.0, 5.0) * 0.6) * swell(t, 0.015, 14.0);
            thump * 0.4 + oof * 1.5
        })
    }

    /// Wet: muffled noise in random gobbets over a falling tone.
    pub fn splat() -> Vec<f32> {
        let (mut n, mut lp, mut gate, mut osc) = (Noise::new(141), Svf::default(), Noise::new(149), Osc::default());
        let mut open = 1.0f32;
        render(0.55, |t| {
            if gate.unit() > 0.995 {
                open = gate.unit();
            }
            let goo = lp.low(n.next(), sweep(t, 1500.0, 400.0, 6.0)) * (0.3 + open) * decay(t, 6.0);
            goo + osc.run(sweep(t, 240.0, 80.0, 8.0)) * decay(t, 10.0) * 0.7
        })
    }

    // ---------- the bazooka ----------

    /// A thump and a fwoosh.
    pub fn rocket_launch() -> Vec<f32> {
        let (mut n, mut lp, mut osc) = (Noise::new(151), Svf::default(), Osc::default());
        render(0.8, |t| {
            let thump = osc.run(sweep(t, 110.0, 55.0, 12.0)) * decay(t, 14.0);
            let fwoosh = lp.low(n.next(), sweep(t, 5000.0, 900.0, 4.0)) * swell(t, 0.01, 4.5);
            thump * 0.5 + fwoosh * 1.5
        })
    }

    /// Crack, roar, rumble and a crackling tail.
    pub fn explosion() -> Vec<f32> {
        let (mut n, mut body, mut sub_noise, mut c, mut osc) =
            (Noise::new(161), Svf::default(), Svf::default(), Noise::new(167), Osc::default());
        render(2.8, |t| {
            let x = n.next();
            let crack = x * decay(t, 45.0);
            let roar = body.low(x, sweep(t, 1800.0, 160.0, 3.0)) * swell(t, 0.008, 2.2);
            let rumble = sub_noise.low(x, 90.0) * swell(t, 0.02, 1.4) * 3.0;
            let sub = osc.run(sweep(t, 90.0, 45.0, 2.0)) * swell(t, 0.005, 3.0);
            let pop = if t > 0.15 && c.unit() > 0.9993 { c.next() * 3.0 * decay(t, 1.3) } else { 0.0 };
            crack * 1.5 + roar * 4.0 + rumble * 0.6 + sub * 0.4 + pop
        })
    }

    /// Masonry giving way: a rumble that swells, with chunks clacking down.
    pub fn crumble() -> Vec<f32> {
        let (mut n, mut lp, mut bp, mut c) = (Noise::new(171), Svf::default(), Svf::default(), Noise::new(173));
        let (mut clack_at, mut clack_f) = (-1.0f32, 1000.0f32);
        render(3.0, |t| {
            let x = n.next();
            let rumble = lp.low(x, 350.0) * swell(t, 0.4, 1.2) * 6.0;
            if t < 2.2 && c.unit() > 0.9994 {
                clack_at = t;
                clack_f = 700.0 + c.unit() * 1800.0;
            }
            let clack = if clack_at >= 0.0 { bp.band(x, clack_f, 4.0) * decay(t - clack_at, 35.0) } else { 0.0 };
            rumble + clack * 0.25
        })
    }

    // ---------- cars ----------

    /// Bent metal: clashing inharmonic partials over a burst of grit.
    pub fn car_crunch() -> Vec<f32> {
        metal(181, 0.7, 1.0)
    }

    /// A car coming apart: a big metal crash, a boom and a shower of glass.
    pub fn wreck() -> Vec<f32> {
        let mut out = metal(191, 1.5, 0.6);
        let (mut osc, mut glass_rng) = (Osc::default(), Noise::new(197));
        let mut glass: Vec<(f32, f32, Osc)> = (0..14)
            .map(|_| (glass_rng.unit() * 0.5, 3000.0 + glass_rng.unit() * 4500.0, Osc::default()))
            .collect();
        for (i, s) in out.iter_mut().enumerate() {
            let t = i as f32 / SR;
            *s += osc.run(sweep(t, 130.0, 60.0, 5.0)) * decay(t, 5.0) * 0.2;
            for (at, f, o) in glass.iter_mut() {
                if t >= *at {
                    *s += o.run(*f) * decay(t - *at, 40.0) * 0.12;
                }
            }
        }
        normalise(&mut out);
        out
    }

    fn metal(seed: u32, secs: f32, ring: f32) -> Vec<f32> {
        let (mut n, mut bp) = (Noise::new(seed), Svf::default());
        let partials = [310.0, 487.0, 792.0, 1131.0, 1663.0, 2390.0];
        let mut oscs: Vec<Osc> = partials.iter().map(|_| Osc::default()).collect();
        render(secs, |t| {
            let clang: f32 = partials
                .iter()
                .zip(oscs.iter_mut())
                .enumerate()
                .map(|(i, (f, o))| o.run(*f * (1.0 + 0.01 * (t * 7.0 + i as f32).sin())) * decay(t, (6.0 + 3.0 * i as f32) / ring))
                .sum();
            let grit = bp.band(n.next(), 2200.0, 0.9) * decay(t, 14.0);
            clang * 0.35 + grit * 1.4
        })
    }

    // ---------- guns and the lightsaber ----------

    /// A sharp crack with a little body under it.
    pub fn pistol() -> Vec<f32> {
        let (mut n, mut lp, mut osc) = (Noise::new(211), Svf::default(), Osc::default());
        render(0.4, |t| {
            let x = n.next();
            let crack = x * decay(t, 70.0);
            let body = lp.low(x, sweep(t, 3000.0, 600.0, 20.0)) * decay(t, 14.0);
            let thump = osc.run(sweep(t, 160.0, 60.0, 25.0)) * decay(t, 30.0);
            crack * 1.2 + body * 2.5 + thump * 0.5
        })
    }

    /// A big, wide boom.
    pub fn shotgun() -> Vec<f32> {
        let (mut n, mut lp, mut osc) = (Noise::new(223), Svf::default(), Osc::default());
        render(0.75, |t| {
            let x = n.next();
            let crack = x * decay(t, 40.0);
            let body = lp.low(x, sweep(t, 2500.0, 300.0, 9.0)) * swell(t, 0.003, 7.0);
            let thump = osc.run(sweep(t, 110.0, 45.0, 12.0)) * decay(t, 12.0);
            crack * 1.2 + body * 3.5 + thump * 0.7
        })
    }

    /// One short, dry round; the machine gun plays it over and over.
    pub fn machine_gun() -> Vec<f32> {
        let (mut n, mut bp, mut osc) = (Noise::new(227), Svf::default(), Osc::default());
        render(0.16, |t| {
            let x = n.next();
            let crack = x * decay(t, 90.0);
            let body = bp.band(x, 1400.0, 1.2) * decay(t, 35.0);
            let thump = osc.run(sweep(t, 140.0, 70.0, 40.0)) * decay(t, 40.0);
            crack + body * 2.0 + thump * 0.5
        })
    }

    /// A supersonic crack, then the report echoing off the buildings.
    pub fn sniper() -> Vec<f32> {
        let (mut n, mut lp, mut echo, mut osc) = (Noise::new(229), Svf::default(), Svf::default(), Osc::default());
        render(1.8, |t| {
            let x = n.next();
            let crack = x * decay(t, 120.0) * 1.5;
            let body = lp.low(x, sweep(t, 2200.0, 250.0, 6.0)) * swell(t, 0.002, 5.0) * 3.0;
            let thump = osc.run(sweep(t, 90.0, 40.0, 8.0)) * decay(t, 9.0) * 0.6;
            let late = |at: f32, k: f32| if t > at { k * decay(t - at, 6.0) } else { 0.0 };
            let tail = echo.low(x, 700.0) * (late(0.22, 1.6) + late(0.5, 0.9));
            crack + body + thump + tail
        })
    }

    /// Metal on stone: a grenade bouncing, a rocket batted away.
    pub fn clink() -> Vec<f32> {
        let mut oscs = [Osc::default(), Osc::default(), Osc::default()];
        let partials = [2400.0, 3720.0, 5310.0];
        let (mut n, mut bp) = (Noise::new(233), Svf::default());
        render(0.25, |t| {
            let ring: f32 = partials.iter().zip(oscs.iter_mut()).enumerate().map(|(i, (f, o))| o.run(*f) * decay(t, 25.0 + 10.0 * i as f32)).sum();
            ring * 0.4 + bp.band(n.next(), 3000.0, 1.0) * decay(t, 120.0)
        })
    }

    /// A low electric hum with a slow beat in it.
    pub fn saber_hum() -> Vec<f32> {
        let (mut a, mut b, mut c, mut n, mut lp) = (Osc::default(), Osc::default(), Osc::default(), Noise::new(239), Svf::default());
        render_loop(2.0, 0.5, |_| {
            let hum = a.run(90.0) + b.run(91.0) * 0.8 + c.run(180.0) * 0.4;
            hum * 0.5 + lp.low(n.next(), 400.0) * 0.4
        })
    }

    /// The hum swooping past: up in pitch, then down, with a rush of air.
    pub fn saber_swing() -> Vec<f32> {
        let (mut a, mut b, mut n, mut bp) = (Osc::default(), Osc::default(), Noise::new(241), Svf::default());
        render(0.45, |t| {
            let bend = (t * std::f32::consts::PI / 0.45).sin();
            let f = 90.0 + 70.0 * bend;
            let hum = a.run(f) + b.run(f * 2.01) * 0.5;
            let air = bp.band(n.next(), 900.0 + 2000.0 * bend, 2.0);
            (hum * 0.6 + air * 1.2) * swell(t, 0.12, 5.0)
        })
    }

    /// Sizzle and spit: the blade going through something.
    pub fn saber_hit() -> Vec<f32> {
        let (mut n, mut bp, mut c, mut osc) = (Noise::new(251), Svf::default(), Noise::new(257), Osc::default());
        render(0.6, |t| {
            let x = n.next();
            let sizzle = bp.band(x, 4200.0, 1.5) * decay(t, 6.0);
            let spit = if c.unit() > 0.995 { c.next() * 2.0 * decay(t, 4.0) } else { 0.0 };
            let zap = osc.run(sweep(t, 400.0, 110.0, 10.0)) * decay(t, 8.0);
            sizzle * 2.0 + spit + zap * 0.6
        })
    }

    #[cfg(test)]
    mod tests {
        use super::super::Sfx;

        #[test]
        fn every_effect_is_audible_and_in_range() {
            for sfx in Sfx::ALL {
                let s = sfx.render();
                assert!(!s.is_empty(), "{sfx:?} is empty");
                assert!(s.iter().all(|x| x.is_finite()), "{sfx:?} has NaN/inf");
                let peak = s.iter().fold(0.0f32, |m, x| m.max(x.abs()));
                assert!(peak > 0.5 && peak <= 1.0, "{sfx:?} peak {peak}");
                let rms = (s.iter().map(|x| x * x).sum::<f32>() / s.len() as f32).sqrt();
                assert!(rms > 0.01, "{sfx:?} is near silent (rms {rms})");
            }
        }

        #[test]
        fn loops_join_up() {
            for sfx in [Sfx::Wind, Sfx::RocketHiss, Sfx::Reel, Sfx::SaberHum] {
                let s = sfx.render();
                let jump = (s[0] - s[s.len() - 1]).abs();
                assert!(jump < 0.1, "{sfx:?} clicks at the loop point ({jump})");
            }
        }

        #[test]
        fn effects_are_in_order() {
            for (i, sfx) in Sfx::ALL.iter().enumerate() {
                assert_eq!(*sfx as usize, i, "Sfx::ALL out of order at {sfx:?}");
            }
        }

        /// GRAPPLE_SOUND_DUMP=<dir> cargo test dump_wavs -- --ignored
        /// writes every effect as a WAV file, to listen to them outside the game.
        #[test]
        #[ignore]
        fn dump_wavs() {
            let dir = std::env::var("GRAPPLE_SOUND_DUMP").expect("set GRAPPLE_SOUND_DUMP to a folder");
            for sfx in Sfx::ALL {
                let s = sfx.render();
                let mut bytes = Vec::new();
                let data = (s.len() * 2) as u32;
                bytes.extend_from_slice(b"RIFF");
                bytes.extend_from_slice(&(36 + data).to_le_bytes());
                bytes.extend_from_slice(b"WAVEfmt ");
                bytes.extend_from_slice(&16u32.to_le_bytes());
                bytes.extend_from_slice(&1u16.to_le_bytes()); // PCM
                bytes.extend_from_slice(&1u16.to_le_bytes()); // mono
                bytes.extend_from_slice(&super::RATE.to_le_bytes());
                bytes.extend_from_slice(&(super::RATE * 2).to_le_bytes());
                bytes.extend_from_slice(&2u16.to_le_bytes());
                bytes.extend_from_slice(&16u16.to_le_bytes());
                bytes.extend_from_slice(b"data");
                bytes.extend_from_slice(&data.to_le_bytes());
                for x in s {
                    bytes.extend_from_slice(&((x.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
                }
                std::fs::write(format!("{dir}/{sfx:?}.wav"), bytes).unwrap();
            }
        }
    }
}
