//! Details of what is selected: a binding's key, action, triggers and
//! modifiers; a category's name; or, with nothing selected, the mapping itself.

use std::rc::Rc;

use gpui::*;
use rust_i18n::t;
use ui::button::{Button, ButtonVariants};
use ui::input::{NumberInput, TextInput};
use ui::popover::Popover;
use ui::scroll::ScrollbarAxis;
use ui::switch::Switch;
use ui::{h_flex, v_flex, ActiveTheme, IconName, Sizable, StyledExt};

use crate::model::behavior::{Modifier, Tolerant, Trigger};
use crate::model::Entry;

use super::super::action_choices;
use super::super::behavior_ui::{behavior_list, ListModel};
use super::super::chooser::{ChoiceItem, Chooser};
use super::super::common::chrome::empty_message;
use super::super::common::panel::dock_panel;
use super::super::fields::{Fields, NumberSpec};
use super::super::form::{chip, note, section, setting};
use super::super::keypicker::KeyPicker;
use super::super::open_asset;
use super::bindings::device_icon;
use super::MapCtx;

pub struct DetailsPanel {
    ctx: MapCtx,
    fields: Fields<Self>,
    focus_handle: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

dock_panel!(
    DetailsPanel,
    "input-mapping-details",
    rust_i18n::t!("Input.Panel.Details").to_string()
);

impl DetailsPanel {
    pub fn new(ctx: MapCtx, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        let subscriptions = vec![
            cx.observe(&ctx.doc, |_, _, cx| cx.notify()),
            cx.observe(&ctx.sel, |_, _, cx| cx.notify()),
            cx.observe(&ctx.lib, |_, _, cx| cx.notify()),
        ];
        Self {
            ctx,
            fields: Fields::default(),
            focus_handle: cx.focus_handle(),
            _subscriptions: subscriptions,
        }
    }

    fn selected_entry(&self, cx: &App) -> Option<Entry> {
        let id = self.ctx.selected_entry(cx)?;
        self.ctx.doc.read(cx).asset().entry(id).cloned()
    }

