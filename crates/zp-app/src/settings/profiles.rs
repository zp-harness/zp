//! Task profiles. The list is for comparison and quick changes. The editor
//! keeps a draft until Save, including while a nested model picker is open.
use gpui::{
    AnyElement, App, Context, Entity, Focusable as _, FontWeight, IntoElement, MouseButton,
    PromptLevel, SharedString, Window, div, prelude::*, px,
};
use gpui_elements::editable_text::EditableTextState;
use zp_ai::ThinkingLevel;
use zp_core::subagents::{
    Profile, SubagentSettings, configured_model, model_endpoint, valid_profile_id,
};

use super::{ButtonKind, SettingsWindow, button, input, segmented, text_field, toggle};
use crate::review_model_picker::{Purpose, ReviewModelEvent, ReviewModelPicker};
use crate::store::{AppModels, AppSettings};
use crate::theme::ActiveTheme;
use crate::ui::tooltip;

pub(super) struct ProfileEditor {
    original: Option<String>,
    id: Entity<EditableTextState>,
    purpose: Entity<EditableTextState>,
    draft: Profile,
    error: Option<String>,
}

impl ProfileEditor {
    fn save(&self, cx: &mut App) -> anyhow::Result<()> {
        let id = self.id.read(cx).as_str().trim().to_owned();
        let mut profile = self.draft.clone();
        profile.description = self.purpose.read(cx).as_str().trim().to_owned();
        anyhow::ensure!(
            valid_profile_id(&id),
            "Use 1–32 lowercase letters, digits, hyphens or underscores for the ID."
        );
        anyhow::ensure!(
            profile.description.len() <= 300,
            "Keep the purpose within 300 bytes."
        );
        let unchanged = self
            .original
            .as_ref()
            .and_then(|old| AppSettings::get(cx).subagents.as_ref()?.profiles.get(old))
            .is_some_and(|old| old.model == profile.model);
        if !unchanged && profile.model != "inherit" {
            anyhow::ensure!(
                configured_model(&cx.global::<AppModels>().models, &profile.model).is_some(),
                "Choose an available model."
            );
        }
        let mut conflict = None;
        AppSettings::update(cx, |settings| {
            let settings = settings.subagents.get_or_insert_default();
            if self.original.as_ref() != Some(&id) && settings.profiles.contains_key(&id) {
                conflict = Some("That profile ID is already in use.");
                return;
            }
            if let Some(old) = &self.original {
                if settings.profiles.remove(old).is_none() {
                    conflict = Some("This profile has been removed.");
                    return;
                }
                if settings.default_profile.as_ref() == Some(old) {
                    settings.default_profile = Some(id.clone());
                }
            }
            settings.default_profile.get_or_insert_with(|| id.clone());
            settings.profiles.insert(id, profile);
        })?;
        if let Some(message) = conflict {
            anyhow::bail!(message);
        }
        Ok(())
    }
}

impl SettingsWindow {
    #[cfg(test)]
    pub(crate) fn profile_fields(&self) -> [Entity<EditableTextState>; 2] {
        let editor = self.profile_editor.as_ref().expect("profile editor open");
        [editor.id.clone(), editor.purpose.clone()]
    }

    pub(crate) fn open_profile_editor(
        &mut self,
        id: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let draft = if let Some(id) = id {
            let Some(profile) = AppSettings::get(cx)
                .subagents
                .as_ref()
                .and_then(|s| s.profiles.get(id))
            else {
                return;
            };
            profile.clone()
        } else {
            Profile {
                model: "inherit".into(),
                description: String::new(),
                thinking: ThinkingLevel::Low,
                writes: false,
            }
        };
        let editor = ProfileEditor {
            original: id.map(str::to_owned),
            id: input(id.unwrap_or_default(), cx),
            purpose: input(&draft.description, cx),
            draft,
            error: None,
        };
        let field = if id.is_some() {
            &editor.purpose
        } else {
            &editor.id
        };
        field.read(cx).focus_handle(cx).focus(window, cx);
        self.profile_editor = Some(editor);
        cx.notify();
    }

