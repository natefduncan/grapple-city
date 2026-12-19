//! The web zip, Pip's second web ability: L2 on a controller, V or the mouse's back
//! (thumb) button on a keyboard and mouse.
//!
//! It shoots a strand at the crosshair and pulls Pip along it in a straight line, fast,
//! stopping just short of where it stuck, then flings Pip up and onward. Good for getting
//! up onto a roof, crossing a street in one go, or getting out of a bad swing. It needs
//! an arm, recharges for a second afterwards, and works alongside the grappling hook:
//! hook a pedestrian (or a car), then zip off and drag them along behind you. A rope tied
//! to a building pays out instead, so it doesn't hold you back. Jump to let go early.
//!
//! Pip is shielded from crash injuries while zipping (it's a deliberate move). The
//! strand is drawn beside the grappling rope (see `update_visuals` in main.rs).

use bevy::prelude::*;

use crate::{injury::Injuries, pad::Pad, Aim, Grapple, MouseLook, Player};

/// Top speed along the strand, m/s.
const ZIP_SPEED: f32 = 50.0;
/// How fast it gets up to speed, m/s².
const ZIP_ACCEL: f32 = 180.0;
/// Starting speed, so it snaps into motion.
const ZIP_START: f32 = 18.0;
/// Stop this far short of where the strand stuck.
const ZIP_STOP: f32 = 2.5;
/// Don't bother zipping to anything closer than this.
const ZIP_MIN: f32 = 4.0;
/// Give up after this long, in case something is in the way.
const ZIP_MAX_TIME: f32 = 2.5;
/// At the end: the share of the zip's speed kept, and the upward kick.
const EXIT_KEEP: f32 = 0.5;
const EXIT_UP: f32 = 9.0;
/// Seconds before the next zip.
pub const ZIP_COOLDOWN: f32 = 1.0;

#[derive(Resource, Default)]
pub struct WebZip {
    /// Where the strand stuck, while zipping.
    pub target: Option<Vec3>,
    /// Where Pip stops: a little short of the target.
    end: Vec3,
    speed: f32,
    time: f32,
    last_dist: f32,
    pub cooldown: f32,
}

impl WebZip {
    pub fn active(&self) -> bool {
        self.target.is_some()
    }

    /// Starts a zip from `from` to `target`, if it's far enough away to be worth it.
    fn start(&mut self, from: Vec3, target: Vec3) -> bool {
        let span = target - from;
        let dist = span.length();
        if dist < ZIP_MIN {
            return false;
        }
        self.target = Some(target);
        self.end = target - span / dist * ZIP_STOP;
        self.speed = ZIP_START;
        self.time = 0.0;
        self.last_dist = f32::MAX;
        true
    }

    /// Lets go, flinging Pip along the direction of travel.
    fn finish(&mut self, vel: &mut Vec3) {
        if self.target.take().is_some() {
            let dir = vel.normalize_or_zero();
            *vel = dir * self.speed * EXIT_KEEP + Vec3::Y * EXIT_UP;
            self.cooldown = ZIP_COOLDOWN;
        }
    }
}

pub struct ZipPlugin;

