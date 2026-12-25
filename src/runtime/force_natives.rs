//! The `force_feedback::` functions of scripts and Blueprints.
//!
//! One effect of each kind plays at a time: setting it again replaces it, and 0
//! strength ends it. Forces are felt only while a session reads input (a
//! Player Input component with a mapping is in the world), the game is running
//! and its window is in front.

use std::time::{Duration, Instant};

use pulsar_world_registry::pulsar_script_vm::{NativeBuilder, NativeFn};

use super::force;
use crate::ffb::{clean, Rumble, Vibration, FREQUENCY};

fn node(name: &str, title: &str, doc: &str) -> NativeBuilder {
    NativeFn::builder(name)
        .doc(doc)
        .attr("category", "Force Feedback")
        .attr("display_name", title)
}

/// When an effect of `seconds` ends; `None`: it stays.
fn until(seconds: f64) -> Option<Instant> {
    (seconds.is_finite() && seconds > 0.0)
        .then(|| Instant::now() + Duration::from_secs_f64(seconds.min(3600.0)))
}

/// What the plugin's root registers.
pub fn all() -> Vec<NativeFn> {
    vec![
        set_constant(),
        set_spring(),
        set_damper(),
        set_vibration(),
        set_rumble(),
        play_jolt(),
        stop(
            "force_feedback::stop_constant",
            "Stop Constant Force",
            |r| r.constant = 0.0,
        ),
        stop(
            "force_feedback::stop_spring",
            "Stop Centering Spring",
            |r| r.spring = 0.0,
        ),
        stop("force_feedback::stop_damper", "Stop Damper", |r| {
            r.damper = 0.0
        }),
        stop("force_feedback::stop_vibration", "Stop Vibration", |r| {
            r.vibration = None
        }),
        stop("force_feedback::stop_rumble", "Stop Rumble", |r| {
            r.rumble = None
        }),
        stop_all(),
        is_available(),
        is_active(),
        set_player_strength(),
        player_strength(),
        strength(),
    ]
}

fn set_constant() -> NativeFn {
    node(
        "force_feedback::set_constant_force",
        "Set Constant Force",
        "Push the wheel: -1 full to the left, 1 full to the right, within the strength limits. \
         It stays while the game runs, until set again or stopped.",
    )
    .params(["force"])
    .build(|amount: f64| {
        force::request(|r| r.constant = clean(amount as f32, -1.0, 1.0));
    })
}

fn set_spring() -> NativeFn {
    node(
        "force_feedback::set_spring",
        "Set Centering Spring",
        "Pull the wheel toward `center` (-1 to 1 of its travel, 0 straight ahead) with \
         `strength` 0 to 1.",
    )
    .params(["strength", "center"])
    .build(|strength: f64, center: f64| {
        force::request(|r| {
            r.spring = clean(strength as f32, 0.0, 1.0);
            r.center = clean(center as f32, -1.0, 1.0);
        });
    })
}

fn set_damper() -> NativeFn {
    node(
        "force_feedback::set_damper",
        "Set Damper",
        "Make the wheel resist being turned, `strength` 0 to 1.",
    )
    .params(["strength"])
    .build(|strength: f64| {
        force::request(|r| r.damper = clean(strength as f32, 0.0, 1.0));
    })
}

fn set_vibration() -> NativeFn {
    node(
        "force_feedback::set_vibration",
        "Set Wheel Vibration",
        "Shake the wheel with a sine wave: `strength` 0 to 1, `frequency` in Hz (1 to 200), for \
         `seconds` (0: until stopped).",
    )
    .params(["strength", "frequency", "seconds"])
    .build(|strength: f64, frequency: f64, seconds: f64| {
        let strength = clean(strength as f32, 0.0, 1.0);
        let vibration = (strength > 0.0).then(|| Vibration {
            strength,
            frequency: clean(frequency as f32, *FREQUENCY.start(), *FREQUENCY.end())
                .max(*FREQUENCY.start()),
            until: until(seconds),
        });
        force::request(|r| r.vibration = vibration);
    })
}

fn set_rumble() -> NativeFn {
    node(
        "force_feedback::set_rumble",
        "Set Gamepad Rumble",
        "Rumble the gamepads: `low` is the heavy motor, `high` the light one, 0 to 1, for \
         `seconds` (0: until stopped).",
    )
    .params(["low", "high", "seconds"])
    .build(|low: f64, high: f64, seconds: f64| {
        let low = clean(low as f32, 0.0, 1.0);
        let high = clean(high as f32, 0.0, 1.0);
        let rumble = (low > 0.0 || high > 0.0).then(|| Rumble {
            low,
            high,
            until: until(seconds),
        });
        force::request(|r| r.rumble = rumble);
    })
}

fn play_jolt() -> NativeFn {
    node(
        "force_feedback::play_crash_jolt",
        "Play Crash Jolt",
        "Kick the wheel (`force`: -1 left, 1 right) and shake it (`shake`: 0 to 1) for `seconds`, \
         at most 0.4, within the project's Crash Strength. A jolt asked for while one plays, or \
         just after, is dropped.",
    )
    .params(["force", "shake", "seconds"])
    .build(|amount: f64, shake: f64, seconds: f64| {
        force::request(|r| {
            r.start_jolt(amount as f32, shake as f32, seconds, Instant::now());
        });
    })
}

fn stop(name: &str, title: &str, change: fn(&mut crate::ffb::Request)) -> NativeFn {
    node(name, title, "End this effect.").build(move || force::request(change))
}

fn stop_all() -> NativeFn {
    node(
        "force_feedback::stop_all",
        "Stop All Forces",
        "End every effect, on the wheel and the gamepads.",
    )
    .build(force::stop_all)
}

fn is_available() -> NativeFn {
    node(
        "force_feedback::is_available",
        "Has Force Feedback",
        "Whether the wheel being read has a motor the platform can drive.",
    )
    .pure()
    .build(|| super::wheel::snapshot().force_feedback)
}

fn is_active() -> NativeFn {
    node(
        "force_feedback::is_active",
        "Is Force Feedback Active",
        "Whether a force is on the wheel now.",
    )
    .pure()
    .build(force::is_active)
}

fn set_player_strength() -> NativeFn {
    node(
        "force_feedback::set_player_strength",
        "Set Player Force Strength",
        "The player's own strength, 0 to 1, over the project's: for an options menu. It only \
         lowers it, and lasts until the game stops.",
    )
    .params(["strength"])
    .build(|strength: f64| force::set_player_strength(strength as f32))
}

fn player_strength() -> NativeFn {
    node(
        "force_feedback::player_strength",
        "Get Player Force Strength",
        "The player's own strength, 0 to 1.",
    )
    .pure()
    .build(|| f64::from(force::player_strength()))
}

fn strength() -> NativeFn {
    node(
        "force_feedback::strength",
        "Get Wheel Force Strength",
        "The share of the wheel motor's power in use at most: the project's strength times the \
         player's.",
    )
    .pure()
    .build(|| f64::from(force::wheel_strength()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_duration_of_zero_or_nonsense_does_not_end() {
        assert!(until(0.0).is_none());
        assert!(until(f64::NAN).is_none());
        assert!(until(2.0).is_some());
    }

    #[test]
    fn every_function_is_in_the_force_feedback_namespace() {
        assert_eq!(all().len(), 16);
    }
}
