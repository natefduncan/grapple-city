//! Cars that drive around the street grid.
//!
//! Each car follows a polyline: a straight run down one street, then (at the next
//! intersection) a curved turn into the next street, chosen at random. Cars keep to
//! the right-hand lane and brake for whatever is ahead of them: other cars,
//! pedestrians in the road, or the player.

use bevy::prelude::*;
use rand::{rngs::StdRng, Rng, SeedableRng};

use crate::{
    pedestrians::{PedState, Pedestrian},
    streets::{intersection, node_in_grid},
    Player, BLOCKS,
};

const CAR_COUNT: usize = 120;
const LANE_OFFSET: f32 = 3.0; // from the street centre line
const STOP_BACK: f32 = 8.0; // where a lane meets an intersection, from its centre
const TURN_SPEED: f32 = 7.0;
const APPROACH_SPEED: f32 = 10.0;
const ACCEL: f32 = 6.0;
const BRAKE: f32 = 20.0;
const LOOK_AHEAD: f32 = 18.0;
const SAFE_GAP: f32 = 3.0;
pub const CAR_HALF: Vec3 = Vec3::new(1.0, 0.8, 2.2);

pub struct TrafficPlugin;

impl Plugin for TrafficPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<CarColliders>()
            .add_systems(Startup, spawn_cars)
            .add_systems(Update, drive_cars.before(crate::simulate));
    }
}

#[derive(Component)]
pub struct Car {
    path: Vec<Vec3>,
    seg: usize,
    /// Distance travelled along the current segment.
    s: f32,
    /// Index of the first and last turn points in `path` (both 0 on straight paths).
    turn: (usize, usize),
    speed: f32,
    cruise: f32,
    /// The intersection at the end of the current path and the direction we arrive in.
    node: IVec2,
    dir: u8,
    stuck: f32,
    ghost: f32,
}

/// Oriented boxes for every car, rebuilt each frame, used for collisions.
#[derive(Resource, Default)]
pub struct CarColliders(pub Vec<CarBox>);

#[derive(Clone, Copy)]
pub struct CarBox {
    pub center: Vec3,
    pub rot: Quat,
    pub half: Vec3,
    pub vel: Vec3,
}

impl CarBox {
    /// Pushes a sphere out of the car. Returns the corrected centre and contact normal.
    pub fn push_sphere(&self, pos: Vec3, radius: f32) -> Option<(Vec3, Vec3)> {
        let inv = self.rot.inverse();
        let local = inv * (pos - self.center);
        let (p, n) =
            crate::streets::push_sphere_out_of_aabb(local, radius, -self.half, self.half)?;
        Some((self.center + self.rot * p, self.rot * n))
    }
}

fn dir_vec(d: u8) -> Vec3 {
    match d % 4 {
        0 => Vec3::X,
        1 => Vec3::Z,
        2 => Vec3::NEG_X,
        _ => Vec3::NEG_Z,
    }
}

fn dir_step(d: u8) -> IVec2 {
    match d % 4 {
        0 => IVec2::X,
        1 => IVec2::Y,
        2 => IVec2::NEG_X,
        _ => IVec2::NEG_Y,
    }
}

/// The right-hand side of a direction of travel (Y up).
fn right_of(f: Vec3) -> Vec3 {
    Vec3::new(-f.z, 0.0, f.x)
}

/// Where the right-hand lane heading in `d` meets intersection `node`:
/// `leaving` = the start of the lane out of it, otherwise the end of the lane into it.
fn lane_point(node: IVec2, d: u8, leaving: bool) -> Vec3 {
    let f = dir_vec(d);
    let back = if leaving { STOP_BACK } else { -STOP_BACK };
    intersection(node) + right_of(f) * LANE_OFFSET + f * back
}

