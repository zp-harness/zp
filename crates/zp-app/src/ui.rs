//! Small shared UI pieces.

use gpui::{
    AnyElement, AnyView, App, ClickEvent, Context, DispatchPhase, Div, ElementId, Font,
    FontFallbacks, IntoElement, MouseButton, MouseMoveEvent, MouseUpEvent, Render, Rgba,
    SharedString, Stateful, Svg, Transformation, Window, canvas, div, font, prelude::*, px,
    radians, svg,
};

use gpui_elements::editable_text::{EditableTextElement, text_input};

use crate::theme::ActiveTheme;

/// Whether windows draw their own title bar. On macOS the system titlebar is transparent
/// and the traffic lights sit on our title row; elsewhere the native titlebar is kept.
pub const CUSTOM_TITLE_BAR: bool = cfg!(target_os = "macos");
/// A menu's inner corners follow the outer curve across the 6 px inset.
pub const PANEL_RADIUS: f32 = 13.;
const MENU_INSET: f32 = 6.;
const MENU_ITEM_RADIUS: f32 = PANEL_RADIUS - MENU_INSET;
/// Text in both the chat and commit editors lines up with their action rows.
pub const EDITOR_PADDING_X: f32 = 16.;
pub const EDITOR_PADDING_TOP: f32 = 12.;
/// Minimum text area height for conversation and commit editors.
pub const COMPOSER_MIN_HEIGHT: f32 = 44.;
/// Space between the floating composer and the workspace bottom.
pub const COMPOSER_BOTTOM_INSET: f32 = 12.;
/// Session header and Changes mode switch start at the top of the workspace.
pub const PANEL_HEADER_HEIGHT: f32 = 34.;
/// Height of the combined tab and title row in project windows.
pub const WORKSPACE_BAR_HEIGHT: f32 = 48.0;
/// Height of the custom title row.
pub const TITLE_BAR_HEIGHT: f32 = 36.0;
/// Where the macOS traffic lights are drawn (vertically centered in the title row).
pub const TRAFFIC_LIGHTS: (f32, f32) = (12.0, 11.0);
/// Leading space for the macOS traffic lights, or the usual window inset elsewhere.
pub const TITLE_BAR_INSET: f32 = if CUSTOM_TITLE_BAR { 78. } else { 12. };

/// Floating surfaces use a shadow to separate them from the content underneath.
pub fn popup(cx: &App) -> Div {
    div()
        .bg(cx.theme().colors.popup)
        .rounded(px(PANEL_RADIUS))
        .shadow_lg()
}

/// Put scrolling lists inside this frame to preserve the inset at both ends.
pub fn menu(cx: &App) -> Div {
    popup(cx).occlude().flex().flex_col().p(px(MENU_INSET))
}

pub fn menu_item(id: impl Into<ElementId>, cx: &App) -> Stateful<Div> {
    let hover = cx.theme().colors.surface_hover;
    div()
        .id(id)
        .flex_shrink_0()
        .px_2p5()
        .py(px(5.))
        .rounded(px(MENU_ITEM_RADIUS))
        .cursor_pointer()
        .hover(move |s| s.bg(hover))
}

pub fn menu_input(id: &'static str, cx: &App) -> EditableTextElement {
    let colors = &cx.theme().colors;
    text_input(id)
        .w_full()
        .flex_shrink_0()
        .px_2p5()
        .py_1p5()
        .rounded(px(MENU_ITEM_RADIUS))
        .bg(colors.background)
        .placeholder_color(gpui::Hsla::from(colors.text_muted))
        .caret_color(gpui::Hsla::from(colors.text))
        .whitespace_nowrap()
}

/// Hides the provider prefix when the model name already has a namespace.
pub fn model_display_name(qualified_id: &str) -> &str {
    if let Some((_, model)) = qualified_id.split_once('/')
        && model.matches('/').count() == 1
    {
        model
    } else {
        qualified_id
    }
}

/// A custom title row: drags the window, double-click zooms (per system preference).
pub fn title_bar(id: impl Into<ElementId>) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(TITLE_BAR_HEIGHT))
        .w_full()
        .flex_shrink_0()
        .flex()
        .items_center()
        .pl(px(TITLE_BAR_INSET))
        .pr_3()
        .on_mouse_down(MouseButton::Left, |event, window, _| {
            if event.click_count == 2 {
                window.titlebar_double_click();
            } else {
                window.start_window_move();
            }
        })
}

