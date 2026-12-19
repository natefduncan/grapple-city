//! Pedestrians that walk the sidewalks and get knocked flying.
//!
//! Each pedestrian walks from sidewalk corner to sidewalk corner around a block, and
//! now and then crosses the street to the next block. Running into one (or a car, or
//! another flying pedestrian, hitting one) knocks them down: they tumble, lie there
//! for a few seconds, then get up and carry on.

use bevy::prelude::*;
use rand::{rngs::StdRng, Rng, SeedableRng};

use crate::{
    streets::{
        block_at, block_in_grid, corner_from_signs, corner_signs, ground_height,
        push_sphere_out_of_aabb, sidewalk_corner, SIDEWALK_HEIGHT,
    },
    traffic::CarColliders,
    net::RemotePlayer,
    City, Player, BLOCKS, GRAVITY, PLAYER_RADIUS,
};

const PED_COUNT: usize = 600;
/// Height of a pedestrian's centre above the ground while standing.
const STAND_HEIGHT: f32 = 0.95;
/// ... and while lying down.
const LIE_HEIGHT: f32 = 0.3;
const PED_RADIUS: f32 = 0.35;
/// Player speed needed to knock someone over; slower than this you just shove past.
const KNOCK_SPEED: f32 = 5.0;
const LIE_TIME: f32 = 3.5;
const GET_UP_TIME: f32 = 0.9;
const CROSS_CHANCE: f32 = 0.15; // per street, at each corner

pub struct PedestriansPlugin;

impl Plugin for PedestriansPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<KnockCount>()
            .add_systems(Startup, spawn_pedestrians)
            .add_systems(
                Update,
                (walk, collide, tumble, animate_legs)
                    .chain()
                    .after(crate::simulate),
            );
    }
}

/// How many people have been knocked over, for the HUD.
#[derive(Resource, Default)]
pub struct KnockCount(pub u32);

#[derive(Component)]
pub struct Pedestrian {
    pub state: PedState,
    vel: Vec3,
    block: IVec2,
    corner: u8,
    counter_clockwise: bool,
    /// Sideways position on the sidewalk, so people don't walk in single file.
    offset: f32,
    speed: f32,
    /// Walk-cycle phase for the legs.
    phase: f32,
}

pub enum PedState {
    Walking,
    Knocked {
        timer: f32,
        spin_axis: Vec3,
        landed: bool,
    },
    GettingUp {
        t: f32,
        from_rot: Quat,
        from_y: f32,
    },
}

#[derive(Component)]
struct PedLeg(f32);

impl Pedestrian {
    fn target(&self) -> Vec3 {
        let mut p = sidewalk_corner(self.block, self.corner, self.offset);
        p.y += STAND_HEIGHT - SIDEWALK_HEIGHT;
        p
    }

    /// Arrived at a corner: carry on round the block, or cross to a neighbouring one.
    fn choose_next(&mut self, rng: &mut impl Rng) {
        let s = corner_signs(self.corner);
        let roll: f32 = rng.random();
        let across_x = self.block + IVec2::new(s.x, 0);
        let across_z = self.block + IVec2::new(0, s.y);
        if roll < CROSS_CHANCE && block_in_grid(across_x) {
            self.block = across_x;
            self.corner = corner_from_signs(IVec2::new(-s.x, s.y));
            self.counter_clockwise = rng.random();
        } else if roll < CROSS_CHANCE * 2.0 && block_in_grid(across_z) {
            self.block = across_z;
            self.corner = corner_from_signs(IVec2::new(s.x, -s.y));
            self.counter_clockwise = rng.random();
        } else {
            self.corner = if self.counter_clockwise {
                (self.corner + 1) % 4
            } else {
                (self.corner + 3) % 4
            };
        }
    }

    /// After getting up, head for the nearest corner of the block we're on.
    fn rejoin(&mut self, pos: Vec3) {
        let b = block_at(pos).clamp(IVec2::ZERO, IVec2::splat(BLOCKS - 1));
        self.block = b;
        self.corner = (0..4u8)
            .min_by(|&a, &c| {
                let da = sidewalk_corner(b, a, 0.0).distance_squared(pos);
                let dc = sidewalk_corner(b, c, 0.0).distance_squared(pos);
                da.total_cmp(&dc)
            })
            .unwrap();
    }

