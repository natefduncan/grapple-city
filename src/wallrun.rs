//! Wall running and wall jumping.
//!
//! While airborne and moving fast along a building wall with a direction held, the
//! player latches on and runs along it: gravity drops sharply and ramps back up over
//! the run, so it arcs gently down. Space kicks off the wall (also shortly after
//! touching one). A wall you've just left can't be grabbed again until you land or use
//! the rope, which stops endless climbing up a single wall; zig-zagging between two
//! facing walls is fine.

use bevy::prelude::*;

use crate::{streets::push_sphere_out_of_aabb, City, PLAYER_RADIUS};

/// How far beyond the collision sphere we look for a wall.
const PROBE: f32 = 0.25;
/// Speed along the wall needed to start a run, and below which it ends.
const START_SPEED: f32 = 6.0;
const END_SPEED: f32 = 3.5;
/// Holding forward along the wall accelerates you up to this speed.
const RUN_SPEED: f32 = 15.0;
const RUN_ACCEL: f32 = 12.0;
const MAX_RUN_TIME: f32 = 2.2;
/// Gravity multiplier at the start of a run; it ramps to 1 by the end.
const START_GRAVITY: f32 = 0.12;
const JUMP_OUT: f32 = 9.0;
const JUMP_UP: f32 = 10.5;
/// You can still wall-jump this long after leaving a wall.
const COYOTE: f32 = 0.2;
/// A wall you've left stays blocked within this distance of where you left it.
const BLOCK_RADIUS: f32 = 25.0;

#[derive(Clone, Copy)]
pub struct WallContact {
    pub normal: Vec3,
    pub point: Vec3,
}

#[derive(Default)]
pub struct WallState {
    /// The wall touched in the most recent physics step, if any.
    contact: Option<WallContact>,
    /// The last wall touched, kept for coyote-time jumps.
    last_contact: Option<WallContact>,
    since_contact: f32,
    /// Time spent in the current run, if wall running.
    running: Option<f32>,
    /// A run just ended naturally; a jump is still allowed for a moment.
    grace: f32,
    blocked: Option<WallContact>,
}

impl WallState {
    pub fn running_on(&self) -> Option<Vec3> {
        self.running.and(self.contact.or(self.last_contact)).map(|c| c.normal)
    }

    pub fn clear_block(&mut self) {
        self.blocked = None;
    }

    fn is_blocked(&self, c: &WallContact) -> bool {
        self.blocked.is_some_and(|b| {
            b.normal.dot(c.normal) > 0.9 && b.point.distance(c.point) < BLOCK_RADIUS
        })
    }

    fn stop(&mut self) {
        if self.running.take().is_some() {
            self.blocked = self.contact.or(self.last_contact);
            self.grace = COYOTE;
        }
    }

    /// Advances wall running for one physics step and returns the gravity multiplier.
    pub fn update(&mut self, vel: &mut Vec3, input: Vec3, dt: f32, airborne: bool, attached: bool) -> f32 {
        if let Some(t) = self.running {
            let Some(c) = self.contact.filter(|_| airborne && !attached && input != Vec3::ZERO && t < MAX_RUN_TIME)
            else {
                self.stop();
                return 1.0;
            };
            let n = c.normal;
            let along = Vec3::new(vel.x, 0.0, vel.z) - n * vel.dot(n);
            if along.length() < END_SPEED {
                self.stop();
                return 1.0;
            }
            self.running = Some(t + dt);

            // Hug the wall: drop any motion away from it, keep a slight push into it.
            *vel -= n * (vel.dot(n) + 0.5);
            // Holding a direction along the wall keeps you at running pace.
            let dir = along.normalize();
            let speed = along.length();
            if input.dot(dir) > 0.3 && speed < RUN_SPEED {
                *vel += dir * (RUN_ACCEL * dt).min(RUN_SPEED - speed);
            }
            let k = t / MAX_RUN_TIME;
            return START_GRAVITY + (1.0 - START_GRAVITY) * k * k;
        }

        // Start a run?
        if airborne && !attached && input != Vec3::ZERO {
            if let Some(c) = self.contact {
                let n = c.normal;
                let along = Vec3::new(vel.x, 0.0, vel.z) - n * vel.dot(n);
                if !self.is_blocked(&c) && along.length() >= START_SPEED && input.dot(n) < 0.5 {
                    self.running = Some(0.0);
                    // Catch the fall, with a small hop to start.
                    if vel.y < 0.0 {
                        vel.y *= 0.3;
                    }
                    vel.y += 1.5;
                }
            }
        }
        1.0
    }

    /// Kicks off the wall if we're on one (or just were). Returns true if we jumped.
    pub fn try_jump(&mut self, vel: &mut Vec3, input: Vec3) -> bool {
        let recent = self.since_contact < COYOTE;
        let Some(c) = (if self.running.is_some() || recent { self.contact.or(self.last_contact) } else { self.last_contact })
        else {
            return false;
        };
        let allowed = self.running.is_some() || self.grace > 0.0 || (recent && !self.is_blocked(&c));
        if !allowed {
            return false;
        }
        let n = c.normal;
        let along = Vec3::new(vel.x, 0.0, vel.z) - n * vel.dot(n);
        *vel = along + n * JUMP_OUT + Vec3::Y * JUMP_UP;
        // Steering away from the wall as you jump sends you further out.
        if input.dot(n) > 0.0 {
            *vel += input * 3.0;
        }
        self.running = None;
        self.grace = 0.0;
        self.since_contact = COYOTE;
        self.blocked = Some(c);
        true
    }

    /// Looks for a wall next to the player after this step's collisions.
    pub fn probe(&mut self, pos: Vec3, city: &City, dt: f32, airborne: bool) {
        self.grace = (self.grace - dt).max(0.0);
        if !airborne {
            *self = WallState::default();
            self.since_contact = f32::INFINITY;
            return;
        }
        self.contact = city.boxes_near(pos).find_map(|&(min, max)| {
            let (_, n) = push_sphere_out_of_aabb(pos, PLAYER_RADIUS + PROBE, min, max)?;
            (n.y.abs() < 0.3).then(|| WallContact {
                normal: Vec3::new(n.x, 0.0, n.z).normalize(),
                point: pos - n * PLAYER_RADIUS,
            })
        });
        if self.contact.is_some() {
            self.last_contact = self.contact;
            self.since_contact = 0.0;
        } else {
            self.since_contact += dt;
        }
    }
}
