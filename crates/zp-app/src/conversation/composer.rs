//! The composer's extras: `/` commands, `$skill` and `@file` completions, image
//! attachments (paste and drop), and compaction (manual and automatic).

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::theme::ActiveTheme;
use gpui::{
    App, Bounds, ClipboardEntry, Context, EntityInputHandler as _, ExternalPaths, Window, px,
};
use zp_ai::ThinkingLevel;
use zp_core::attachments::{
    ImageAttachment, PathEntry, complete_path, image_mime, reference, reference_at,
};
use zp_core::permissions::PermissionMode;
use zp_core::resources::{skill_reference_at, skill_references};

use super::{ConversationEvent, ConversationView};

/// Items shown in a completion menu.
const MENU_ITEMS: usize = 50;
/// Files listed for `@` completion.
const FILE_LIMIT: usize = 20_000;
/// Age after which the listed files are read again (in the background) as `@` is typed.
const FILES_STALE: Duration = Duration::from_secs(15);

/// A slash starts a command at a word boundary, including immediately after CJK
/// text. Never interpret separators within URLs, file paths or quoted mentions.
fn slash_commands(text: &str) -> impl DoubleEndedIterator<Item = (Range<usize>, &str)> {
    text.match_indices('/').filter_map(|(start, _)| {
        if text[..start]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_ascii() && !c.is_whitespace() && !matches!(c, '(' | '[' | ','))
        {
            return None;
        }
        let rest = &text[start + 1..];
        let len = rest.find(char::is_whitespace).unwrap_or(rest.len());
        let name = &rest[..len];
        if name.contains('/') || name.contains('"') {
            return None;
        }
        Some((start..start + 1 + len, name))
    })
}

/// Complete only what was typed before the caret. When invoked in the middle
/// of a word, insert a separator so the selected command remains recognizable.
fn slash_at(text: &str, caret: usize) -> Option<(Range<usize>, &str, bool)> {
    let before = text.get(..caret)?;
    let start = before.rfind('/')?;
    let query = &before[start + 1..];
    if query.contains(char::is_whitespace) || reference_at(text, caret).is_some() {
        return None;
    }
    let prefix = before[..start].rsplit(char::is_whitespace).next()?;
    if prefix.contains(['/', '\\', '@', ':', '.']) {
        return None;
    }
    Some((start..caret, query, !prefix.is_empty()))
}

fn option_at(text: &str, caret: usize) -> Option<(Range<usize>, &str, &str)> {
    let before = text.get(..caret)?;
    let (range, name) = slash_commands(before).next_back()?;
    let args = &before[range.end..];
    if !OPTION_COMMANDS.contains(&name)
        || args.is_empty()
        || args.contains('\n')
        || reference_at(text, range.start).is_some()
    {
        return None;
    }
    Some((range.start..caret, name, args.trim_start()))
}

pub(super) fn shell_command(text: &str) -> Option<&str> {
    let command = text.trim_start().strip_prefix('!')?;
    // Markdown images are ordinary prompts.
    (!command.starts_with('[')).then_some(command.trim_start())
}

fn insert_path(draft: &str, range: Range<usize>, path: &str, browse: bool) -> (String, usize) {
    replace_token(draft, range, &reference(path, browse), !browse)
}

fn replace_token(draft: &str, range: Range<usize>, token: &str, finish: bool) -> (String, usize) {
    let (before, after) = (&draft[..range.start], &draft[range.end..]);
    let mut inserted = token.to_owned();
    let mut caret = before.len() + inserted.len();
    if finish {
        if let Some(space) = after.chars().next().filter(|c| c.is_whitespace()) {
            caret += space.len_utf8();
        } else {
            inserted.push(' ');
            caret += 1;
        }
    }
    (format!("{before}{inserted}{after}"), caret)
}

fn remove_command(text: &str, mut range: Range<usize>) -> (String, usize) {
    if text[..range.start].ends_with(' ') && text[range.end..].starts_with(' ') {
        range.end += 1;
    }
    let mut draft = text.to_owned();
    draft.replace_range(range.clone(), "");
    (draft, range.start)
}

/// A built-in `/` command.
pub struct BuiltinCommand {
    pub name: &'static str,
    pub args: &'static str,
    pub description: &'static str,
}

