//! Air tricks: three goofy animations made in Blender (art/pip.blend) and shipped in
//! assets/pip.glb. You can only pull one off in mid-air with no rope out and no wall
//! under your feet (nor a glider or parachute over your head), and only one at a time.
//!
//!   Q / D-pad up     Lily Pad Flip    tucked front flip that ends in a ta-da
//!   E / D-pad L, R   Starfish Roll    splayed-out barrel roll, flutter-kicking
//!   C / D-pad down   Tadpole Twister  double pirouette, flapping like a bird
//!
//! Land mid-trick and Pip rushes through the rest of it. The clips share anim.rs's
//! animation graph; a trick fades in over whatever Pip was doing, and anim.rs fades back
//! to the movement clips when it ends.

use std::time::Duration;

use bevy::prelude::*;

use crate::{
    anim::{PipAnimator, PipClips},
    injury::Injuries,
    is_under,
    pad::Pad,
    Grapple, Player, PlayerBody,
};

/// (glTF animation name, what the HUD shouts, keyboard key)
pub const TRICKS: [(&str, &str, KeyCode); 3] = [
    ("LilyPadFlip", "LILY PAD FLIP!", KeyCode::KeyQ),
    ("StarfishRoll", "STARFISH ROLL!", KeyCode::KeyE),
    ("TadpoleTwister", "TADPOLE TWISTER!", KeyCode::KeyC),
];
/// How much faster the rest of a trick plays if you land in the middle of it.
const LANDING_RUSH: f32 = 3.0;
/// How long the trick's name stays on screen.
const BANNER_TIME: f32 = 1.4;
/// Fade from whatever Pip was doing into the trick.
const INTO_TRICK: Duration = Duration::from_millis(100);

pub struct TricksPlugin;

impl Plugin for TricksPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<TrickState>()
            .add_systems(Update, do_tricks.after(crate::anim::attach).before(crate::anim::drive))
            .add_systems(Update, debug_tricks.before(do_tricks).after(crate::simulate));
    }
}

#[derive(Resource, Default)]
pub struct TrickState {
    /// Whether the local Pip is mid-trick.
    active: bool,
    /// The latest trick's name and how long it has left on screen.
    pub banner: Option<(&'static str, f32)>,
    pub count: u32,
    /// A trick asked for by the autopilot test, as if its button were pressed.
    request: Option<usize>,
}

fn do_tricks(
    time: Res<Time>,
    keys: Res<ButtonInput<KeyCode>>,
    pad: Res<Pad>,
    grapple: Res<Grapple>,
    gear: Res<crate::glide::Gear>,
    clips: Res<PipClips>,
    mut state: ResMut<TrickState>,
    player: Single<(&Player, &Injuries)>,
    body: Single<Entity, With<PlayerBody>>,
    parents: Query<&ChildOf>,
    mut animators: Query<(&mut PipAnimator, &mut AnimationPlayer, &mut AnimationTransitions)>,
) {
    if let Some((_, t)) = state.banner.as_mut() {
        *t -= time.delta_secs();
        if *t <= 0.0 {
            state.banner = None;
        }
    }
    let requested = state.request.take();
    let (p, inj) = *player;
    let Some((mut animator, mut anim, mut transitions)) =
        animators.iter_mut().find(|(a, ..)| is_under(a.avatar, *body, &parents))
    else {
        return;
    };

    // A trick in progress: finish it, or hurry it along if we've landed.
    state.active = false;
    if let Some(node) = animator.trick
        && let Some(a) = anim.animation_mut(node)
        && !a.is_finished()
    {
        if p.grounded {
            a.set_speed(LANDING_RUSH);
        }
        state.active = true;
        return;
    }

    let wanted = (0..TRICKS.len()).find(|&i| keys.just_pressed(TRICKS[i].2) || pad.trick[i] || requested == Some(i));
    let Some(i) = wanted else {
        return;
    };
    let Some(node) = clips.node(TRICKS[i].0) else {
        return;
    };
    let in_the_air = !p.grounded && p.wall.running_on().is_none();
    let not_webbing = matches!(*grapple, Grapple::Idle) && !gear.is_out();
    if !in_the_air || !not_webbing || inj.is_dead() {
        return;
    }
    transitions.play(&mut anim, node, INTO_TRICK);
    animator.trick = Some(node);
    state.active = true;
    state.banner = Some((TRICKS[i].1, BANNER_TIME));
    state.count += 1;
    info!("trick: {}", TRICKS[i].0);
}

/// With GRAPPLE_AUTOPILOT=<dir> GRAPPLE_AUTOPILOT_TEST=tricks: launch into the air and do
/// each trick, saving <dir>/shot_trick<N>.png mid-trick; then lose an arm and flip again
/// (shot_trick_noarm.png) to check the missing arm stays gone.
fn debug_tricks(
    mut commands: Commands,
    time: Res<Time>,
    mut state: ResMut<TrickState>,
    mut rig: ResMut<crate::CamRig>,
    player: Single<(&mut Player, &mut Transform, &mut Injuries)>,
    limbs: Query<(&crate::injury::Limb, &mut Visibility)>,
    mut stage: Local<u32>,
    mut exit: MessageWriter<AppExit>,
) {
    let Ok(dir) = std::env::var("GRAPPLE_AUTOPILOT") else {
        return;
    };
    if std::env::var("GRAPPLE_AUTOPILOT_TEST").as_deref() != Ok("tricks") {
        return;
    }
    let (mut p, mut tf, mut inj) = player.into_inner();
    let t = time.elapsed_secs();
    let mut shot = |name: &str| {
        commands
            .spawn(bevy::render::view::screenshot::Screenshot::primary_window())
            .observe(bevy::render::view::screenshot::save_to_disk(format!("{dir}/shot_{name}.png")));
    };
    // Each round: launch at 1.0 + 2.2n s, trick 0.15 s later, photo 0.35 s into it.
    let round = |n: u32| 1.0 + 2.2 * n as f32;
    let n = *stage / 3;
    if n > 3 {
        if t > round(4) {
            info!("tricks test done: count={}", state.count);
            exit.write(AppExit::Success);
        }
        return;
    }
    match *stage % 3 {
        0 if t > round(n) => {
            if n == 3 {
                // Lose the left arm the way injuries do, then flip with one arm.
                inj.lost |= 1 << crate::injury::LEFT_ARM;
                limbs.into_iter().filter(|(l, _)| l.0 == crate::injury::LEFT_ARM).for_each(|(_, mut v)| *v = Visibility::Hidden);
            }
            tf.translation = crate::SPAWN + Vec3::Y * 12.0;
            p.vel = Vec3::new(0.0, 14.0, 0.0);
            p.grounded = false;
            rig.yaw = 0.4;
            rig.pitch = 0.05;
            *stage += 1;
        }
        1 if t > round(n) + 0.15 => {
            state.request = Some(if n == 3 { 0 } else { n as usize });
            *stage += 1;
        }
        2 if t > round(n) + 0.5 => {
            info!("tricks test: round {n}, active={}", state.active);
            shot(&if n == 3 { "trick_noarm".to_string() } else { format!("trick{n}") });
            *stage += 1;
        }
        _ => {}
    }
}