impl Plugin for ZipPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<WebZip>().add_systems(
            Update,
            (debug_zip, zip_input, drive_zip)
                .chain()
                .after(crate::grapple_input)
                .before(crate::simulate),
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn zip_input(
    mut commands: Commands,
    time: Res<Time>,
    keys: Res<ButtonInput<KeyCode>>,
    mouse: Res<ButtonInput<MouseButton>>,
    pad: Res<Pad>,
    look: Res<MouseLook>,
    aim: Res<Aim>,
    mut zip: ResMut<WebZip>,
    player: Single<(&mut Player, &Transform, &Injuries)>,
) {
    let (mut p, tf, inj) = player.into_inner();
    zip.cooldown = (zip.cooldown - time.delta_secs()).max(0.0);
    if inj.is_dead() {
        zip.target = None;
        return;
    }
    if zip.active() {
        let jump = (look.captured && keys.just_pressed(KeyCode::Space)) || pad.jump;
        if jump {
            crate::sound::play(&mut commands, crate::sound::Sfx::RopeRelease, None, 0.35);
            zip.finish(&mut p.vel);
        }
        return;
    }
    let mouse_ok = look.captured;
    let pressed = pad.zip
        || (mouse_ok
            && (keys.just_pressed(KeyCode::KeyV)
                || mouse.just_pressed(MouseButton::Back)
                || mouse.just_pressed(MouseButton::Forward)));
    if !pressed || zip.cooldown > 0.0 || inj.arms() == 0 {
        return;
    }
    if let Some(target) = aim.0 {
        if zip.start(tf.translation, target) {
            crate::sound::play(&mut commands, crate::sound::Sfx::GrappleFire, None, 0.5);
            p.grounded = false;
        }
    }
}

/// Pulls Pip along the strand (simulate then moves Pip and handles collisions).
fn drive_zip(
    mut commands: Commands,
    time: Res<Time>,
    mut zip: ResMut<WebZip>,
    mut grapple: ResMut<Grapple>,
    player: Single<(&mut Player, &Transform, &mut Injuries)>,
) {
    if !zip.active() {
        return;
    }
    let (mut p, tf, mut inj) = player.into_inner();
    let dt = time.delta_secs().min(0.1);
    zip.time += dt;
    let to = zip.end - tf.translation;
    let dist = to.length();
    // Stuck behind something: it didn't get any closer last frame.
    let stalled = zip.time > 0.15 && dist > zip.last_dist - zip.speed * dt * 0.2;
    if dist <= zip.speed * dt * 1.5 || zip.time > ZIP_MAX_TIME || stalled {
        crate::sound::play(&mut commands, crate::sound::Sfx::RopeRelease, None, 0.35);
        zip.finish(&mut p.vel);
        return;
    }
    zip.last_dist = dist;
    zip.speed = (zip.speed + ZIP_ACCEL * dt).min(ZIP_SPEED);
    // Ease in to the stop so the last frame doesn't overshoot.
    let speed = zip.speed.min(dist / dt);
    // Gravity (added by simulate this frame) is cancelled out by setting the velocity
    // outright every frame.
    p.vel = to / dist * speed;
    // A rope to a building lets out as you zip away from it; a rope to a person or a
    // car stays taut, so they get dragged along (simulate shares out the pull).
    if let Grapple::Attached { anchor, ref mut length, body: None } = *grapple {
        *length = length.max(anchor.distance(tf.translation + p.vel * dt) + 0.1);
    }
    p.grounded = false;
    inj.shield(0.3);
}

/// With GRAPPLE_AUTOPILOT=<dir> GRAPPLE_AUTOPILOT_TEST=zip: zip up to a building's wall,
/// logging the trip, and save <dir>/shot_zip.png on the way.
fn debug_zip(
    mut commands: Commands,
    time: Res<Time>,
    city: Res<crate::city::City>,
    mut rig: ResMut<crate::CamRig>,
    mut zip: ResMut<WebZip>,
    mut grapple: ResMut<Grapple>,
    peds: Query<(Entity, &Transform), With<crate::pedestrians::Pedestrian>>,
    mut hooked: Local<Option<(Entity, Vec3)>>,
    player: Single<(&Player, &Transform, &Injuries)>,
    mut stage: Local<u32>,
    mut started: Local<f32>,
    mut exit: MessageWriter<AppExit>,
) {
    let Ok(dir) = std::env::var("GRAPPLE_AUTOPILOT") else {
        return;
    };
    let test = std::env::var("GRAPPLE_AUTOPILOT_TEST").unwrap_or_default();
    let drag = test == "zipdrag";
    if test != "zip" && !drag {
        return;
    }
    let (p, tf, inj) = *player;
    let t = time.elapsed_secs();
    match *stage {
        0 if t > 1.0 && drag && hooked.is_none() => {
            // Hook the nearest pedestrian first.
            let near = peds
                .iter()
                .map(|(e, ptf)| (e, ptf.translation))
                .filter(|(_, at)| at.distance(tf.translation) < 30.0)
                .min_by(|a, b| a.1.distance(tf.translation).total_cmp(&b.1.distance(tf.translation)));
            let Some((entity, at)) = near else {
                info!("zipdrag test: nobody near");
                *stage = 9;
                return;
            };
            info!("zipdrag test: hooking pedestrian at {at:.1}");
            *grapple = Grapple::Flying {
                pos: tf.translation + Vec3::Y * 0.8,
                target: at,
                body: Some(crate::tow::Hooked::new(crate::tow::Body { entity, kind: crate::tow::Kind::Person, local: Vec3::ZERO })),
            };
            *hooked = Some((entity, at));
        }
        0 if t > 1.5 && (!drag || (hooked.is_some() && matches!(*grapple, Grapple::Attached { .. }))) => {
            // Find a wall up and away, in whichever direction has one.
            let from = tf.translation + Vec3::Y;
            let hit = (0..16).find_map(|i| {
                let yaw = i as f32 / 16.0 * std::f32::consts::TAU;
                let d = Vec3::new(-yaw.sin(), 0.6, -yaw.cos()).normalize();
                crate::city::raycast(&city, from, d, 80.0).filter(|&t| t > 20.0).map(|t| (yaw, from + d * t))
            });
            let Some((yaw, target)) = hit else {
                info!("zip test: no wall in reach");
                *stage = 9;
                return;
            };
            rig.yaw = yaw;
            rig.pitch = -0.2;
            info!("zip test: zipping from {:.1} to {:.1} ({:.0} m)", tf.translation, target, target.distance(from));
            zip.start(tf.translation, target);
            *started = t;
            *stage = 1;
        }
        1 => {
            if t - *started > 0.3 {
                commands
                    .spawn(bevy::render::view::screenshot::Screenshot::primary_window())
                    .observe(bevy::render::view::screenshot::save_to_disk(format!("{dir}/shot_{test}.png")));
                *stage = 2;
            }
        }
        2 if !zip.active() => {
            info!(
                "zip test: arrived at {:.1} after {:.2} s, leaving at {:.1} m/s, cooldown {:.1}, limbs lost {:04b}",
                tf.translation,
                t - *started,
                p.vel,
                zip.cooldown,
                inj.lost
            );
            if let Some((e, was)) = *hooked {
                let at = peds.get(e).map(|(_, ptf)| ptf.translation);
                info!(
                    "zipdrag test: pedestrian moved from {was:.1} to {at:.1?}, rope {}",
                    if matches!(*grapple, Grapple::Attached { body: Some(_), .. }) { "still on them" } else { "off" }
                );
            }
            *stage = 3;
        }
        3 if t - *started > 4.0 => {
            info!("zip test: landed={} at {:.1}, limbs lost {:04b}", p.grounded, tf.translation, inj.lost);
            exit.write(AppExit::Success);
            *stage = 4;
        }
        9 => {
            exit.write(AppExit::Success);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stops_short_and_flings_onward() {
        let mut zip = WebZip::default();
        assert!(!zip.start(Vec3::ZERO, Vec3::new(0.0, 0.0, 3.0)), "too close to bother");
        assert!(zip.start(Vec3::ZERO, Vec3::new(0.0, 0.0, 20.0)));
        assert!((zip.end.z - (20.0 - ZIP_STOP)).abs() < 1e-4);
        zip.speed = ZIP_SPEED;
        let mut vel = Vec3::new(0.0, 0.0, ZIP_SPEED);
        zip.finish(&mut vel);
        assert!(!zip.active());
        assert_eq!(zip.cooldown, ZIP_COOLDOWN);
        assert!((vel - Vec3::new(0.0, EXIT_UP, ZIP_SPEED * EXIT_KEEP)).length() < 1e-4);
    }
}
