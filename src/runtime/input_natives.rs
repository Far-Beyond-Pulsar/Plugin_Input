//! The `input::` functions of scripts and Blueprints: what a controls menu needs.
//!
//! A menu lists the slots of an action ([`binding_slots`]), shows the key in each
//! ([`bound_key`], [`key_label`]), waits for a press ([`pressed_key`]) and puts it
//! there ([`bind_key`]). The player's choices are kept for the next run.

use pulsar_world_registry::pulsar_script_vm::{Host, NativeBuilder, NativeFn};

use super::driver::{conflict_message, Driver};
use super::with_driver;

/// What the plugin's root registers.
pub fn all() -> Vec<NativeFn> {
    vec![
        binding_slots(),
        bound_key(),
        key_label(),
        pressed_key(),
        bind_key(),
        key_users(),
        binding_conflicts(),
        reset_binding(),
        reset_all_bindings(),
    ]
}

fn node(name: &str, title: &str, doc: &str) -> NativeBuilder {
    NativeFn::builder(name)
        .doc(doc)
        .attr("category", "Input")
        .attr("display_name", title)
}

/// What `ask` answers of this world's input; `None` while it reads none.
fn driver<R>(host: &mut Host<'_>, ask: impl FnOnce(&mut Driver) -> R) -> Option<R> {
    with_driver(host.world(), ask)
}

/// Whether it went well; what went wrong is in the log.
fn done(result: Option<Result<(), String>>) -> bool {
    match result {
        Some(Ok(())) => true,
        Some(Err(error)) => {
            tracing::warn!("input: {error}");
            false
        }
        None => false,
    }
}

fn binding_slots() -> NativeFn {
    node(
        "input::binding_slots",
        "Get Binding Slots",
        "The keys of the action `action` that a player can change, by name: the device and, \
         where it has one, the direction (`Keyboard.Up`, `Gamepad`). Empty for an unknown action.",
    )
    .side_effect_free()
    .params(["action"])
    .build(|host: &mut Host<'_>, action: String| -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        let found = driver(host, |driver| driver.slots(action.trim())).unwrap_or_default();
        for slot in found.into_iter().flat_map(|found| found.slots) {
            if !names.contains(&slot.name) {
                names.push(slot.name);
            }
        }
        names
    })
}

fn bound_key() -> NativeFn {
    node(
        "input::bound_key",
        "Get Bound Key",
        "The key in `slot` of the action `action`, such as `Keyboard.KeyJ`; empty when there is \
         none. An empty `slot` is the first one.",
    )
    .side_effect_free()
    .params(["action", "slot"])
    .build(
        |host: &mut Host<'_>, action: String, slot: String| -> String {
            driver(host, |driver| driver.bound_key(action.trim(), &slot))
                .flatten()
                .unwrap_or_default()
        },
    )
}

fn key_label() -> NativeFn {
    node(
        "input::key_label",
        "Get Key Label",
        "What to call the key `key` on screen: `J` for `Keyboard.KeyJ`. Empty for an unknown key.",
    )
    .pure()
    .params(["key"])
    .build(|key: String| -> String {
        crate::keys::catalog()
            .get(key.trim())
            .map(|key| key.label.clone())
            .unwrap_or_default()
    })
}

fn pressed_key() -> NativeFn {
    node(
        "input::pressed_key",
        "Get Pressed Key",
        "The key, button or stick direction pressed since the last frame, on any device and also \
         in a menu; empty when there is none. Ask every frame while you wait for a key: the first \
         question starts the listening.",
    )
    .side_effect_free()
    .build(|host: &mut Host<'_>| -> String {
        driver(host, Driver::pressed_key)
            .flatten()
            .unwrap_or_default()
    })
}

fn bind_key() -> NativeFn {
    node(
        "input::bind_key",
        "Bind Key",
        "Put `key` in `slot` of the action `action` and keep it for the next run. The action's \
         other keys stay. An empty `slot` is the one on the key's device. False when the slot \
         cannot take the key; the log says why. A key other actions use is bound all the same: \
         ask `Get Binding Conflicts` which.",
    )
    .params(["action", "slot", "key"])
    .build(
        |host: &mut Host<'_>, action: String, slot: String, key: String| -> bool {
            done(driver(host, |driver| {
                let others = driver.bind(action.trim(), &slot, &key)?;
                if let Some(conflict) = conflict_message(action.trim(), key.trim(), &others) {
                    tracing::warn!("input: {conflict}");
                }
                Ok(())
            }))
        },
    )
}

fn key_users() -> NativeFn {
    node(
        "input::key_users",
        "Get Key Users",
        "The actions that use the key `key`, such as `Keyboard.KeyJ`; empty when it is free. \
         A key with a chord or gesture of its own does not count.",
    )
    .side_effect_free()
    .params(["key"])
    .build(|host: &mut Host<'_>, key: String| -> Vec<String> {
        driver(host, |driver| driver.key_users(&key)).unwrap_or_default()
    })
}

fn binding_conflicts() -> NativeFn {
    node(
        "input::binding_conflicts",
        "Get Binding Conflicts",
        "The other actions on a key of the action `action` in the same mapping, as the mapping \
         editor warns about them; empty when there is no conflict.",
    )
    .side_effect_free()
    .params(["action"])
    .build(|host: &mut Host<'_>, action: String| -> Vec<String> {
        driver(host, |driver| driver.conflicts(action.trim())).unwrap_or_default()
    })
}

fn reset_binding() -> NativeFn {
    node(
        "input::reset_binding",
        "Reset Binding",
        "Give the action `action` the keys the game came with again.",
    )
    .params(["action"])
    .build(|host: &mut Host<'_>, action: String| -> bool {
        done(driver(host, |driver| {
            driver.reset_bindings(Some(action.trim()))
        }))
    })
}

fn reset_all_bindings() -> NativeFn {
    node(
        "input::reset_all_bindings",
        "Reset All Bindings",
        "Give every action the keys the game came with again.",
    )
    .build(|host: &mut Host<'_>| -> bool {
        done(driver(host, |driver| driver.reset_bindings(None)))
    })
}