/// The ZP logo (`assets/icon.png`), decoded once.
pub fn app_logo(cx: &App) -> Option<std::sync::Arc<gpui::RenderImage>> {
    static LOGO: std::sync::OnceLock<Option<std::sync::Arc<gpui::RenderImage>>> =
        std::sync::OnceLock::new();
    LOGO.get_or_init(|| {
        gpui::Image::from_bytes(
            gpui::ImageFormat::Png,
            include_bytes!("../../../assets/icon.png").to_vec(),
        )
        .to_image_data(cx.svg_renderer())
        .inspect_err(|error| tracing::warn!(%error, "could not decode the ZP logo"))
        .ok()
    })
    .clone()
}

/// An icon-only workspace action. Keep mouse-downs off the draggable title bar.
pub fn icon_button(
    id: &'static str,
    icon: &'static [u8],
    label: impl Into<SharedString>,
    cx: &App,
) -> Stateful<Div> {
    let label = label.into();
    let colors = &cx.theme().colors;
    let hover = colors.surface_hover;
    div()
        .id(id)
        .group(id)
        .role(gpui::accesskit::Role::Button)
        .aria_label(label.clone())
        .size(px(29.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(7.))
        .cursor_pointer()
        .hover(move |s| s.bg(hover))
        .tooltip(tooltip(label))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            svg()
                .data(icon)
                .size(px(16.))
                .text_color(colors.text_muted)
                .group_hover(id, |s| s.text_color(colors.text)),
        )
}

/// A compact Settings shortcut in the workspace footer.
pub fn settings_button(compact: bool, cx: &App) -> Stateful<Div> {
    let colors = cx.theme().colors.clone();
    div()
        .id("open-settings")
        .flex()
        .items_center()
        .gap_1p5()
        .px_2()
        .py_1()
        .rounded(px(6.))
        .cursor_pointer()
        .hover(|s| s.bg(colors.surface_hover).text_color(colors.text))
        .child(
            svg()
                .data(include_bytes!("../../../assets/icons/settings.svg"))
                .text_color(colors.text_muted)
                .size(px(14.)),
        )
        .aria_label("Settings")
        .when(compact, |s| s.tooltip(tooltip("Settings")))
        .when(!compact, |s| s.child("Settings"))
        .on_click(|_, _, cx| crate::settings::SettingsWindow::open(cx))
}

/// The Update button and settings gear in a custom title row (macOS).
pub fn title_bar_controls(cx: &App) -> Div {
    let colors = cx.theme().colors.clone();
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .flex_shrink_0()
        .children(crate::updates::title_bar_button(false, cx))
        .child(
            div()
                .id("open-settings")
                .size(px(28.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.))
                .cursor_pointer()
                .tooltip(tooltip("Settings"))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(|_, _, cx| {
                    cx.stop_propagation();
                    crate::settings::SettingsWindow::open(cx);
                })
                .child(
                    svg()
                        .data(include_bytes!("../../../assets/icons/settings.svg"))
                        .text_color(colors.text_muted)
                        .size(px(16.)),
                ),
        )
}

/// A key binding (`secondary-shift-n`) as shown to users: `⇧⌘N` on macOS,
/// `Ctrl+Shift+N` elsewhere.
pub fn shortcut_label(binding: &str) -> String {
    let parts: Vec<&str> = binding.split('-').collect();
    let (key, modifiers) = parts.split_last().map_or(("", &[][..]), |(k, m)| (*k, m));
    let has = |name: &str| modifiers.iter().any(|m| m.eq_ignore_ascii_case(name));
    let key = match key {
        "enter" => "Enter".to_owned(),
        "escape" => "Esc".to_owned(),
        "tab" => "Tab".to_owned(),
        "space" => "Space".to_owned(),
        key => key.to_uppercase(),
    };
    if cfg!(target_os = "macos") {
        let mut label = String::new();
        if has("ctrl") {
            label.push('⌃');
        }
        if has("alt") {
            label.push('⌥');
        }
        if has("shift") {
            label.push('⇧');
        }
        if has("secondary") || has("cmd") {
            label.push('⌘');
        }
        label + &key
    } else {
        let mut parts = Vec::new();
        if has("secondary") || has("ctrl") {
            parts.push("Ctrl");
        }
        if has("alt") {
            parts.push("Alt");
        }
        if has("shift") {
            parts.push("Shift");
        }
        parts.push(&key);
        parts.join("+")
    }
}

/// "just now", "5m ago", "3h ago", "2d ago", or a date for older times.
pub fn relative_time(ms: i64, now_ms: i64) -> String {
    let seconds = (now_ms - ms).max(0) / 1000;
    match seconds {
        s if s < 60 => "just now".into(),
        s if s < 3600 => format!("{}m ago", s / 60),
        s if s < 86_400 => format!("{}h ago", s / 3600),
        s if s < 7 * 86_400 => format!("{}d ago", s / 86_400),
        _ => zp_session::time::format_iso(ms)[..10].to_owned(),
    }
}

