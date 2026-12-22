//! The agent's questions (`ask`): the card under the call where the user picks options
//! or types answers, and the answered questions and task lists of finished calls.

use futures::channel::oneshot;
use gpui::{
    AnyElement, AppContext as _, Context, ElementId, Entity, Focusable as _, FontWeight,
    IntoElement, Window, div, prelude::*, px,
};
use gpui_elements::editable_text::{EditableTextState, StringStorage, TextChanged, text_input};
use serde_json::Value;
use zp_tools::{Answer, AskOutcome, Question, TodoList, TodoStatus};

use super::disclosure::collapsible;
use super::render::icon_button;
use super::{ConversationEvent, ConversationView};
use crate::approvals::PendingQuestions;
use crate::store::AppStore;
use crate::theme::ActiveTheme;
use crate::ui::{COMPOSER_CARD_RADIUS, TAB_WIDTH, disclosure_icon, expand_tabs};

const ICON_CLOSE: &[u8] = include_bytes!("../../../../assets/icons/x.svg");

/// Questions of an `ask` call waiting for the user.
pub struct QuestionCard {
    pub call_id: String,
    pub questions: Vec<Question>,
    /// Picked options, per question.
    selected: Vec<Vec<bool>>,
    /// Typed answers, per question.
    texts: Vec<Entity<EditableTextState>>,
    _input_changes: Vec<gpui::Subscription>,
    reply: Option<oneshot::Sender<Option<Vec<Answer>>>>,
}

impl QuestionCard {
    fn has_answer(&self, cx: &gpui::App) -> bool {
        self.selected.iter().flatten().any(|picked| *picked)
            || self
                .texts
                .iter()
                .any(|input| !input.read(cx).as_str().trim().is_empty())
    }
}

impl ConversationView {
    /// Questions waiting for the user (tests).
    #[cfg(test)]
    pub fn pending_questions(&self) -> Vec<(String, Vec<Question>)> {
        self.questions
            .iter()
            .map(|card| (card.call_id.clone(), card.questions.clone()))
            .collect()
    }

    /// The answer input of question `index` of `call_id` (tests).
    #[cfg(test)]
    pub fn question_input(&self, call_id: &str, index: usize) -> Option<Entity<EditableTextState>> {
        self.questions
            .iter()
            .find(|card| card.call_id == call_id)
            .and_then(|card| card.texts.get(index).cloned())
    }

    pub(super) fn add_questions(&mut self, pending: PendingQuestions, cx: &mut Context<Self>) {
        let questions = pending.request.questions;
        let texts: Vec<_> = questions
            .iter()
            .map(|_| cx.new(|cx| EditableTextState::new(StringStorage::default(), cx)))
            .collect();
        let input_changes = texts
            .iter()
            .map(|text| cx.subscribe(text, |_, _, _: &TextChanged, cx| cx.notify()))
            .collect();
        let selected = questions
            .iter()
            .map(|question| vec![false; question.options.len()])
            .collect();
        cx.emit(ConversationEvent::QuestionAsked(
            questions
                .first()
                .map(|question| question.question.clone())
                .unwrap_or_default(),
        ));
        let call_id = pending.call_id;
        self.questions.push(QuestionCard {
            call_id: call_id.clone(),
            questions,
            selected,
            texts,
            _input_changes: input_changes,
            reply: Some(pending.reply),
        });
        self.progress
            .update(cx, |progress, cx| progress.set_paused(true, cx));
        self.refresh_tool_row(&call_id);
        cx.emit(ConversationEvent::StatusChanged);
        cx.notify();
    }

    /// Picks (or for multiple choice, toggles) option `option` of question `question`.
    pub(crate) fn toggle_question_option(
        &mut self,
        call_id: &str,
        question: usize,
        option: usize,
        cx: &mut Context<Self>,
    ) {
        let Some(card) = self.questions.iter_mut().find(|c| c.call_id == call_id) else {
            return;
        };
        let multi = card
            .questions
            .get(question)
            .is_some_and(|question| question.multi_select);
        let Some(picked) = card.selected.get_mut(question) else {
            return;
        };
        let Some(was) = picked.get(option).copied() else {
            return;
        };
        if !multi {
            picked.iter_mut().for_each(|picked| *picked = false);
        }
        picked[option] = !was || !multi;
        // A single question with a single choice is answered by the click.
        let done = card.questions.len() == 1 && !multi;
        if done {
            self.answer_questions(call_id, cx);
            return;
        }
        self.refresh_tool_row(call_id);
        cx.notify();
    }

