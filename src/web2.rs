//! The second web: L2 on a controller, V or the mouse's back (thumb) button on a keyboard
//! and mouse.
//!
//! It's a second grappling rope that works exactly like the first (`simulate` in main.rs
//! runs both through the same physics): hold to keep it, let go (or jump) to release.
//! With both out you hang from two points, so you can swing from one building while
//! dragging a pedestrian or a car on the other, or hang between two towers. It comes out
//! of Pip's left hand.

use bevy::prelude::*;

use crate::{injury::Injuries, pad::Pad, Aim, Grapple, MouseLook, Player};

/// The second rope's state (the first is the `Grapple` resource).
#[derive(Resource, Default)]
pub struct Grapple2(pub Grapple);

pub struct Web2Plugin;

impl Plugin for Web2Plugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Grapple2>()
            .add_systems(Update, (web2_input, web2_sounds).chain().after(crate::grapple_input).before(crate::simulate));
    }
}

/// Where a rope's hook is, if it's out.
pub fn hook_end(g: &Grapple) -> Option<Vec3> {
    match *g {
        Grapple::Idle => None,
        Grapple::Flying { pos, .. } => Some(pos),
        Grapple::Attached { anchor, .. } => Some(anchor),
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn web2_input(
    keys: Res<ButtonInput<KeyCode>>,
    mouse: Res<ButtonInput<MouseButton>>,
    pad: Res<Pad>,
    look: Res<MouseLook>,
    aim: Res<Aim>,
    wheel: Res<crate::arsenal::Wheel>,
    grapple: Res<Grapple>,
    mut g2: ResMut<Grapple2>,
    player: Single<(&mut Player, &Transform, &Injuries)>,
) {
    let (mut p, tf, inj) = player.into_inner();
    if inj.is_dead() {
        g2.0 = Grapple::Idle;
        return;
    }
    let m = look.captured;
    let thumb = |pressed: fn(&ButtonInput<MouseButton>, MouseButton) -> bool| {
        pressed(&mouse, MouseButton::Back) || pressed(&mouse, MouseButton::Forward)
    };
    let fire = pad.web2 || (m && (keys.just_pressed(KeyCode::KeyV) || thumb(ButtonInput::just_pressed)));
    if fire && !wheel.open && inj.arms() > 0 {
        if let Some(target) = aim.0 {
            g2.0 = Grapple::Flying {
                pos: tf.translation + Vec3::Y * 0.8,
                target,
                body: aim.1.map(crate::tow::Hooked::new),
            };
        }
    }
    let released = pad.web2_released
        || (m && (keys.just_released(KeyCode::KeyV) || thumb(ButtonInput::just_released)))
        || (m && keys.just_pressed(KeyCode::Space) && !p.grounded)
        || (pad.jump && !p.grounded);
    if released && !matches!(g2.0, Grapple::Idle) {
        // The same kick as letting go of the first rope (but only once, if both go).
        if matches!(g2.0, Grapple::Attached { .. }) && !matches!(*grapple, Grapple::Attached { .. }) {
            let fwd = p.vel.normalize_or_zero();
            p.vel += (fwd + Vec3::Y) * crate::RELEASE_BOOST;
        }
        g2.0 = Grapple::Idle;
    }
}

/// Fire, hit and release sounds for the second rope.
fn web2_sounds(mut commands: Commands, g2: Res<Grapple2>, player: Single<&Injuries, With<Player>>, mut was: Local<u8>) {
    use crate::sound::{play, Sfx};
    let state = match g2.0 {
        Grapple::Idle => 0,
        Grapple::Flying { .. } => 1,
        Grapple::Attached { .. } => 2,
    };
    match (*was, state) {
        (a, 1) if a != 1 => play(&mut commands, Sfx::GrappleFire, None, 0.45),
        (1, 2) => play(&mut commands, Sfx::GrappleHit, None, 0.55),
        (a, 0) if a != 0 && !player.is_dead() => play(&mut commands, Sfx::RopeRelease, None, 0.3),
        _ => {}
    }
    *was = state;
}
