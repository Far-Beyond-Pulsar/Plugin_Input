//! Choosing a key: search the list, or press the key to bind it.
//!
//! "Listen" is the quick way: press a keyboard key, click a mouse button,
//! turn the wheel or push a controller control, and that is the key. It
//! reads the controllers on a thread of its own for as long as it listens.

use std::time::Duration;

use gpui::*;
use rust_i18n::t;
use ui::button::{Button, ButtonVariants};
use ui::{h_flex, v_flex, ActiveTheme, Icon, IconName, Sizable, StyledExt};

use crate::keys::{catalog, id_for_gpui_key, id_for_pad, id_for_wheel, Device};
use crate::runtime::gamepad::Gamepads;
use crate::runtime::wheel::Wheels;
use crate::wheel::{WheelControl, WheelState};

use super::chooser::{ChoiceItem, Chooser, ChosenEvent, HEIGHT, WIDTH};

/// How often a listening picker looks at the controllers.
const POLL: Duration = Duration::from_millis(40);
/// How far a control must move to count as the one meant.
const PUSHED: f32 = 0.6;

/// The key table as chooser items, grouped by device and area.
pub fn key_items() -> Vec<ChoiceItem> {
    let mut items = Vec::new();
    for device in Device::ALL {
        let mut groups: Vec<&'static str> = Vec::new();
        for key in catalog().all().iter().filter(|k| k.device == device) {
            if !groups.contains(&key.group) {
                groups.push(key.group);
            }
        }
        for group in groups {
            for key in catalog()
                .all()
                .iter()
                .filter(|k| k.device == device && k.group == group)
            {
                items.push(
                    ChoiceItem::new(key.id.clone(), key.label.clone())
                        .group(format!(
                            "{} · {}",
                            crate::names::shown(device.label()),
                            group
                        ))
                        .tag(match key.kind {
                            crate::keys::KeyKind::Button => String::new(),
                            other => crate::names::shown(other.label()),
                        }),
                );
            }
        }
    }
    items
}

pub struct KeyPicker {
    chooser: Entity<Chooser>,
    listening: bool,
    pads: Option<Gamepads>,
    wheels: Option<Wheels>,
    /// The wheel as it was when listening began: what moved is what is meant.
    wheel_start: Option<WheelState>,
    poll: Option<Task<()>>,
    capture: FocusHandle,
    /// Modifiers that were held when listening began, until they are let go.
    held_before: Modifiers,
    _chosen: Subscription,
}

impl EventEmitter<ChosenEvent> for KeyPicker {}
impl EventEmitter<DismissEvent> for KeyPicker {}

impl Focusable for KeyPicker {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        if self.listening {
            self.capture.clone()
        } else {
            self.chooser.read(cx).focus_handle(cx)
        }
    }
}

impl KeyPicker {
    pub fn new(selected: &str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let chooser = cx.new(|cx| {
            Chooser::new(key_items(), selected, window, cx)
                .with_empty_text(t!("Input.KeyPicker.NoMatch").to_string())
        });
        let chosen = cx.subscribe(
            &chooser,
            |this: &mut Self, _chooser, event: &ChosenEvent, cx| {
                this.finish(event.0.clone(), cx);
            },
        );
        Self {
            chooser,
            listening: false,
            pads: None,
            wheels: None,
            wheel_start: None,
            poll: None,
            capture: cx.focus_handle(),
            held_before: Modifiers::default(),
            _chosen: chosen,
        }
    }

    pub fn sync(&mut self, selected: &str, cx: &mut Context<Self>) {
        self.chooser
            .update(cx, |c, cx| c.sync(key_items(), selected, cx));
    }

    fn finish(&mut self, key: String, cx: &mut Context<Self>) {
        self.stop_listening();
        cx.emit(ChosenEvent(key));
        cx.emit(DismissEvent);
    }

    fn stop_listening(&mut self) {
        self.listening = false;
        self.pads = None;
        self.wheels = None;
        self.wheel_start = None;
        self.poll = None;
    }