    /// Sends the picked options and typed text of `call_id`.
    pub(crate) fn answer_questions(&mut self, call_id: &str, cx: &mut Context<Self>) {
        let Some(card) = self.questions.iter().find(|c| c.call_id == call_id) else {
            return;
        };
        if !card.has_answer(cx) {
            return;
        }
        let answers = card
            .questions
            .iter()
            .zip(&card.selected)
            .zip(&card.texts)
            .map(|((question, picked), text)| Answer {
                selected: question
                    .options
                    .iter()
                    .zip(picked)
                    .filter(|(_, picked)| **picked)
                    .map(|(option, _)| option.label.clone())
                    .collect(),
                text: text.read(cx).as_str().trim().to_owned(),
            })
            .collect();
        self.close_questions(call_id, Some(answers), cx);
    }

    /// Dismisses the questions of `call_id` without answering.
    pub(crate) fn dismiss_questions(&mut self, call_id: &str, cx: &mut Context<Self>) {
        self.close_questions(call_id, None, cx);
    }

    fn close_questions(
        &mut self,
        call_id: &str,
        answers: Option<Vec<Answer>>,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.questions.iter().position(|c| c.call_id == call_id) else {
            return;
        };
        let mut card = self.questions.remove(index);
        if !self.needs_attention() && self.is_busy() {
            self.progress
                .update(cx, |progress, cx| progress.set_paused(false, cx));
        }
        if let Some(reply) = card.reply.take() {
            let _ = reply.send(answers);
        }
        self.refresh_tool_row(call_id);
        cx.emit(ConversationEvent::StatusChanged);
        cx.notify();
    }

    /// Enter in an answer field: sends that card's answers.
    pub(super) fn submit_focused_answers(
        &mut self,
        _: &crate::actions::SubmitAnswers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focused = self
            .questions
            .iter()
            .find(|card| {
                card.has_answer(cx)
                    && card
                        .texts
                        .iter()
                        .any(|text| text.read(cx).focus_handle(cx).is_focused(window))
            })
            .map(|card| card.call_id.clone());
        if let Some(call_id) = focused {
            self.answer_questions(&call_id, cx);
            self.focus_composer(window, cx);
        }
    }

    /// Drops pending questions (the run ended; nobody waits for the answers).
    pub(super) fn clear_questions(&mut self) {
        let ids: Vec<String> = self.questions.drain(..).map(|c| c.call_id).collect();
        for id in ids {
            self.refresh_tool_row(&id);
        }
    }

