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
|----------------------|---------------------------------------------------------|
| Mouse        | Look around (click to capture the mouse)                      |
| Arrow keys   | Look around                                                   |
| Left mouse   | Fire the grappling hook; hold to stay attached                |
| Right mouse  | Reel the rope in or aim the equipped weapon                                              |
| V or mouse back button | Second web (see below); hold to keep it             |
| W A S D      | Run, steer in the air, pump your swing                        |
| Shift        | Sprint                                                        |
| Space        | Jump; wall jump while wall running                            |
| F or middle mouse | Use your weapon: fire, throw or swing (hold for the machine gun) |
| Tab (hold)        | Radial weapon selector: move toward a weapon icon, release Tab |
| Mouse wheel / + / − | Increase or decrease sniper scope zoom while aiming         |
| Left Alt          | Aim the equipped weapon, even while a web is attached     |
| G            | Get into a car, bike, plane, helicopter or boat (planes and helicopters even in flight), or get out |
| R            | Respawn                                                       |
| T            | Talk to the nearest pedestrian (see Pedestrian voices)        |
| Z            | In the air: open / stow the glider (see below)                |
| X            | In the air: open / stow the parachute                         |
| M            | Mute / unmute                                                 |
| F11          | Toggle fullscreen                                             |
| Esc          | Pause menu (see below)                                        |

### Controller

A PS4 DualShock (or Xbox and other controllers) works alongside the keyboard and mouse;
plug it in or pair it over Bluetooth before or while the game is running. No mouse
capture is needed.

| PS4 button   | Action                                                        |
|----------------------|---------------------------------------------------------|
| Left stick   | Run, steer in the air, pump your swing (analog)               |
| Right stick  | Look around                                                   |
| R2           | Fire the grappling hook; hold to stay attached                |
| L2           | Second web (see below); hold to keep it                       |
| Circle       | Reel the rope in or aim the equipped weapon                  |
| Cross (X)    | Jump; wall jump; let go of the rope in the air                |
| L1 or L3     | Sprint                                                        |
| R1           | Use your weapon (hold for machine gun; draw/release bow)       |
| R3           | Radial selector: push the right stick toward an icon, let it go |
| Circle + D-pad up/down | Increase/decrease sniper zoom while aiming               |
| L3 (in the air) | Glider, then parachute, then stow them (see below)         |
| Square       | Get into a car, plane or boat, or get out                   |
| Triangle     | Respawn                                                       |
| Share        | Toggle fullscreen                                             |
| Options      | Pause menu                                                    |

### Second web

L2, or V / the mouse's back thumb button, fires a second rope from the other hand. It
works exactly like the first: hold to stay attached, it swings and reels the same way,
and it can hook people, cars, planes, birds and rubble. With both out, Pip hangs between
the two. Let go of the button (or jump in the air) to release it.

### Glider and parachute

Every Pip carries both (`src/glide.rs`). Open one in mid-air, with no web attached:

- **Glider** (Z): a hang glider that flies where the camera looks, like the planes.
  Look down (or hold W) to dive and pick up speed; look up (or hold S) to flare, trading
  speed for height until it stalls. A and D bank you round. A steady glide covers about
  5.5 m for every metre down, at about 20 m/s. Pip hangs prone under it, and it needs an
  arm to hold the bar.
- **Parachute** (X): pops open with a tug that soaks up however fast you were
  falling, then lets you down at 4.5 m/s. W A S D drift you about.

Press the same key again to stow it, or the other one to swap. On a controller, L3 in
the air steps through them: glider, parachute, stowed (on the ground it still sprints). Both pack away when
you land, catch hold of something with a web, get into a vehicle or die. You can't wall
run or do air tricks with one out, but the bazooka still works. Other players see your
glider or parachute. `GRAPPLE_AUTOPILOT_TEST=glide` glides, then swaps to the parachute,
and logs the glide ratio and sink rate with screenshots.

### Pause menu

Esc (or Options on a controller) opens the menu. The game is multiplayer, so it doesn't
stop time: the world keeps going while you're in it, and Pip just stands there. It has
mouse sensitivity, controller look speed, invert look, field of view, shadow quality,
ambient occlusion, bloom, clouds, fullscreen, how many birds, planes, pedestrians and
cars there are (see Density, below) and pedestrian voices (see below), plus Resume and
Quit. Use the arrow keys / WASD or the d-pad to choose and change, Enter or
Cross to pick, Esc or Circle to go back; or point and click. Settings are saved to
`settings.txt` in the folder you run the game from. The controls list and the stats line
(speed, tricks, mayhem counts, fps) only show while the menu is open; trick names and
lost limbs still pop up during play.

### Density

