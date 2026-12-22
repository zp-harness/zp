//! The sessions sidebar: date groups, search, preview / open, and a context menu.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use chrono::{DateTime, Local, TimeZone as _};
use gpui::{
    AnyElement, App, ClickEvent, Context, Entity, Focusable as _, FontWeight, IntoElement,
    MouseButton, MouseDownEvent, Pixels, Point, Task, Window, div, prelude::*, px,
};
use gpui_elements::editable_text::{EditableTextState, text_input};
use zp_session::{Session, SessionInfo, SessionManager};

use super::{ProjectWindow, RenameTarget, session_delete_dialog, session_manager};
use crate::context_menu::ContextMenu;
use crate::store::{AppPaths, AppStore, FileTrash};
use crate::theme::ActiveTheme;
use crate::ui::{icon_button, relative_time, tooltip};

/// The date group of a session in the sidebar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum SessionGroup {
    Today,
    Yesterday,
    LastWeek,
    Older,
}

impl SessionGroup {
    pub fn label(self) -> &'static str {
        match self {
            Self::Today => "Today",
            Self::Yesterday => "Yesterday",
            Self::LastWeek => "Last 7 days",
            Self::Older => "Older",
        }
    }
}

/// The group of a session last active at `modified_ms`, in local time relative to `now`.
pub fn group_for(modified_ms: i64, now: DateTime<Local>) -> SessionGroup {
    let Some(modified) = Local.timestamp_millis_opt(modified_ms).single() else {
        return SessionGroup::Older;
    };
    let days = now
        .date_naive()
        .signed_duration_since(modified.date_naive())
        .num_days();
    match days {
        i64::MIN..=0 => SessionGroup::Today,
        1 => SessionGroup::Yesterday,
        2..=6 => SessionGroup::LastWeek,
        _ => SessionGroup::Older,
    }
}

/// Sessions shown in the sidebar, shared so that rendering does not copy their search text.
pub(super) enum SessionList {
    Loading,
    Loaded(Vec<Rc<SessionInfo>>),
    Unavailable(String),
}

pub(super) struct Sidebar {
    pub sessions: SessionList,
    pub search: Entity<EditableTextState>,
    /// The highlighted session (keyboard navigation, last opened).
    pub selected: Option<PathBuf>,
    load_task: Option<Task<()>>,
    /// Kept across loads so that unchanged session files are not parsed again.
    manager: Option<SessionManager>,
}

impl Sidebar {
    pub fn new(search: Entity<EditableTextState>) -> Self {
        Self {
            sessions: SessionList::Loading,
            search,
            selected: None,
            load_task: None,
            manager: None,
        }
    }

    pub fn on_search_changed(&mut self) {}
}

impl ProjectWindow {
    pub(crate) fn load_sessions(&mut self, cx: &mut Context<Self>) {
        let Some(dir) = AppPaths::sessions_dir(cx) else {
            self.sidebar.load_task = None;
            self.sidebar.sessions = SessionList::Unavailable("No data directory".into());
            cx.notify();
            return;
        };
        let manager = match &self.sidebar.manager {
            Some(manager) if manager.root() == dir => manager.clone(),
            _ => self
                .sidebar
                .manager
                .insert(SessionManager::new(dir))
                .clone(),
        };
        let root = self.root.clone();
        let listing = cx
            .background_executor()
            .spawn(async move { manager.list(&root) });
        // Replacing the task prevents an older listing from overwriting a fresher one.
        self.sidebar.load_task = Some(cx.spawn(async move |this, cx| {
            let result = listing.await;
            let _ = this.update(cx, |this, cx| {
                if this.layout.auto_sidebar {
                    this.layout.sidebar_visible = !matches!(&result,Ok(list) if list.is_empty());
                }
                this.sidebar.sessions = match result {
                    Ok(sessions) => {
                        SessionList::Loaded(sessions.into_iter().map(Rc::new).collect())
                    }
                    Err(error) => SessionList::Unavailable(format!("{error:#}")),
                };
                cx.notify();
            });
        }));
    }

    /// Unhidden sessions matching the search, most recent first.
    pub(crate) fn visible_sessions(&self, cx: &App) -> Vec<Rc<SessionInfo>> {
        let SessionList::Loaded(sessions) = &self.sidebar.sessions else {
            return Vec::new();
        };
        let query = self.sidebar.search.read(cx).as_str().trim().to_owned();
        let project = AppStore::state(cx).projects.get(&self.root);
        sessions
            .iter()
            .filter(|info| project.is_none_or(|state| !state.hidden_sessions.contains(&info.id)))
            .filter(|info| info.matches(&query))
            .cloned()
            .collect()
    }