    fn binding(&mut self, entry: Entry, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let library = self.ctx.library(cx);
        let category_id = self
            .ctx
            .doc
            .read(cx)
            .asset()
            .category_of(entry.id)
            .map_or(0, |c| c.id);
        self.fields.follow(
            self.ctx.doc.read(cx).link(),
            format!("categories/@{category_id}/entries/@{}/", entry.id),
        );
        let key = crate::keys::catalog().get(&entry.key);
        let info = entry
            .action_id()
            .and_then(|a| crate::model::validate::ActionSource::action(library.as_ref(), a));
        let choices = action_choices(&library, None);

        // Key.
        let key_picker = self.fields.key_picker(
            "details-key".into(),
            &entry.key,
            |this, picked, cx| {
                if let Some(id) = this.ctx.selected_entry(cx) {
                    this.ctx.set_key(id, &picked, cx);
                }
            },
            window,
            cx,
        );
        let key_button = Button::new("details-key-button")
            .icon(key.map_or(IconName::Key, |k| device_icon(k.device)))
            .label(key.map_or_else(
                || {
                    if entry.key.is_empty() {
                        t!("Input.Common.ChooseKey").to_string()
                    } else {
                        entry.key.clone()
                    }
                },
                |k| k.label.clone(),
            ))
            .small()
            .outline()
            .w_full()
            .dropdown_caret(true);
        let key_control = Popover::<KeyPicker>::new("details-key-popover")
            .anchor(Corner::BottomLeft)
            .trigger(key_button)
            .content(move |_, _| key_picker.clone());

        // Action.
        let selected = entry.action_id().map(|a| a.to_string()).unwrap_or_default();
        let pinned = vec![
            ChoiceItem::new("", t!("Input.Common.NoAction").to_string())
                .detail(t!("Input.Common.LeaveUnassigned").to_string()),
            ChoiceItem::new("+new", t!("Input.Common.NewAction").to_string())
                .detail(t!("Input.Common.NewActionDetail").to_string()),
        ];
        let action_chooser = self.fields.chooser(
            "details-action".into(),
            choices,
            pinned,
            &selected,
            |this, picked, cx| {
                if let Some(id) = this.ctx.selected_entry(cx) {
                    this.ctx.assign_action(id, &picked, cx);
                }
            },
            window,
            cx,
        );
        let action_label = match (&info, entry.action.is_some()) {
            (Some(a), _) => a.name.clone(),
            (None, true) => t!("Input.Common.MissingAction").to_string(),
            _ => t!("Input.Common.ChooseAction").to_string(),
        };
        let action_button = Button::new("details-action-button")
            .icon(IconName::Flash)
            .label(action_label)
            .small()
            .outline()
            .w_full()
            .dropdown_caret(true);
        let action_control = Popover::<Chooser>::new("details-action-popover")
            .anchor(Corner::BottomLeft)
            .trigger(action_button)
            .content(move |_, _| action_chooser.clone());

        let enabled = Switch::new("details-enabled")
            .checked(entry.enabled)
            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                if let Some(id) = this.ctx.selected_entry(cx) {
                    this.ctx.set_enabled(id, *checked, cx);
                }
            }));
        let note_field = self.fields.text(
            "details-note".into(),
            true,
            &t!("Input.Details.NotePlaceholder"),
            &entry.note,
            |this, cx| this.selected_entry(cx).map(|e| e.note),
            |this, text, cx| {
                if let Some(id) = this.ctx.selected_entry(cx) {
                    this.ctx.edit("Change note", Some("note"), cx, |m| {
                        if let Some(e) = m.entry_mut(id) {
                            e.note = text;
                        }
                    });
                }
            },
            window,
            cx,
        );

        let mut binding = section(t!("Input.Common.Binding").to_string(), IconName::Key, cx)
            .child(setting(
                t!("Input.Details.Key").to_string(),
                t!("Input.Details.KeyHint").to_string(),
                key_control,
                cx,
            ))
            .child(setting(
                t!("Input.Panel.Action").to_string(),
                t!("Input.Details.ActionHint").to_string(),
                action_control,
                cx,
            ))
            .child(setting(
                t!("Input.Details.Enabled").to_string(),
                t!("Input.Details.EnabledHint").to_string(),
                enabled,
                cx,
            ))
            .child(setting(
                t!("Input.Details.Note").to_string(),
                "",
                TextInput::new(&note_field).small(),
                cx,
            ));
        if let Some(path) = entry
            .action_id()
            .and_then(|a| library.action_entry(a))
            .map(|a| a.path.clone())
        {
            binding = binding.child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .items_center()
                    .child(chip(
                        info.as_ref().map_or_else(String::new, |i| {
                            crate::names::shown(i.value_type.label())
                        }),
                        cx,
                    ))
                    .child(div().flex_1())
                    .child(
                        Button::new("open-action")
                            .icon(IconName::ArrowUpRight)
                            .label(t!("Input.Common.OpenAction").to_string())
                            .small()
                            .ghost()
                            .on_click(move |_, window, cx| open_asset(path.clone(), window, cx)),
                    ),
            );
        }
        if let (Some(key), Some(info)) = (key, &info) {
            if let Some(text) = lossy_note(key.kind, info.value_type, entry.modifiers.is_empty()) {
                binding = binding.child(
                    div()
                        .w_full()
                        .p_2()
                        .rounded(px(6.0))
                        .bg(theme.info.opacity(0.08))
                        .border_1()
                        .border_color(theme.info.opacity(0.3))
                        .text_xs()
                        .text_color(theme.foreground.opacity(0.9))
                        .child(text),
                );
            }
        }

        // Triggers and modifiers for this binding alone.
        let actions_for_chords = action_choices(&library, None);
        let triggers: ListModel<Self, Trigger> = ListModel {
            get: Rc::new(|this: &Self, cx: &App| {
                this.selected_entry(cx)
                    .map(|e| e.triggers)
                    .unwrap_or_default()
            }),
            set: Rc::new(
                |this: &mut Self,
                 list: Vec<Tolerant<Trigger>>,
                 typed: bool,
                 cx: &mut Context<Self>| {
                    if let Some(id) = this.ctx.selected_entry(cx) {
                        this.ctx.edit(
                            "Change binding triggers",
                            typed.then_some("entry-triggers"),
                            cx,
                            |m| {
                                if let Some(e) = m.entry_mut(id) {
                                    e.triggers = list;
                                }
                            },
                        );
                    }
                },
            ),
        };
        let trigger_list = behavior_list(
            "entry-trigger",
            &mut self.fields,
            &entry.triggers,
            triggers,
            &actions_for_chords,
            &t!("Input.Details.NoTriggers"),
            window,
            cx,
        );
        let modifiers: ListModel<Self, Modifier> = ListModel {
            get: Rc::new(|this: &Self, cx: &App| {
                this.selected_entry(cx)
                    .map(|e| e.modifiers)
                    .unwrap_or_default()
            }),
            set: Rc::new(
                |this: &mut Self,
                 list: Vec<Tolerant<Modifier>>,
                 typed: bool,
                 cx: &mut Context<Self>| {
                    if let Some(id) = this.ctx.selected_entry(cx) {
                        this.ctx.edit(
                            "Change binding modifiers",
                            typed.then_some("entry-modifiers"),
                            cx,
                            |m| {
                                if let Some(e) = m.entry_mut(id) {
                                    e.modifiers = list;
                                }
                            },
                        );
                    }
                },
            ),
        };
        let modifier_list = behavior_list(
            "entry-modifier",
            &mut self.fields,
            &entry.modifiers,
            modifiers,
            &[],
            &t!("Input.Details.NoModifiers"),
            window,
            cx,
        );

        v_flex()
            .w_full()
            .p_2()
            .gap_3()
            .child(binding)
            .child(
                section(
                    t!("Input.Details.KeyTriggers").to_string(),
                    IconName::Flash,
                    cx,
                )
                .child(trigger_list),
            )
            .child(
                section(
                    t!("Input.Details.KeyModifiers").to_string(),
                    IconName::Settings,
                    cx,
                )
                .child(modifier_list),
            )
            .into_any_element()
    }

    fn category(&mut self, id: u32, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let asset = self.ctx.asset(cx);
        let Some(category) = asset.category(id).cloned() else {
            return empty_message(
                IconName::Key,
                t!("Input.Details.NothingSelected").to_string(),
                "",
                cx,
            )
            .into_any_element();
        };
        self.fields
            .follow(self.ctx.doc.read(cx).link(), format!("categories/@{id}/"));
        let name = self.fields.text(
            "category-name".into(),
            false,
            &t!("Input.Common.CategoryName"),
            &category.name,
            |this, cx| {
                let id = this.ctx.selected_category(cx)?;
                this.ctx
                    .doc
                    .read(cx)
                    .asset()
                    .category(id)
                    .map(|c| c.name.clone())
            },
            |this, text, cx| {
                if let Some(id) = this.ctx.selected_category(cx) {
                    this.ctx.rename_category(id, &text, cx);
                }
            },
            window,
            cx,
        );
        let ctx = self.ctx.clone();
        let remove_ctx = self.ctx.clone();
        let only = asset.categories.len() <= 1;
        v_flex()
            .w_full()
            .p_2()
            .gap_3()
            .child(
                section(
                    t!("Input.Common.Category").to_string(),
                    IconName::Component,
                    cx,
                )
                .child(setting(
                    t!("Input.Details.Name").to_string(),
                    t!("Input.Details.CategoryHint").to_string(),
                    TextInput::new(&name).small(),
                    cx,
                ))
                .child(note(
                    t!("Input.Count.Bindings", count = category.entries.len()).to_string(),
                    cx,
                ))
                .child(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .child(
                            Button::new("category-add")
                                .icon(IconName::Plus)
                                .label(t!("Input.Details.AddBinding").to_string())
                                .small()
                                .outline()
                                .on_click(move |_, _, cx| {
                                    ctx.add_binding(id, None, "", None, cx);
                                }),
                        )
                        .child(
                            Button::new("category-remove")
                                .icon(IconName::Trash)
                                .label(if only {
                                    t!("Input.Details.Clear").to_string()
                                } else {
                                    t!("Input.Common.DeleteCategory").to_string()
                                })
                                .small()
                                .ghost()
                                .on_click(move |_, _, cx| remove_ctx.remove_category(id, cx)),
                        ),
                ),
            )
            .into_any_element()
    }

    fn mapping(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let asset = self.ctx.asset(cx);
        self.fields.follow(self.ctx.doc.read(cx).link(), "");
        let priority = self.fields.number(
            "priority".into(),
            NumberSpec {
                step: 1.0,
                min: -1000.0,
                max: 1000.0,
                decimals: 0,
            },
            Some(asset.priority as f32),
            |this, cx| Some(this.ctx.doc.read(cx).asset().priority as f32),
            |this, v, cx| {
                this.ctx.edit("Change priority", Some("priority"), cx, |m| {
                    m.priority = v.round() as i32
                })
            },
            window,
            cx,
        );
        let description = self.fields.text(
            "mapping-description".into(),
            true,
            &t!("Input.Details.DescriptionPlaceholder"),
            &asset.description,
            |this, cx| Some(this.ctx.doc.read(cx).asset().description.clone()),
            |this, text, cx| {
                this.ctx
                    .edit("Change description", Some("description"), cx, |m| {
                        m.description = text
                    })
            },
            window,
            cx,
        );
        let actions = asset.used_actions().len();
        v_flex()
            .w_full()
            .p_2()
            .gap_3()
            .child(
                section(t!("Input.Details.Mapping").to_string(), IconName::Key, cx)
                    .child(setting(
                        t!("Input.Details.Priority").to_string(),
                        t!("Input.Details.PriorityHint").to_string(),
                        NumberInput::new(&priority).small(),
                        cx,
                    ))
                    .child(setting(
                        t!("Input.Common.Description").to_string(),
                        "",
                        TextInput::new(&description).small(),
                        cx,
                    ))
                    .child(note(
                        t!(
                            "Input.Details.Summary",
                            bindings = asset.entry_count(),
                            actions = actions,
                            categories = asset.categories.len()
                        )
                        .to_string(),
                        cx,
                    )),
            )
            .child(note(t!("Input.Details.SelectHint").to_string(), cx))
            .into_any_element()
    }
}

