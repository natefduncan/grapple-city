//! Getting hurt. Hit a building, car or person too fast and a limb comes off; hit
//! something much too fast and you die, and come apart. You respawn after a few seconds,
//! or straight away with R, with all your limbs back.
//!
//! Only the part of your velocity going into the thing you hit counts, so grazing a wall
//! or wall running is safe. Landings are judged more leniently than side-on crashes, and
//! people are softer than buildings.
//!
//! Missing limbs matter: with one leg you run and jump less, with none you can only
//! drag yourself along; with no arms you can't use the grappling hook.

use bevy::prelude::*;
use rand::Rng;

use crate::{
    debris::{self, DebrisAssets, Mayhem, MeshParts},
    is_under, limb_debris, AvatarParts, CamRig, Grapple, Player, PlayerBody, PLAYER_RADIUS,
};

/// Side-on impact speeds (m/s) that cost a limb, or kill.
pub const LIMB_SPEED: f32 = 30.0;
pub const DEATH_SPEED: f32 = 48.0;
/// Landings and people need this much more speed to do the same damage.
const LANDING_TOLERANCE: f32 = 1.4;
const PERSON_TOLERANCE: f32 = 1.7;
const RESPAWN_DELAY: f32 = 4.0;
/// No injuries for this long after respawning.
const SPAWN_SHIELD: f32 = 1.5;
/// At most one limb lost per crash.
const LIMB_COOLDOWN: f32 = 0.4;

pub const LEFT_LEG: u8 = 0;
pub const RIGHT_LEG: u8 = 1;
pub const LEFT_ARM: u8 = 2;
pub const RIGHT_ARM: u8 = 3;
const LIMB_NAMES: [&str; 4] = ["left leg", "right leg", "left arm", "right arm"];

pub struct InjuryPlugin;

impl Plugin for InjuryPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Impacts>()
            .add_systems(Update, respawn.before(crate::grapple_input))
            .add_systems(
                Update,
                apply_injuries
                    .after(crate::simulate)
                    .after(crate::pedestrians::collide)
                    .before(crate::update_camera),
            );
    }
}

/// A runner's arm or leg (see the *_LEG / *_ARM constants), on both local and remote avatars.
#[derive(Component, Clone, Copy)]
pub struct Limb(pub u8);

#[derive(Clone, Copy, PartialEq)]
pub enum Surface {
    Wall,
    Landing,
    Person,
}

/// The worst impact this frame, as an equivalent side-on speed.
#[derive(Resource, Default)]
pub struct Impacts {
    worst: f32,
    landing: bool,
}

impl Impacts {
    /// This frame's worst impact so far (equivalent side-on m/s), and whether it was a landing.
    pub fn worst(&self) -> (f32, bool) {
        (self.worst, self.landing)
    }

    /// `speed` is how fast we were moving into the thing we hit.
    pub fn record(&mut self, speed: f32, surface: Surface) {
        let tolerance = match surface {
            Surface::Wall => 1.0,
            Surface::Landing => LANDING_TOLERANCE,
            Surface::Person => PERSON_TOLERANCE,
        };
        let equivalent = speed / tolerance;
        if equivalent > self.worst {
            self.worst = equivalent;
            self.landing = surface == Surface::Landing;
        }
    }
}

#[derive(Component, Default)]
pub struct Injuries {
    /// Bit i set = limb i is gone.
    pub lost: u8,
    /// Seconds since death, if dead.
    pub dead: Option<f32>,
    shield: f32,
    cooldown: f32,
    /// The torso piece the camera follows while dead.
    corpse: Option<Entity>,
}

impl Injuries {
    pub fn has(&self, limb: u8) -> bool {
        self.lost & (1 << limb) == 0
    }

    pub fn legs(&self) -> u32 {
        self.has(LEFT_LEG) as u32 + self.has(RIGHT_LEG) as u32
    }

    /// Ignore crash injuries for at least `secs` seconds.
    pub fn shield(&mut self, secs: f32) {
        self.shield = self.shield.max(secs);
    }

    pub fn arms(&self) -> u32 {
        self.has(LEFT_ARM) as u32 + self.has(RIGHT_ARM) as u32
    }

    pub fn is_dead(&self) -> bool {
        self.dead.is_some()
    }

    /// Multiplier on running speed.
    pub fn run_factor(&self) -> f32 {
        match self.legs() {
            2 => 1.0,
            1 => 0.6,
            _ => 0.3,
        }
    }

    /// Multiplier on jump speed (0 = can't jump).
    pub fn jump_factor(&self) -> f32 {
        match self.legs() {
            2 => 1.0,
            1 => 0.75,
            _ => 0.0,
        }
    }

    /// Short description for the HUD.
    pub fn describe(&self) -> Option<String> {
        if let Some(t) = self.dead {
            return Some(format!("DEAD - respawning in {:.0}s (R now)", (RESPAWN_DELAY - t).max(0.0).ceil()));
        }
        let missing: Vec<&str> = (0..4).filter(|&l| !self.has(l)).map(|l| LIMB_NAMES[l as usize]).collect();
        (!missing.is_empty()).then(|| format!("missing: {}", missing.join(", ")))
    }

    /// Packed for the network: lost-limb bits, plus bit 4 when dead.
    pub fn to_bits(&self) -> u8 {
        (self.lost & 0b1111) | ((self.is_dead() as u8) << 4)
    }
}