pub const BUILTIN_COMMANDS: [BuiltinCommand; 11] = [
    BuiltinCommand {
        name: "plan",
        args: "[goal]",
        description: "Enter read-only Plan mode",
    },
    BuiltinCommand {
        name: "compact",
        args: "[focus]",
        description: "Summarize older messages to free up context",
    },
    BuiltinCommand {
        name: "new",
        args: "",
        description: "Start a new conversation in a new tab",
    },
    BuiltinCommand {
        name: "model",
        args: "[model]",
        description: "Choose the model",
    },
    BuiltinCommand {
        name: "thinking",
        args: "[level]",
        description: "Choose the reasoning level",
    },
    BuiltinCommand {
        name: "permissions",
        args: "[mode]",
        description: "Choose the permission mode",
    },
    BuiltinCommand {
        name: "tree",
        args: "",
        description: "Show the session tree",
    },
    BuiltinCommand {
        name: "mcp",
        args: "",
        description: "Show MCP servers",
    },
    BuiltinCommand {
        name: "reload",
        args: "",
        description: "Reload prompt templates, skills and MCP servers",
    },
    BuiltinCommand {
        name: "settings",
        args: "",
        description: "Open the settings",
    },
    BuiltinCommand {
        name: "help",
        args: "",
        description: "List the commands",
    },
];

/// Built-in commands whose argument is chosen from a list in the completion menu.
const OPTION_COMMANDS: [&str; 3] = ["model", "thinking", "permissions"];

/// What accepting a completion does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CompletionAction {
    /// Replaces the whole draft and puts the caret at byte `caret`.
    Insert {
        text: String,
        caret: usize,
    },
    /// Enter selects the folder, Tab continues browsing from it.
    Folder {
        range: Range<usize>,
    },
    /// Switches to the model with this qualified id.
    Model(String),
    Thinking(ThinkingLevel),
    Permissions(PermissionMode),
}

/// One completion menu entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompletionItem {
    pub label: String,
    pub detail: String,
    pub action: CompletionAction,
    /// The current choice (marked in the menu).
    pub current: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompletionKind {
    Command,
    File,
    Skill,
    /// The choices of `/model`, `/thinking` or `/permissions`.
    Option,
}

pub struct Completion {
    pub kind: CompletionKind,
    pub items: Vec<CompletionItem>,
    pub selected: usize,
}

/// Commands the app runs itself (forwarded to the window).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WindowCommand {
    NewChat,
    Settings,
    Mcp,
    Reload,
}

pub(super) struct LocalShell {
    pub command: String,
    pub cancel: tokio_util::sync::CancellationToken,
}

impl Drop for LocalShell {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl ConversationView {
    pub(super) fn remember_prompt(&mut self, text: &str) {
        if !text.is_empty() && self.prompt_history.last().is_none_or(|last| last != text) {
            self.prompt_history.push(text.to_owned());
        }
        self.history_index = None;
        self.history_draft.clear();
    }

    /// Returns whether a history entry consumed the vertical navigation action.
    pub(super) fn recall_prompt(
        &mut self,
        previous: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.completion.is_some()
            || self.prompt_history.is_empty()
            || (!previous && self.history_index.is_none())
        {
            return false;
        }
        let can_recall = self.composer.update(cx, |input, cx| {
            if input.marked_text_range(window, cx).is_some() {
                return false;
            }
            let Some(selection) = input.selected_text_range(false, window, cx) else {
                return false;
            };
            if !selection.range.is_empty() {
                return false;
            }
            if self.history_index.is_some() {
                return true;
            }
            if input
                .as_str()
                .encode_utf16()
                .take(selection.range.start)
                .any(|unit| unit == u16::from(b'\n'))
            {
                return false;
            }
            let caret =
                input.bounds_for_range(selection.range.clone(), Bounds::default(), window, cx);
            let boundary = input.bounds_for_range(0..0, Bounds::default(), window, cx);
            match (caret, boundary) {
                (Some(caret), Some(boundary)) => (caret.top() - boundary.top()).abs() < px(1.),
                _ => selection.range.start == 0 || !input.as_str().contains('\n'),
            }
        });
        if !can_recall {
            return false;
        }
        if self.history_index.is_none() {
            self.history_draft = self.composer.read(cx).as_str().to_owned();
        }
        let index = match (self.history_index, previous) {
            (None, _) => self.prompt_history.len() - 1,
            (Some(index), true) => index.saturating_sub(1),
            (Some(index), false) => index + 1,
        };
        let text = if index == self.prompt_history.len() {
            self.history_index = None;
            std::mem::take(&mut self.history_draft)
        } else {
            self.history_index = Some(index);
            self.prompt_history[index].clone()
        };
        // Recalling a slash command must leave arrows available for history navigation.
        self.completion = None;
        self.suppress_completion = Some(text.clone());
        self.composer.update(cx, |input, cx| {
            input.emplace(&text, cx);
            input.move_to(text.len(), cx);
        });
        cx.notify();
        true
    }

    /// The open completion menu (tests).
    #[cfg(test)]
    pub fn completion(&self) -> Option<&Completion> {
        self.completion.as_ref()
    }