    fn start_listening(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.listening = true;
        self.held_before = window.modifiers();
        window.focus(&self.capture, cx);
        self.pads = Some(Gamepads::spawn());
        self.wheels = Some(Wheels::spawn());
        self.poll = Some(cx.spawn_in(window, async move |this, cx| loop {
            cx.background_executor().timer(POLL).await;
            let alive = this.update(cx, |this, cx| this.poll_pads(cx));
            if !alive.unwrap_or(false) {
                break;
            }
        }));
        cx.notify();
    }

    /// Look at the controllers; `false` once listening has ended.
    fn poll_pads(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.listening {
            return false;
        }
        if let Some(key) = self.wheel_moved() {
            self.finish(key, cx);
            return false;
        }
        let Some(pads) = &self.pads else { return false };
        let pushed = pads
            .take()
            .into_iter()
            .find(|(_, value)| *value >= PUSHED || *value <= -PUSHED);
        if let Some((pad, _)) = pushed {
            if let Some(key) = id_for_pad(pad) {
                self.finish(key, cx);
                return false;
            }
        }
        true
    }

    /// The wheel control pressed or pushed since listening began.
    fn wheel_moved(&mut self) -> Option<String> {
        let frame = self.wheels.as_ref()?.take()?;
        let start = self.wheel_start.get_or_insert_with(|| frame.state.clone());
        let moved = |control: &WheelControl| {
            let now = frame.state.value(*control);
            match control {
                // Raw axes and numbered buttons duplicate the named ones.
                WheelControl::Axis(_) | WheelControl::Button(_) | WheelControl::Gear => false,
                WheelControl::Steering => (now - start.value(*control)).abs() >= 0.3,
                control if control.is_axis() => now - start.value(*control) >= PUSHED,
                control => frame.tapped.contains(control),
            }
        };
        WheelControl::all()
            .into_iter()
            .find(moved)
            .or_else(|| {
                // A button the layout has no name for.
                frame
                    .tapped
                    .iter()
                    .copied()
                    .find(|c| matches!(c, WheelControl::Button(_)))
            })
            .map(id_for_wheel)
    }

    fn on_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let name = event.keystroke.key.as_str();
        if name == "escape" {
            self.stop_listening();
            cx.notify();
        } else if let Some(key) = id_for_gpui_key(name) {
            self.finish(key, cx);
        }
        cx.stop_propagation();
    }

    /// Modifier keys arrive as a change of state, not as key presses.
    fn on_modifiers(&mut self, event: &ModifiersChangedEvent, cx: &mut Context<Self>) {
        if let Some(key) = modifier_key(&mut self.held_before, event.modifiers, event.sides) {
            self.finish(key.to_string(), cx);
        }
    }
}

/// The modifier key just pressed, if any. Those in `held_before` count only
/// once they have been let go. Where the platform tells the sides, a key whose
/// side is not yet known is left for the next event; where it does not (`sides`
/// is `None`), the left key is meant.
fn modifier_key(
    held_before: &mut Modifiers,
    now: Modifiers,
    sides: Option<ModifierSides>,
) -> Option<&'static str> {
    held_before.shift &= now.shift;
    held_before.control &= now.control;
    held_before.alt &= now.alt;
    held_before.platform &= now.platform;
    let of = |m: Modifiers| [m.shift, m.control, m.alt, m.platform];
    let keys = [
        ["Keyboard.ShiftLeft", "Keyboard.ShiftRight"],
        ["Keyboard.ControlLeft", "Keyboard.ControlRight"],
        ["Keyboard.AltLeft", "Keyboard.AltRight"],
        ["Keyboard.SuperLeft", "Keyboard.SuperRight"],
    ];
    (0..keys.len())
        .filter(|&i| of(now)[i] && !of(*held_before)[i])
        .find_map(|i| match sides {
            Some(sides) if of(sides.left)[i] => Some(keys[i][0]),
            Some(sides) if of(sides.right)[i] => Some(keys[i][1]),
            Some(_) => None,
            None => Some(keys[i][0]),
        })
}

