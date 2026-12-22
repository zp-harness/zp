//! Navigation stays available while the active settings page scrolls.
use gpui::{
    App, Context, Focusable as _, FontWeight, IntoElement, Window, div, prelude::*, px, svg,
};
use gpui_elements::editable_text::text_input;

use super::{Page, SettingsWindow};
use crate::actions::{AcceptCompletion, CloseCompletion};
use crate::theme::ActiveTheme;

impl Page {
    fn category(self) -> &'static str {
        match self {
            Self::General | Self::Appearance | Self::Keybindings => "Preferences",
            Self::Models | Self::Providers | Self::Mcp => "Connections",
            Self::Permissions | Self::Subagents => "Agents",
            Self::About => "",
        }
    }

    fn matches(self, query: &str) -> bool {
        let keywords = match self {
            Self::General => {
                "default model thinking reasoning prompt cache retention titles commit message notifications"
            }
            Self::Appearance => {
                "theme dark light system panel positions session list changes conversation details transcript collapse expand"
            }
            Self::Keybindings => "keyboard shortcuts keys hotkeys",
            Self::Models => "catalog context prices cost refresh sync",
            Self::Providers => {
                "add account sign in api keys custom endpoint acp agy antigravity local harness"
            }
            Self::Mcp => "model context protocol tools server",
            Self::Permissions => {
                "approval mode auto review network sandbox allowed commands directories jev"
            }
            Self::Subagents => "delegation tasks profiles write access limits assignment",
            Self::About => "version release updates",
        };
        let label = self.label().to_lowercase();
        query
            .split_whitespace()
            .all(|word| label.contains(word) || keywords.contains(word))
    }

    pub(super) fn icon(self) -> gpui::Svg {
        // A single stroke weight keeps the small sidebar icons legible at 16px.
        let path = match self {
            Self::General => {
                "M3 7h4m5 0h9M3 17h9m5 0h4M12 7a2.5 2.5 0 1 1-5 0 2.5 2.5 0 1 1 5 0M17 17a2.5 2.5 0 1 1-5 0 2.5 2.5 0 1 1 5 0"
            }
            Self::Models => "M12 3 2 8l10 5 10-5zM2 12l10 5 10-5M2 16l10 5 10-5",
            Self::Providers => "M8 3v5m8-5v5M5 8h14v3a7 7 0 0 1-14 0zM12 18v4",
            Self::Mcp => "M3 4h18v6H3zM3 14h18v6H3zM6 7h1m-1 10h1",
            Self::Permissions => "M12 2 4 5v6c0 5 3 8 8 11 5-3 8-6 8-11V5zM8 12l3 3 5-6",
            Self::Subagents => "M9 3h6v6H9zM3 15h6v6H3zM15 15h6v6h-6zM12 9v3m-6 3v-3h12v3",
            Self::Appearance => "M21 12a9 9 0 1 1-18 0 9 9 0 1 1 18 0M12 3v18m3-17v16m3-14v12",
            Self::Keybindings => {
                "M2 5h20v14H2zM5 9h.2M9 9h.2M13 9h.2M17 9h.2M5 12h.2M9 12h.2M13 12h.2M17 12h.2M8 15h8"
            }
            Self::About => "M21 12a9 9 0 1 1-18 0 9 9 0 1 1 18 0M12 11v5m0-9v.4",
        };
        line_icon(path)
    }
}

pub(super) fn line_icon(path: &str) -> gpui::Svg {
    let data = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="black" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="{path}"/></svg>"#
    );
    svg().data(data.as_bytes()).size(px(16.)).flex_shrink_0()
}

impl SettingsWindow {
    fn matching_pages(&self, cx: &App) -> Vec<Page> {
        let query = self.nav_search.read(cx).as_str().trim().to_lowercase();
        Page::ALL
            .into_iter()
            .filter(|page| page.matches(&query))
            .collect()
    }

