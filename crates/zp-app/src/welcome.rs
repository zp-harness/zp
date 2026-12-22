//! The welcome window: open a folder, start a new window, or pick a recent project.

use std::path::PathBuf;

use gpui::{
    Context, FocusHandle, Focusable, FontWeight, IntoElement, Render, Subscription, Window, div,
    prelude::*, px,
};

use crate::actions::{
    NewWindow, NextRecentProject, OpenFolder, OpenRecentProject, PreviousRecentProject,
    shortcut_keys,
};
use crate::store::AppStore;
use crate::theme::{ActiveTheme, Theme};
use crate::ui::{CUSTOM_TITLE_BAR, app_logo, relative_time, shortcut_label, title_bar, tooltip};
use crate::workspace::{self, Workspaces};

/// Root view of a welcome window.
pub struct WelcomeView {
    focus_handle: FocusHandle,
    selected: usize,
    scroll: gpui::ScrollHandle,
    _subscriptions: Vec<Subscription>,
}

impl WelcomeView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);
        let handle = window.window_handle();
        let subscriptions = vec![
            cx.observe_window_appearance(window, |_, window, cx| {
                if Theme::sync_with_appearance(window.appearance(), cx) {
                    cx.refresh_windows();
                }
            }),
            cx.observe_window_bounds(window, |_, window, cx| {
                let geometry = workspace::capture_geometry(window, cx);
                AppStore::update(cx, |state| state.welcome_window = Some(geometry));
            }),
            cx.observe_global::<AppStore>(|_, cx| cx.notify()),
            cx.on_release(move |_, cx| Workspaces::welcome_closed(handle, cx)),
        ];
        Self {
            focus_handle,
            selected: 0,
            scroll: gpui::ScrollHandle::new(),
            _subscriptions: subscriptions,
        }
    }

    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let count = AppStore::state(cx).recent_projects.len();
        if count > 0 {
            self.selected = self.selected.saturating_add_signed(delta).min(count - 1);
            self.scroll.scroll_to_item(self.selected);
            cx.notify();
        }
    }

    fn open_selected(
        &mut self,
        _: &OpenRecentProject,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(project) = AppStore::state(cx).recent_projects.get(self.selected) {
            self.open_recent(project.path.clone(), window, cx);
        }
    }

    fn open_folder(&mut self, _: &OpenFolder, window: &mut Window, cx: &mut Context<Self>) {
        workspace::prompt_open_folder(Some(window.window_handle()), cx);
    }

    fn open_recent(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let handle = window.window_handle();
        let task = workspace::open_project(&path, Some(handle), cx);
        cx.spawn(async move |_, cx| {
            if let Err(error) = task.await {
                cx.update(|cx| {
                    AppStore::update(cx, |state| state.remove_recent(&path));
                    workspace::report_error("Could not open project", &error, cx);
                });
            }
        })
        .detach();
    }
}

