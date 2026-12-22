//! The command palette (`secondary-shift-p`): every command by name, with its shortcut.

use gpui::{
    Action, App, AppContext as _, Context, DismissEvent, Entity, EventEmitter, FocusHandle,
    Focusable, IntoElement, Render, Window, div, prelude::*, px,
};
use gpui_elements::editable_text::{EditableTextState, StringStorage, TextChanged};

use crate::actions::{self, AcceptCompletion, CloseCompletion, CompletionNext, CompletionPrevious};
use crate::theme::ActiveTheme;

/// A command of the palette.
pub struct PaletteCommand {
    pub label: &'static str,
    pub action: Box<dyn Action>,
}

/// Every command, in display order.
pub fn commands() -> Vec<PaletteCommand> {
    let command = |label, action: Box<dyn Action>| PaletteCommand { label, action };
    vec![
        command("New Chat", Box::new(actions::NewChat)),
        command(
            "Compact Conversation",
            Box::new(actions::CompactConversation),
        ),
        command("Session Tree", Box::new(actions::ToggleSessionTree)),
        command("Next Tab", Box::new(actions::NextTab)),
        command("Previous Tab", Box::new(actions::PreviousTab)),
        command("Close Tab", Box::new(actions::CloseTab)),
        command("Split Right", Box::new(actions::SplitRight)),
        command("Split Left", Box::new(actions::SplitLeft)),
        command("Split Up", Box::new(actions::SplitUp)),
        command("Split Down", Box::new(actions::SplitDown)),
        command("Toggle Sidebar", Box::new(actions::ToggleSidebar)),
        command("Toggle Changes Panel", Box::new(actions::ToggleRightPanel)),
        command(
            "Reload Templates, Skills and MCP Servers",
            Box::new(actions::ReloadResources),
        ),
        command("Settings", Box::new(actions::OpenSettings)),
        command("Open Folder…", Box::new(actions::OpenFolder)),
        command("New Window", Box::new(actions::NewWindow)),
        command("Close Window", Box::new(actions::CloseWindow)),
        command("Check for Updates…", Box::new(actions::CheckForUpdates)),
        command("About ZP", Box::new(actions::About)),
        command("Quit", Box::new(actions::Quit)),
    ]
}

/// Events of the palette.
pub enum PaletteEvent {
    /// Run this action.
    Run(Box<dyn Action>),
}

pub struct CommandPalette {
    filter: Entity<EditableTextState>,
    selected: usize,
    scroll: gpui::ScrollHandle,
    _subscription: gpui::Subscription,
}

impl EventEmitter<PaletteEvent> for CommandPalette {}
impl EventEmitter<DismissEvent> for CommandPalette {}

impl CommandPalette {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| EditableTextState::new(StringStorage::default(), cx));
        filter.read(cx).focus_handle(cx).focus(window, cx);
        let subscription = cx.subscribe(&filter, |this, _, _: &TextChanged, cx| {
            this.selected = 0;
            this.scroll.scroll_to_item(0);
            cx.notify();
        });
        Self {
            filter,
            selected: 0,
            scroll: gpui::ScrollHandle::new(),
            _subscription: subscription,
        }
    }

    /// The filter field (tests).
    #[cfg(test)]
    pub fn filter(&self) -> &Entity<EditableTextState> {
        &self.filter
    }

    /// Commands matching the filter: (label, action name).
    pub fn matches(&self, cx: &App) -> Vec<(usize, &'static str)> {
        let query = self.filter.read(cx).as_str().trim().to_lowercase();
        let mut scored: Vec<(i64, usize, &'static str)> = commands()
            .iter()
            .enumerate()
            .filter_map(|(index, c)| {
                let score = zp_core::attachments::fuzzy_score(c.label, &query)?;
                Some((score, index, c.label))
            })
            .collect();
        if !query.is_empty() {
            scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        }
        scored
            .into_iter()
            .map(|(_, index, label)| (index, label))
            .collect()
    }

    fn run(&mut self, index: Option<usize>, cx: &mut Context<Self>) {
        let matches = self.matches(cx);
        let Some((command, _)) = matches.get(index.unwrap_or(self.selected)) else {
            return;
        };
        if let Some(command) = commands().into_iter().nth(*command) {
            cx.emit(PaletteEvent::Run(command.action));
        }
    }

    /// Runs the selected command (tests and Enter).
    pub fn confirm(&mut self, cx: &mut Context<Self>) {
        self.run(None, cx);
    }

    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let count = self.matches(cx).len() as isize;
        if count > 0 {
            self.selected = (self.selected as isize + delta).rem_euclid(count) as usize;
            self.scroll.scroll_to_item(self.selected);
            cx.notify();
        }
    }
}

impl Focusable for CommandPalette {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.filter.read(cx).focus_handle(cx)
    }
}

impl Render for CommandPalette {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.theme().colors.clone();
        let matches = self.matches(cx);
        let actions = commands();
        crate::ui::menu(cx)
            .key_context("CommandPalette")
            .on_action(cx.listener(|this, _: &CompletionNext, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &CompletionPrevious, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &AcceptCompletion, _, cx| this.confirm(cx)))
            .on_action(cx.listener(|_, _: &CloseCompletion, _, cx| cx.emit(DismissEvent)))
            .w(px(520.))
            .max_w((window.viewport_size().width - px(24.)).max(px(0.)))
            .max_h((window.viewport_size().height - px(72.)).max(px(80.)))
            .gap_1p5()
            .on_mouse_down_out(cx.listener(|_, _, _, cx| cx.emit(DismissEvent)))
            .child(
                crate::ui::menu_input("palette-filter", cx)
                    .state(self.filter.downgrade())
                    .placeholder("Type a command…"),
            )
            .child(
                div()
                    .id("palette-items")
                    .min_h_0()
                    .max_h(px(360.))
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .when(matches.is_empty(), |this| {
                        this.child(
                            div()
                                .px_3()
                                .py_1()
                                .text_color(colors.text_muted)
                                .child("No matching commands"),
                        )
                    })
                    .children(
                        matches
                            .into_iter()
                            .enumerate()
                            .map(|(row, (index, label))| {
                                let keys = actions
                                    .get(index)
                                    .and_then(|c| actions::shortcut_keys(c.action.name(), cx))
                                    .map(|keys| crate::ui::shortcut_label(&keys));
                                crate::ui::menu_item(("palette-item", row), cx)
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .line_height(px(20.))
                                    .justify_between()
                                    .when(row == self.selected, |this| {
                                        this.bg(colors.surface_hover)
                                    })
                                    .child(div().min_w_0().truncate().child(label))
                                    .children(keys.map(|keys| {
                                        div()
                                            .flex_shrink_0()
                                            .text_size(px(12.))
                                            .text_color(colors.text_muted)
                                            .child(keys)
                                    }))
                                    .on_click(
                                        cx.listener(move |this, _, _, cx| this.run(Some(row), cx)),
                                    )
                            }),
                    ),
            )
    }
}