    /// A pending question is the interaction itself. Only completed calls need a disclosure.
    pub(super) fn render_questions(
        &self,
        call_id: &str,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let card = self.questions.iter().find(|c| c.call_id == call_id)?;
        let colors = cx.theme().colors.clone();
        let single = card.questions.len() == 1;
        let direct = single && !card.questions[0].multi_select;
        let ready = card.has_answer(cx);
        let skip = if single {
            "Skip question"
        } else {
            "Skip questions"
        };
        let questions = card.questions.iter().enumerate().map(|(q, question)| {
            let options = question.options.iter().enumerate().map(|(o, option)| {
                let picked = card.selected[q][o];
                let id = call_id.to_owned();
                let mut text = expand_tabs(&option.label, TAB_WIDTH).into_owned();
                let end = text.len();
                if !option.description.is_empty() {
                    text.push('\u{2003}');
                    text.push_str(&expand_tabs(&option.description, TAB_WIDTH));
                }
                let label = gpui::StyledText::new(text).with_highlights([(
                    0..end,
                    gpui::HighlightStyle {
                        color: Some(colors.text.into()),
                        font_weight: Some(FontWeight::MEDIUM),
                        ..Default::default()
                    },
                )]);
                div()
                    .id(ElementId::Name(
                        format!("question-option-{call_id}-{q}-{o}").into(),
                    ))
                    .debug_selector(move || format!("question-option-{q}-{o}"))
                    .group("answer-choice")
                    .role(gpui::accesskit::Role::Button)
                    .aria_label(option.label.clone())
                    .flex()
                    .items_start()
                    .gap_2()
                    .mx(-px(4.))
                    .px_1()
                    .py_1p5()
                    .rounded(px(7.))
                    .cursor_pointer()
                    .text_size(px(13.))
                    .line_height(px(20.))
                    .text_color(colors.text_muted)
                    .when(picked, |s| s.bg(colors.accent.opacity(0.10)))
                    .hover(|s| s.bg(colors.surface_hover))
                    .map(|row| {
                        if direct {
                            row.child(
                                div()
                                    .w(px(16.))
                                    .flex_shrink_0()
                                    .text_center()
                                    .child(format!("{}.", o + 1)),
                            )
                        } else {
                            row.child(choice_mark(question.multi_select, picked, cx))
                        }
                    })
                    .child(div().flex_1().min_w_0().whitespace_normal().child(label))
                    .when(direct, |row| {
                        row.child(
                            div()
                                .opacity(0.)
                                .group_hover("answer-choice", |s| s.opacity(1.))
                                .child(disclosure_icon(0., colors.text_muted)),
                        )
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.toggle_question_option(&id, q, o, cx);
                        if direct {
                            this.focus_composer(window, cx);
                        }
                    }))
            });
            let placeholder = if question.options.is_empty() {
                "Type your answer…"
            } else if !direct {
                "Add a comment…"
            } else {
                "Other answer…"
            };
            let id = call_id.to_owned();
            let dismiss = icon_button(
                ElementId::Name(format!("dismiss-{id}").into()),
                ICON_CLOSE,
                skip,
                cx,
            )
            .debug_selector(|| "question-dismiss".into())
            .aria_label(skip)
            .flex_shrink_0()
            .on_click(cx.listener(move |this, _, window, cx| {
                this.dismiss_questions(&id, cx);
                this.focus_composer(window, cx);
            }));
            div()
                .flex()
                .flex_col()
                .gap_1p5()
                .child(
                    div()
                        .flex()
                        .items_start()
                        .gap_2()
                        .child(
                            gpui::svg()
                                .data(include_bytes!("../../../../assets/icons/message.svg"))
                                .mt(px(3.))
                                .size(px(16.))
                                .flex_shrink_0()
                                .text_color(colors.accent),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(14.))
                                .line_height(px(22.))
                                .whitespace_normal()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(expand_tabs(&question.question, TAB_WIDTH).into_owned()),
                        )
                        .when(q == 0, |row| row.child(dismiss)),
                )
                .when(question.multi_select && !question.options.is_empty(), |s| {
                    s.child(
                        div()
                            .pl_6()
                            .text_size(px(12.))
                            .text_color(colors.text_muted)
                            .child("Select all that apply"),
                    )
                })
                .when(!question.options.is_empty(), |s| {
                    s.child(div().flex().flex_col().children(options))
                })
                .child(
                    div()
                        .key_context("QuestionAnswer")
                        .flex()
                        .items_center()
                        .gap_2()
                        .pl_2p5()
                        .pr_1()
                        .py_1()
                        .bg(colors.surface)
                        .rounded(px(8.))
                        .child(
                            text_input(ElementId::Name(
                                format!("question-text-{call_id}-{q}").into(),
                            ))
                            .state(card.texts[q].downgrade())
                            .placeholder(placeholder)
                            .placeholder_color(gpui::Hsla::from(colors.text_muted))
                            .caret_color(gpui::Hsla::from(colors.text))
                            .flex_1()
                            .min_w_0()
                            .py_1()
                            .text_size(px(13.))
                            .whitespace_nowrap(),
                        )
                        .when(direct, |row| {
                            row.child(answer_button(call_id, true, ready, cx))
                        }),
                )
        });
        Some(
            div()
                .debug_selector(|| "pending-questions".into())
                .flex()
                .flex_col()
                .gap_4()
                .p_3()
                .rounded(px(COMPOSER_CARD_RADIUS))
                .border_1()
                .border_color(colors.border)
                .children(questions)
                .when(!direct, |s| {
                    s.child(
                        div()
                            .flex()
                            .justify_end()
                            .child(answer_button(call_id, false, ready, cx)),
                    )
                })
                .into_any_element(),
        )
    }

    /// A finished `ask` or `todo` call shown from its result details: the questions
    /// with their answers, or the task list.
    pub(super) fn render_tool_details(
        &self,
        tool: &str,
        details: &Value,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let colors = cx.theme().colors.clone();
        let body = div().flex().flex_col().gap_1().text_size(px(13.));
        match tool {
            "todo" => {
                let list = TodoList::from_details(details)?;
                Some(
                    body.when(list.todos.is_empty(), |this| {
                        this.child(
                            div()
                                .text_color(colors.text_muted)
                                .child("(cleared the task list)"),
                        )
                    })
                    .children(list.todos.iter().map(|item| todo_row(item, cx)))
                    .into_any_element(),
                )
            }
            "ask" => {
                let outcome = AskOutcome::from_details(details)?;
                let answers = outcome.answers.as_ref();
                Some(
                    body.gap_2()
                        .children(outcome.questions.iter().enumerate().map(|(q, question)| {
                            let answer = answers.map(|answers| {
                                answers.get(q).map(Answer::summary).unwrap_or_default()
                            });
                            div()
                                .flex()
                                .flex_col()
                                .child(
                                    div().text_color(colors.text_muted).child(
                                        expand_tabs(&question.question, TAB_WIDTH).into_owned(),
                                    ),
                                )
                                .child(match answer {
                                    Some(answer) => div()
                                        .child(format!("→ {}", expand_tabs(&answer, TAB_WIDTH))),
                                    None => div()
                                        .italic()
                                        .text_color(colors.text_muted)
                                        .child("Skipped"),
                                })
                        }))
                        .into_any_element(),
                )
            }
            _ => None,
        }
    }

    /// The task list shown above the composer and the call that last updated it.
    pub(crate) fn current_todos(&self) -> Option<(&str, TodoList)> {
        let (call_id, details) = self.transcript.latest_tool_details("todo")?;
        if self.dismissed_todo_calls.contains(call_id) {
            return None;
        }
        let list = TodoList::from_details(details)?;
        (!list.todos.is_empty()).then_some((call_id, list))
    }

    fn dismiss_todos(&mut self, call_id: &str, cx: &mut Context<Self>) {
        self.dismissed_todo_calls.insert(call_id.to_owned());
        self.todos_open = false;
        let session_id = self.coding.as_ref().and_then(|coding| {
            let session = coding.session();
            session.is_persisted().then(|| session.id().to_owned())
        });
        if let Some(session_id) = session_id {
            AppStore::update(cx, |state| {
                state
                    .project_mut(&self.root)
                    .dismissed_todo_calls
                    .entry(session_id)
                    .or_default()
                    .insert(call_id.to_owned());
            });
        }
        cx.notify();
    }

    /// The current task list above the composer: one line, or every item when opened.
    pub(super) fn render_todo_panel(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (call_id, list) = self.current_todos()?;
        let colors = cx.theme().colors.clone();
        let open = self.todos_open;
        let openness = self.disclosures.openness("todos", open, cx);
        let completed = list.completed();
        let current = list
            .current()
            .map(|item| item.content.clone())
            .unwrap_or_default();
        let header = div()
            .id("todo-panel")
            .debug_selector(|| "todo-panel".into())
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap_2()
            .cursor_pointer()
            .child(disclosure_icon(openness.value, colors.text_muted))
            .child(
                div()
                    .flex_shrink_0()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(format!("Tasks {completed}/{}", list.todos.len())),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(colors.text_muted)
                    .when(!open, |this| this.child(current)),
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.todos_open = !this.todos_open;
                cx.notify();
            }));
        Some(
            div()
                .flex()
                .flex_col()
                .px_3()
                .py_1p5()
                .rounded(px(COMPOSER_CARD_RADIUS))
                .border_1()
                .border_color(colors.border)
                .bg(colors.surface)
                .text_size(px(12.))
                .child(div().flex().items_center().gap_2().child(header).when(
                    completed == list.todos.len(),
                    |this| {
                        let call_id = call_id.to_owned();
                        this.child(
                            icon_button(
                                "hide-completed-tasks",
                                ICON_CLOSE,
                                "Hide completed tasks",
                                cx,
                            )
                            .debug_selector(|| "hide-completed-tasks".into())
                            .flex_shrink_0()
                            .aria_label("Hide completed tasks")
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.dismiss_todos(&call_id, cx);
                                },
                            )),
                        )
                    },
                ))
                .children(collapsible(&openness, || {
                    Some(
                        div()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .pt_0p5()
                            .children(list.todos.iter().map(|item| todo_row(item, cx)))
                            .into_any_element(),
                    )
                }))
                .into_any_element(),
        )
    }
}

