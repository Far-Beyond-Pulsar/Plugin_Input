# Input plugin

Input **actions** (`.inputaction`), input **mappings** (`.inputmap`), an editor
for each, and the runtime that turns keyboards, mice, controllers and steering wheels into
Gamma events scripts and plugins can hear.

## Assets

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

## Editors

* Action editor: settings and the events scripts will hear, triggers and
  modifiers, a timeline that simulates the action against a tap, a hold, a
  double tap or a slow push, the mappings that use it, and problems.
* Mapping editor: the bindings by category (drag to reorder or move, click a
  key or action to change it, "Listen for input" to bind by pressing),
  the project's actions (drag, double-click, or bind with a ready-made set such
  as WASD), details for the selected binding, and problems with one-click fixes.

## Runtime

`PlayerInputComponent` puts a mapping to work on an object. Each frame the
runtime reads keys, mouse buttons, motion and wheel from the event hub, and
controllers and steering wheels (each on a thread of their own), evaluates the active mappings, and
publishes the actions in the `input` namespace:

* `input::Jump.started`, `.ongoing`, `.triggered`, `.completed`, `.canceled`
  with `entity`, `value`, `x`, `y`, `z`, `elapsed`, `triggered_for`; on the
  object's channel when the mapping is on an object, otherwise global.
* `input::ActionStarted` ... `ActionCanceled` for everything at once.
* Commands: `input::AddMapping`, `RemoveMapping`, `SetMappingEnabled`.

Edits to a mapping or action on disk take effect in the running game.

### In a game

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

## Steering wheels

Wheels, pedal sets and shifters are read by a backend of their own
(`src/wheel/`), not by the controller library: on Windows that library reports
nothing at all for a Logitech G29 (no controller listed), and elsewhere it has
no place for pedals or a shifter.

| Platform | Backend | State |
|---|---|---|
| Windows | DirectInput 8, background and non-exclusive, read only | Tried with a Logitech G29 in its PlayStation mode without Logitech's software |
| Linux | `/dev/input/event*`, read only (`input` group) | Type-checked only, never run |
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

**Force feedback** is not implemented and nothing is ever sent to the wheel.
DirectInput can play it (constant, spring, damper and periodic effects), but it
needs the device in exclusive foreground mode, so another program using the
wheel loses it, and it needs a force model in the vehicle simulation to be
worth feeling. Linux has the same through the evdev force feedback interface.

Only one wheel is read at a time. What is read as a wheel is left out of the
controllers.

## Layout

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