The **Birds**, **Planes**, **Pedestrians** and **Cars** sliders set how many of each the
city has, as a percentage of the usual 180 birds, 4 planes, 600 pedestrians and 120
cars, in 10% steps: birds up to 300%, planes 400%, pedestrians 200% and cars 250%. Turn
one down and the ones furthest from any player leave; turn it up and more turn up
(`src/density.rs`).

In multiplayer the host's sliders count, because the host runs those things for
everyone. Players who join see the host's numbers in their menu, marked "(host's)",
and can't change them. Their own settings are kept, and apply again when they play alone
or take over as host.

### Pedestrian voices

Pedestrians react out loud when something happens to them: knocked flying by you, a
car or another flying pedestrian, someone bursting apart beside them, or Pip losing a
limb (Pip yells about that too). Nothing is canned: a chat model on
[OpenRouter](https://openrouter.ai/) improvises each line from who the character is
(every pedestrian has a stable name, age, job and temperament) and what just happened,
and [Piper](https://github.com/rhasspy/piper) speaks it on your own machine in that
character's voice (904 to choose from, higher for mice, lower for deer). Lines show as
subtitles too, and take a second or so to arrive.

To set it up:

1. `./fetch-piper.sh` downloads Piper and its voice (about 165 MB) into `assets/piper/`.
2. In the pause menu, pick **OpenRouter key** and paste your key (Ctrl+V), then Enter.
   Or set `OPENROUTER_API_KEY` (or `GRAPPLE_OPENROUTER_KEY`, which `run-windows.sh`
   passes through to Windows). A key typed in the menu is saved in `settings.txt`.
3. **Voice chat model** steps through a few fast, cheap models with left/right; pick it
   to type any OpenRouter model id. Choose a non-reasoning model: reasoning ones are
   slow, and can use up the line's token allowance thinking.

You can also talk to them: walk up to someone and press **T**. Type, Enter to say it,
and they answer out loud (and in the chat box) in character, remembering what's happened
to them today: knock someone flat and then try chatting, and they may not be friendly.
They stop and face you while you talk, and remember the conversation if you come back.
Enter on an empty line or Esc leaves; walking off or knocking them over ends it too.

**Pedestrian voices** turns the reactions off. Each line is one small chat request (a few
hundred tokens in, a dozen out); at most four are in flight at once, and each person
waits a few seconds between lines.

### Air tricks

In the air, with the rope off and not on a wall, pull a trick (one at a time; land
mid-trick and Pip hurries through the rest):

| Key / button         | Trick                                                   |
|----------------------|---------------------------------------------------------|
| Q / D-pad up         | Lily Pad Flip: tucked front flip, ends in a ta-da       |
| E / D-pad left/right | Starfish Roll: splayed-out barrel roll, flutter-kicking |
| C / D-pad down       | Tadpole Twister: double pirouette, flapping like a bird |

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

## Shadows

The sun casts realtime shadows (Bevy's cascaded shadow maps), set in the pause menu:
**Off**, **Low** (1024 px, one cascade, 60 m), **Medium** (2048 px, two cascades, 140 m;
the default) or **High** (4096 px, four cascades, 260 m). On a software renderer they
start off. The city is normally drawn unlit with its lighting baked in, which can't
receive shadows, so with shadows on its materials switch to lit and the sun and ambient
light are rebalanced to look the same (see `src/shadows.rs`).

## Ambient occlusion, bloom and clouds

All three are in the pause menu (see `src/graphics.rs` and `src/clouds.rs`):

- **Ambient occlusion (SSAO)**, Off / Low / Medium (default) / High: soft darkening in
  creases and corners (under awnings, along curbs, where walls meet the ground). It only
  shows on lit surfaces, so while it's on the city is drawn lit, as with shadows.
- **Bloom**, Off / Low (default) / Medium / High: bright things glow, such as the sky,
  car headlights and tail lights, and taxi signs. The camera renders in HDR only while
  it's on.
- **Clouds**, On / Off: low-poly cloud meshes drifting above the tallest towers. Up close
  a cloud fades away, so swinging into one doesn't white out the screen.

SSAO and bloom start off on a software renderer.

## Player model

You play as Pip, a low-poly frog (358 faces) with a 15-bone rig. The source is
`art/pip.blend`; export it to `assets/pip.glb` (glTF binary, +Y up, skins on, only `Pip`
and `Pip_Rig` selected) after editing. Other players' Pips get their own skin colour.
Lost limbs collapse the arm or leg bone and fly off as capsules; on death Pip comes apart
into simple pieces, since a skinned mesh can't be thrown around as debris.

### Animations

`src/anim.rs` cross-fades Pip between five looping clips by what he's doing, for your Pip
and other players' alike:

| Clip   | When                       | What it looks like                                      |
|--------|----------------------------|---------------------------------------------------------|
| Idle   | standing still             | belly-breathing bob, head tilting side to side          |
| Run    | on the ground              | high knees, floppy arms; plays faster the faster you go |
| Sprint | above 14 m/s, wall running | leaning way forward, arms windmilling                   |
| Fall   | in the air, rope off       | arms flapping overhead, legs bicycling                  |
| Swing  | hook out or attached       | right hand up on the rope, left arm waving, legs kicking|

The rope comes out of Pip's right hand. The clips are keyframed by the
`pip_locomotion.py` text block in `art/pip.blend` (helpers in `pip_anim_lib.py`): run both
in Blender's Text Editor to rebuild them, then export with animation mode "NLA Tracks".
`GRAPPLE_AUTOPILOT_TEST=anims` checks idle, run, sprint and fall with screenshots.

## Pedestrians

The city's 600 pedestrians are animals in shirts: mice, foxes and deer, each about 500
triangles of rigid low-poly parts hung on a small rig (no skinning, so they still smash
into debris). Shirts get a random colour per pedestrian. Each species has its own walk
(the mouse scurries with T-rex hands, the fox struts and swishes its tail, the deer
prances with stiff high knees) and they share a windmilling **Flail** for when they're
knocked flying and a **Dazed** wobble for lying on the ground.

The source is `art/animals.blend`. Its text blocks rebuild everything: run
`animal_build.py`, `animal_species.py`, `animal_anim.py` and `animal_clips.py` in order,
then export each `<Animal>_Rig` with its collection to `assets/animals/<animal>.glb`
(animation mode "NLA Tracks").

## Cars

Traffic is a mix of six low-poly models: sedan, taxi (always yellow, with a roof sign),
hatchback, pickup, minibus van and a wedge-shaped sports car with a spoiler. Each part is
its own glTF node named `<Car>_<Part>`, and the game colours it by name: the **Body** gets
a random paint, and Glass, Trim, Light (headlights), Tail (tail lights), Wheel and Sign
get shared materials. Each model has its own collision box (`MODELS` in `traffic.rs`).

The source is `art/cars.blend`. Its `cars.py` text block rebuilds every car; then export
each collection to `assets/cars/<car>.glb`.

## Around the city

- **Minimap** (top right): the expanded map, including the airport, ski resort,
  forest lake, motocross track and beach. Dots show you (white), other players (orange),
  planes and boats (blue), parked planes, and the police (blue cops, a red helicopter).
- **Respawning** puts you at one of ten street corners around the city, chosen at random.
- **Parks** have low-poly trees, bushes and grass, made in code (`foliage.rs`). Trees
  can be destroyed: an explosion near one, a rocket into its leaves, or crashing through
  it at speed knocks the trunk and leaves off as debris and leaves a stump.
- **Particles** (`particles.rs`): dust drifting in the air around you, wind streaks when
  you're going fast, a ring of dust when you land hard, a puff of web where a hook
  strikes, and leaves falling from nearby trees.
- **Juice** (`juice.rs`): the camera shakes with nearby blasts, the view widens with
  speed, a flash for close explosions, recoil when you fire, and a dip when you land.
- **Birds** (`birds.rs`): 180 birds in six flocks, flying by the boids rules, steering
  clear of buildings and the ground. Hook one and it dangles; fly into one and it bursts
  into feathers. More come in at the edge of the map to keep the numbers up.
- **Planes** (`planes.rs`): two aircraft fly airport circuits with takeoffs, approaches,
  landings and taxiing, while the others circle the rooftops. You can hook one (it's
  heavy: mostly it takes you for a ride). A crashed plane or one hit by a rocket is
  replaced after a few seconds.
- **Countryside** (`regions.rs`): the airport is east of town, the snowy ski resort and
  its moving chairlift are northwest, a forest surrounds the lake to the north, and
  a motocross track with jumps and racing bikes lies to the west. The river runs from
  the lake under the city's bridges to the southern beach and marina. Boats travel on
  the lake, river and sea.

### Driving cars, planes and boats

Press G (Square on a controller) next to a car, boat or one of the six planes parked at the
airport terminal east of the city, to get in; press it again to get out. Both moored and moving
boats can be driven. W/S throttle and reverse, A/D steer, Space or Cross brakes. Boats float and stay in
navigable water, including the river under city bridges. Cars: W/S drive
and brake, A/D steer, Space handbrake. Planes fly where the camera looks: W/S throttle,
and they need speed to take off. Both webs and the bazooka still work from inside (the
ropes pull on the vehicle). You can't be hurt inside; if the vehicle is wrecked you're
thrown out where it was. Other players see you as the vehicle (`vehicles.rs`).

### Police

Crime earns infamy, shown as up to five stars top left: firing rockets, stealing
vehicles, knocking people down, splattering them and wrecking cars all add to it. Each
new star sends more cops, who find their way along the streets and fire bazookas once
they can see you. At five stars a helicopter joins in. Cops can be hooked, run over,
blown up or knocked flying; the helicopter takes two rockets. Wipe out the whole
response to escape (the stars clear). Die and they clear too; if the police killed you,
WASTED fills the screen (`police.rs`). Each player has their own police; others see
them.

### Inside the buildings

A building's insides appear once a blast opens it up (`interiors.rs`). Offices are full
of desk pods with monitors and chairs, partitions, filing cabinets, plants, a water
cooler, ceiling lights and, on big floors, a meeting table. Street-level shops have
shelves of goods and a counter. The storeys near each blast get furnished and staffed
with office workers, who are animals in shirts like the pedestrians. Furniture caught in
a blast flies out as debris, and furniture whose floor is blown away falls.

When their building is hit, everyone in it panics: people nearest the blast panic
first. They run for the stairwell in the middle of the building, go down to the street,
burst out of the nearest side and run off. A blast throws or splatters anyone close to
it. Anyone who runs over a hole in the floor falls through: a long fall splatters them,
and a short one leaves them dazed for a moment. You can bowl them over too. Floors
furnished more than 90 seconds after the first hit are empty, because everyone's already
gone.

Furniture is the same in every player's game. The office workers aren't shared: each
game runs its own.

### Rubble and craters

A blast that brings part of a building down breaks it into rubble (`rubble.rs`): real
pieces that fall, settle, can be hooked and swung, and hurt whatever a fast one hits
(you, people, cars, planes, cops). A blast near the ground digs a crater out of it
(`ground.rs`): the ground is columns on a 0.5 m grid in 16 m chunks, and dug regions are
redrawn with blocky dirt walls. Everything falls into the holes. Craters and the
rubble's starting push come out the same in every player's game.

Autopilot tests for these: `GRAPPLE_AUTOPILOT_TEST=planes`, `arsenal`, `steal`, `hijack`, `police`,
`crater`, `trees`, `interiors`, `density` and `glide`. See [OPTIMIZATIONS.md](OPTIMIZATIONS.md) for what's been done to keep the
frame rate up, and what could come next.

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
- **Cars** lose wheels, windows and roof signs when rammed, and break up completely with enough
  damage. A replacement drives in elsewhere a few seconds later.
- **Bazooka:** rockets fly where the crosshair points and explode on whatever they hit.
  The blast knocks down or splatters people, wrecks cars, and throws you (and injures
  you if you're close, so don't fire at a wall you're hugging). You need at least one arm
  to fire; it reloads in under a second.
- **The other weapons** (see `src/arsenal.rs`), picked from the weapon wheel:
  - **Grenades** are thrown in an arc, bounce, and go off after a couple of seconds
    with a rocket-sized blast.
  - **Pistol:** one accurate shot each press. **Machine gun:** hold to fire; it sprays.
  - **Shotgun:** a spray of pellets: brutal up close, weak further off.
  - **Sniper rifle:** slow, but dead straight and a long way; one shot splatters a
    person or wrecks a car. Hold aim for the scope and scroll through four zoom levels,
    from 6× to 48×.
  - **Bow:** hold F, middle mouse or R1 to draw, then release to shoot. Arrows fly
    through the world, drop under gravity and stick into the terrain.
  - **Lightsaber:** swing at anything within reach: people come apart, cars are cut
    open, walls and trees lose a slice. It knocks police rockets back the way they came.

  Bullets knock people down (three hits and they come apart), dent and wreck cars, take
  out the police and the helicopter, and cost other players limbs. Shots are shared, so
  other players see your tracers, arrows, grenades and swings and get hurt by them.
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
  - **Trees** broken by explosions are shared and caught up on like building damage.
    A tree someone crashes through is only seen by players who are already there.
  - **Cars and people:** one game, the host, runs them for everyone and keeps the others
    in step, so the same cars drive the same streets on every screen, and wrecks,
    splatters and towed cars are the same for everyone. The game that's been running
    longest hosts; if it quits, the next one takes over without a hitch. Joining a game
    replaces your own cars and people with the host's.
- Running the game inside WSL2 can't reach other computers, because WSL2 is behind its own
  NAT. Use `run-windows.sh` instead.

Buildings are the same for everyone. Traffic and pedestrians are simulated separately by
each game and aren't kept in step.