    pub(crate) fn on_session_click(
        &mut self,
        path: PathBuf,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sidebar.selected = Some(path.clone());
        // A single click previews; a double click (or Enter) opens for good.
        let permanent = event.click_count() >= 2;
        self.open_session_file(&path, !permanent, window, cx);
    }

    pub(crate) fn move_session_selection(
        &mut self,
        delta: isize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let sessions = self.visible_sessions(cx);
        if sessions.is_empty() {
            return;
        }
        let current = self
            .sidebar
            .selected
            .as_ref()
            .and_then(|selected| sessions.iter().position(|info| &info.path == selected));
        let next = match current {
            Some(index) => (index as isize + delta).clamp(0, sessions.len() as isize - 1) as usize,
            None if delta > 0 => 0,
            None => sessions.len() - 1,
        };
        let path = sessions[next].path.clone();
        self.sidebar.selected = Some(path.clone());
        self.open_session_file(&path, true, window, cx);
        // Keep typing in the search field.
        self.sidebar
            .search
            .read(cx)
            .focus_handle(cx)
            .focus(window, cx);
        cx.notify();
    }

    pub(crate) fn open_selected_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let sessions = self.visible_sessions(cx);
        let selected = sessions
            .iter()
            .find(|info| self.sidebar.selected.as_ref() == Some(&info.path))
            .or_else(|| sessions.first());
        if let Some(info) = selected {
            self.open_session_file(&info.path, false, window, cx);
        }
    }

    /// Sets the search text (tests).
    #[cfg(test)]
    pub fn set_session_search(&mut self, query: &str, cx: &mut Context<Self>) {
        self.sidebar
            .search
            .update(cx, |search, cx| search.emplace(query, cx));
    }

    pub(crate) fn clear_session_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sidebar
            .search
            .update(cx, |search, cx| search.emplace("", cx));
        self.focus_active(window, cx);
        cx.notify();
    }

    pub(crate) fn session_menu(
        &mut self,
        info: &SessionInfo,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let this = cx.entity().downgrade();
        let path = info.path.clone();
        let title = info.title().to_owned();
        let deletion = info.clone();
        let menu = ContextMenu::new(window, cx, |menu| {
            let (open, rename, duplicate, delete) =
                (this.clone(), this.clone(), this.clone(), this.clone());
            let (open_path, rename_path, duplicate_path, reveal_path) =
                (path.clone(), path.clone(), path.clone(), path.clone());
            menu.item("Open in New Tab", move |window, cx| {
                let _ = open.update(cx, |this, cx| {
                    this.open_session_file(&open_path, false, window, cx)
                });
            })
            .item("Rename…", move |window, cx| {
                let title = title.clone();
                let path = rename_path.clone();
                let _ = rename.update(cx, |this, cx| {
                    this.start_rename(RenameTarget::Session(path), &title, position, window, cx)
                });
            })
            .item("Duplicate", move |window, cx| {
                let _ = duplicate.update(cx, |this, cx| {
                    this.duplicate_session(&duplicate_path, window, cx)
                });
            })
            .item(reveal_label(), move |_, cx| cx.reveal_path(&reveal_path))
            .separator()
            .destructive_item("Delete", move |window, cx| {
                let _ = delete.update(cx, |this, cx| {
                    this.confirm_delete_session(&deletion, window, cx)
                });
            })
        });
        self.show_menu(menu, position, cx);
    }

    /// Forks a session into a new file and opens it.
    pub(crate) fn duplicate_session(
        &mut self,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(index) = self.tab_for_file(path, cx) {
            let id = self.tabs[index].conversation.entity_id();
            self.duplicate_tab(id, window, cx);
            return;
        }
        let result = (|| -> anyhow::Result<Session> {
            let session = Session::open(path)?;
            let leaf = session
                .leaf_id()
                .map(str::to_owned)
                .ok_or_else(|| anyhow::anyhow!("the session is empty"))?;
            match session_manager(cx) {
                Some(manager) => manager.fork(&session, &leaf),
                None => session.fork(&leaf, None),
            }
        })();
        match result {
            Ok(session) => {
                self.add_tab(session, false, window, cx);
                self.load_sessions(cx);
            }
            Err(error) => crate::workspace::report_error("Could not duplicate", &error, cx),
        }
    }

    fn confirm_delete_session(
        &mut self,
        info: &SessionInfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus_active(window, cx);
        let answer = session_delete_dialog::show(info.title(), window, cx);
        let id = info.id.clone();
        let path = info.path.clone();
        cx.spawn_in(window, async move |this, cx| {
            let Some(decision) = answer.await else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| match decision {
                session_delete_dialog::Decision::Hide => {
                    this.close_session_tab_and_hide(id, path, window, cx)
                }
                session_delete_dialog::Decision::Trash => this.trash_session(&path, window, cx),
            });
        })
        .detach();
    }

    /// Closes the session's tab, if open, then hides it from the sidebar. A running agent
    /// is stopped after asking; if the user keeps it, the session stays listed.
    fn close_session_tab_and_hide(
        &mut self,
        id: String,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.tab_for_file(&path, cx) {
            Some(index) => self.close_tab_then(index, window, cx, move |this, _, cx| {
                this.hide_session(&id, &path, cx)
            }),
            None => self.hide_session(&id, &path, cx),
        }
    }

    fn hide_session(&mut self, id: &str, path: &Path, cx: &mut Context<Self>) {
        let inserted = AppStore::update(cx, |state| {
            state
                .project_mut(&self.root)
                .hidden_sessions
                .insert(id.to_owned())
        });
        if inserted && let Err(error) = AppStore::try_flush(cx) {
            AppStore::update(cx, |state| {
                state.project_mut(&self.root).hidden_sessions.remove(id);
            });
            crate::workspace::report_error("Could not hide the session", &error, cx);
            return;
        }
        if self.sidebar.selected.as_deref() == Some(path) {
            self.sidebar.selected = None;
        }
        cx.notify();
    }

    /// Moves a session file to the trash and closes its tab on success.
    fn trash_session(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let tab = self.tab_for_file(path, cx);
        if tab.is_some_and(|index| self.tabs[index].conversation.read(cx).is_busy()) {
            crate::workspace::report_error(
                "Could not move the session to Trash",
                &anyhow::anyhow!("the session is busy; stop it or wait for it to finish"),
                cx,
            );
            return;
        }
        let trash = cx
            .try_global::<FileTrash>()
            .map_or(FileTrash::system().0, |t| t.0);
        if let Err(error) = trash(path) {
            crate::workspace::report_error("Could not move the session to Trash", &error, cx);
            return;
        }
        if let Some(index) = tab {
            self.close_tab(index, window, cx);
        }
        if self.sidebar.selected.as_deref() == Some(path) {
            self.sidebar.selected = None;
        }
        self.load_sessions(cx);
        cx.notify();
    }

    pub(crate) fn render_sidebar(&self, width: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.theme().colors.clone();
        let radius = cx.theme().metrics.radius;
        let now_ms = zp_ai::now_ms();
        let now = Local::now();
        let highlighted = self.sidebar.selected.clone().or_else(|| {
            self.active_conversation()
                .and_then(|c| c.read(cx).session_file())
        });
        let open: Vec<_> = self
            .tabs
            .iter()
            .enumerate()
            .filter_map(|(index, tab)| {
                tab.conversation
                    .read(cx)
                    .session_file()
                    .map(|path| (index, path))
            })
            .collect();
        let searching = !self.sidebar.search.read(cx).as_str().trim().is_empty();

        let body: AnyElement = match &self.sidebar.sessions {
            SessionList::Loading => muted("Loading…", cx),
            SessionList::Unavailable(reason) => muted(reason, cx),
            SessionList::Loaded(all) if all.is_empty() => muted("No sessions yet", cx),
            SessionList::Loaded(_) => {
                let sessions = self.visible_sessions(cx);
                if sessions.is_empty() {
                    muted(
                        if searching {
                            "No matching sessions"
                        } else {
                            "No sessions yet"
                        },
                        cx,
                    )
                } else {
                    let mut list = div()
                        .id("sessions")
                        .size_full()
                        .flex()
                        .flex_col()
                        .px_2()
                        .overflow_y_scroll();
                    let mut last_group = None;
                    for (index, info) in sessions.into_iter().enumerate() {
                        let group = group_for(info.modified, now);
                        if last_group != Some(group) {
                            last_group = Some(group);
                            list = list.child(
                                div()
                                    .px_2()
                                    .pt_4()
                                    .pb_1()
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(colors.text_muted)
                                    .child(group.label()),
                            );
                        }
                        let is_highlighted = highlighted.as_deref() == Some(info.path.as_path());
                        let open_tab = open.iter().find(|(_, path)| path == &info.path);
                        let path = info.path.clone();
                        let menu_info = info.clone();
                        let time = relative_time(info.modified, now_ms);
                        let age = match now_ms.saturating_sub(info.modified) / 60_000 {
                            ..=0 => "now".to_owned(),
                            m @ 1..60 => format!("{m}m"),
                            m @ 60..1440 => format!("{}h", m / 60),
                            m => format!("{}d", m / 1440),
                        };
                        let status =
                            open_tab.and_then(|(index, _)| self.render_tab_status(*index, cx));
                        list = list.child(
                            div()
                                .id(("session", index))
                                .debug_selector(move || format!("sidebar-session-{index}"))
                                .flex()
                                .h(px(37.))
                                .flex_shrink_0()
                                .items_center()
                                .gap_2()
                                .px_2()
                                .text_size(px(13.))
                                .tooltip(tooltip(format!(
                                    "{} · {} · {} messages",
                                    info.title(),
                                    time,
                                    info.message_count
                                )))
                                .rounded(radius)
                                .cursor_pointer()
                                .when(is_highlighted, |this| {
                                    this.bg(gpui::Hsla::from(colors.accent).opacity(0.13))
                                })
                                .hover(|style| style.bg(colors.surface_hover))
                                .on_click(cx.listener(move |this, event, window, cx| {
                                    this.on_session_click(path.clone(), event, window, cx)
                                }))
                                .on_mouse_down(
                                    MouseButton::Right,
                                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                                        this.session_menu(&menu_info, event.position, window, cx)
                                    }),
                                )
                                .child(
                                    div()
                                        .size(px(15.))
                                        .flex_shrink_0()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(status.unwrap_or_else(|| {
                                            gpui::svg()
                                                .data(include_bytes!(
                                                    "../../../../assets/icons/message.svg"
                                                ))
                                                .size(px(14.))
                                                .text_color(if is_highlighted {
                                                    colors.accent
                                                } else {
                                                    colors.text_muted
                                                })
                                                .into_any_element()
                                        })),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .when(is_highlighted, |s| s.font_weight(FontWeight::MEDIUM))
                                        .child(info.title().to_owned()),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .text_size(px(11.))
                                        .text_color(colors.text_muted)
                                        .child(age),
                                ),
                        );
                    }
                    list.into_any_element()
                }
            }
        };

        div()
            .id("sidebar")
            .w(px(width))
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .pl_4()
                    .pr_3()
                    .min_h(px(crate::ui::PANEL_HEADER_HEIGHT))
                    .mb_2()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("Sessions"))
                    .child(
                        icon_button(
                            "sidebar-new-chat",
                            include_bytes!("../../../../assets/icons/compose.svg"),
                            "New chat",
                            cx,
                        )
                        .on_click(cx.listener(|this, _, window, cx| this.new_tab(window, cx))),
                    ),
            )
            .child(
                div()
                    .mx_3()
                    .mb_1()
                    .px_2()
                    .h(px(33.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(if searching {
                        colors.accent
                    } else {
                        colors.code_background
                    })
                    .bg(colors.code_background)
                    .key_context("SessionSearch")
                    .child(
                        gpui::svg()
                            .data(include_bytes!("../../../../assets/icons/search.svg"))
                            .size(px(14.))
                            .text_color(colors.text_muted),
                    )
                    .child(
                        div().flex_1().min_w_0().child(
                            text_input("session-search")
                                .state(self.sidebar.search.downgrade())
                                .placeholder("Search sessions")
                                .placeholder_color(gpui::Hsla::from(colors.text_muted))
                                .caret_color(gpui::Hsla::from(colors.text))
                                .w_full()
                                .py_1()
                                .text_size(px(12.5))
                                .whitespace_nowrap(),
                        ),
                    ),
            )
            .child(div().flex_1().min_h_0().child(body))
    }
}

