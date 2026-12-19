//! How many birds, planes, pedestrians and cars the city has, set by sliders in the
//! pause menu.
//!
//! In multiplayer the host's settings decide (see world.rs): it runs those things for
//! everyone, so it alone adds or removes them to match its numbers, and the others
//! mirror whatever it has. Every player packet carries the sender's own settings, so
//! followers know the host's and show them in their menu. A follower's own settings are
//! kept, and used again when they play alone or take over as host.

use bevy::prelude::*;

use crate::{net::Net, settings::Settings, world::Shared};

pub const BIRDS: usize = 0;
pub const PLANES: usize = 1;
pub const PEDS: usize = 2;
pub const CARS: usize = 3;

/// One kind of crowd: its settings key, how many there are at 100%, and the slider's top.
pub struct Kind {
    pub key: &'static str,
    pub base: f32,
    pub max_pct: u16,
}

pub const KINDS: [Kind; 4] = [
    Kind { key: "bird_density", base: 180.0, max_pct: 300 },
    Kind { key: "plane_density", base: 4.0, max_pct: 400 },
    Kind { key: "ped_density", base: 600.0, max_pct: 200 },
    Kind { key: "car_density", base: 120.0, max_pct: 250 },
];

/// The slider's step, in percent.
pub const STEP: u16 = 10;

/// The density in force: ours when hosting or alone, the host's when following. Percent
/// of the usual numbers, by BIRDS, PLANES, PEDS and CARS.
#[derive(Resource, Clone, Copy, PartialEq, Eq, Debug)]
pub struct Density(pub [u16; 4]);

impl Default for Density {
    fn default() -> Self {
        Density([100; 4])
    }
}

impl Density {
    /// How many of `kind` there should be.
    pub fn count(&self, kind: usize) -> usize {
        count(kind, self.0[kind])
    }
}

/// How many of `kind` there are at `pct` percent.
pub fn count(kind: usize, pct: u16) -> usize {
    (KINDS[kind].base * pct as f32 / 100.0).round() as usize
}

pub struct DensityPlugin;

impl Plugin for DensityPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Density>()
            .add_systems(PreUpdate, follow_host.after(crate::world::elect))
            .add_systems(Update, debug_density);
    }
}

/// Picks whose numbers count: ours, or the host's.
fn follow_host(settings: Res<Settings>, shared: Res<Shared>, net: Option<Res<Net>>, mut density: ResMut<Density>) {
    let want = if shared.host {
        settings.density
    } else {
        // Until the host's numbers arrive, keep what we have.
        net.and_then(|n| n.peer_density(shared.host_id)).unwrap_or(density.0)
    };
    if density.0 != want {
        info!("density: birds {}%, planes {}%, pedestrians {}%, cars {}%", want[0], want[1], want[2], want[3]);
        density.0 = want;
    }
}

/// With GRAPPLE_AUTOPILOT=<dir> GRAPPLE_AUTOPILOT_TEST=density: turn birds down to
/// half, planes off, pedestrians to a quarter and cars up to double, then count them.
#[allow(clippy::too_many_arguments)]
fn debug_density(
    time: Res<Time>,
    mut settings: ResMut<Settings>,
    density: Res<Density>,
    birds: Query<(), With<crate::birds::Bird>>,
    planes: Query<(), With<crate::planes::Plane>>,
    peds: Query<(), With<crate::pedestrians::Pedestrian>>,
    cars: Query<(), With<crate::traffic::Car>>,
    mut stage: Local<u32>,
    mut exit: MessageWriter<AppExit>,
) {
    if std::env::var("GRAPPLE_AUTOPILOT").is_err() || std::env::var("GRAPPLE_AUTOPILOT_TEST").as_deref() != Ok("density") {
        return;
    }
    let t = time.elapsed_secs();
    let counts = || [birds.iter().count(), planes.iter().count(), peds.iter().count(), cars.iter().count()];
    match *stage {
        0 if t > 6.0 => {
            info!("density test: at {:?}%: birds, planes, pedestrians, cars {:?}", density.0, counts());
            settings.density = [50, 0, 25, 200];
            *stage = 1;
        }
        1 if t > 14.0 => {
            let want: Vec<usize> = (0..4).map(|k| density.count(k)).collect();
            info!("density test: at {:?}%: have {:?}, want {want:?}", density.0, counts());
            exit.write(AppExit::Success);
            *stage = 2;
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_scale_with_percent() {
        assert_eq!(count(PEDS, 100), 600);
        assert_eq!(count(PEDS, 0), 0);
        assert_eq!(count(PLANES, 250), 10);
        assert_eq!(Density([50, 100, 200, 10]).count(CARS), 12);
    }
}