    pub(super) fn close_profile_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.profile_editor = None;
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    fn save_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.profile_editor.as_mut() else {
            return;
        };
        match editor.save(cx) {
            Ok(()) => self.close_profile_editor(window, cx),
            Err(error) => {
                editor.error = Some(format!("{error:#}"));
                cx.notify();
            }
        }
    }

    fn remove_profile(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("Remove profile “{id}”?"),
            Some("This profile will no longer be available for delegated tasks."),
            &["Cancel", "Remove"],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            if answer.await != Ok(1) {
                return;
            }
            let _ = this.update_in(cx, |this, window, cx| {
                this.update_subagents(cx, |settings| {
                    settings.profiles.remove(&id);
                    if settings.default_profile.as_ref() == Some(&id) {
                        settings.default_profile = settings.profiles.keys().next().cloned();
                    }
                });
                if this.notice.is_none() {
                    this.close_profile_editor(window, cx);
                } else if let Some(editor) = &mut this.profile_editor {
                    editor.error = this.notice.take().map(|(message, _)| message);
                }
            });
        })
        .detach();
    }

    fn pick_profile_model(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = &self.profile_editor else {
            return;
        };
        let current = Some(editor.draft.model.clone());
        let picker =
            cx.new(|cx| ReviewModelPicker::for_purpose(Purpose::Subagent, current, window, cx));
        self.review_model_subscription = Some(cx.subscribe_in(
            &picker,
            window,
            |this, _, event: &ReviewModelEvent, window, cx| {
                if let Some(editor) = &mut this.profile_editor {
                    if let ReviewModelEvent::Selected(spec) = event {
                        editor.draft.model.clone_from(spec);
                        editor.error = None;
                    }
                    editor.purpose.read(cx).focus_handle(cx).focus(window, cx);
                }
                this.review_model_picker = None;
                this.review_model_subscription = None;
                cx.notify();
            },
        ));
        self.review_model_picker = Some(picker);
        cx.notify();
    }

    pub(super) fn render_subagent_profiles(
        &self,
        settings: &SubagentSettings,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = cx.theme().colors.clone();
        let empty = settings.profiles.is_empty();
        let hint = if empty {
            "Add a profile to enable task delegation."
        } else {
            "The agent chooses by purpose. Unassigned tasks use the default."
        };
        let add = button("add-profile", "+  Add profile", ButtonKind::Primary, cx)
            .debug_selector(|| "add-profile".into())
            .on_click(
                cx.listener(|this, _, window, cx| this.open_profile_editor(None, window, cx)),
            );
        let header = div()
            .flex()
            .items_center()
            .gap_3()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("Profiles"))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(colors.text_muted)
                            .child(hint),
                    ),
            )
            .child(add);
        let columns = || div().flex().items_center().gap_2().px_3();
        let cell = |width| {
            div()
                .w(px(width))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
        };
        let profile_col = || div().flex_1().min_w_0().flex().flex_col();
        let model_col = || div().w(gpui::relative(0.36)).min_w_0().flex().flex_col();
        let list = div()
            .rounded(px(10.))
            .border_1()
            .border_color(colors.border)
            .overflow_hidden()
            .child(
                columns()
                    .py_2()
                    .bg(colors.surface)
                    .text_size(px(12.))
                    .text_color(colors.text_muted)
                    .child(cell(48.).child("Default"))
                    .child(profile_col().child("Profile"))
                    .child(model_col().child("Model"))
                    .child(cell(70.).child("Edit & run"))
                    .child(cell(52.)),
            )
            .children(settings.profiles.iter().map(|(id, profile)| {
                let default = settings.default_profile.as_ref() == Some(id);
                let inherited = profile.model == "inherit";
                let model = configured_model(&cx.global::<AppModels>().models, &profile.model);
                let unavailable = !inherited && model.is_none();
                let (provider, model_id) =
                    profile.model.split_once('/').unwrap_or(("", "Main model"));
                let title = model
                    .as_ref()
                    .map(|m| m.name.as_str())
                    .filter(|name| !name.is_empty())
                    .unwrap_or(model_id);
                let thinking = model.as_ref().map_or(Some(profile.thinking), |m| {
                    (m.supported_thinking_levels().len() > 1)
                        .then(|| m.clamp_thinking_level(profile.thinking))
                });
                let mut detail = if inherited {
                    "Follow main".to_owned()
                } else {
                    provider.to_owned()
                };
                if unavailable {
                    detail.push_str(" · Unavailable");
                } else if let Some(level) = thinking {
                    detail.push_str(&format!(" · {} thinking", level.as_str()));
                }
                let model_hint = model.as_ref().and_then(model_endpoint).map_or_else(
                    || profile.model.clone(),
                    |endpoint| format!("{}\n{endpoint}", profile.model),
                );
                let default_id = id.clone();
                let edit_id = id.clone();
                let writes_id = id.clone();
                let writes = profile.writes;
                let display_id = id.clone();
                let write_selector = id.clone();
                let edit_selector = id.clone();
                div()
                    .id(SharedString::from(format!("profile-{id}")))
                    .border_t_1()
                    .border_color(colors.border)
                    .child(
                        columns()
                            .py_2p5()
                            .child(
                                cell(48.).child(
                                    div()
                                        .id("default")
                                        .debug_selector(move || {
                                            format!("default-profile-{display_id}")
                                        })
                                        .size(px(28.))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .tooltip(tooltip(if default {
                                            "Default profile"
                                        } else {
                                            "Make default"
                                        }))
                                        .child(
                                            div()
                                                .size(px(15.))
                                                .rounded_full()
                                                .border_1()
                                                .border_color(if default {
                                                    colors.accent
                                                } else {
                                                    colors.text_muted
                                                })
                                                .when(default, |s| {
                                                    s.p(px(2.)).child(
                                                        div()
                                                            .size_full()
                                                            .rounded_full()
                                                            .bg(colors.accent),
                                                    )
                                                }),
                                        )
                                        .when(!default, |s| {
                                            s.on_click(cx.listener(move |this, _, _, cx| {
                                                this.update_subagents(cx, |settings| {
                                                    settings.default_profile =
                                                        Some(default_id.clone())
                                                })
                                            }))
                                        }),
                                ),
                            )
                            .child(
                                profile_col()
                                    .id("identity")
                                    .tooltip(tooltip(format!("{id}\n{}", profile.description)))
                                    .child(
                                        div()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .truncate()
                                            .child(id.clone()),
                                    )
                                    .when(!profile.description.is_empty(), |s| {
                                        s.child(
                                            div()
                                                .text_size(px(12.))
                                                .text_color(colors.text_muted)
                                                .truncate()
                                                .child(profile.description.clone()),
                                        )
                                    }),
                            )
                            .child(
                                model_col()
                                    .id("model")
                                    .tooltip(tooltip(model_hint))
                                    .child(div().truncate().child(title.to_owned()))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(12.))
                                            .text_color(if unavailable {
                                                colors.warning
                                            } else {
                                                colors.text_muted
                                            })
                                            .child(detail),
                                    ),
                            )
                            .child(
                                cell(70.).child(
                                    toggle("profile-writes", writes, cx)
                                        .debug_selector(move || {
                                            format!("subagent-profile-writes-{write_selector}")
                                        })
                                        .tooltip(tooltip(if writes {
                                            "Can edit files and run commands"
                                        } else {
                                            "Read-only"
                                        }))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.set_subagent_profile_writes(
                                                &writes_id, !writes, cx,
                                            )
                                        })),
                                ),
                            )
                            .child(
                                cell(52.).child(
                                    button("edit-profile", "Edit", ButtonKind::Normal, cx)
                                        .debug_selector(move || {
                                            format!("edit-profile-{edit_selector}")
                                        })
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.open_profile_editor(Some(&edit_id), window, cx)
                                        })),
                                ),
                            ),
                    )
            }));
        let access = div().text_size(px(12.)).text_color(colors.text_muted)
            .child("Edit & run allows file changes and shell commands. Leave it off for read-only tasks.");
        div()
            .flex()
            .flex_col()
            .gap_2()
            .pt_2()
            .child(header)
            .when(!empty, |page| page.child(list).child(access))
            .into_any_element()
    }

    pub(super) fn render_profile_editor(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let editor = self.profile_editor.as_ref()?;
        if self.review_model_picker.is_some() {
            return None;
        }
        let colors = cx.theme().colors.clone();
        let editing = editor.original.is_some();
        let profile = &editor.draft;
        let inherited = profile.model == "inherit";
        let model = configured_model(&cx.global::<AppModels>().models, &profile.model);
        let levels = model.as_ref().map_or_else(
            || ThinkingLevel::ALL.to_vec(),
            |m| m.supported_thinking_levels(),
        );
        let thinking = model.as_ref().map_or(profile.thinking, |m| {
            m.clamp_thinking_level(profile.thinking)
        });
        let model_name = if inherited {
            "Main model".to_owned()
        } else {
            profile.model.clone()
        };
        let row = |label: &'static str, control: AnyElement| {
            div()
                .flex()
                .items_start()
                .gap_2()
                .child(
                    div()
                        .pt_1()
                        .w(px(92.))
                        .flex_shrink_0()
                        .font_weight(FontWeight::MEDIUM)
                        .child(label),
                )
                .child(div().flex_1().min_w_0().child(control))
        };
        let note = |text: String| {
            div()
                .text_size(px(12.))
                .text_color(colors.text_muted)
                .child(text)
        };
        let model_control = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        button(
                            "profile-model",
                            format!("{model_name}  ▾"),
                            ButtonKind::Normal,
                            cx,
                        )
                        .debug_selector(|| "profile-model".into())
                        .min_w_0()
                        .flex_shrink(1.)
                        .truncate()
                        .tooltip(tooltip(model_name))
                        .on_click(
                            cx.listener(|this, _, window, cx| this.pick_profile_model(window, cx)),
                        ),
                    )
                    .when(!inherited, |s| {
                        s.child(
                            button("profile-inherit", "Use main", ButtonKind::Normal, cx).on_click(
                                cx.listener(|this, _, _, cx| {
                                    if let Some(editor) = &mut this.profile_editor {
                                        editor.draft.model = "inherit".into();
                                        editor.error = None;
                                        cx.notify();
                                    }
                                }),
                            ),
                        )
                    }),
            )
            .when_some(model.as_ref().and_then(model_endpoint), |s, url| {
                s.child(note(url))
            })
            .when(!inherited && model.is_none(), |s| {
                s.child(note("Model unavailable".into()).text_color(colors.warning))
            });
        let fields = div()
            .id("profile-fields")
            .flex()
            .flex_col()
            .gap_3()
            .min_h_0()
            .overflow_y_scroll()
            .child(row(
                "Profile ID",
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(text_field(&editor.id, "e.g. explore", cx))
                    .child(note(
                        "1–32 lowercase letters, digits, hyphens or underscores.".into(),
                    ))
                    .into_any_element(),
            ))
            .child(row(
                "Purpose",
                text_field(&editor.purpose, "e.g. Find relevant code and tests", cx)
                    .into_any_element(),
            ))
            .child(row("Model", model_control.into_any_element()))
            .when(levels.len() > 1 && (inherited || model.is_some()), |s| {
                let options = levels
                    .iter()
                    .map(|l| (l.as_str().to_owned(), *l == thinking))
                    .collect::<Vec<_>>();
                s.child(row(
                    "Thinking",
                    div()
                        .flex()
                        .child(segmented(
                            "profile-thinking",
                            options.into_iter(),
                            cx,
                            move |this, index, cx| {
                                if let Some(editor) = &mut this.profile_editor {
                                    editor.draft.thinking = levels[index];
                                    cx.notify();
                                }
                            },
                        ))
                        .into_any_element(),
                ))
            })
            .child(row(
                "Access",
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        toggle("draft-writes", profile.writes, cx).on_click(cx.listener(
                            |this, _, _, cx| {
                                if let Some(editor) = &mut this.profile_editor {
                                    editor.draft.writes = !editor.draft.writes;
                                    cx.notify();
                                }
                            },
                        )),
                    )
                    .child("Allow file edits and shell commands")
                    .into_any_element(),
            ));
        let footer = div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap_2()
            .border_t_1()
            .border_color(colors.border)
            .pt_3()
            .when_some(editor.original.clone(), |s, id| {
                s.child(
                    button("remove-profile", "Remove…", ButtonKind::Danger, cx).on_click(
                        cx.listener(move |this, _, window, cx| {
                            this.remove_profile(id.clone(), window, cx)
                        }),
                    ),
                )
            })
            .child(div().flex_1())
            .child(
                button("cancel-profile", "Cancel", ButtonKind::Normal, cx)
                    .debug_selector(|| "cancel-profile".into())
                    .on_click(
                        cx.listener(|this, _, window, cx| this.close_profile_editor(window, cx)),
                    ),
            )
            .child(
                button(
                    "save-subagent-profile",
                    if editing {
                        "Save changes"
                    } else {
                        "Create profile"
                    },
                    ButtonKind::Primary,
                    cx,
                )
                .debug_selector(|| "save-subagent-profile".into())
                .on_click(cx.listener(|this, _, window, cx| this.save_profile(window, cx))),
            );
        Some(
            div()
                .id("profile-backdrop")
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .bg(gpui::rgba(0x0000_0088))
                .child(
                    div()
                        .id("profile-editor")
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .w(px(560.))
                        .max_h(window.viewport_size().height - px(32.))
                        .p_5()
                        .flex()
                        .flex_col()
                        .gap_4()
                        .bg(colors.background)
                        .border_1()
                        .border_color(colors.border)
                        .rounded(px(13.))
                        .shadow_lg()
                        .child(
                            div()
                                .text_size(px(17.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(if editing {
                                    "Edit profile"
                                } else {
                                    "New profile"
                                }),
                        )
                        .child(fields)
                        .when_some(editor.error.clone(), |s, error| {
                            s.child(
                                div()
                                    .debug_selector(|| "profile-error".into())
                                    .text_size(px(12.))
                                    .text_color(colors.error)
                                    .child(error),
                            )
                        })
                        .child(footer),
                )
                .into_any_element(),
        )
    }
}