    /// Sends this pedestrian flying with velocity `vel`. Returns true if they were
    /// standing (i.e. this is a new knockdown).
    fn knock(&mut self, vel: Vec3) -> bool {
        let was_up = !matches!(self.state, PedState::Knocked { .. });
        let flat = Vec3::new(vel.x, 0.0, vel.z).normalize_or(Vec3::X);
        self.vel = vel;
        self.state = PedState::Knocked {
            timer: 0.0,
            // Topple forwards along the direction of the hit.
            spin_axis: flat.cross(Vec3::NEG_Y).normalize_or(Vec3::Z),
            landed: false,
        };
        was_up
    }
}

fn spawn_pedestrians(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let mut rng = StdRng::seed_from_u64(7);
    let body_mesh = meshes.add(Capsule3d::new(0.22, 0.5));
    let head_mesh = meshes.add(Sphere::new(0.17));
    let leg_mesh = meshes.add(Capsule3d::new(0.09, 0.45));

    let mut mats = |colors: &[Color]| -> Vec<Handle<StandardMaterial>> {
        colors.iter().map(|&c| materials.add(c)).collect()
    };
    let shirts = mats(&[
        Color::srgb(0.20, 0.45, 0.80),
        Color::srgb(0.85, 0.85, 0.82),
        Color::srgb(0.15, 0.15, 0.18),
        Color::srgb(0.55, 0.20, 0.45),
        Color::srgb(0.20, 0.60, 0.40),
        Color::srgb(0.90, 0.55, 0.15),
        Color::srgb(0.70, 0.15, 0.15),
        Color::srgb(0.45, 0.40, 0.35),
    ]);
    let pants = mats(&[
        Color::srgb(0.12, 0.15, 0.30),
        Color::srgb(0.10, 0.10, 0.10),
        Color::srgb(0.45, 0.40, 0.32),
    ]);
    let skins = mats(&[
        Color::srgb(0.96, 0.80, 0.66),
        Color::srgb(0.78, 0.57, 0.40),
        Color::srgb(0.45, 0.30, 0.20),
        Color::srgb(0.30, 0.20, 0.14),
    ]);

    let centre = IVec2::splat(BLOCKS / 2);
    for _ in 0..PED_COUNT {
        // Crowd the middle of the city, where the player starts.
        let block = loop {
            let b = if rng.random_bool(0.75) {
                centre + IVec2::new(rng.random_range(-4..4), rng.random_range(-4..4))
            } else {
                IVec2::new(rng.random_range(0..BLOCKS), rng.random_range(0..BLOCKS))
            };
            if block_in_grid(b) {
                break b;
            }
        };
        let ped = Pedestrian {
            state: PedState::Walking,
            vel: Vec3::ZERO,
            block,
            corner: rng.random_range(0..4),
            counter_clockwise: rng.random(),
            offset: rng.random_range(-0.6..0.6),
            speed: rng.random_range(1.1..1.8),
            phase: rng.random_range(0.0..std::f32::consts::TAU),
        };
        // Start somewhere along the edge leading to that corner.
        let from = {
            let prev = if ped.counter_clockwise {
                (ped.corner + 3) % 4
            } else {
                (ped.corner + 1) % 4
            };
            let mut p = sidewalk_corner(block, prev, ped.offset);
            p.y += STAND_HEIGHT - SIDEWALK_HEIGHT;
            p
        };
        let pos = from.lerp(ped.target(), rng.random_range(0.0..1.0));
        let shirt = shirts[rng.random_range(0..shirts.len())].clone();
        let pant = pants[rng.random_range(0..pants.len())].clone();
        let skin = skins[rng.random_range(0..skins.len())].clone();

        commands
            .spawn((
                Transform::from_translation(pos),
                Visibility::default(),
                ped,
            ))
            .with_children(|c| {
                c.spawn((
                    Mesh3d(body_mesh.clone()),
                    MeshMaterial3d(shirt),
                    Transform::from_xyz(0.0, 0.12, 0.0),
                ));
                c.spawn((
                    Mesh3d(head_mesh.clone()),
                    MeshMaterial3d(skin),
                    Transform::from_xyz(0.0, 0.78, 0.0),
                ));
                for side in [-1.0, 1.0] {
                    // Hip pivot, so the leg swings from the top.
                    c.spawn((
                        PedLeg(side),
                        Transform::from_xyz(0.11 * side, -0.3, 0.0),
                        Visibility::default(),
                    ))
                    .with_children(|leg| {
                        leg.spawn((
                            Mesh3d(leg_mesh.clone()),
                            MeshMaterial3d(pant.clone()),
                            Transform::from_xyz(0.0, -0.33, 0.0),
                        ));
                    });
                }
            });
    }
}