impl Focusable for WelcomeView {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for WelcomeView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors.clone();
        let radius = theme.metrics.radius;
        let recent = &AppStore::state(cx).recent_projects;
        let has_recent = !recent.is_empty();
        self.selected = self.selected.min(recent.len().saturating_sub(1));
        let now = zp_ai::now_ms();
        // Show whole rows even at the minimum window height.
        const ROW_HEIGHT: f32 = 57.;
        let rows = ((window.viewport_size().height.as_f32() - 224.) / ROW_HEIGHT)
            .floor()
            .clamp(2., 5.);
        let recent_list = div()
            .id("recent-projects")
            .flex()
            .flex_col()
            .track_scroll(&self.scroll)
            .max_h(px(rows * ROW_HEIGHT))
            .overflow_y_scroll()
            .children(recent.iter().enumerate().map(|(index, project)| {
                let path = project.path.clone();
                let name = zp_core::project::project_name(&path);
                let location = zp_core::project::tilde_path(&path);
                let exists = path.is_dir();
                let selected = index == self.selected;
                div()
                    .id(("recent", index))
                    .debug_selector(move || format!("recent-project-{index}"))
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap_3()
                    .px_3()
                    .h(px(ROW_HEIGHT))
                    .rounded(radius)
                    .when(selected, |s| s.bg(colors.surface_hover))
                    .cursor_pointer()
                    .hover(|s| s.bg(colors.surface_hover))
                    .tooltip(tooltip(location.clone()))
                    .child(
                        gpui::svg()
                            .data(include_bytes!("../../../assets/icons/folder.svg"))
                            .size(px(18.))
                            .flex_shrink_0()
                            .text_color(if selected {
                                colors.accent
                            } else {
                                colors.text_muted
                            }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(div().truncate().font_weight(FontWeight::MEDIUM).child(name))
                            .child(
                                div()
                                    .truncate()
                                    .text_ellipsis_middle()
                                    .text_size(px(12.))
                                    .text_color(colors.text_muted)
                                    .child(location),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(12.))
                            .text_color(if exists {
                                colors.text_muted
                            } else {
                                colors.warning
                            })
                            .child(if exists {
                                relative_time(project.last_opened, now)
                            } else {
                                "Missing".into()
                            }),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_recent(path.clone(), window, cx)
                    }))
            }));

        div()
            .id("welcome")
            .key_context("Welcome")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::open_folder))
            .on_action(cx.listener(Self::open_selected))
            .on_action(
                cx.listener(|this, _: &PreviousRecentProject, _, cx| this.move_selection(-1, cx)),
            )
            .on_action(cx.listener(|this, _: &NextRecentProject, _, cx| this.move_selection(1, cx)))
            .size_full()
            .flex()
            .flex_col()
            .bg(colors.background)
            .text_color(colors.text)
            .font(crate::ui::ui_font())
            .text_size(theme.metrics.font_size)
            .relative()
            .when(CUSTOM_TITLE_BAR, |this| {
                this.child(
                    title_bar("title-bar")
                        .child(div().flex_1())
                        .child(crate::ui::title_bar_controls(cx)),
                )
            })
            // The system draws the title bar elsewhere: keep the controls in the corner.
            .when(!CUSTOM_TITLE_BAR, |this| {
                this.child(
                    div()
                        .absolute()
                        .top_2()
                        .right_3()
                        .child(crate::ui::title_bar_controls(cx)),
                )
            })
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .child(self.render_content(recent_list.into_any_element(), has_recent, cx)),
            )
    }
}

impl WelcomeView {
    fn render_content(
        &self,
        recent_list: gpui::AnyElement,
        has_recent: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let colors = cx.theme().colors.clone();
        let logo = div()
            .flex()
            .items_center()
            .gap_2()
            .children(app_logo(cx).map(|logo| gpui::img(logo).size(px(46.))))
            .child(
                div()
                    .text_size(px(26.))
                    .font_weight(FontWeight::BOLD)
                    .child(zp_core::APP_NAME),
            );
        let shortcut = |name| {
            shortcut_keys(name, cx)
                .map(|keys| div().text_size(px(12.)).child(shortcut_label(&keys)))
        };
        let open = div()
            .id("open-folder")
            .role(gpui::accesskit::Role::Button)
            .aria_label("Open Folder")
            .flex()
            .items_center()
            .gap_4()
            .px_3()
            .py_2()
            .rounded(px(7.))
            .bg(colors.accent)
            .text_color(colors.accent_text)
            .font_weight(FontWeight::SEMIBOLD)
            .cursor_pointer()
            .hover(|s| s.opacity(0.88))
            .child("Open Folder…")
            .children(shortcut("zp::OpenFolder"))
            .on_click(|_, window, cx| window.dispatch_action(Box::new(OpenFolder), cx));
        let new = div()
            .id("new-window")
            .role(gpui::accesskit::Role::Button)
            .aria_label("New Window")
            .flex()
            .items_center()
            .gap_2()
            .py_1()
            .text_color(colors.text_muted)
            .text_size(px(12.))
            .cursor_pointer()
            .hover(|s| s.text_color(colors.text))
            .child("New Window")
            .children(shortcut("zp::NewWindow"))
            .on_click(|_, window, cx| window.dispatch_action(Box::new(NewWindow), cx));
        if !has_recent {
            return div()
                .flex()
                .flex_col()
                .items_center()
                .gap_3()
                .child(logo)
                .child(
                    div()
                        .text_size(px(20.))
                        .font_weight(FontWeight::MEDIUM)
                        .child("Open a folder to start coding"),
                )
                .child(div().mt_3().child(open))
                .child(new)
                .into_any_element();
        }
        div()
            .w(px(510.))
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(logo)
                    .child(open),
            )
            .child(
                div()
                    .mt_4()
                    .px_2()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Recent projects"),
            )
            .child(recent_list)
            .child(
                div()
                    .mx_2()
                    .border_t_1()
                    .border_color(colors.border)
                    .pt_3()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_color(colors.text_muted)
                            .text_size(px(12.))
                            .child("↑ ↓  Select      ↵  Open"),
                    )
                    .child(new),
            )
            .into_any_element()
    }
}
