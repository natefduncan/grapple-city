//! Gamepad support (PS4 DualShock, Xbox and other controllers Bevy recognises).
//!
//! Each frame the state of every connected controller is folded into one [`Pad`]
//! resource, which the gameplay systems read alongside the keyboard and mouse.
//! Button names below are the PlayStation ones; Bevy calls them by position.
//!
//!   Left stick    move / steer in the air / pump your swing
//!   Right stick   look around
//!   R2            fire the grappling hook; hold to stay attached
//!   L2            second web (see web2.rs)
//!   Circle        reel the rope in
//!   R1            fire / swing whatever you're holding (hold for the machine gun)
//!   R3            weapon wheel: push the right stick at a weapon, let go to pick it
//!   Cross         jump; wall jump; let go of the rope in the air
//!   L1 or L3      sprint (on the ground)
//!   L3            in the air: open the glider, swap to the parachute, stow (glide.rs)
//!   Triangle      respawn
//!   Share         toggle fullscreen
//!   Options       pause menu (see menu.rs)
//!   D-pad up      air trick: Lily Pad Flip      (see tricks.rs)
//!   D-pad L / R   air trick: Starfish Roll
//!   D-pad down    air trick: Tadpole Twister

use bevy::{input::InputSystems, prelude::*, window::PrimaryWindow};

/// Sticks within this radius of centre count as centred (DualShock sticks drift).
const STICK_DEADZONE: f32 = 0.15;

pub struct PadPlugin;

impl Plugin for PadPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Pad>()
            .add_systems(PreUpdate, read_pads.after(InputSystems));
    }
}

/// Combined input from all connected controllers for this frame.
#[derive(Resource, Default, Debug)]
pub struct Pad {
    /// Left stick, x = right, y = forward, length at most 1.
    pub move_dir: Vec2,
    /// Right stick, x = right, y = up, length at most 1.
    pub look: Vec2,
    pub fire_just_pressed: bool,
    pub fire_just_released: bool,
    pub reel: bool,
    /// The second web (see web2.rs): just pressed, just released.
    pub web2: bool,
    pub web2_released: bool,
    /// Use the weapon you're holding (see arsenal.rs): just pressed, held.
    pub attack: bool,
    pub attack_held: bool,
    /// Open (or close) the weapon wheel: just pressed.
    pub wheel: bool,
    pub zoom_in: bool,
    pub zoom_out: bool,
    pub jump: bool,
    pub brake: bool,
    pub sprint: bool,
    pub respawn: bool,
    pub fullscreen: bool,
    /// Just pressed: the three air tricks, in tricks::TRICKS order.
    pub trick: [bool; 3],
    /// Just pressed: the next canopy, glider, then parachute, then none (see glide.rs).
    pub canopy: bool,
}

/// Radial deadzone, rescaled so movement starts smoothly at the edge of the zone.
fn deadzone(v: Vec2) -> Vec2 {
    let len = v.length();
    if len <= STICK_DEADZONE {
        return Vec2::ZERO;
    }
    let scaled = ((len - STICK_DEADZONE) / (1.0 - STICK_DEADZONE)).min(1.0);
    v / len * scaled
}

pub(crate) fn read_pads(
    gamepads: Query<&Gamepad>,
    window: Option<Single<&Window, With<PrimaryWindow>>>,
    mut pad: ResMut<Pad>,
) {
    *pad = Pad::default();
    // Controllers keep reporting while the game is in the background; ignore them then.
    if !window.is_some_and(|w| w.focused) {
        return;
    }
    for g in &gamepads {
        pad.move_dir += deadzone(g.left_stick());
        pad.look += deadzone(g.right_stick());
        pad.fire_just_pressed |= g.just_pressed(GamepadButton::RightTrigger2);
        pad.fire_just_released |= g.just_released(GamepadButton::RightTrigger2);
        pad.reel |= g.pressed(GamepadButton::East);
        pad.web2 |= g.just_pressed(GamepadButton::LeftTrigger2);
        pad.web2_released |= g.just_released(GamepadButton::LeftTrigger2);
        pad.attack |= g.just_pressed(GamepadButton::RightTrigger);
        pad.attack_held |= g.pressed(GamepadButton::RightTrigger);
        pad.wheel |= g.just_pressed(GamepadButton::RightThumb);
        if g.pressed(GamepadButton::East) {
            pad.zoom_in |= g.just_pressed(GamepadButton::DPadUp);
            pad.zoom_out |= g.just_pressed(GamepadButton::DPadDown);
        }
        pad.jump |= g.just_pressed(GamepadButton::South);
        pad.brake |= g.pressed(GamepadButton::South);
        pad.sprint |= g.pressed(GamepadButton::LeftTrigger) || g.pressed(GamepadButton::LeftThumb);
        pad.respawn |= g.just_pressed(GamepadButton::North);
        pad.fullscreen |= g.just_pressed(GamepadButton::Select);
        pad.trick[0] |= !g.pressed(GamepadButton::East) && g.just_pressed(GamepadButton::DPadUp);
        pad.trick[1] |= g.just_pressed(GamepadButton::DPadLeft) || g.just_pressed(GamepadButton::DPadRight);
        pad.trick[2] |= !g.pressed(GamepadButton::East) && g.just_pressed(GamepadButton::DPadDown);
        pad.canopy |= g.just_pressed(GamepadButton::LeftThumb);
    }
    pad.move_dir = pad.move_dir.clamp_length_max(1.0);
    pad.look = pad.look.clamp_length_max(1.0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deadzone_ignores_drift_and_keeps_full_tilt() {
        assert_eq!(deadzone(Vec2::new(0.1, 0.05)), Vec2::ZERO);
        assert!((deadzone(Vec2::X).length() - 1.0).abs() < 1e-6);
        let half = deadzone(Vec2::new(0.0, 0.5));
        assert!(half.x == 0.0 && half.y > 0.0 && half.y < 0.5);
    }
}