fn muted(text: &str, cx: &App) -> AnyElement {
    div()
        .px_3()
        .pt_1()
        .text_color(cx.theme().colors.text_muted)
        .child(text.to_owned())
        .into_any_element()
}

fn reveal_label() -> &'static str {
    if cfg!(target_os = "macos") {
        "Reveal in Finder"
    } else if cfg!(target_os = "windows") {
        "Reveal in File Explorer"
    } else {
        "Reveal in File Manager"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    #[test]
    fn groups_by_local_day() {
        let now = Local::now();
        let at = |delta: Duration| (now - delta).timestamp_millis();
        assert_eq!(group_for(at(Duration::zero()), now), SessionGroup::Today);
        // Midnight boundaries depend on the time of day, so check whole-day offsets.
        let noon = now
            .date_naive()
            .and_hms_opt(12, 0, 0)
            .and_then(|t| Local.from_local_datetime(&t).single())
            .unwrap();
        let day = |days: i64| (noon - Duration::days(days)).timestamp_millis();
        assert_eq!(group_for(day(0), noon), SessionGroup::Today);
        assert_eq!(group_for(day(1), noon), SessionGroup::Yesterday);
        assert_eq!(group_for(day(2), noon), SessionGroup::LastWeek);
        assert_eq!(group_for(day(6), noon), SessionGroup::LastWeek);
        assert_eq!(group_for(day(7), noon), SessionGroup::Older);
        assert_eq!(group_for(day(400), noon), SessionGroup::Older);
        // Clock skew: future timestamps count as today.
        assert_eq!(group_for(at(-Duration::hours(1)), now), SessionGroup::Today);
    }
}
