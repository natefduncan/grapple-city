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
| R            | Respawn                                                       |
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
| Triangle     | Respawn                                                       |
| Share        | Toggle fullscreen                                             |

### Air tricks

In the air, with the rope off and not on a wall, pull a trick (one at a time; land
mid-trick and Pip hurries through the rest):

| Key / button | Trick                                                         |
|--------------|---------------------------------------------------------------|
| Q / Square   | Lily Pad Flip: tucked front flip, ends in a ta-da             |
| E / Circle   | Starfish Roll: splayed-out barrel roll, flutter-kicking       |
| F / R1       | Tadpole Twister: double pirouette, flapping like a bird       |

The animations are actions on Pip's rig in `art/pip.blend`, one NLA track each, exported
into `assets/pip.glb` (animation mode "NLA Tracks"). `GRAPPLE_AUTOPILOT_TEST=tricks`
runs through them and saves screenshots.

Stick dead zone and look speed are `STICK_DEADZONE` in `src/pad.rs` and `PAD_LOOK_SPEED`
in `src/main.rs`.

## Sky

The sky is `assets/sky.png`, an equirectangular panorama (a 2:1 image, the layout most
downloadable skies come in). The game turns it into a cubemap when it starts and matches
the fog to the colour just above the horizon. Swap in any other 2:1 PNG to change it;
if the file is missing the game falls back to a flat sky. `cargo run` finds `assets/` in
the project folder; to run the `.exe` on its own, keep an `assets/` folder next to it.

## Player model

You play as Pip, a low-poly frog (358 faces) with a 15-bone rig. The source is
`art/pip.blend`; export it to `assets/pip.glb` (glTF binary, +Y up, skins on, only `Pip`
and `Pip_Rig` selected) after editing. Other players' Pips get their own skin colour.
Lost limbs collapse the arm or leg bone and fly off as capsules; on death Pip comes apart
into simple pieces, since a skinned mesh can't be thrown around as debris.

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

Tuning constants are at the top of `src/injury.rs`, `src/pedestrians.rs` and
`src/traffic.rs`.

## Multiplayer (LAN)

Start the game on two or more computers on the same network and they find each other
automatically; the HUD shows how many players are connected. There's no host: every game
is an equal peer.

- On Windows, allow the game through the firewall (private networks) when asked.
- The game uses UDP ports 47777–47780, so up to four copies can run on one machine.
- If players can't see each other (some networks block broadcasts), list the other
  computers explicitly: `GRAPPLE_PEERS=192.168.1.20,other-pc`.
- `GRAPPLE_OFFLINE=1` turns networking off.
- Running the game inside WSL2 can't reach other computers, because WSL2 is behind its own
  NAT. Use `run-windows.sh` instead.

Buildings are the same for everyone. Traffic and pedestrians are simulated separately by
each game and aren't kept in step.
