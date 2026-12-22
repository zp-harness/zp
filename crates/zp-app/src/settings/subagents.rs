use super::{SettingsWindow, input, page_body, radio, section, text_field};
use crate::store::AppSettings;
use crate::theme::ActiveTheme;
use gpui::{AnyElement, Context, Entity, Subscription, div, prelude::*, px};
use gpui_elements::editable_text::{EditableTextState, TextChanged};
use zp_core::subagents::{
    Approval, Assignment, MAX_REQUESTS_PER_TASK, MAX_TIMEOUT_SECONDS, SubagentSettings,
};

/// A task limit field.
struct Limit {
    id: &'static str,
    label: &'static str,
    max: u64,
    /// What an empty field means; `None` when the limit is required.
    unset: Option<&'static str>,
}

const LIMITS: [Limit; 5] = [
    Limit {
        id: "subagent-concurrency",
        label: "Parallel tasks",
        max: 16,
        unset: None,
    },
    Limit {
        id: "subagent-per-run",
        label: "Tasks per run",
        max: 64,
        unset: None,
    },
    Limit {
        id: "subagent-requests",
        label: "Model requests per task",
        max: MAX_REQUESTS_PER_TASK as u64,
        unset: Some("No limit"),
    },
    Limit {
        id: "subagent-timeout",
        label: "Timeout (seconds)",
        max: MAX_TIMEOUT_SECONDS,
        unset: Some("No limit"),
    },
    Limit {
        id: "subagent-output-tokens",
        label: "Output tokens per request",
        max: 1_000_000,
        unset: Some("Model's limit"),
    },
];

pub(super) struct SubagentForm {
    /// One field per [`LIMITS`] entry.
    limits: [Entity<EditableTextState>; 5],
    _subscriptions: Vec<Subscription>,
}

impl SubagentForm {
    pub(super) fn new(settings: &SubagentSettings, cx: &mut Context<SettingsWindow>) -> Self {
        let limits = [
            Some(settings.max_concurrent() as u64),
            Some(settings.max_per_run() as u64),
            settings.max_model_requests_per_task().map(|n| n as u64),
            settings.timeout_seconds(),
            settings.max_output_tokens(),
        ]
        .map(|limit| input(limit.map(|n| n.to_string()).unwrap_or_default(), cx));
        let mut subscriptions = Vec::new();
        // Limits apply as they are typed.
        for (index, field) in limits.iter().enumerate() {
            subscriptions.push(cx.subscribe(field, move |this, _, _: &TextChanged, cx| {
                this.save_subagent_limit(index, cx)
            }));
        }
        Self {
            limits,
            _subscriptions: subscriptions,
        }
    }
}

impl SettingsWindow {
    #[cfg(test)]
    pub(crate) fn subagent_limits(&self) -> [Entity<EditableTextState>; 5] {
        self.subagent_form.limits.clone()
    }