impl Car {
    /// Builds the path through intersection `self.node` (arriving in `self.dir`) and on
    /// down the next street, choosing a random direction.
    fn next_path(&mut self, rng: &mut impl Rng) {
        let d_in = self.dir;
        let options: Vec<(u8, f32)> = [(d_in, 0.5), ((d_in + 1) % 4, 0.25), ((d_in + 3) % 4, 0.25)]
            .into_iter()
            .filter(|(d, _)| node_in_grid(self.node + dir_step(*d)))
            .collect();
        let total: f32 = options.iter().map(|o| o.1).sum();
        let mut pick = rng.random_range(0.0..total);
        let mut d_out = options.last().map(|o| o.0).unwrap_or((d_in + 2) % 4);
        for (d, w) in &options {
            if pick < *w {
                d_out = *d;
                break;
            }
            pick -= w;
        }

        let start = lane_point(self.node, d_in, false);
        let exit = lane_point(self.node, d_out, true);
        let mut path = vec![start];
        if d_out == d_in {
            self.turn = (0, 0);
        } else {
            // Quadratic Bézier through the corner where the two lanes would meet.
            // (A U-turn only happens at a dead end; route it through the centre.)
            let n = intersection(self.node);
            let ctrl = if d_out == (d_in + 2) % 4 {
                n
            } else {
                n + right_of(dir_vec(d_in)) * LANE_OFFSET + right_of(dir_vec(d_out)) * LANE_OFFSET
            };
            let steps = 8;
            for i in 1..steps {
                let t = i as f32 / steps as f32;
                let a = start.lerp(ctrl, t);
                let b = ctrl.lerp(exit, t);
                path.push(a.lerp(b, t));
            }
            self.turn = (1, steps - 1);
        }
        path.push(exit);
        let next = self.node + dir_step(d_out);
        path.push(lane_point(next, d_out, false));

        self.path = path;
        self.seg = 0;
        self.node = next;
        self.dir = d_out;
    }

    fn seg_len(&self) -> f32 {
        self.path[self.seg].distance(self.path[self.seg + 1])
    }

    fn position(&self) -> Vec3 {
        let a = self.path[self.seg];
        let b = self.path[self.seg + 1];
        a.lerp(b, (self.s / a.distance(b).max(1e-4)).min(1.0))
    }

    fn heading(&self) -> Vec3 {
        (self.path[self.seg + 1] - self.path[self.seg]).normalize_or(Vec3::X)
    }

    fn in_turn(&self) -> bool {
        self.turn.1 > 0 && self.seg < self.turn.1 + 1
    }

    fn remaining(&self) -> f32 {
        let mut r = self.seg_len() - self.s;
        for i in self.seg + 1..self.path.len() - 1 {
            r += self.path[i].distance(self.path[i + 1]);
        }
        r
    }
}

fn spawn_cars(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let mut rng = StdRng::seed_from_u64(42);
    let body_mesh = meshes.add(Cuboid::new(CAR_HALF.x * 2.0, 0.8, CAR_HALF.z * 2.0));
    let cabin_mesh = meshes.add(Cuboid::new(1.8, 0.65, 2.2));
    let wheel_mesh = meshes.add(Cylinder::new(0.36, 0.3));
    let paints: Vec<_> = [
        Color::srgb(0.95, 0.78, 0.10), // taxi yellow, listed twice so it's common
        Color::srgb(0.95, 0.78, 0.10),
        Color::srgb(0.75, 0.12, 0.10),
        Color::srgb(0.15, 0.25, 0.55),
        Color::srgb(0.85, 0.85, 0.85),
        Color::srgb(0.12, 0.12, 0.14),
        Color::srgb(0.25, 0.45, 0.30),
        Color::srgb(0.55, 0.55, 0.58),
    ]
    .iter()
    .map(|&c| {
        materials.add(StandardMaterial {
            base_color: c,
            perceptual_roughness: 0.4,
            ..default()
        })
    })
    .collect();
    let glass = materials.add(StandardMaterial {
        base_color: Color::srgb(0.15, 0.2, 0.25),
        perceptual_roughness: 0.1,
        ..default()
    });
    let rubber = materials.add(Color::srgb(0.05, 0.05, 0.05));

    let centre = IVec2::splat(BLOCKS / 2);
    for _ in 0..CAR_COUNT {
        // Most cars start near the middle of the city, where the player is.
        let node = loop {
            let n = if rng.random_bool(0.7) {
                centre + IVec2::new(rng.random_range(-4..=4), rng.random_range(-4..=4))
            } else {
                IVec2::new(rng.random_range(0..=BLOCKS), rng.random_range(0..=BLOCKS))
            };
            if node_in_grid(n) {
                break n;
            }
        };
        let dir = loop {
            let d = rng.random_range(0..4u8);
            if node_in_grid(node + dir_step(d)) {
                break d;
            }
        };
        let next = node + dir_step(dir);
        let mut car = Car {
            path: vec![lane_point(node, dir, true), lane_point(next, dir, false)],
            seg: 0,
            s: 0.0,
            turn: (0, 0),
            speed: 0.0,
            cruise: rng.random_range(11.0..17.0),
            node: next,
            dir,
            stuck: 0.0,
            ghost: 0.0,
        };
        car.s = rng.random_range(0.0..car.seg_len());
        car.speed = car.cruise;

        let pos = car.position();
        let paint = paints[rng.random_range(0..paints.len())].clone();
        commands
            .spawn((
                Transform::from_translation(pos).looking_to(car.heading(), Vec3::Y),
                Visibility::default(),
                car,
            ))
            .with_children(|c| {
                c.spawn((
                    Mesh3d(body_mesh.clone()),
                    MeshMaterial3d(paint.clone()),
                    Transform::from_xyz(0.0, 0.75, 0.0),
                ));
                // The front of a car is -Z (Transform::looking_to), so the cabin sits a bit back.
                c.spawn((
                    Mesh3d(cabin_mesh.clone()),
                    MeshMaterial3d(glass.clone()),
                    Transform::from_xyz(0.0, 1.45, 0.3),
                ));
                for (x, z) in [(-1.0, -1.4), (1.0, -1.4), (-1.0, 1.4), (1.0, 1.4)] {
                    c.spawn((
                        Mesh3d(wheel_mesh.clone()),
                        MeshMaterial3d(rubber.clone()),
                        Transform::from_xyz(x, 0.36, z)
                            .with_rotation(Quat::from_rotation_z(std::f32::consts::FRAC_PI_2)),
                    ));
                }
            });
    }
}

