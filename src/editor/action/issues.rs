//! What is wrong with the action, with one-click repairs.

use gpui::*;
use rust_i18n::t;
use ui::button::Button;
use ui::tag::Tag;
use ui::{h_flex, v_flex, Disableable, IconName, Sizable};
use ui_common::chrome;

use crate::model::validate::ActionFix;
use crate::model::Severity;

use super::super::common::issue::issue_row;
use super::super::common::panel::dock_panel;
use super::ActionCtx;

pub struct IssuesPanel {
    ctx: ActionCtx,
    focus_handle: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

dock_panel!(
    IssuesPanel,
    "input-action-issues",
    rust_i18n::t!("Input.Panel.Issues").to_string()
);

impl IssuesPanel {
    pub fn new(ctx: ActionCtx, cx: &mut Context<Self>) -> Self {
        let subscriptions = vec![
            cx.observe(&ctx.doc, |_, _, cx| cx.notify()),
            cx.observe(&ctx.lib, |_, _, cx| cx.notify()),
        ];
        Self {
            ctx,
            focus_handle: cx.focus_handle(),
            _subscriptions: subscriptions,
        }
    }
}

fn label(fix: &ActionFix) -> String {
    match fix {
        ActionFix::SetIdentifier(name) => t!("Input.Fix.UseName", name = name).to_string(),
        ActionFix::UseDefaultThreshold => t!("Input.Fix.UseDefaultThreshold").to_string(),
    }
}

impl Render for IssuesPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let library = self.ctx.library_now(cx);
        let asset = self.ctx.asset(cx);
        let issues = asset.validate(&self.ctx.stem(cx), &library);
        let count = |s: Severity| issues.iter().filter(|i| i.severity == s).count();
        let (errors, warnings, notes) = (
            count(Severity::Error),
            count(Severity::Warning),
            count(Severity::Info),
        );
        let fixable = issues.iter().any(|i| i.fix.is_some());

        let rows: Vec<AnyElement> = issues
            .iter()
            .enumerate()
            .map(|(n, issue)| {
                let ctx = self.ctx.clone();
                let fixes: Vec<(String, ActionFix)> =
                    issue.fix.iter().map(|f| (label(f), f.clone())).collect();
                issue_row(
                    SharedString::from(format!("action-issue-{n}")),
                    issue,
                    fixes,
                    move |fix, _, cx| ctx.edit("Fix problem", None, cx, |a| a.apply_fix(&fix)),
                    cx,
                )
                .into_any_element()
            })
            .collect();

        let body = if rows.is_empty() {
            div()
                .w_full()
                .p_2()
                .child(
                    chrome::finding(chrome::Severity::Success, cx)
                        .child(t!("Input.Issues.NoProblems").to_string()),
                )
                .into_any_element()
        } else {
            v_flex()
                .w_full()
                .p_2()
                .gap_1p5()
                .children(rows)
                .into_any_element()
        };
        let tags = h_flex()
            .gap_1()
            .children((errors > 0).then(|| {
                Tag::danger()
                    .small()
                    .child(t!("Input.Count.Errors", count = errors).to_string())
            }))
            .children((warnings > 0).then(|| {
                Tag::warning()
                    .small()
                    .child(t!("Input.Count.Warnings", count = warnings).to_string())
            }))
            .children((notes > 0).then(|| {
                Tag::info()
                    .small()
                    .child(t!("Input.Count.Notes", count = notes).to_string())
            }));

        let ctx = self.ctx.clone();
        super::super::form::card(cx)
            .track_focus(&self.focus_handle)
            .child(super::super::form::section(
                t!("Input.Panel.Issues").to_string(),
                IconName::TriangleAlert,
                cx,
            ))
            .child(
                chrome::header(cx).child(
                    h_flex().gap_2().items_center().child(tags).child(
                        Button::new("action-fix-all")
                            .label(t!("Input.Issues.FixAll").to_string())
                            .small()
                            .disabled(!fixable)
                            .tooltip(t!("Input.Issues.FixAllTip").to_string())
                            .on_click(move |_, _, cx| {
                                let library = ctx.library_now(cx);
                                let stem = ctx.stem(cx);
                                ctx.edit("Fix all problems", None, cx, |a| {
                                    for _ in 0..4 {
                                        let fixes: Vec<ActionFix> = a
                                            .validate(&stem, &library)
                                            .into_iter()
                                            .filter_map(|i| i.fix)
                                            .collect();
                                        if fixes.is_empty() {
                                            break;
                                        }
                                        for fix in fixes {
                                            a.apply_fix(&fix);
                                        }
                                    }
                                });
                            }),
                    ),
                ),
            )
            .child(body)
    }
}