    /// Recomputes the completion menu for the current draft.
    pub(super) fn update_completion(&mut self, cx: &mut Context<Self>) {
        let draft = self.composer.read(cx).as_str().to_owned();
        let next = self.completion_for(&draft, cx);
        let changed = match (&self.completion, &next) {
            (None, None) => false,
            (Some(old), Some((kind, items))) => old.kind != *kind || old.items != *items,
            _ => true,
        };
        if !changed {
            return;
        }
        // A newly opened list starts at the current choice (if any); a refined one at
        // the best match.
        let reopened = match (&self.completion, &next) {
            (Some(old), Some((kind, _))) => old.kind != *kind,
            _ => true,
        };
        let selected = next.as_ref().map_or(0, |(_, items)| {
            reopened
                .then(|| items.iter().position(|item| item.current))
                .flatten()
                .unwrap_or(0)
        });
        self.completion = next.map(|(kind, items)| Completion {
            kind,
            items,
            selected,
        });
        self.completion_scroll.scroll_to_item(selected);
        cx.notify();
    }

    fn completion_for(
        &mut self,
        draft: &str,
        cx: &mut Context<Self>,
    ) -> Option<(CompletionKind, Vec<CompletionItem>)> {
        if shell_command(draft).is_some() {
            return None;
        }
        let caret = self.composer.read(cx).selected_range().end;
        // A qualified model ID can itself contain a slash.
        if let Some((_, name, query)) = option_at(draft, caret) {
            let items = self.option_items(name, query, cx);
            if !items.is_empty() {
                return Some((CompletionKind::Option, items));
            }
        }
        if let Some((range, query, separate)) = slash_at(draft, caret) {
            let mut commands = self.command_items(cx);
            commands.sort_by_key(|(name, _, _)| name != query);
            let items: Vec<_> = commands
                .into_iter()
                .filter(|(name, _, _)| {
                    name.starts_with(query) || (query.len() >= 3 && name.contains(query))
                })
                .take(MENU_ITEMS)
                .map(|(name, args, detail)| {
                    let mut label = format!("/{name}");
                    let token = if separate {
                        format!(" {label}")
                    } else {
                        label.clone()
                    };
                    let (text, caret) = replace_token(draft, range.clone(), &token, true);
                    if !args.is_empty() {
                        label.push(' ');
                        label.push_str(&args);
                    }
                    CompletionItem {
                        label,
                        detail,
                        action: CompletionAction::Insert { text, caret },
                        current: false,
                    }
                })
                .collect();
            return (!items.is_empty()).then_some((CompletionKind::Command, items));
        }
        if let Some((range, query)) = skill_reference_at(draft, caret) {
            let resources = self.coding.as_ref()?.resources();
            let (before, after) = (&draft[..range.start], &draft[range.end..]);
            let separator = if after.is_empty() { " " } else { "" };
            let follow_space = after
                .chars()
                .next()
                .filter(|c| c.is_whitespace())
                .map_or(0, char::len_utf8);
            let matches = resources.skills.iter().filter(|skill| {
                skill.name != query
                    && (skill.name.starts_with(query)
                        || (query.len() >= 3 && skill.name.contains(query)))
            });
            let items: Vec<_> = resources
                .skill(query)
                .into_iter()
                .chain(matches)
                .take(MENU_ITEMS)
                .map(|skill| {
                    let label = format!("${}", skill.name);
                    let text = format!("{before}{label}{separator}{after}");
                    let caret = before.len() + label.len() + separator.len() + follow_space;
                    CompletionItem {
                        label,
                        detail: skill.description.clone(),
                        action: CompletionAction::Insert { text, caret },
                        current: false,
                    }
                })
                .collect();
            return (!items.is_empty()).then_some((CompletionKind::Skill, items));
        }
        // `@path` at the caret, also in the middle of the text.
        let at = reference_at(draft, caret)?;
        // Outside the project only list the explicitly typed directory. In particular
        // `@../` must not recursively index every sibling repository.
        let (scope, query) = if at.query.starts_with("../") {
            at.query.split_at(at.query.rfind('/').unwrap() + 1)
        } else {
            ("", at.query.as_str())
        };
        let entries = self.project_entries(scope, cx)?;
        let items: Vec<_> = complete_path(&entries, query, MENU_ITEMS)
            .into_iter()
            .map(|entry| {
                let path = format!("{scope}{}", entry.path);
                if entry.dir {
                    return CompletionItem {
                        label: format!("{path}/"),
                        detail: "folder".to_owned(),
                        action: CompletionAction::Folder {
                            range: at.range.clone(),
                        },
                        current: false,
                    };
                }
                let (text, caret) = insert_path(draft, at.range.clone(), &path, false);
                CompletionItem {
                    label: path,
                    detail: String::new(),
                    action: CompletionAction::Insert { text, caret },
                    current: false,
                }
            })
            .collect();
        (!items.is_empty()).then_some((CompletionKind::File, items))
    }