fn answer_button(
    call_id: &str,
    compact: bool,
    ready: bool,
    cx: &mut Context<ConversationView>,
) -> impl IntoElement {
    let colors = &cx.theme().colors;
    let id = call_id.to_owned();
    div()
        .id(ElementId::Name(format!("submit-{call_id}").into()))
        .debug_selector(|| "question-submit".into())
        .role(gpui::accesskit::Role::Button)
        .aria_label("Submit answer")
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .rounded(px(7.))
        .text_size(px(12.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(colors.text_muted)
        .map(|button| {
            if compact {
                button
                    .size(px(26.))
                    .tooltip(crate::ui::tooltip("Submit answer (Enter)"))
                    .child(
                        gpui::svg()
                            .data(include_bytes!("../../../../assets/icons/arrow-up.svg"))
                            .size(px(15.))
                            .text_color(if ready {
                                colors.accent_text
                            } else {
                                colors.text_muted
                            }),
                    )
            } else {
                button.px_3().py_1p5().bg(colors.surface).child("Submit")
            }
        })
        .when(ready, |button| {
            button
                .bg(colors.accent)
                .text_color(colors.accent_text)
                .cursor_pointer()
                .hover(|s| s.opacity(0.86))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.answer_questions(&id, cx);
                    this.focus_composer(window, cx);
                }))
        })
}