fn drive_cars(
    time: Res<Time>,
    mut cars: Query<(&mut Car, &mut Transform)>,
    peds: Query<(&Transform, &Pedestrian), Without<Car>>,
    player: Single<&Transform, (With<Player>, Without<Car>, Without<Pedestrian>)>,
    mut colliders: ResMut<CarColliders>,
) {
    let dt = time.delta_secs().min(0.1);
    let mut rng = rand::rng();

    // Snapshot of everything a car might need to brake for: (position, half length, is_car).
    let mut obstacles: Vec<(Vec3, f32, bool)> = cars
        .iter()
        .map(|(c, _)| (c.position(), CAR_HALF.z, true))
        .collect();
    for (tf, ped) in &peds {
        if !matches!(ped.state, PedState::Knocked { .. }) || tf.translation.y < 2.0 {
            obstacles.push((tf.translation, 0.4, false));
        }
    }
    if player.translation.y < 4.0 {
        obstacles.push((player.translation, 0.9, false));
    }

    colliders.0.clear();
    for (mut car, mut tf) in &mut cars {
        let pos = car.position();
        let fwd = car.heading();

        // Speed limit from the road layout.
        let mut limit = car.cruise;
        if car.in_turn() {
            limit = limit.min(TURN_SPEED);
        } else if car.remaining() < 15.0 {
            limit = limit.min(APPROACH_SPEED);
        }

        // Brake for anything in our lane ahead.
        let mut blocked = false;
        for &(o, half_len, is_car) in &obstacles {
            if is_car && car.ghost > 0.0 {
                continue;
            }
            let rel = o - pos;
            let ahead = rel.x * fwd.x + rel.z * fwd.z;
            if ahead <= 0.1 || ahead > LOOK_AHEAD {
                continue;
            }
            let lateral = (Vec2::new(rel.x, rel.z) - Vec2::new(fwd.x, fwd.z) * ahead).length();
            if lateral > 1.9 {
                continue;
            }
            let gap = ahead - CAR_HALF.z - half_len;
            let allowed = ((gap - SAFE_GAP) / (LOOK_AHEAD - SAFE_GAP) * car.cruise).max(0.0);
            if allowed < limit {
                limit = allowed;
                blocked = true;
            }
        }

        // Give up waiting after a while (e.g. two cars nose to nose in an intersection).
        if blocked && car.speed < 0.3 {
            car.stuck += dt;
            if car.stuck > 4.0 {
                car.ghost = 2.0;
                car.stuck = 0.0;
            }
        } else {
            car.stuck = 0.0;
        }
        car.ghost = (car.ghost - dt).max(0.0);

        car.speed = if car.speed < limit {
            (car.speed + ACCEL * dt).min(limit)
        } else {
            (car.speed - BRAKE * dt).max(limit)
        };

        // Advance along the path, moving on to the next street at its end.
        car.s += car.speed * dt;
        loop {
            let len = car.seg_len();
            if car.s < len {
                break;
            }
            car.s -= len;
            if car.seg + 2 < car.path.len() {
                car.seg += 1;
            } else {
                car.next_path(&mut rng);
            }
        }

        let new_pos = car.position();
        let heading = car.heading();
        tf.translation = new_pos;
        let target = Transform::default().looking_to(heading, Vec3::Y).rotation;
        tf.rotation = tf.rotation.slerp(target, (10.0 * dt).min(1.0));

        colliders.0.push(CarBox {
            center: new_pos + Vec3::Y * CAR_HALF.y,
            rot: tf.rotation,
            half: CAR_HALF,
            vel: heading * car.speed,
        });
    }
}