    pub(super) fn update_subagents(
        &mut self,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut SubagentSettings),
    ) {
        let result = AppSettings::update(cx, |settings| {
            edit(
                settings
                    .subagents
                    .get_or_insert_with(SubagentSettings::default),
            )
        });
        self.report(result, cx);
    }

    /// Gives subagents following the main model write access (file changes and commands),
    /// or not.
    pub(crate) fn set_subagent_writes(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_subagents(cx, |settings| settings.allow_writes = Some(on));
    }

    /// Gives tasks of profile `id` write access (file changes and commands), or not.
    pub(crate) fn set_subagent_profile_writes(
        &mut self,
        id: &str,
        on: bool,
        cx: &mut Context<Self>,
    ) {
        self.update_subagents(cx, |settings| {
            if let Some(profile) = settings.profiles.get_mut(id) {
                profile.writes = on;
            }
        });
    }

    pub(crate) fn set_subagent_assignment(
        &mut self,
        assignment: Assignment,
        cx: &mut Context<Self>,
    ) {
        self.update_subagents(cx, |settings| settings.assignment = Some(assignment));
    }

    /// Saves limit `index` of [`LIMITS`] as typed. An emptied required limit is left as
    /// it was (it is probably being retyped); an emptied optional one is removed.
    fn save_subagent_limit(&mut self, index: usize, cx: &mut Context<Self>) {
        let (Some(field), Some(limit)) = (self.subagent_form.limits.get(index), LIMITS.get(index))
        else {
            return;
        };
        let text = field.read(cx).as_str().trim().to_owned();
        let value = match text.parse::<u64>() {
            _ if text.is_empty() && limit.unset.is_some() => None,
            _ if text.is_empty() => {
                self.report(Ok(()), cx);
                return;
            }
            Ok(value) if (1..=limit.max).contains(&value) => Some(value),
            _ => {
                let empty = limit
                    .unset
                    .map(|unset| format!(", or empty for {}", unset.to_lowercase()))
                    .unwrap_or_default();
                self.report(
                    Err(anyhow::anyhow!(
                        "{} must be between 1 and {}{empty}",
                        limit.label,
                        limit.max
                    )),
                    cx,
                );
                return;
            }
        };
        let count =
            |value: Option<u64>| value.map(|value| usize::try_from(value).unwrap_or(usize::MAX));
        self.update_subagents(cx, |settings| match index {
            0 => settings.max_concurrent = count(value),
            1 => settings.max_per_run = count(value),
            2 => settings.max_model_requests_per_task = count(value),
            3 => settings.timeout_seconds = value,
            _ => settings.max_output_tokens = value,
        });
    }

    pub(super) fn render_subagents(&self, cx: &mut Context<Self>) -> AnyElement {
        let settings = AppSettings::get(cx).subagents.clone().unwrap_or_default();
        let enabled = settings.is_enabled();
        let colors = cx.theme().colors.clone();
        let page = page_body()
            .child(super::group(cx).child(super::preference(
                "Enable subagents",
                "Delegate work in parallel. Subagents can read project files and send their contents to the selected model.",
                super::toggle("enable-subagents",enabled,cx).on_click(cx.listener(move |this,_,_,cx| {
                    this.update_subagents(cx, |settings| settings.enabled = Some(!enabled))
                })),false,cx)))
            .child(div().text_size(px(12.)).text_color(colors.text_muted)
                .child("Read-only by default. Changes apply on the next run. Trusted projects can set stricter limits in .zp/settings.json."));
        if !enabled {
            return page.into_any_element();
        }
        let choices = [Assignment::FollowMainModel, Assignment::TaskProfiles];
        let assignment = super::segmented(
            "assignment",
            [
                (
                    "Follow main model".into(),
                    settings.assignment() == choices[0],
                ),
                ("Task profiles".into(), settings.assignment() == choices[1]),
            ]
            .into_iter(),
            cx,
            move |this, index, cx| this.set_subagent_assignment(choices[index], cx),
        )
        .into_any_element();
        page.child(div().flex().items_center().justify_between().py_2()
            .child(super::group_label("Model assignment",cx))
            .child(assignment))
        .when(
            settings.assignment() == Assignment::FollowMainModel,
            |page| {
                let on = settings.follow_main_writes();
                page.child(super::group(cx).child(super::preference(
                    "Allow edits and commands",
                    "Commands can read credentials and send their output to the model. Your permission mode applies.",
                    super::toggle("subagent-writes",on,cx).on_click(cx.listener(move|this,_,_,cx|this.set_subagent_writes(!on,cx))),
                    false,cx)))
            },
        )
        .when(settings.assignment() == Assignment::TaskProfiles, |page| {
            page.child(self.render_subagent_profiles(&settings, cx))
        })
        .child(section(
            "Approval",
            "Whether you confirm each task before it is sent to a model.",
            cx,
        ))
        .children(
            [
                (
                    Approval::Allowlisted,
                    "allowlisted-subagents",
                    "Start automatically",
                    "Tasks run with the main model or a profile's model, within the limits \
                     below.",
                ),
                (
                    Approval::Ask,
                    "ask-subagents",
                    "Ask each time",
                    "Confirm each task, its model and what it may read, also in Full auto.",
                ),
            ]
            .into_iter()
            .map(|(approval, id, label, description)| {
                radio(id, label, description, settings.approval() == approval, cx)
                    .debug_selector(move || id.into())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.update_subagents(cx, |settings| settings.approval = Some(approval))
                    }))
            }),
        )
        .child(section(
            "Limits",
            "Parallel tasks and tasks per run are required; leave the others empty for no \
             limit (output tokens then use the model's own limit).",
            cx,
        ))
        .child(
            div().flex().flex_wrap().gap_3().children(
                LIMITS
                    .iter()
                    .zip(&self.subagent_form.limits)
                    .map(|(limit, field)| {
                        let id = limit.id;
                        div()
                            .debug_selector(move || id.into())
                            .flex()
                            .flex_col()
                            .gap_1()
                            .w(px(160.))
                            .text_size(px(12.))
                            .child(limit.label)
                            .child(text_field(field, limit.unset.unwrap_or(""), cx))
                    }),
            ),
        )
        .into_any_element()
    }
}
