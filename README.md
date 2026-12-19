# grapple-city

A low-fi prototype of swinging through a city with a grappling hook, built with
[Bevy](https://bevyengine.org/) 0.20. Supports peer-to-peer multiplayer over a LAN.

## Building

You need a recent stable Rust toolchain (edition 2024) from [rustup](https://rustup.rs/).

### Windows

```sh
cargo run --release
```

### Linux

Install Bevy's system dependencies first (Debian/Ubuntu shown; see
[Bevy's Linux guide](https://github.com/bevyengine/bevy/blob/main/docs/linux_dependencies.md)
for other distros):

```sh
sudo apt install g++ pkg-config libx11-dev libasound2-dev libudev-dev libxkbcommon-x11-0 libwayland-dev libxkbcommon-dev
```

On ARM64 Linux (`aarch64-unknown-linux-gnu`), `.cargo/config.toml` links with clang and
[mold](https://github.com/rui314/mold) for faster builds, so install them as well:

```sh
sudo apt install clang mold
```

Then:

```sh
cargo run --release
```

### From WSL, running natively on Windows

Under WSL the game falls back to a slow software renderer and can't lock the mouse.
`run-windows.sh` cross-compiles a Windows build from WSL and launches it on Windows,
where it gets the real GPU:

```sh
rustup target add aarch64-pc-windows-msvc
cargo install cargo-xwin
./run-windows.sh            # dev build
./run-windows.sh --release  # optimised build
```

The script targets ARM64 Windows; change `TARGET` in it to `x86_64-pc-windows-msvc` for
an x86-64 PC. `cargo-xwin` downloads Microsoft's CRT and Windows SDK on first use, which
means accepting Microsoft's licence. Any `GRAPPLE_*` environment variables are passed
through to the game.

### Tests

```sh
cargo test
```

## Controls

| Input        | Action                                                        |
|--------------|---------------------------------------------------------------|
| Mouse        | Look around (click to capture the mouse, Esc to release)      |
| Arrow keys   | Look around                                                   |
| Left mouse   | Fire the grappling hook; hold to stay attached                |
| Right mouse  | Reel the rope in                                              |
| W A S D      | Run, steer in the air, pump your swing                        |
| Shift        | Sprint                                                        |
| Space        | Jump; wall jump while wall running                            |
| F or middle mouse | Fire the bazooka (works while swinging)                  |
| R            | Respawn                                                       |
| M            | Mute / unmute                                                 |
| F11          | Toggle fullscreen                                             |

### Controller

A PS4 DualShock (or Xbox and other controllers) works alongside the keyboard and mouse;
plug it in or pair it over Bluetooth before or while the game is running. No mouse
capture is needed.

| PS4 button   | Action                                                        |
|--------------|---------------------------------------------------------------|
| Left stick   | Run, steer in the air, pump your swing (analog)               |
| Right stick  | Look around                                                   |
| R2           | Fire the grappling hook; hold to stay attached                |
| L2           | Reel the rope in                                              |
| Cross (X)    | Jump; wall jump; let go of the rope in the air                |
| L1 or L3     | Sprint                                                        |
| R1           | Fire the bazooka                                              |
| Triangle     | Respawn                                                       |
| Share        | Toggle fullscreen                                             |

Stick dead zone and look speed are `STICK_DEADZONE` in `src/pad.rs` and `PAD_LOOK_SPEED`
in `src/main.rs`.

## Sky

The sky is `assets/sky.png`, an equirectangular panorama (a 2:1 image, the layout most
downloadable skies come in). The game turns it into a cubemap when it starts and matches
the fog to the colour just above the horizon. Swap in any other 2:1 PNG to change it;
if the file is missing the game falls back to a flat sky. `cargo run` finds `assets/` in
the project folder; to run the `.exe` on its own, keep an `assets/` folder next to it.

## Sound

Every sound effect is synthesised in code when the game starts (`src/sound.rs`), so
there are no audio files. You hear the hook firing, biting and letting go, the rope
reeling in, footsteps and wall runs, landings and crashes, lost limbs, wind that rises
with your speed, rockets, explosions, collapsing buildings, crunching and wrecked cars,
and splattered pedestrians. Sounds out in the city pan and fade with distance from the
camera. M mutes; `GRAPPLE_MUTE=1` starts the game muted.

To listen to the effects outside the game, write them out as WAV files:

```sh
GRAPPLE_SOUND_DUMP=/some/folder cargo test dump_wavs -- --ignored
```

Under WSL there is usually no audio device, so the game is silent there; use
`run-windows.sh` to hear it.

## Destruction

- **You:** crash into a building, car or person too fast and a limb comes off; much too
  fast and you die and come apart, then respawn after 4 seconds (or press R). Only speed
  *into* the thing you hit counts, so grazing walls and wall running are safe. Landings
  and people are more forgiving than side-on crashes. With one leg you run and jump less,
  with none you crawl; with no arms you can't use the grappling hook.
- **Pedestrians** break apart from one very hard hit, or after being knocked down
  (or slammed into walls or the street) three times. Someone new appears elsewhere.
- **Cars** lose wheels and their cabin when rammed, and break up completely with enough
  damage. A replacement drives in elsewhere a few seconds later.
- **Bazooka:** rockets fly where the crosshair points and explode on whatever they hit.
  The blast knocks down or splatters people, wrecks cars, and throws you (and injures
  you if you're close, so don't fire at a wall you're hugging). You need at least one arm
  to fire; it reloads in under a second.
- **Grappling people and cars:** the hook catches people and cars as well as buildings.
  The rope then pulls on both ends, the lighter one more. People are lighter than you,
  so hooking someone yanks them off their feet; reel them in (right mouse / L2) or leap
  and swing them about (into a wall, if you're feeling mean). Cars are heavier than you,
  so a passing car mostly drags you along behind it. A car you pull on leaves the
  traffic for good and rolls, skids and tumbles under physics; a replacement joins the
  traffic elsewhere. Let go as usual.
- **Buildings** are smooth boxes until the first rocket hits a block. That block then
  becomes 0.5 m voxels: each blast blows a ragged hole, and anything no longer connected
  to the ground (say, a building whose ground floor you've blown out all the way round)
  breaks into chunks and falls. Collision follows the holes, so you can fly through them.

Tuning constants are at the top of `src/injury.rs`, `src/pedestrians.rs`,
`src/traffic.rs`, `src/weapons.rs` and `src/tow.rs`; the voxel size is `VOXEL` in `src/voxels.rs`.

## Multiplayer (LAN)

Start the game on two or more computers on the same network and they find each other
automatically; the HUD shows how many players are connected. There's no host: every game
is an equal peer.

- On Windows, allow the game through the firewall (private networks) when asked.
- The game uses UDP ports 47777–47780, so up to four copies can run on one machine.
- If players can't see each other (some networks block broadcasts), list the other
  computers explicitly: `GRAPPLE_PEERS=192.168.1.20,other-pc`.
- `GRAPPLE_OFFLINE=1` turns networking off.
- Destruction is shared:
  - **Buildings:** rockets and explosions are shared, so everyone sees the same holes.
    Someone who joins later (or two games that were played separately and then find each
    other) catch up on all the damage within a second or two.
  - **Cars and people:** one game, the host, runs them for everyone and keeps the others
    in step, so the same cars drive the same streets on every screen, and wrecks,
    splatters and towed cars are the same for everyone. The game that's been running
    longest hosts; if it quits, the next one takes over without a hitch. Joining a game
    replaces your own cars and people with the host's.
- Running the game inside WSL2 can't reach other computers, because WSL2 is behind its own
  NAT. Use `run-windows.sh` instead.

Buildings are the same for everyone. Traffic and pedestrians are simulated separately by
each game and aren't kept in step.
