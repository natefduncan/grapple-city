# Optimizations

A general pass over the game for cheap wins that don't change how it plays.

## Done

| What | Where | Effect |
|---|---|---|
| Distance culling (LOD) for small things: people at 170 m, cars 330 m, birds 250 m, cops 240 m, loose debris 115 m, small rubble 180 m | `lod.rs` | Far meshes aren't drawn or put into shadow maps; nothing about movement or collision changes |
| No shadows from specks: birds, debris, small rubble, particles, clouds | `lod.rs`, `particles.rs`, `clouds.rs` | A cheaper shadow pass when shadows are on |
| Street level drawn in 64 m regions; only a region that's dug into is rebuilt, and the far ground is one mesh | `ground.rs` | Craters cost a few hundred quads in one region, not a city-wide rebuild |
| Digging stored sparsely: a 16 m chunk exists only once something digs into it; `ground_height` skips the lookup until the first crater | `ground.rs` | No cost until the first crater; a cheap lookup after |
| Resting rubble and debris skip physics; counts are capped (rubble 450, debris 1500), oldest first | `rubble.rs`, `debris.rs` | Big collapses settle and stop costing |
| Only fast rubble is checked against people, cars and you | `rubble.rs` | Hazard checks scale with what's moving, not what's lying about |
| Boids neighbours found through a coarse grid | `birds.rs` | 180 birds stay linear rather than quadratic |
| Planes, stolen vehicles and the helicopter reuse the car colliders | `planes.rs`, `vehicles.rs`, `police.rs` | One collision list for players, people and rockets |
| Birds sent over the network a batch at a time | `birds.rs` | Network load spread over frames |
| Foliage merged into one mesh per park | `foliage.rs` | About 13 draw calls for every tree, bush and tuft |

## Worth doing next

1. **Animation LOD for pedestrians.** There are 600 skinned, animated people, and every
   one is animated every frame. Pausing or slowing the animation of people beyond about
   80 m, or out of view, would save the most CPU. Change their clips only, never their
   movement.
2. **Fewer pedestrians on low settings.** A menu option to scale `PED_COUNT`, for slower
   machines.
3. **Building impostors or a merged far mesh.** Each lot's buildings are their own
   meshes. Far blocks could share one simplified mesh (boxes without window
   textures), swapped by `VisibilityRange`.
4. **Occlusion culling.** Streets are canyons: most buildings are hidden behind nearer
   ones. Bevy's experimental occlusion culling (on the camera) could skip them.
5. **Share cloud materials.** Each of the 51 clouds has its own material for its fade.
   Bucketing fades into a few shared materials would let them batch.
6. **Fixed-timestep physics.** Rubble, birds and vehicles step with the frame time
   (capped at 0.05 s). A fixed step would make them cheaper to reason about, and keep
   players' copies of rubble closer together.
7. **Spatial hash for people.** Rocket, rubble and car checks loop over all 600 people.
   A grid (like the birds') would cut that when lots is moving.
8. **Cheaper cop pathing.** Cops raycast to you every frame. Every few frames would do.

## A note on frame rate

While building this, the autopilot runs here showed about 4 fps whatever the code. The
same build on older commits gave the same, so the cause was the test machine (the
window was in the background or throttled), not the game. Check the fps in the HUD
when you play.