/// What gets lost when `key` drives an action of `value`, if worth saying.
fn lossy_note(
    key: crate::keys::KeyKind,
    value: crate::model::ValueType,
    plain: bool,
) -> Option<String> {
    use crate::keys::KeyKind;
    use crate::model::ValueType;
    match (key, value) {
        (KeyKind::Axis2D, ValueType::Axis1D) => Some(t!("Input.Details.Note2DTo1D").to_string()),
        (KeyKind::Axis2D, ValueType::Bool) => Some(t!("Input.Details.Note2DToBool").to_string()),
        (KeyKind::Button | KeyKind::Axis1D, ValueType::Axis2D | ValueType::Axis3D) if plain => {
            Some(t!("Input.Details.NoteXOnly").to_string())
        }
        _ => None,
    }
}

impl Render for DetailsPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let body = if let Some(entry) = self.selected_entry(cx) {
            self.binding(entry, window, cx)
        } else if let Some(category) = self
            .ctx
            .selected_category(cx)
            .filter(|c| self.ctx.doc.read(cx).asset().category(*c).is_some())
        {
            self.category(category, window, cx)
        } else {
            self.mapping(window, cx)
        };
        v_flex()
            .size_full()
            .bg(theme.sidebar)
            .track_focus(&self.focus_handle)
            .child(
                v_flex()
                    .id("input-details-scroll")
                    .flex_1()
                    .min_h_0()
                    .scrollable(ScrollbarAxis::Vertical)
                    .child(body),
            )
    }
}