/// A flat button with a label and an optional shortcut hint.
pub fn button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    shortcut: Option<&str>,
    cx: &App,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let colors = &cx.theme().colors;
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_between()
        .gap_4()
        .px_3()
        .py_1p5()
        .rounded(cx.theme().metrics.radius)
        .border_1()
        .border_color(colors.border)
        .bg(colors.surface)
        .cursor_pointer()
        .hover(|style| style.bg(colors.surface_hover))
        .child(div().child(label.into()))
        .when_some(shortcut, |this, shortcut| {
            this.child(
                div()
                    .text_color(colors.text_muted)
                    .child(shortcut_label(shortcut)),
            )
        })
        .on_click(on_click)
}

/// A checkbox whose selected state is supplied by the caller.
pub fn checkbox(id: &'static str, label: &str, checked: bool, cx: &App) -> Stateful<Div> {
    use gpui::accesskit::{Role, Toggled};

    let colors = &cx.theme().colors;
    div()
        .id(id)
        .role(Role::CheckBox)
        .aria_label(label.to_owned())
        .aria_toggled(if checked {
            Toggled::True
        } else {
            Toggled::False
        })
        .flex()
        .items_center()
        .gap_2()
        .cursor_pointer()
        .child(
            div()
                .size(px(14.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(3.))
                .border_1()
                .border_color(if checked {
                    colors.accent
                } else {
                    colors.text_muted
                })
                .when(checked, |this| {
                    this.bg(colors.accent)
                        .text_color(colors.accent_text)
                        .text_size(px(10.))
                        .child("✓")
                }),
        )
        .child(label.to_owned())
}

/// A plain text tooltip.
pub struct TextTooltip(SharedString);

impl Render for TextTooltip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.theme().colors.clone();
        div()
            .px_2()
            .py_1()
            .max_w(px(320.))
            .rounded(px(4.))
            .border_1()
            .border_color(colors.border)
            .bg(colors.surface)
            .shadow_md()
            .font(ui_font())
            .text_size(px(12.))
            .text_color(colors.text)
            .child(expand_tabs(&self.0, TAB_WIDTH).into_owned())
    }
}

/// Builds a [`TextTooltip`], for `.tooltip(…)`.
pub fn tooltip(
    text: impl Into<SharedString>,
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let text = text.into();
    move |_, cx| cx.new(|_| TextTooltip(text.clone())).into()
}

const ICON_DISCLOSURE: &[u8] = include_bytes!("../../../assets/icons/chevron-right.svg");

/// Fallback font families appended to UI and monospace fonts on macOS to ensure
/// Simplified/Traditional Chinese and Japanese glyphs resolve consistently.
pub fn default_font_fallbacks() -> Option<FontFallbacks> {
    if cfg!(target_os = "macos") {
        Some(FontFallbacks::from_fonts(vec![
            "PingFang SC".to_owned(),
            "PingFang TC".to_owned(),
            "PingFang HK".to_owned(),
            "Hiragino Sans".to_owned(),
        ]))
    } else {
        None
    }
}

/// Registers window-wide mouse-move and mouse-up listeners (firing even when dragging
/// outside the parent element) via a zero-layout canvas child.
pub fn on_window_mouse(
    on_move: impl Fn(&MouseMoveEvent, DispatchPhase, &mut Window, &mut App) + 'static,
    on_up: impl Fn(&MouseUpEvent, DispatchPhase, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let on_move = std::rc::Rc::new(on_move);
    let on_up = std::rc::Rc::new(on_up);
    canvas(
        |_, _, _| {},
        move |_, _, window, _| {
            let on_move = on_move.clone();
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                on_move(event, phase, window, cx);
            });
            let on_up = on_up.clone();
            window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                on_up(event, phase, window, cx);
            });
        },
    )
    .absolute()
    .size_0()
    .into_any_element()
}

/// The font of ordinary UI text (the platform's system font).
pub fn ui_font() -> Font {
    let mut ui = font(".SystemUIFont");
    ui.fallbacks = default_font_fallbacks();
    ui
}

/// A monospace font with the default CJK fallbacks attached.
pub fn mono_font(family: impl Into<SharedString>) -> Font {
    let mut mono = font(family);
    mono.fallbacks = default_font_fallbacks();
    mono
}