/// A drawn radio button (single choice) or checkbox (multiple choice); symbol glyphs
/// render inconsistently across fonts.
fn choice_mark(multi: bool, picked: bool, cx: &Context<ConversationView>) -> impl IntoElement {
    let colors = &cx.theme().colors;
    let border = if picked {
        colors.accent
    } else {
        colors.text_muted
    };
    let mark = div()
        .mx(px(1.))
        .mt(px(3.))
        .size(px(14.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .border_1()
        .border_color(border);
    if multi {
        mark.rounded(px(3.)).when(picked, |this| {
            this.bg(colors.accent)
                .text_color(colors.accent_text)
                .text_size(px(10.))
                .child("✓")
        })
    } else {
        mark.rounded_full().when(picked, |this| {
            this.child(div().size(px(6.)).rounded_full().bg(colors.accent))
        })
    }
}

fn todo_row(item: &zp_tools::TodoItem, cx: &Context<ConversationView>) -> impl IntoElement {
    let colors = &cx.theme().colors;
    let (mark, color) = match item.status {
        TodoStatus::Completed => ("✓", colors.success),
        TodoStatus::InProgress => ("▸", colors.accent),
        TodoStatus::Pending => ("○", colors.text_muted),
    };
    div()
        .flex()
        .gap_2()
        .child(
            div()
                .w(px(12.))
                .flex_shrink_0()
                .text_color(color)
                .child(mark),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .when(item.status == TodoStatus::Completed, |this| {
                    this.text_color(colors.text_muted).line_through()
                })
                .when(item.status == TodoStatus::InProgress, |this| {
                    this.font_weight(FontWeight::SEMIBOLD)
                })
                .child(expand_tabs(&item.content, TAB_WIDTH).into_owned()),
        )
}