    /// The choices of option command `name` matching `query`.
    fn option_items(&self, name: &str, query: &str, cx: &App) -> Vec<CompletionItem> {
        if self.coding.is_none() {
            return Vec::new();
        }
        let query = query.to_lowercase();
        match name {
            "model" => {
                let current = self.model().map(|model| model.qualified_id());
                self.models_matching(&query, cx)
                    .into_iter()
                    .take(MENU_ITEMS)
                    .map(|choice| {
                        let id = choice.model.qualified_id();
                        let context = choice.model.context_window;
                        CompletionItem {
                            current: current.as_ref() == Some(&id),
                            label: id.clone(),
                            detail: if context >= 1000 {
                                format!("{} · {}k", choice.provider_name, context / 1000)
                            } else {
                                choice.provider_name
                            },
                            action: CompletionAction::Model(id),
                        }
                    })
                    .collect()
            }
            "thinking" => {
                let current = self.effective_thinking();
                self.thinking_levels()
                    .into_iter()
                    .filter(|level| level.as_str().contains(&query))
                    .map(|level| CompletionItem {
                        label: level.as_str().to_owned(),
                        detail: String::new(),
                        action: CompletionAction::Thinking(level),
                        current: level == current,
                    })
                    .collect()
            }
            "permissions" => {
                let current = self.permission_mode();
                PermissionMode::ALL
                    .into_iter()
                    .filter(|mode| {
                        mode.cli_name().contains(&query)
                            || mode.label().to_lowercase().contains(&query)
                    })
                    .map(|mode| CompletionItem {
                        label: mode.cli_name().to_owned(),
                        detail: format!("{} — {}", mode.label(), mode.description()),
                        action: CompletionAction::Permissions(mode),
                        current: mode == current,
                    })
                    .collect()
            }
            _ => Vec::new(),
        }
    }

    /// For `/model`, `/thinking` or `/permissions` without an argument: lists the
    /// choices in the completion menu. Returns whether `input` was such a command.
    pub(super) fn open_command_options(
        &mut self,
        input: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(name) = input
            .strip_prefix('/')
            .filter(|name| OPTION_COMMANDS.contains(name))
        else {
            return false;
        };
        let text = format!("/{name} ");
        self.suppress_completion = None;
        self.composer.update(cx, |composer, cx| {
            composer.emplace(&text, cx);
            composer.move_to(text.len(), cx);
        });
        self.focus_composer(window, cx);
        self.update_completion(cx);
        if self.completion.is_none() && name == "model" {
            self.info = Some("No available models; add a provider in Settings".into());
        }
        cx.notify();
        true
    }

    /// Sent messages use the skills actually loaded for that turn.
    pub(crate) fn prompt_highlights(
        &self,
        text: &str,
        sent_skills: Option<&[String]>,
        cx: &App,
    ) -> Vec<(Range<usize>, gpui::HighlightStyle)> {
        if !text.contains(['/', '@', '$', '!']) {
            return Vec::new();
        }
        let colors = &cx.theme().colors;
        let style = |color: gpui::Rgba| gpui::HighlightStyle {
            color: Some(color.into()),
            ..Default::default()
        };
        if sent_skills.is_none() && shell_command(text).is_some() {
            return vec![(
                text.len() - text.trim_start().len()..text.len(),
                style(colors.warning),
            )];
        }
        let resources = self
            .coding
            .as_ref()
            .filter(|_| sent_skills.is_none())
            .map(|c| c.resources());
        let mut highlights = Vec::new();
        if sent_skills.is_none() {
            for range in zp_core::attachments::reference_ranges(text) {
                highlights.push((range, style(colors.success)));
            }
            for (range, name) in slash_commands(text) {
                if BUILTIN_COMMANDS.iter().any(|cmd| cmd.name == name)
                    || resources
                        .as_ref()
                        .is_some_and(|r| match name.strip_prefix("skill:") {
                            Some(skill) => r.skill(skill).is_some(),
                            None => r.template(name).is_some(),
                        })
                {
                    highlights.push((range, style(colors.accent)));
                }
            }
        }
        for (range, name) in skill_references(text) {
            let loaded = match sent_skills {
                Some(names) => names.iter().any(|n| n == name),
                None => resources.as_ref().is_some_and(|r| r.skill(name).is_some()),
            };
            if loaded {
                highlights.push((range, style(colors.accent)));
            }
        }
        highlights.sort_by_key(|(range, _)| range.start);
        let mut end = 0;
        highlights.retain(|(range, _)| {
            if range.start < end {
                return false;
            }
            end = range.end;
            true
        });
        highlights
    }