fn walk(time: Res<Time>, mut peds: Query<(&mut Pedestrian, &mut Transform)>) {
    let dt = time.delta_secs().min(0.1);
    let mut rng = rand::rng();
    for (mut ped, mut tf) in &mut peds {
        if !matches!(ped.state, PedState::Walking) {
            continue;
        }
        let mut target = ped.target();
        let mut to = target - tf.translation;
        to.y = 0.0;
        if to.length() < 0.3 {
            ped.choose_next(&mut rng);
            target = ped.target();
            to = target - tf.translation;
            to.y = 0.0;
        }
        let dir = to.normalize_or_zero();
        let mut pos = tf.translation + dir * ped.speed * dt;
        pos.y = ground_height(pos) + STAND_HEIGHT;
        tf.translation = pos;
        if dir != Vec3::ZERO {
            let face = Transform::default().looking_to(dir, Vec3::Y).rotation;
            tf.rotation = tf.rotation.slerp(face, (8.0 * dt).min(1.0));
        }
        ped.phase += ped.speed * dt * 4.5;
    }
}

/// A runner sweeping from `before` to `now` at `vel` meets a pedestrian: fast enough
/// knocks them flying, slower just shoves them aside. Returns Some(new knockdown) if
/// they were knocked.
fn runner_hits(ped: &mut Pedestrian, tf: &mut Transform, before: Vec3, now: Vec3, vel: Vec3) -> Option<bool> {
    let c = tf.translation;
    let reach = PLAYER_RADIUS + PED_RADIUS;
    let seg = now - before;
    let t = if seg.length_squared() > 1e-6 {
        ((c - before).dot(seg) / seg.length_squared()).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let d = c - (before + seg * t);
    if d.length() >= reach {
        return None;
    }
    let speed = vel.length();
    if speed > KNOCK_SPEED && (vel - ped.vel).dot(d) > 0.0 {
        let launch = vel * 1.1 + Vec3::Y * (3.0 + 0.12 * speed).min(12.0);
        return Some(ped.knock(launch));
    }
    if matches!(ped.state, PedState::Walking) {
        // Walking pace: just shove them aside.
        let flat = Vec3::new(d.x, 0.0, d.z).normalize_or(Vec3::X);
        tf.translation += flat * (reach - d.length()).max(0.0);
    }
    None
}

/// Knockdowns: players (local and remote), cars, and flying pedestrians hitting standing ones.
fn collide(
    time: Res<Time>,
    mut peds: Query<(&mut Pedestrian, &mut Transform)>,
    mut player: Single<(&mut Player, &Transform), Without<Pedestrian>>,
    remotes: Query<(&RemotePlayer, &Transform), (Without<Pedestrian>, Without<Player>)>,
    cars: Res<CarColliders>,
    mut count: ResMut<KnockCount>,
    mut last_player_pos: Local<Option<Vec3>>,
) {
    let (ref mut p, ptf) = *player;
    let now = ptf.translation;
    // Test against the path the player swept this frame, so fast swings can't tunnel.
    let before = last_player_pos.replace(now).unwrap_or(now);
    // Remote players: sweep back along their velocity over this frame.
    let dt = time.delta_secs();
    let others: Vec<(Vec3, Vec3, Vec3)> = remotes
        .iter()
        .map(|(r, rtf)| (rtf.translation - r.velocity() * dt, rtf.translation, r.velocity()))
        .collect();

    let mut flying: Vec<(Vec3, Vec3)> = Vec::new();
    for (mut ped, mut tf) in &mut peds {
        // Players
        if let Some(new) = runner_hits(&mut ped, &mut tf, before, now, p.vel) {
            count.0 += new as u32;
            p.vel *= 0.93;
        }
        for &(from, to, vel) in &others {
            if let Some(new) = runner_hits(&mut ped, &mut tf, from, to, vel) {
                count.0 += new as u32;
            }
        }
        let c = tf.translation;

        // Cars
        for car in &cars.0 {
            if car.vel.length() < 3.0 {
                continue;
            }
            if car.push_sphere(c, PED_RADIUS).is_some() {
                let was_up = matches!(ped.state, PedState::Walking | PedState::GettingUp { .. });
                if was_up || ped.vel.dot(car.vel.normalize()) < car.vel.length() {
                    let launch = car.vel * 1.2 + Vec3::Y * 5.0;
                    if ped.knock(launch) {
                        count.0 += 1;
                    }
                }
            }
        }

        if let PedState::Knocked { .. } = ped.state {
            if ped.vel.length() > 5.0 {
                flying.push((tf.translation, ped.vel));
            }
        }
    }

    // Flying pedestrians bowl over standing ones.
    if flying.is_empty() {
        return;
    }
    for (mut ped, tf) in &mut peds {
        if !matches!(ped.state, PedState::Walking) {
            continue;
        }
        for &(fp, fv) in &flying {
            if fp.distance(tf.translation) < PED_RADIUS * 2.2 {
                if ped.knock(fv * 0.7 + Vec3::Y * 2.0) {
                    count.0 += 1;
                }
                break;
            }
        }
    }
}

/// Physics for knocked-down pedestrians, and getting back up.
fn tumble(time: Res<Time>, city: Res<City>, mut peds: Query<(&mut Pedestrian, &mut Transform)>) {
    let dt = time.delta_secs().min(0.05);
    for (mut ped, mut tf) in &mut peds {
        let ped = &mut *ped;
        match &mut ped.state {
            PedState::Walking => {}
            PedState::Knocked {
                timer,
                spin_axis,
                landed,
            } => {
                ped.vel.y -= GRAVITY * dt;
                let mut pos = tf.translation + ped.vel * dt;

                // Bounce off buildings.
                for &(min, max) in &city.boxes {
                    if let Some((p, n)) = push_sphere_out_of_aabb(pos, PED_RADIUS, min, max) {
                        pos = p;
                        let into = ped.vel.dot(n);
                        if into < 0.0 {
                            ped.vel -= n * into * 1.4;
                        }
                    }
                }

                let floor = ground_height(pos) + LIE_HEIGHT;
                let on_ground = pos.y <= floor;
                if on_ground {
                    pos.y = floor;
                    ped.vel.y = if ped.vel.y < -5.0 { -ped.vel.y * 0.3 } else { 0.0 };
                    let friction = (1.0 - 6.0 * dt).max(0.0);
                    ped.vel.x *= friction;
                    ped.vel.z *= friction;
                    *landed = true;
                }
                tf.translation = pos;

                let flat_speed = Vec2::new(ped.vel.x, ped.vel.z).length();
                if !*landed || flat_speed > 4.0 {
                    // Cartwheel through the air.
                    let spin = Quat::from_axis_angle(*spin_axis, (6.0 + flat_speed * 0.4) * dt);
                    tf.rotation = (spin * tf.rotation).normalize();
                } else {
                    // Settle flat on the ground, lying along whichever way the body points.
                    let up = tf.rotation * Vec3::Y;
                    let flat = Vec3::new(up.x, 0.0, up.z).normalize_or(Vec3::X);
                    let lie = Quat::from_rotation_arc(Vec3::Y, flat);
                    tf.rotation = tf.rotation.slerp(lie, (6.0 * dt).min(1.0));
                    if on_ground {
                        *timer += dt;
                    }
                }

                if *timer > LIE_TIME {
                    ped.state = PedState::GettingUp {
                        t: 0.0,
                        from_rot: tf.rotation,
                        from_y: tf.translation.y,
                    };
                    ped.vel = Vec3::ZERO;
                }
            }
            PedState::GettingUp { t, from_rot, from_y } => {
                *t = (*t + dt / GET_UP_TIME).min(1.0);
                let ease = *t * *t * (3.0 - 2.0 * *t);
                let fwd = *from_rot * Vec3::Y;
                let face = Vec3::new(fwd.x, 0.0, fwd.z).normalize_or(Vec3::X);
                let upright = Transform::default().looking_to(face, Vec3::Y).rotation;
                tf.rotation = from_rot.slerp(upright, ease);
                let stand = ground_height(tf.translation) + STAND_HEIGHT;
                tf.translation.y = *from_y + (stand - *from_y) * ease;
                if *t >= 1.0 {
                    let pos = tf.translation;
                    ped.rejoin(pos);
                    ped.state = PedState::Walking;
                }
            }
        }
    }
}

fn animate_legs(
    peds: Query<&Pedestrian>,
    mut legs: Query<(&PedLeg, &ChildOf, &mut Transform)>,
) {
    for (leg, parent, mut tf) in &mut legs {
        let Ok(ped) = peds.get(parent.parent()) else {
            continue;
        };
        let swing = match ped.state {
            PedState::Walking => ped.phase.sin() * 0.6 * leg.0,
            // Legs splayed while tumbling or lying.
            _ => 0.35 * leg.0,
        };
        tf.rotation = Quat::from_rotation_x(swing);
    }
}
