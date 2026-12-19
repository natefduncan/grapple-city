//! Level of detail: small things far away aren't drawn, and the smallest cast no
//! shadows. Drawing only: nothing about how anything moves or collides changes.
//!
//! Each mesh is tagged once, when it appears, by what it belongs to (the first ancestor
//! that's a pedestrian, car, bird and so on): a `VisibilityRange` past which it isn't
//! drawn (including into shadow maps), and `NotShadowCaster` for specks.

use bevy::{camera::visibility::VisibilityRange, light::NotShadowCaster, prelude::*};

use crate::{birds::Bird, debris::Debris, pedestrians::{Critter, Pedestrian}, police::Cop, rubble::Rubble, traffic::Car};

/// How far each kind of thing is drawn (m): the start and end of the fade.
const PEOPLE: (f32, f32) = (150.0, 170.0);
const CARS: (f32, f32) = (300.0, 330.0);
const BIRDS: (f32, f32) = (220.0, 250.0);
const DEBRIS: (f32, f32) = (100.0, 115.0);
const SMALL_RUBBLE: (f32, f32) = (160.0, 180.0);
const COPS: (f32, f32) = (220.0, 240.0);
/// Rubble smaller than this (m across) casts no shadow, and goes at SMALL_RUBBLE.
const SMALL: f32 = 1.2;

pub struct LodPlugin;

impl Plugin for LodPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(PostUpdate, (tag, zoom_ranges).chain().before(bevy::camera::visibility::VisibilitySystems::CheckVisibility));
    }
}

/// The normal draw distance for actors that can be seen through the sniper optic.
#[derive(Component)]
struct ZoomRange((f32, f32));
const SNIPER_RANGE: (f32, f32) = (1150.0, 1250.0);

fn zoom_ranges(
    scope: Res<crate::weapon_ui::Scope>,
    mut last: Local<bool>,
    mut ranges: Query<(&ZoomRange, &mut VisibilityRange)>,
) {
    let zoom = scope.sniper();
    if zoom == *last {
        return;
    }
    *last = zoom;
    for (normal, mut visible) in &mut ranges {
        *visible = range(if zoom { SNIPER_RANGE } else { normal.0 });
    }
}

fn range((a, b): (f32, f32)) -> VisibilityRange {
    VisibilityRange { start_margin: 0.0..0.0, end_margin: a..b, use_aabb: false }
}

#[allow(clippy::type_complexity)]
fn tag(
    mut commands: Commands,
    scope: Res<crate::weapon_ui::Scope>,
    new: Query<(Entity, &Transform), (Added<Mesh3d>, Without<VisibilityRange>)>,
    parents: Query<&ChildOf>,
    kinds: Query<(Has<Pedestrian>, Has<Car>, Has<Bird>, Has<Debris>, Has<Rubble>, Has<Cop>, Has<Critter>)>,
) {
    for (e, tf) in &new {
        // The thing itself, or the nearest ancestor that's one of ours.
        let found = std::iter::once(e).chain(parents.iter_ancestors(e)).find_map(|a| {
            let (ped, car, bird, debris, rubble, cop, critter) = kinds.get(a).ok()?;
            // (Office workers count as people.)
            let ped = ped || critter;
            (ped || car || bird || debris || rubble || cop).then_some((ped, car, bird, debris, rubble, cop))
        });
        let Some((ped, car, bird, debris, rubble, _cop)) = found else {
            continue;
        };
        let mut ec = commands.entity(e);
        if ped {
            ec.try_insert((range(if scope.sniper() { SNIPER_RANGE } else { PEOPLE }), ZoomRange(PEOPLE)));
        } else if car {
            ec.try_insert((range(if scope.sniper() { SNIPER_RANGE } else { CARS }), ZoomRange(CARS)));
        } else if bird {
            ec.try_insert((range(if scope.sniper() { SNIPER_RANGE } else { BIRDS }), ZoomRange(BIRDS), NotShadowCaster));
        } else if debris {
            ec.try_insert((range(DEBRIS), NotShadowCaster));
        } else if rubble {
            if tf.scale.x < SMALL {
                ec.try_insert((range(SMALL_RUBBLE), NotShadowCaster));
            }
        } else {
            ec.try_insert((range(if scope.sniper() { SNIPER_RANGE } else { COPS }), ZoomRange(COPS)));
        }
    }
}