    /// Built-in commands, prompt templates and skills: (name, argument hint, description).
    fn command_items(&self, _cx: &App) -> Vec<(String, String, String)> {
        let mut items: Vec<(String, String, String)> = BUILTIN_COMMANDS
            .iter()
            .map(|c| {
                (
                    c.name.to_owned(),
                    c.args.to_owned(),
                    c.description.to_owned(),
                )
            })
            .collect();
        if let Some(coding) = &self.coding {
            let resources = coding.resources();
            for template in &resources.templates {
                if !items.iter().any(|(name, _, _)| *name == template.name) {
                    items.push((
                        template.name.clone(),
                        template.argument_hint.clone().unwrap_or_default(),
                        template.description.clone(),
                    ));
                }
            }
            for skill in &resources.skills {
                items.push((
                    format!("skill:{}", skill.name),
                    String::new(),
                    skill.description.clone(),
                ));
            }
        }
        items
    }

    /// The project's files and folders, loaded in the background on first use and read
    /// again when stale (the old list is offered meanwhile).
    fn project_entries(
        &mut self,
        scope: &str,
        cx: &mut Context<Self>,
    ) -> Option<Arc<Vec<PathEntry>>> {
        if self.file_scope != scope {
            self.file_scope = scope.to_owned();
            self.file_list = None;
        }
        let stale = self
            .file_list
            .as_ref()
            .is_none_or(|(_, loaded)| loaded.elapsed() >= FILES_STALE);
        if stale && !self.loading_files {
            self.loading_files = true;
            let root = self.root.join(scope);
            let scope = scope.to_owned();
            let project = scope.is_empty();
            let task = cx.background_executor().spawn(async move {
                if project {
                    zp_core::attachments::project_entries(&root, FILE_LIMIT)
                } else {
                    zp_core::attachments::directory_entries(&root, FILE_LIMIT)
                }
            });
            cx.spawn(async move |this, cx| {
                let entries = Arc::new(task.await);
                let _ = this.update(cx, |this, cx| {
                    this.loading_files = false;
                    if this.file_scope != scope {
                        this.update_completion(cx);
                        return;
                    }
                    let changed = this
                        .file_list
                        .as_ref()
                        .is_none_or(|(old, _)| **old != *entries);
                    this.file_list = Some((entries, Instant::now()));
                    if changed {
                        this.update_completion(cx);
                    }
                });
            })
            .detach();
        }
        self.file_list.as_ref().map(|(entries, _)| entries.clone())
    }

    /// Marks the listed files as stale (files may have changed): they are listed again
    /// the next time `@` is typed, offering the old list meanwhile.
    pub(super) fn invalidate_files(&mut self) {
        if let Some((_, loaded)) = &mut self.file_list
            && let Some(stale) = Instant::now().checked_sub(FILES_STALE)
        {
            *loaded = stale;
        }
    }

    pub(crate) fn move_completion(&mut self, delta: isize, cx: &mut Context<Self>) {
        if let Some(completion) = &mut self.completion {
            let count = completion.items.len() as isize;
            completion.selected = (completion.selected as isize + delta).rem_euclid(count) as usize;
            self.completion_scroll.scroll_to_item(completion.selected);
            cx.notify();
        }
    }

    /// Accepts item `index` (or the selected one).
    pub(crate) fn accept_completion(
        &mut self,
        index: Option<usize>,
        browse: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(completion) = self.completion.take() else {
            return false;
        };
        let Some(item) = completion.items.get(index.unwrap_or(completion.selected)) else {
            return false;
        };
        let (text, caret) = match item.action.clone() {
            CompletionAction::Insert { text, caret } => (text, caret),
            CompletionAction::Folder { range } => {
                insert_path(self.composer.read(cx).as_str(), range, &item.label, browse)
            }
            action => {
                self.composer.update(cx, |composer, cx| {
                    let draft = composer.as_str();
                    let Some((range, _, _)) = option_at(draft, composer.selected_range().end)
                    else {
                        return;
                    };
                    let (text, caret) = remove_command(draft, range);
                    composer.emplace(&text, cx);
                    composer.move_to(caret, cx);
                });
                self.info = None;
                match action {
                    CompletionAction::Model(id) => self.select_model_id(&id, window, cx),
                    CompletionAction::Thinking(level) => self.select_thinking(level, window, cx),
                    CompletionAction::Permissions(mode) => {
                        self.select_permission_mode(mode, window, cx)
                    }
                    CompletionAction::Insert { .. } | CompletionAction::Folder { .. } => {
                        unreachable!()
                    }
                }
                return true;
            }
        };
        if completion.kind == CompletionKind::Skill {
            self.suppress_completion = Some(text.clone());
        }
        self.composer.update(cx, |composer, cx| {
            composer.emplace(&text, cx);
            composer.move_to(caret, cx);
        });
        self.focus_composer(window, cx);
        // The text changed before the caret moved: look again from the caret (a folder
        // keeps the menu open on its contents).
        if completion.kind != CompletionKind::Skill {
            self.update_completion(cx);
        }
        cx.notify();
        true
    }

