# Input

Decide what keyboards, mice, controllers and steering wheels do in your game. You name the things a player can do, such as jumping, bind controls to them, and your Blueprints listen for those names.

## Get started

1. In Files, right-click and choose **New > Input > Input Action** for something the player can do.
2. Choose **New > Input > Input Mapping**, add the action and bind a key to it.
3. Add a **PlayerInputComponent** to an object and choose your mapping in **Mapping**.
4. In a Blueprint, add the event of your action, for example **On input::Jump.triggered**.

The guide [Input actions and mappings](https://github.com/Far-Beyond-Pulsar/docs/blob/main/public/docs/guides/game-dev/input-actions.md) walks through one example.

The plugin comes with Pulsar and is on by default, so there is nothing to add to your project. To turn it off for a project, add this to the project's `Pulsar.toml`:

```toml
[plugins]
"pulsar.input" = false
```

## What you need

- The Pulsar editor.
- A controller or steering wheel only if your game uses one. Steering wheels are read on Windows and Linux, not on macOS. On Linux your user must be in the `input` group.

## Limits

- There are no player numbers for controllers, so local multiplayer with one controller for each player does not work.
- Text fields in a game cannot take text that needs an input method, such as Chinese, Japanese or Korean.
- Only some wheel setups have been tried on hardware. Read [Steering wheels](#steering-wheels) and [Force feedback](#force-feedback) before you rely on them.

## For developers

Input **actions** (`.inputaction`), input **mappings** (`.inputmap`), an editor
for each, and the runtime that turns keyboards, mice, controllers and steering wheels into
Gamma events scripts and plugins can hear.

### Assets

**Action**: something the player can do. It says what it reports (on/off, a
number, a 2D or 3D direction), how the value is reshaped (modifiers: dead zone,
scale, negate, swizzle, smooth, response curve, clamp) and when it fires
(triggers: down, pressed, released, hold, hold and release, tap, pulse, double
tap, chorded with another action).

**Mapping**: binds keys to actions. Each entry binds one key and one action;
entries are sorted into categories for the person editing. An entry can carry
its own triggers and modifiers. A mapping has a priority; a higher one sees
input first, and actions that consume input hide their keys from lower ones.

Both files carry a stable `id`. A mapping refers to an action by that id (with
the path it was at as a hint), so renaming or moving an action breaks nothing.

### Editors

* Action editor: settings and the events scripts will hear, triggers and
  modifiers, a timeline that simulates the action against a tap, a hold, a
  double tap or a slow push, the mappings that use it, and problems.
* Mapping editor: the bindings by category (drag to reorder or move, click a
  key or action to change it, "Listen for input" to bind by pressing),
  the project's actions (drag, double-click, or bind with a ready-made set such
  as WASD), details for the selected binding, and problems with one-click fixes.

### Runtime

`PlayerInputComponent` puts a mapping to work on an object. Each frame the
runtime reads keys, mouse buttons, motion and wheel from the event hub, and
controllers and steering wheels (each on a thread of their own), evaluates the active mappings, and
publishes the actions in the `input` namespace:

* `input::Jump.started`, `.ongoing`, `.triggered`, `.completed`, `.canceled`
  with `entity`, `value`, `x`, `y`, `z`, `elapsed`, `triggered_for`; on the
  object's channel when the mapping is on an object, otherwise global.
* `input::ActionStarted` ... `ActionCanceled` for everything at once.
* Commands: `input::AddMapping`, `RemoveMapping`, `SetMappingEnabled`, `RebindAction`.
* Every controller change is also published as the engine event `ControllerChanged`
  (`control`, `value`), in every input mode, so widgets can be moved through with a pad
  while gameplay input is not read.
* Every connected controller drives the same keys (the last to change wins). Unplugging
  one releases only what it held. **Beta limit:** there is no player index or device
  ownership, so local multiplayer with a device per player is not supported.
* While a game's text field has the focus (`GameplayKeyboardTaken`), keyboard keys read
  released, so typing fires no action. The mouse, controllers and wheels work as before.

#### The player's keys

A controls menu changes one *slot* of an action: a key, named by its device and the
direction it gives (`Keyboard.Up`, `Gamepad`; `Keyboard.2` for a second key that does the
same). The functions are in the palette category Input: `input::binding_slots`, `bound_key`,
`key_label`, `pressed_key` (what the player just pressed, in a menu too), `bind_key`,
`key_users` (the actions on a key), `binding_conflicts`, `reset_binding` and
`reset_all_bindings`. A slot takes a key of the same width on the same
device; the keyboard and the mouse count as one. A choice holds in every mapping that binds
the action, and is kept in `player_keys.json` in the player's folder (`runtime::bindings`).

Edits to a mapping or action on disk take effect in the running game.

#### In a game

The game runtime (`pulsar_game`) links this crate without its `editor` feature, so a
game carries the runtime and no GPUI. The level names a mapping (`player_input_mapping`
in World Settings); when the player's controller possesses its character the game
attaches a `PlayerInputComponent` with it to the character, so the character's
Blueprint handles `input::Move.triggered` with `Self` scope (`.agents/TRAITS.md`,
"Input and possession"). A host uses:

* `runtime::events::declare_project_events(hub, root)`: register every action's events
  up front, so a class can subscribe whichever loads first (a mapping registers its own
  actions only once it is active);
* `runtime::set_world_project_root(world, root)`: where a world's mappings are found,
  per world (otherwise `PULSAR_PROJECT_ROOT`, then the working directory);
* `runtime::end_session(world)`: release the world's listeners on the hub and its
  controller thread when the game ends.

### Text input

This plugin reports keys, not typed text. **Beta limit:** text fields in a game's UI have no
IME, so text that needs one (Chinese, Japanese, Korean) cannot be typed into them.

### Steering wheels

Wheels, pedal sets and shifters are read by a backend of their own
(`src/wheel/`), not by the controller library: on Windows that library reports
nothing at all for a Logitech G29 (no controller listed), and elsewhere it has
no place for pedals or a shifter.

| Platform | Backend | State |
|---|---|---|
| Windows | DirectInput 8; read non-exclusively, taken exclusively only while forces play | Reading tried with a G29 without Logitech's software, forces with G HUB running |
| Linux | `/dev/input/event*` (`input` group), forces through evdev FF | Force feedback never compiled or run |
| macOS, others | none | No wheel is read |

| Wheel | Layout | State |
|---|---|---|
| Logitech G29 (PS3/PS4/PS5 compatible) | own | Device, axes and button count read on hardware; which pedal is which axis follows the HID descriptor and Linux's `hid-logitech`; button numbers from that layout |
| Logitech G923 (PlayStation), G920, G923 (Xbox), with Logitech's driver (a slider axis) | own | Untested code |
| Logitech G25, G27, Driving Force GT and Pro | own pedals, generic buttons | Untested code |
| Anything else (Thrustmaster, Fanatec, Moza, unbranded) | generic: steering X, pedals on the other axes, their rest ends learned as they move | Untested code |

A generic wheel that puts a pedal on the wrong axis is corrected with the axis
settings; its buttons and axes can always be bound by number.

**Keys** (`Wheel.` in the key picker, and "Listen for input"): `Steering`
(-1..1), `Throttle`, `Brake`, `Clutch` (0..1), `Gear` (-1 reverse, 0 neutral,
1..7), `Gear1`..`Gear7`, `GearReverse`, `PaddleLeft`, `PaddleRight`,
`FaceBottom`/`Right`/`Left`/`Top`, `L2`, `R2`, `L3`, `R3`, `Select`, `Start`,
`Guide`, `Plus`, `Minus`, `DialClockwise`, `DialCounterClockwise`, `Enter`,
`HatUp`/`Down`/`Left`/`Right`, `Hat` (X, Y), `Button1`..`Button32`,
`Axis1`..`Axis8` (as the device reports them).

**Script and Blueprint functions** (palette category Steering Wheel):
`wheel::is_connected`, `device_name`, `layout_name`, `steering`, `angle`,
`throttle`, `brake`, `clutch`, `gear`, `gear_label`, `hat_x`, `hat_y`,
`is_button_down`, `control`, `raw_axis`, `pressed_text`, `calibrate_center`.
They answer while a session reads input, which it does once a Player Input
component with a mapping is in the world.

**Settings** (Project Settings > Input > Steering Wheel): on/off, wheel range
and steering lock in degrees, steering dead zone and center, pedal dead zone
and full-travel points, combined pedals, an axis override for each control,
and the device to read when there are several. A running game takes a change
at once. `wheel::calibrate_center` sets the center until the game stops.

Only one wheel is read at a time. What is read as a wheel is left out of the
controllers.

### Force feedback

Wheels (DirectInput on Windows, evdev on Linux) play a constant force, a
centering spring, a damper and a periodic vibration; gamepads rumble (XInput,
evdev). The effects were tried on a Logitech G29; rumble has never been run.

**Script and Blueprint functions** (palette category Force Feedback, namespace
`force_feedback::`): `set_constant_force`, `set_spring`, `set_damper`,
`set_vibration`, `set_rumble`, `play_crash_jolt`, `stop_constant`, `stop_spring`,
`stop_damper`, `stop_vibration`, `stop_rumble`, `stop_all`, `is_available`,
`is_active`, `set_player_strength`, `player_strength`, `strength`. Forces play
while a session reads input and the game's window is in front.

**Settings** (Project Settings > Input > Force Feedback): on/off, **Wheel
Strength** (0.3 by default), **Crash Strength** (0.6), gamepad rumble strength
and inverting the constant force. The player's strength only lowers them.

**Limits**, since a wheel is a motor next to a person:

* The effects together never ask for more than the strength.
* A force that starts or comes back fades in over 0.3 s.
* The exception to the strength and the fade is a crash jolt
  (`play_crash_jolt`): it has Crash Strength, no fade, lasts at most 0.4 s, dies
  away, and another starts only 0.3 s after it ends, after a stop too.
* No tick from the game for 250 ms (a stall, a pause, a menu) silences the
  devices, as do losing focus (Windows only), leaving the level and ending the
  session. A lost wheel is not started again by itself.
* A rumble ends when the pads that were shaking are disconnected, and one
  plugged back in stays still until asked again.
* An effect expires on a wheel after 0.5 s unless sent again, so a killed
  process leaves none on. XInput rumble has no such expiry.

### Layout

Everything but `editor` is GPUI-free: `keys`, `model`, `library`, `runtime`,
`preview`. The `editor` feature (off by default; the defaults are only `gamepad`) adds
the editors, the file types, the editor provider and the `EditorPlugin`; without it the
crate builds none of GPUI, `ui`, `plugin_editor_api` or `plugin_manager`.

The crate (`input_plugin`) is the plugin's root crate, and its only one:
`src/registrations.rs` is the one place it submits what it contributes (the
`PlayerInputComponent` class, the input runtime's component tick and, with
`editor`, the editor provider). A game links it without `editor`; the editor links it
with `editor` and `builtin`; a DLL build (`editor` without `builtin`) exports
`InputPlugin` through `export_plugin!`.