pub(crate) fn apply_injuries(
    mut commands: Commands,
    time: Res<Time>,
    mut impacts: ResMut<Impacts>,
    mut mayhem: ResMut<Mayhem>,
    mut grapple: ResMut<Grapple>,
    assets: Res<DebrisAssets>,
    player: Single<(&mut Injuries, &Player, &Transform)>,
    body: Single<Entity, With<PlayerBody>>,
    limbs: Query<(Entity, &Limb)>,
    parents: Query<&ChildOf>,
    globals: Query<&GlobalTransform>,
    avatar: Res<AvatarParts>,
    mut visibility: Query<&mut Visibility>,
    parts: MeshParts,
    children: Query<&Children>,
    mut barks: MessageWriter<crate::voices::Bark>,
) {
    let (mut inj, p, tf) = player.into_inner();
    let dt = time.delta_secs();
    inj.shield = (inj.shield - dt).max(0.0);
    inj.cooldown = (inj.cooldown - dt).max(0.0);
    let hit = std::mem::take(&mut *impacts);
    if inj.is_dead() || inj.shield > 0.0 || hit.worst < LIMB_SPEED {
        return;
    }
    let mut rng = rand::rng();
    let body = *body;

    let attached: Vec<(Entity, u8)> = limbs
        .iter()
        .filter(|(e, l)| is_under(*e, body, &parents) && inj.has(l.0))
        .map(|(e, l)| (e, l.0))
        .collect();

    if hit.worst >= DEATH_SPEED || attached.is_empty() {
        // Come apart.
        let mut pieces = debris::shatter(&mut commands, &parts, &children, body, p.vel * 0.6, 9.0, 0.25, &mut rng);
        if pieces.is_empty() {
            // Pip is one skinned mesh, so he comes apart into stand-in pieces instead.
            if let Ok(at) = globals.get(body) {
                let left = attached.iter().map(|&(_, l)| l);
                pieces = crate::pip_pieces(&mut commands, &avatar, at, left, p.vel * 0.6, 9.0, &mut rng);
            }
        }
        debris::burst(&mut commands, &assets, None, tf.translation, p.vel * 0.4, 24, 10.0, &mut rng);
        if let Ok(mut v) = visibility.get_mut(body) {
            *v = Visibility::Hidden;
        }
        inj.corpse = pieces.first().copied();
        inj.dead = Some(0.0);
        *grapple = Grapple::Idle;
        mayhem.deaths += 1;
        barks.write(crate::voices::Bark::PlayerDied { at: tf.translation });
        info!("player died: impact {:.0} m/s", hit.worst);
        return;
    }

    if inj.cooldown > 0.0 {
        return;
    }
    // Landings take legs first; anything else, any limb.
    let legs: Vec<_> = attached.iter().filter(|(_, l)| *l <= RIGHT_LEG).copied().collect();
    let pool = if hit.landing && !legs.is_empty() { &legs } else { &attached };
    let (entity, limb) = pool[rng.random_range(0..pool.len())];
    let fling = p.vel * 0.8 + Vec3::Y * 4.0;
    if debris::break_off(&mut commands, &parts, entity, fling, 7.0, 0.2, &mut rng).is_none() {
        if let Ok(at) = globals.get(entity) {
            limb_debris(&mut commands, &avatar, limb, at, fling, &mut rng);
        }
    }
    if let Ok(mut v) = visibility.get_mut(entity) {
        *v = Visibility::Hidden;
    }
    debris::burst(&mut commands, &assets, None, tf.translation, p.vel * 0.5, 8, 6.0, &mut rng);
    inj.lost |= 1 << limb;
    inj.cooldown = LIMB_COOLDOWN;
    if inj.arms() == 0 {
        *grapple = Grapple::Idle;
    }
    info!("player lost {}: impact {:.0} m/s", LIMB_NAMES[limb as usize], hit.worst);
    barks.write(crate::voices::Bark::LimbLost {
        limb: LIMB_NAMES[limb as usize],
        left: inj.arms() + inj.legs(),
        speed: hit.worst,
        landing: hit.landing,
        at: tf.translation,
    });
}

/// While dead, follow the body around; respawn after a delay or on R.
fn respawn(
    time: Res<Time>,
    keys: Res<ButtonInput<KeyCode>>,
    pad: Res<crate::pad::Pad>,
    mut grapple: ResMut<Grapple>,
    mut grapple2: ResMut<crate::web2::Grapple2>,
    mut rig: ResMut<CamRig>,
    player: Single<(&mut Injuries, &mut Player, &mut Transform)>,
    body: Single<Entity, With<PlayerBody>>,
    pieces: Query<&Transform, (With<debris::Debris>, Without<Player>)>,
    limbs: Query<Entity, With<Limb>>,
    parents: Query<&ChildOf>,
    mut visibility: Query<&mut Visibility>,
) {
    let (mut inj, mut p, mut tf) = player.into_inner();
    if let Some(t) = inj.dead.as_mut() {
        *t += time.delta_secs();
        p.vel = Vec3::ZERO;
        if let Some(corpse) = inj.corpse.and_then(|c| pieces.get(c).ok()) {
            tf.translation = corpse.translation;
        }
    }
    let due = inj.dead.is_some_and(|t| t > RESPAWN_DELAY);
    if !(keys.just_pressed(KeyCode::KeyR) || pad.respawn || due) {
        return;
    }
    tf.translation = crate::random_spawn() + Vec3::Y * PLAYER_RADIUS;
    p.vel = Vec3::ZERO;
    *grapple = Grapple::Idle;
    grapple2.0 = Grapple::Idle;
    *rig = CamRig::default();
    *inj = Injuries {
        shield: SPAWN_SHIELD,
        ..default()
    };
    let body = *body;
    if let Ok(mut v) = visibility.get_mut(body) {
        *v = Visibility::Inherited;
    }
    for limb in &limbs {
        if is_under(limb, body, &parents) {
            if let Ok(mut v) = visibility.get_mut(limb) {
                *v = Visibility::Inherited;
            }
        }
    }
}