    /// Switches to the available model with qualified id `id`.
    fn select_model_id(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        match self
            .model_choices(cx)
            .into_iter()
            .find(|choice| choice.model.qualified_id() == id)
        {
            Some(choice) => self.select_model(choice.model, window, cx),
            None => {
                self.info = Some(format!("Model {id} is not available"));
                cx.notify();
            }
        }
    }

    pub(crate) fn close_completion(&mut self, cx: &mut Context<Self>) {
        if self.completion.take().is_some() {
            self.suppress_completion = Some(self.composer.read(cx).as_str().to_owned());
            cx.notify();
        }
    }

    // ----- commands ----------------------------------------------------------------

    pub(super) fn run_shell(&mut self, command: String, cx: &mut Context<Self>) {
        use zp_agent::{AgentTool as _, ToolContext};
        if command.trim().is_empty() || self.local_shell.is_some() {
            return;
        }
        let cancel = tokio_util::sync::CancellationToken::new();
        let mut context = ToolContext::detached("composer", cancel.clone());
        context.sandbox = self
            .coding
            .as_ref()
            .and_then(|session| session.permissions())
            .map(|gate| gate.local_sandbox());
        self.local_shell = Some(LocalShell {
            command: command.clone(),
            cancel,
        });
        self.shell_output = None;
        self.completion = None;
        self.composer.update(cx, |input, cx| input.emplace("", cx));
        let root = self.root.clone();
        let task = crate::gpui_tokio::Tokio::spawn(cx, async move {
            let tool = zp_tools::BashTool::new(root);
            tool.execute(serde_json::json!({"command": command}), context)
                .await
        });
        cx.spawn(async move |this, cx| {
            let output = match task.await {
                Ok(Ok(result)) => result
                    .content
                    .iter()
                    .filter_map(|c| c.as_text())
                    .collect::<String>(),
                Ok(Err(error)) => format!("{error:#}"),
                Err(error) => error.to_string(),
            };
            let _ = this.update(cx, |this, cx| {
                let Some(shell) = this.local_shell.take() else {
                    return;
                };
                this.shell_output = Some(format!("!{}\n{output}", shell.command));
                this.invalidate_files();
                cx.emit(ConversationEvent::FilesChanged);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Handle a command embedded in a draft. Local actions leave the surrounding
    /// message in the composer. Prompt commands keep it in the outgoing text.
    pub(super) fn inline_command(
        &mut self,
        text: &mut String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !text.contains('/') {
            return false;
        }
        let Some(coding) = self.coding.as_ref() else {
            return false;
        };
        let resources = coding.resources();
        let files: Vec<_> = zp_core::attachments::reference_ranges(text).collect();
        let Some((range, name)) = slash_commands(text).find(|(range, name)| {
            !files.iter().any(|file| file.contains(&range.start))
                && (BUILTIN_COMMANDS.iter().any(|cmd| cmd.name == *name)
                    || resources.template(name).is_some()
                    || name
                        .strip_prefix("skill:")
                        .is_some_and(|skill| resources.skill(skill).is_some()))
        }) else {
            return false;
        };
        if range.start == 0 {
            return false;
        }
        if let Some(skill) = name
            .strip_prefix("skill:")
            .filter(|s| resources.skill(s).is_some())
        {
            let replacement = format!("${skill}");
            text.replace_range(range, &replacement);
            return false;
        }
        if let Some(template) = resources.template(name) {
            let args = zp_core::resources::parse_command_args(text[range.end..].trim());
            let body = zp_core::resources::substitute_args(&template.body, &args);
            *text = format!("{}{body}", &text[..range.start]);
            return false;
        }
        if name == "plan" {
            if !self.enable_plan(cx) {
                return true;
            }
            *text = remove_command(text, range).0;
            return false;
        }
        if OPTION_COMMANDS.contains(&name) {
            let (draft, caret) = replace_token(text, range.clone(), &text[range], true);
            self.composer.update(cx, |input, cx| {
                input.emplace(&draft, cx);
                input.move_to(caret, cx);
            });
            self.update_completion(cx);
            return true;
        }
        if !self.running && self.run_builtin(&text[range.clone()], window, cx) {
            let (draft, caret) = remove_command(text, range);
            self.composer.update(cx, |input, cx| {
                input.emplace(&draft, cx);
                input.move_to(caret, cx);
            });
            return true;
        }
        false
    }

    /// Runs `input` if it is a built-in command; returns whether it was one.
    pub(super) fn run_builtin(
        &mut self,
        input: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(command) = input.strip_prefix('/') else {
            return false;
        };
        let (name, args) = command
            .split_once(char::is_whitespace)
            .map_or((command, ""), |(n, a)| (n, a.trim()));
        match name {
            "compact" => self.compact(Some(args.to_owned()).filter(|a| !a.is_empty()), cx),
            "new" => cx.emit(ConversationEvent::Command(WindowCommand::NewChat)),
            "model" => self.run_model_command(args, window, cx),
            "thinking" => self.run_thinking_command(args, window, cx),
            "permissions" => self.run_permissions_command(args, window, cx),
            "tree" => self.toggle_tree(cx),
            "mcp" => cx.emit(ConversationEvent::Command(WindowCommand::Mcp)),
            "reload" => cx.emit(ConversationEvent::Command(WindowCommand::Reload)),
            "settings" => cx.emit(ConversationEvent::Command(WindowCommand::Settings)),
            "help" => {
                let mut lines: Vec<String> = BUILTIN_COMMANDS
                    .iter()
                    .map(|c| {
                        format!("/{} {} — {}", c.name, c.args, c.description).replace("  ", " ")
                    })
                    .collect();
                let names: Vec<String> = self
                    .command_items(cx)
                    .into_iter()
                    .skip(BUILTIN_COMMANDS.len())
                    .map(|(name, _, _)| format!("/{name}"))
                    .collect();
                if !names.is_empty() {
                    lines.push(format!("Templates and skills: {}", names.join(", ")));
                }
                lines.push(
                    "Type $ for a skill, @ for a file or folder, or start with ! to run a local shell command."
                        .into(),
                );
                self.info = Some(lines.join("\n"));
            }
            _ => return false,
        }
        cx.notify();
        true
    }

    /// `/model <query>`: switches to the only model matching `query` (or an exact id).
    fn run_model_command(&mut self, query: &str, window: &mut Window, cx: &mut Context<Self>) {
        let choices = self.models_matching(query, cx);
        let lower = query.to_lowercase();
        let exact = choices.iter().find(|choice| {
            choice.model.qualified_id().to_lowercase() == lower
                || choice.model.id.to_lowercase() == lower
        });
        match (exact, choices.as_slice()) {
            (Some(choice), _) | (None, [choice]) => {
                self.select_model(choice.model.clone(), window, cx)
            }
            (None, []) => self.info = Some(format!("No available model matches “{query}”")),
            (None, _) => {
                self.info = Some(format!(
                    "{} models match “{query}”; type /model to choose one",
                    choices.len()
                ))
            }
        }
    }

    /// `/thinking <level>`.
    fn run_thinking_command(&mut self, arg: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.coding.is_none() {
            return;
        }
        let supported = self.thinking_levels();
        match arg.to_lowercase().parse::<ThinkingLevel>() {
            Ok(level) if supported.contains(&level) => self.select_thinking(level, window, cx),
            _ => {
                let names: Vec<&str> = supported.iter().map(|l| l.as_str()).collect();
                self.info = Some(format!(
                    "Unknown reasoning level “{arg}”; this model supports: {}",
                    names.join(", ")
                ));
            }
        }
    }

    /// `/permissions <mode>`.
    fn run_permissions_command(&mut self, arg: &str, window: &mut Window, cx: &mut Context<Self>) {
        let lower = arg.to_lowercase();
        match PermissionMode::ALL
            .into_iter()
            .find(|mode| mode.cli_name() == lower || mode.label().to_lowercase() == lower)
        {
            Some(mode) => self.select_permission_mode(mode, window, cx),
            None => {
                let names: Vec<&str> = PermissionMode::ALL.iter().map(|m| m.cli_name()).collect();
                self.info = Some(format!(
                    "Unknown permission mode “{arg}”; choose one of: {}",
                    names.join(", ")
                ));
            }
        }
    }

    // ----- attachments -------------------------------------------------------------

    /// Images attached to the next message (tests).
    #[cfg(test)]
    pub fn attachments(&self) -> &[ImageAttachment] {
        &self.attachments
    }

    pub(crate) fn remove_attachment(&mut self, index: usize, cx: &mut Context<Self>) {
        if index < self.attachments.len() {
            self.attachments.remove(index);
            cx.notify();
        }
    }

    /// `cmd-v` with an image (or copied files) on the clipboard attaches them; returns
    /// whether the clipboard had any (plain text is left to the text field).
    pub(crate) fn paste_attachments(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(item) = cx.read_from_clipboard() else {
            return false;
        };
        let mut handled = false;
        for entry in item.entries() {
            match entry {
                ClipboardEntry::Image(image) => {
                    let mime = image.format.mime_type().to_owned();
                    if image_mime(Path::new(&format!(
                        "x.{}",
                        mime.rsplit('/').next().unwrap_or("")
                    )))
                    .is_some()
                    {
                        match ImageAttachment::new("Pasted image", mime, image.bytes.clone()) {
                            Ok(image) => self.attachments.push(image),
                            Err(error) => self.info = Some(format!("{error:#}")),
                        }
                    } else {
                        self.info = Some(format!("Images of type {mime} cannot be attached"));
                    }
                    handled = true;
                }
                ClipboardEntry::ExternalPaths(paths) => {
                    self.attach_paths(paths.paths(), cx);
                    handled = true;
                }
                ClipboardEntry::String(_) => {}
            }
        }
        if handled {
            cx.notify();
        }
        handled
    }

    /// Dropped files: images are attached, other files referenced with `@`.
    pub(crate) fn drop_paths(
        &mut self,
        paths: &ExternalPaths,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.attach_paths(paths.paths(), cx);
        self.focus_composer(window, cx);
        cx.notify();
    }

    fn attach_paths(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        let mut references = Vec::new();
        for path in paths {
            if image_mime(path).is_some() {
                match ImageAttachment::from_file(path) {
                    Ok(image) => self.attachments.push(image),
                    Err(error) => self.info = Some(format!("{error:#}")),
                }
            } else if path.is_file() {
                let shown = zp_tools::display_path(&self.root, path);
                references.push(if shown.contains(' ') {
                    format!("@\"{shown}\"")
                } else {
                    format!("@{shown}")
                });
            }
        }
        if !references.is_empty() {
            let draft = self.composer.read(cx).as_str().to_owned();
            let separator = if draft.is_empty() || draft.ends_with(char::is_whitespace) {
                ""
            } else {
                " "
            };
            let text = format!("{draft}{separator}{} ", references.join(" "));
            self.composer.update(cx, |composer, cx| {
                composer.emplace(&text, cx);
                composer.move_to(text.len(), cx);
            });
        }
    }

    // ----- compaction --------------------------------------------------------------

    #[cfg(all(test, unix))]
    pub(crate) fn shell_result(&self) -> Option<&str> {
        self.shell_output.as_deref()
    }

    /// The note above the composer (tests).
    #[cfg(test)]
    pub fn info_text(&self) -> Option<String> {
        self.info.clone()
    }

    /// Compactions on the shown branch (tests).
    #[cfg(test)]
    pub fn compaction_count(&self) -> usize {
        self.coding.as_ref().map_or(0, |coding| {
            coding
                .session()
                .branch_path(None)
                .iter()
                .filter(|e| matches!(e.data, zp_session::EntryData::Compaction { .. }))
                .count()
        })
    }

    /// Whether a compaction is running.
    pub fn is_compacting(&self) -> bool {
        self.compacting || self.auto_compacting
    }

    /// Summarizes older messages; then runs `then` (a prompt or a retry) if given.
    pub(crate) fn compact(&mut self, focus: Option<String>, cx: &mut Context<Self>) {
        let Some(coding) = self.coding.clone() else {
            return;
        };
        if self.running || self.compacting {
            return;
        }
        self.compacting = true;
        self.start_status_updates(cx);
        self.refresh_last_row();
        self.run_error = None;
        cx.emit(ConversationEvent::StatusChanged);
        cx.notify();
        let task =
            crate::gpui_tokio::Tokio::spawn(
                cx,
                async move { coding.compact(focus.as_deref()).await },
            );
        self.run_task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.compacting = false;
                this.refresh_last_row();
                match result {
                    Ok(Ok(Some((before, after)))) => {
                        this.info = Some(format!(
                            "Compacted the conversation: about {} → {} tokens",
                            crate::ui::format_tokens(before),
                            crate::ui::format_tokens(after)
                        ));
                        this.reload_transcript();
                    }
                    Ok(Ok(None)) => this.info = Some("Nothing to compact yet".into()),
                    Ok(Err(error)) => {
                        this.run_error = Some(format!("Compaction failed: {error:#}"))
                    }
                    Err(error) => this.run_error = Some(format!("Compaction failed: {error}")),
                }
                cx.emit(ConversationEvent::StatusChanged);
                cx.emit(ConversationEvent::FilesChanged);
                this.stop_status_updates(cx);
                cx.notify();
            });
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_names_are_unique() {
        let mut names: Vec<&str> = BUILTIN_COMMANDS.iter().map(|c| c.name).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), BUILTIN_COMMANDS.len());
    }
}