impl Render for KeyPicker {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        if self.listening {
            return v_flex()
                .id("key-listen")
                .track_focus(&self.capture)
                .w(px(WIDTH))
                .h(px(HEIGHT))
                .items_center()
                .justify_center()
                .gap_3()
                .bg(theme.popover)
                .cursor_pointer()
                .on_key_down(
                    cx.listener(|this, event: &KeyDownEvent, _, cx| this.on_key(event, cx)),
                )
                .on_modifiers_changed(cx.listener(|this, event: &ModifiersChangedEvent, _, cx| {
                    this.on_modifiers(event, cx)
                }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| this.finish("Mouse.Left".into(), cx)),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, _, _, cx| this.finish("Mouse.Right".into(), cx)),
                )
                .on_mouse_down(
                    MouseButton::Middle,
                    cx.listener(|this, _, _, cx| this.finish("Mouse.Middle".into(), cx)),
                )
                .on_scroll_wheel(cx.listener(|this, event: &ScrollWheelEvent, _, cx| {
                    let dy = match event.delta {
                        ScrollDelta::Lines(l) => l.y,
                        ScrollDelta::Pixels(p) => f32::from(p.y),
                    };
                    if dy != 0.0 {
                        this.finish(
                            if dy > 0.0 {
                                "Mouse.WheelUp"
                            } else {
                                "Mouse.WheelDown"
                            }
                            .into(),
                            cx,
                        );
                    }
                }))
                .child(
                    Icon::new(IconName::Key)
                        .size(px(36.0))
                        .text_color(theme.info),
                )
                .child(
                    div()
                        .text_base()
                        .font_semibold()
                        .text_color(theme.foreground)
                        .child(t!("Input.KeyPicker.Press").to_string()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_center()
                        .px_6()
                        .text_color(theme.muted_foreground)
                        .child(t!("Input.KeyPicker.PressHint").to_string()),
                )
                .child(
                    Button::new("key-listen-cancel")
                        .label(t!("Input.KeyPicker.Stop").to_string())
                        .small()
                        .ghost()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.stop_listening();
                            cx.notify();
                        })),
                )
                .into_any_element();
        }
        v_flex()
            .child(
                h_flex()
                    .w(px(WIDTH))
                    .flex_shrink_0()
                    .px_2()
                    .py_1p5()
                    .gap_2()
                    .items_center()
                    .bg(theme.popover)
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        Button::new("key-listen")
                            .icon(IconName::Key)
                            .label(t!("Input.KeyPicker.Listen").to_string())
                            .small()
                            .tooltip(t!("Input.KeyPicker.ListenTip").to_string())
                            .on_click(
                                cx.listener(|this, _, window, cx| this.start_listening(window, cx)),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(t!("Input.KeyPicker.OrSearch").to_string()),
                    ),
            )
            .child(self.chooser.clone())
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: GPUI's `test` attribute would take the place of the standard one.
    use super::modifier_key;
    use gpui::{ModifierSides, Modifiers};

    #[test]
    fn a_right_modifier_is_bound_as_the_right_key() {
        let shift = Modifiers::shift();
        let right = ModifierSides {
            right: shift,
            ..ModifierSides::default()
        };
        let mut held = Modifiers::default();
        // The side can be told one event late.
        let unknown = Some(ModifierSides::default());
        assert_eq!(modifier_key(&mut held, shift, unknown), None);
        assert_eq!(
            modifier_key(&mut held, shift, Some(right)),
            Some("Keyboard.ShiftRight")
        );
        assert_eq!(
            modifier_key(&mut held, shift, None),
            Some("Keyboard.ShiftLeft")
        );
    }

    #[test]
    fn a_modifier_held_before_listening_counts_once_pressed_again() {
        let control = Modifiers::control();
        let sides = Some(ModifierSides {
            left: control,
            ..ModifierSides::default()
        });
        let mut held = control;
        assert_eq!(modifier_key(&mut held, control, sides), None);
        assert_eq!(
            modifier_key(&mut held, Modifiers::default(), sides),
            None
        );
        assert_eq!(
            modifier_key(&mut held, control, sides),
            Some("Keyboard.ControlLeft")
        );
    }
}