    fn leave_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.nav_search
            .update(cx, |field, cx| field.emplace("", cx));
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    pub(super) fn render_nav(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.theme().colors.clone();
        let compact = window.viewport_size().height < px(570.);
        let pages = self.matching_pages(cx);
        let focused = self.nav_search.read(cx).focus_handle(cx).is_focused(window);
        let searching = !self.nav_search.read(cx).as_str().is_empty();
        let search = div()
            .id("settings-search")
            .debug_selector(|| "settings-search".into())
            .key_context("SettingsSearch")
            .flex()
            .items_center()
            .gap_1p5()
            .px_2()
            .h(px(32.))
            .flex_shrink_0()
            .rounded(px(7.))
            .border_1()
            .border_color(if focused {
                colors.accent
            } else {
                colors.border
            })
            .bg(colors.background)
            .child(
                line_icon("M16 10a6 6 0 1 1-12 0 6 6 0 1 1 12 0M15 15l6 6")
                    .text_color(colors.text_muted),
            )
            .child(
                text_input("settings-query")
                    .state(self.nav_search.downgrade())
                    .placeholder("Search settings")
                    .placeholder_color(colors.text_muted)
                    .caret_color(colors.text.into())
                    .text_size(px(13.))
                    .flex_1()
                    .min_w_0()
                    .whitespace_nowrap(),
            )
            .when(!searching && !focused, |s| {
                s.child(
                    div()
                        .text_color(colors.text_muted)
                        .text_size(px(11.))
                        .child(crate::ui::shortcut_label("secondary-f")),
                )
            })
            .when(searching, |this| {
                this.child(
                    div()
                        .id("clear-settings-search")
                        .cursor_pointer()
                        .text_color(colors.text_muted)
                        .hover(|s| s.text_color(colors.text))
                        .child(line_icon("M6 6l12 12M6 18 18 6"))
                        .on_click(cx.listener(|this, _, window, cx| this.leave_search(window, cx))),
                )
            })
            .on_action(cx.listener(|this, _: &AcceptCompletion, window, cx| {
                if let Some(page) = this.matching_pages(cx).first() {
                    this.set_page(*page, cx);
                    this.leave_search(window, cx);
                }
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|this, _: &CloseCompletion, window, cx| {
                this.leave_search(window, cx);
                cx.stop_propagation();
            }));
        let mut list = div()
            .id("settings-navigation")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_0p5()
            .pb_3();
        if pages.is_empty() {
            list = list.child(
                div()
                    .p_3()
                    .text_size(px(12.))
                    .text_color(colors.text_muted)
                    .child("No matching settings"),
            );
        }
        for category in ["Preferences", "Connections", "Agents", ""] {
            let mut group = pages
                .iter()
                .copied()
                .filter(|p| p.category() == category)
                .peekable();
            if group.peek().is_none() {
                continue;
            }
            if !category.is_empty() {
                list = list.child(
                    div()
                        .pt(px(if compact { 6. } else { 16. }))
                        .pb_0p5()
                        .px_2()
                        .text_size(px(11.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(colors.text_muted)
                        .child(category),
                );
            } else {
                list = list.child(
                    div()
                        .my(px(if compact { 3. } else { 10. }))
                        .mx_2()
                        .h(px(1.))
                        .flex_shrink_0()
                        .bg(colors.border),
                );
            }
            list = list.children(group.map(|page| {
                let active = self.page == page;
                div()
                    .id(page.label())
                    .debug_selector(move || format!("settings-{}", page.label()))
                    .flex()
                    .items_center()
                    .gap_2p5()
                    .px_2()
                    .h(px(if compact { 28. } else { 34. }))
                    .flex_shrink_0()
                    .rounded(px(7.))
                    .cursor_pointer()
                    .when(active, |s| {
                        s.bg(gpui::Hsla::from(colors.accent).opacity(0.15))
                            .font_weight(FontWeight::SEMIBOLD)
                    })
                    .when(!active, |s| s.hover(|s| s.bg(colors.surface_hover)))
                    .child(page.icon().text_color(if active {
                        colors.accent
                    } else {
                        colors.text_muted
                    }))
                    .child(page.label())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.set_page(page, cx);
                        this.leave_search(window, cx);
                    }))
            }));
        }
        div()
            .w(px(198.))
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .px_3()
            .pt(px(if compact { 10. } else { 16. }))
            .bg(colors.surface)
            .border_r_1()
            .border_color(colors.border)
            .child(search)
            .child(list)
    }
}
