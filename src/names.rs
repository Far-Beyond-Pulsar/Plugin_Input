//! The fixed English names of the input model and of the editors' undo steps,
//! in the current language. Built with and without the editor.
//!
//! The model and the undo history keep the English text; it is translated
//! where it is drawn, so a change of language also applies to steps already
//! in the history.

use rust_i18n::t;

/// `(the English name, its translation key)`.
const NAMES: &[(&str, &str)] = &[
    (
        "You pull the right trigger slowly from rest at 0.2 s to full at 1.7 s.",
        "Input.Name.Preview.RampStory",
    ),
    ("Space key, down or up", "Input.Name.Preview.SpaceKey"),
    ("Change triggers", "Input.Name.Undo.ChangeTriggers"),
    ("Change modifiers", "Input.Name.Undo.ChangeModifiers"),
    ("Fix problem", "Input.Name.Undo.FixProblem"),
    ("Fix all problems", "Input.Name.Undo.FixAllProblems"),
    ("New action id", "Input.Name.Undo.NewActionId"),
    ("Change value type", "Input.Name.Undo.ChangeValueType"),
    ("Rename script name", "Input.Name.Undo.RenameScriptName"),
    ("Change description", "Input.Name.Undo.ChangeDescription"),
    ("Change threshold", "Input.Name.Undo.ChangeThreshold"),
    ("Change consume input", "Input.Name.Undo.ChangeConsumeInput"),
    (
        "Change trigger when paused",
        "Input.Name.Undo.ChangeTriggerWhenPaused",
    ),
    ("Change note", "Input.Name.Undo.ChangeNote"),
    ("Replace contents", "Input.Name.Undo.ReplaceContents"),
    (
        "Change binding triggers",
        "Input.Name.Undo.ChangeBindingTriggers",
    ),
    (
        "Change binding modifiers",
        "Input.Name.Undo.ChangeBindingModifiers",
    ),
    ("Change priority", "Input.Name.Undo.ChangePriority"),
    ("Add binding", "Input.Name.Undo.AddBinding"),
    ("Remove binding", "Input.Name.Undo.RemoveBinding"),
    ("Duplicate binding", "Input.Name.Undo.DuplicateBinding"),
    ("Move binding", "Input.Name.Undo.MoveBinding"),
    ("Change key", "Input.Name.Undo.ChangeKey"),
    ("Change action", "Input.Name.Undo.ChangeAction"),
    (
        "Enable or disable binding",
        "Input.Name.Undo.EnableOrDisableBinding",
    ),
    ("Add bindings", "Input.Name.Undo.AddBindings"),
    ("Add category", "Input.Name.Undo.AddCategory"),
    ("Rename category", "Input.Name.Undo.RenameCategory"),
    ("Remove category", "Input.Name.Undo.RemoveCategory"),
    ("Move category", "Input.Name.Undo.MoveCategory"),
    ("Start over", "Input.Name.Undo.StartOver"),
    ("Digital (on / off)", "Input.Name.ValueType.DigitalOnOff"),
    ("Axis 1D (number)", "Input.Name.ValueType.Axis1DNumber"),
    ("Axis 2D (X, Y)", "Input.Name.ValueType.Axis2DXY"),
    ("Axis 3D (X, Y, Z)", "Input.Name.ValueType.Axis3DXYZ"),
    (
        "Pressed or not. Jump, fire, interact.",
        "Input.Name.ValueType.PressedOrNotJumpFireInteract",
    ),
    (
        "A single number. A trigger pull, zoom, throttle.",
        "Input.Name.ValueType.ASingleNumberATriggerPullZoomThrottle",
    ),
    (
        "Two numbers. Movement and look.",
        "Input.Name.ValueType.TwoNumbersMovementAndLook",
    ),
    (
        "Three numbers. Flying, a direction in space.",
        "Input.Name.ValueType.ThreeNumbersFlyingADirectionInSpace",
    ),
    ("Down", "Input.Name.Trigger.Down"),
    ("Pressed", "Input.Name.Trigger.Pressed"),
    ("Released", "Input.Name.Trigger.Released"),
    ("Hold", "Input.Name.Trigger.Hold"),
    ("Hold and release", "Input.Name.Trigger.HoldAndRelease"),
    ("Tap", "Input.Name.Trigger.Tap"),
    ("Pulse", "Input.Name.Trigger.Pulse"),
    ("Double tap", "Input.Name.Trigger.DoubleTap"),
    ("Chorded", "Input.Name.Trigger.Chorded"),
    (
        "Fires every frame the input is held.",
        "Input.Name.Trigger.FiresEveryFrameTheInputIsHeld",
    ),
    (
        "Fires once when the input goes down.",
        "Input.Name.Trigger.FiresOnceWhenTheInputGoesDown",
    ),
    (
        "Fires once when the input comes up.",
        "Input.Name.Trigger.FiresOnceWhenTheInputComesUp",
    ),
    (
        "Fires once the input has been held long enough.",
        "Input.Name.Trigger.FiresOnceTheInputHasBeenHeldLongEnough",
    ),
    (
        "Fires on release, if it was held long enough.",
        "Input.Name.Trigger.FiresOnReleaseIfItWasHeldLongEnough",
    ),
    (
        "Fires on release, if it was a quick press.",
        "Input.Name.Trigger.FiresOnReleaseIfItWasAQuickPress",
    ),
    (
        "Fires repeatedly at an interval while held.",
        "Input.Name.Trigger.FiresRepeatedlyAtAnIntervalWhileHeld",
    ),
    (
        "Fires on a quick second press.",
        "Input.Name.Trigger.FiresOnAQuickSecondPress",
    ),
    (
        "Only fires while another action is firing.",
        "Input.Name.Trigger.OnlyFiresWhileAnotherActionIsFiring",
    ),
    ("Dead zone", "Input.Name.Modifier.DeadZone"),
    ("Scale", "Input.Name.Modifier.Scale"),
    ("Negate", "Input.Name.Modifier.Negate"),
    ("Swizzle", "Input.Name.Modifier.Swizzle"),
    ("Smooth", "Input.Name.Modifier.Smooth"),
    ("Response curve", "Input.Name.Modifier.ResponseCurve"),
    ("Clamp", "Input.Name.Modifier.Clamp"),
    (
        "Ignore small values such as stick drift.",
        "Input.Name.Modifier.IgnoreSmallValuesSuchAsStickDrift",
    ),
    (
        "Multiply each component, e.g. for sensitivity.",
        "Input.Name.Modifier.MultiplyEachComponentEGForSensitivity",
    ),
    (
        "Flip the sign of chosen components.",
        "Input.Name.Modifier.FlipTheSignOfChosenComponents",
    ),
    (
        "Reorder components, e.g. send a key's X to Y.",
        "Input.Name.Modifier.ReorderComponentsEGSendAKeySXToY",
    ),
    (
        "Ease toward the target instead of jumping.",
        "Input.Name.Modifier.EaseTowardTheTargetInsteadOfJumping",
    ),
    (
        "Make small movements finer.",
        "Input.Name.Modifier.MakeSmallMovementsFiner",
    ),
    (
        "Keep each component within a range.",
        "Input.Name.Modifier.KeepEachComponentWithinARange",
    ),
    ("Exponential", "Input.Name.Curve.Exponential"),
    ("Quadratic", "Input.Name.Curve.Quadratic"),
    ("Cubic", "Input.Name.Curve.Cubic"),
    ("Smooth step", "Input.Name.Curve.SmoothStep"),
    ("Keyboard", "Input.Name.Device.Keyboard"),
    ("Mouse", "Input.Name.Device.Mouse"),
    ("Gamepad", "Input.Name.Device.Gamepad"),
    ("Wheel", "Input.Name.Device.Wheel"),
    ("Touch", "Input.Name.Device.Touch"),
    ("Button", "Input.Name.Device.Button"),
    ("1D axis", "Input.Name.Device.1DAxis"),
    ("2D axis", "Input.Name.Device.2DAxis"),
    ("Slow push", "Input.Name.Preview.SlowPush"),
    (
        "A key pressed and released after 0.1 seconds",
        "Input.Name.Preview.AKeyPressedAndReleasedAfter01Seconds",
    ),
    (
        "A key held for a second",
        "Input.Name.Preview.AKeyHeldForASecond",
    ),
    (
        "Two taps, 0.15 seconds apart",
        "Input.Name.Preview.TwoTaps015SecondsApart",
    ),
    (
        "A trigger pulled from rest to full over a second and a half",
        "Input.Name.Preview.ATriggerPulledFromRestToFullOverASecondAndAHalf",
    ),
    (
        "You press Space at 0.2 s and let go 0.1 s later.",
        "Input.Name.Preview.YouPressSpaceAt02SAndLetGo01SLater",
    ),
    (
        "You press Space at 0.2 s and hold it until 1.2 s.",
        "Input.Name.Preview.YouPressSpaceAt02SAndHoldItUntil12S",
    ),
    (
        "You tap Space twice: at 0.2 s, and again at 0.45 s.",
        "Input.Name.Preview.YouTapSpaceTwiceAt02SAndAgainAt045S",
    ),
    (
        "Right trigger, 0 to 1",
        "Input.Name.Preview.RightTrigger0To1",
    ),
];

/// What `name` is called now; a name this table does not know is shown as it
/// is.
pub fn shown(name: &str) -> String {
    match NAMES.iter().find(|(english, _)| *english == name) {
        Some((_, key)) => t!(*key).into_owned(),
        None => name.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_name_is_in_the_english_file() {
        for (english, key) in NAMES {
            assert_eq!(t!(*key, locale = "en"), *english, "{key}");
        }
    }
}