/// The row centers the chevron on its rotation axis in both states.
///
/// `openness` runs from 0 (closed, pointing right) to 1 (open, pointing down): in between,
/// while the block opens or closes, the chevron is turned that far.
pub fn disclosure_icon(openness: f32, color: Rgba) -> Svg {
    svg()
        .data(ICON_DISCLOSURE)
        .with_transformation(Transformation::rotate(radians(
            openness.clamp(0., 1.) * std::f32::consts::FRAC_PI_2,
        )))
        .size(px(12.))
        .flex_shrink_0()
        .text_color(color)
}

/// Columns between tab stops in code and messages; command output uses a terminal's
/// [`TERMINAL_TAB_WIDTH`].
pub const TAB_WIDTH: usize = 4;
pub const TERMINAL_TAB_WIDTH: usize = 8;

/// Text as drawn: tabs become spaces up to the next tab stop, every `width` columns,
/// CRLF/CR line endings normalize to `\n`, and other control characters are stripped.
/// gpui has no tab stops and draws tabs and control characters as missing-glyph boxes.
pub fn expand_tabs(text: &str, width: usize) -> std::borrow::Cow<'_, str> {
    if !text.chars().any(|c| c != '\n' && c.is_control()) {
        return text.into();
    }
    let mut expanded = String::with_capacity(text.len() + width);
    let mut column = 0;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\t' => {
                let spaces = width - column % width;
                expanded.extend(std::iter::repeat_n(' ', spaces));
                column += spaces;
            }
            '\n' => {
                expanded.push('\n');
                column = 0;
            }
            '\r' => {
                if chars.peek() != Some(&'\n') {
                    expanded.push('\n');
                    column = 0;
                }
            }
            c if c.is_control() => {}
            c => {
                expanded.push(c);
                column += 1;
            }
        }
    }
    expanded.into()
}

/// Whether a link from untrusted text (terminal output, model markdown) may be opened:
/// only web, mail and file URLs, never command schemes like `javascript:` or `vscode:`.
pub fn openable_url(url: &str) -> bool {
    url.split_once(':').is_some_and(|(scheme, rest)| {
        matches!(
            scheme.to_ascii_lowercase().as_str(),
            "http" | "https" | "ftp" | "file" | "mailto"
        ) && !rest.is_empty()
            && !url.chars().any(char::is_control)
    })
}

/// `1234` → `1.2k`, `2500000` → `2.5M`.
pub fn format_tokens(tokens: u64) -> String {
    match tokens {
        t if t >= 1_000_000 => format!("{:.1}M", t as f64 / 1_000_000.0),
        t if t >= 1_000 => format!("{:.1}k", t as f64 / 1_000.0),
        t => t.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tabs_expand_to_the_next_tab_stop() {
        assert_eq!(expand_tabs("no tabs", 4), "no tabs");
        assert_eq!(expand_tabs("\tx", 4), "    x");
        assert_eq!(
            expand_tabs("zp-harness/zp\t1\tfalse\nab\tc", 8),
            "zp-harness/zp   1       false\nab      c"
        );
        assert_eq!(expand_tabs("a\r\nb\rc\x00\x0b\x7fd", 4), "a\nb\ncd");
    }

    #[test]
    fn shortcut_labels() {
        if cfg!(target_os = "macos") {
            assert_eq!(shortcut_label("secondary-shift-n"), "⇧⌘N");
            assert_eq!(shortcut_label("secondary-alt-b"), "⌥⌘B");
        } else {
            assert_eq!(shortcut_label("secondary-shift-n"), "Ctrl+Shift+N");
            assert_eq!(shortcut_label("secondary-alt-b"), "Ctrl+Alt+B");
        }
    }

    #[test]
    fn openable_urls_allow_web_mail_and_file_only() {
        for url in [
            "https://example.com",
            "HTTP://example.com",
            "ftp://example.com/f",
            "file:///tmp/a.txt",
            "mailto:a@example.com",
        ] {
            assert!(openable_url(url), "{url}");
        }
        for url in [
            "javascript:alert(1)",
            "JavaScript:alert(1)",
            "data:text/html,<script>alert(1)</script>",
            "vscode://file/etc/passwd",
            "x-apple.systempreferences:com.apple.preference",
            "https:",
            "https://example.com/\nnext",
            "/relative/path",
            "",
        ] {
            assert!(!openable_url(url), "{url}");
        }
    }

    #[test]
    fn relative_times() {
        let now = 1_000_000_000_000;
        assert_eq!(relative_time(now - 5_000, now), "just now");
        assert_eq!(relative_time(now - 5 * 60_000, now), "5m ago");
        assert_eq!(relative_time(now - 3 * 3_600_000, now), "3h ago");
        assert_eq!(relative_time(now - 2 * 86_400_000, now), "2d ago");
        assert_eq!(relative_time(now - 30 * 86_400_000, now), "2001-08-10");
    }
}
