//! Upward popover card showing real-time context breakdown and prompt cache efficiency.

use std::time::{Duration, Instant};

use gpui::{
    Anchor, AnyElement, App, Context, Div, FontWeight, Hsla, IntoElement, MouseDownEvent, Rgba,
    SharedString, Window, point, prelude::*, px, relative, rgb, svg,
};

use super::ProjectWindow;
use crate::conversation::context_details::{ContextCacheDetails, format_commas};
use crate::theme::ActiveTheme;
use crate::ui::format_tokens;

const ICON_CHART: &[u8] = include_bytes!("../../../../assets/icons/chart-column.svg");
const POPOVER_WIDTH: f32 = 440.0;
const POPOVER_RISE: f32 = 6.0;
pub(super) const POPOVER_DURATION: Duration = Duration::from_millis(140);

/// Animated openness state (0..=1) supporting smooth open, close, and mid-way reversal.
#[derive(Default)]
pub(super) struct PopoverTransition {
    open: bool,
    from: f32,
    since: Option<Instant>,
}

impl PopoverTransition {
    pub(super) fn is_open(&self) -> bool {
        self.open
    }

    pub(super) fn set_open(&mut self, open: bool, cx: &App) {
        if self.open == open {
            return;
        }
        let now = cx.background_executor().now();
        self.from = self.linear_position(now);
        self.open = open;
        self.since = (!cx.reduce_motion()).then_some(now);
    }

    fn linear_position(&mut self, now: Instant) -> f32 {
        let target = if self.open { 1.0 } else { 0.0 };
        let Some(since) = self.since else {
            return target;
        };
        let total = POPOVER_DURATION.mul_f32((target - self.from).abs());
        let elapsed = now.saturating_duration_since(since);
        if total.is_zero() || elapsed >= total {
            self.since = None;
            return target;
        }
        let t = elapsed.as_secs_f32() / total.as_secs_f32();
        self.from + (target - self.from) * t
    }

    /// Returns `(eased_openness, is_moving)`.
    pub(super) fn progress(&mut self, cx: &App) -> (f32, bool) {
        let now = cx.background_executor().now();
        let pos = self.linear_position(now);
        let moving = self.since.is_some();
        (smoothstep(pos), moving)
    }
}

fn smoothstep(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

impl ProjectWindow {
    pub(super) fn toggle_context_popover(&mut self, cx: &mut Context<Self>) {
        let next = !self.context_popover.is_open();
        self.context_popover.set_open(next, cx);
        cx.notify();
    }

    pub(super) fn render_context_popover(
        &self,
        details: &ContextCacheDetails,
        openness: f32,
        closing: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = cx.theme().colors.clone();
        let is_dark = cx.theme().is_dark;

        let track_color = if is_dark {
            rgb(0x2d323e)
        } else {
            rgb(0xe3e6ec)
        };

        let status_dot = if details.cache_read_tokens > 0 {
            colors.success
        } else if details.assistant_turns > 0 {
            colors.warning
        } else {
            colors.text_muted
        };

        let hit_color = if details.cache_read_tokens == 0 {
            colors.warning
        } else if details.cache_hit_rate < 0.4 {
            colors.text
        } else {
            colors.success
        };

        let window_badge = format!(
            "{} Context Window",
            format_context_tokens(details.context_window)
        );

        let card = gpui::div()
            .id("context-details-popover")
            .debug_selector(|| "context-details-popover".into())
            .w(px(POPOVER_WIDTH))
            .max_h((window.viewport_size().height - px(56.)).max(px(120.)))
            .overflow_y_scroll()
            .bg(colors.surface)
            .border_1()
            .border_color(colors.border)
            .rounded(px(10.))
            .shadow_lg()
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .opacity(openness)
            .relative()
            .top(px(POPOVER_RISE * (1.0 - openness)))
            .when(!closing, |this| {
                this.occlude().on_mouse_down_out(cx.listener(
                    |this, event: &MouseDownEvent, _, cx| {
                        if this
                            .context_trigger_bounds
                            .get()
                            .is_some_and(|bounds| bounds.contains(&event.position))
                        {
                            return;
                        }
                        this.context_popover.set_open(false, cx);
                        cx.notify();
                    },
                ))
            })
            .child(render_header(&window_badge, status_dot, &colors))
            .child(divider(colors.border))
            .child(render_composition(details, is_dark, track_color, &colors))
            .child(divider(colors.border))
            .child(render_cache_performance(details, hit_color, &colors))
            .child(divider(colors.border))
            .child(render_totals_and_cost(details, &colors));

        if openness < 1.0 && openness > 0.0 || closing {
            window.request_animation_frame();
        }

        gpui::deferred(
            gpui::anchored()
                .anchor(Anchor::BottomRight)
                .offset(point(px(0.), px(-8.)))
                .snap_to_window_with_margin(px(8.))
                .child(card),
        )
        .priority(2)
        .into_any_element()
    }
}

fn format_context_tokens(tokens: u64) -> String {
    match tokens {
        1_000..1_000_000 => format!("{:.0}k", tokens as f64 / 1_000.0),
        _ => format_tokens(tokens),
    }
}

fn divider(color: Rgba) -> Div {
    gpui::div().h(px(1.)).w_full().bg(color)
}

fn render_header(window_badge: &str, status_dot: Rgba, colors: &crate::theme::ThemeColors) -> Div {
    gpui::div()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            gpui::div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    gpui::div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            svg()
                                .data(ICON_CHART)
                                .size(px(14.))
                                .text_color(colors.text_muted),
                        )
                        .child(
                            gpui::div()
                                .text_size(px(14.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(colors.text)
                                .child("Context & Cache Details"),
                        )
                        .child(gpui::div().size(px(7.)).rounded_full().bg(status_dot)),
                )
                .child(
                    gpui::div()
                        .px_2()
                        .py_0p5()
                        .rounded_full()
                        .bg(colors.code_background)
                        .border_1()
                        .border_color(colors.border)
                        .text_size(px(11.))
                        .text_color(colors.text_muted)
                        .child(window_badge.to_owned()),
                ),
        )
        .child(
            gpui::div()
                .text_size(px(12.))
                .text_color(colors.text_muted)
                .child("Real-time context breakdown and prompt caching efficiency"),
        )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn compaction_label(limit: Option<u64>, window: u64, used: u64) -> String {
    let Some(limit) = limit.filter(|_| window > 0) else {
        return "Auto-compaction off".into();
    };
    let remaining = if used > limit {
        "over threshold".to_owned()
    } else {
        format!("{} tokens left", format_commas(limit - used))
    };
    format!(
        "Auto-compact above {} ({:.1}%) · {remaining}",
        format_commas(limit),
        limit as f64 * 100.0 / window as f64
    )
}

fn render_composition(
    details: &ContextCacheDetails,
    dark: bool,
    track_color: Rgba,
    colors: &crate::theme::ThemeColors,
) -> Div {
    let tint = |night, day| rgb(if dark { night } else { day });
    let buckets = [
        ("System", details.system_tokens, tint(0x9b6dff, 0x7c4dff)),
        (
            "Chat History",
            details.chat_history_tokens,
            tint(0x4b8bff, 0x2f6feb),
        ),
        (
            "Files & Code",
            details.files_and_code_tokens,
            tint(0x36b599, 0x1a9e7c),
        ),
        (
            "Latest Response",
            details.latest_response_tokens,
            tint(0xe8883c, 0xd97324),
        ),
        ("Skills", details.skills_tokens, tint(0x40cde3, 0x0088a4)),
        ("MCP", details.mcp_tokens, tint(0xf17fa7, 0xc03870)),
        ("Hooks", details.hooks_tokens, tint(0xb6d868, 0x779829)),
        ("Rules", details.rules_tokens, tint(0xe7be5b, 0xbe8a12)),
        ("Available", details.available_tokens, track_color),
    ];
    let mut offset = 0u64;
    let segments = buckets
        .iter()
        .filter(|(_, tokens, _)| *tokens > 0)
        .map(|(_, tokens, color)| {
            let start = details.fraction_of_window(offset);
            offset = offset.saturating_add(*tokens);
            let end = details.fraction_of_window(offset);
            gpui::div()
                .absolute()
                .h_full()
                .left(relative(start))
                .w(relative(end - start))
                .bg(*color)
                .when(start == 0., |this| this.rounded_l(px(4.)))
                .when(end == 1., |this| this.rounded_r(px(4.)))
        });
    let legend = buckets.iter().map(|(label, tokens, color)| {
        let pct = details.percent_of_window(*tokens);
        let share = if *tokens > 0 && pct < 0.1 {
            "<0.1%".to_string()
        } else {
            format!("{pct:.1}%")
        };
        gpui::div()
            .w(relative(0.5))
            .flex()
            .items_center()
            .gap_1p5()
            .text_size(px(11.5))
            .text_color(colors.text_muted)
            .child(gpui::div().size(px(7.)).rounded_full().bg(*color))
            .child(format!("{label}  {} ({share})", format_tokens(*tokens)))
    });
    let threshold = details.compaction_threshold;
    let over = threshold.is_some_and(|limit| details.used_tokens > limit);
    gpui::div()
        .flex()
        .flex_col()
        .gap_2()
        .child(
            gpui::div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    gpui::div()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(colors.text)
                        .child("Context Composition"),
                )
                .child(
                    gpui::div()
                        .text_size(px(12.))
                        .text_color(colors.text_muted)
                        .child(format!(
                            "{} / {} tokens · {:.1}% used",
                            format_commas(details.used_tokens),
                            format_commas(details.context_window),
                            details.used_percent
                        )),
                ),
        )
        .child(
            gpui::div()
                .relative()
                .w_full()
                .h(px(10.))
                .rounded(px(4.))
                .bg(track_color)
                .children(segments)
                .when_some(threshold, |bar, limit| {
                    bar.child(
                        gpui::div()
                            .debug_selector(|| "context-compaction-marker".into())
                            .absolute()
                            .top(px(-2.))
                            .h(px(14.))
                            .w(px(2.))
                            .left(relative(details.fraction_of_window(limit)))
                            .ml(px(-1.))
                            .bg(colors.text),
                    )
                }),
        )
        .child(
            gpui::div()
                .text_size(px(11.5))
                .text_color(if over {
                    colors.warning
                } else {
                    colors.text_muted
                })
                .child(compaction_label(
                    threshold,
                    details.context_window,
                    details.used_tokens,
                )),
        )
        .child(gpui::div().flex().flex_wrap().gap_y_1().children(legend))
        .child(
            gpui::div()
                .text_size(px(11.))
                .text_color(colors.text_muted)
                .child(
                    "Window shares are estimates. Hooks cover environment and permission updates.",
                ),
        )
}

fn render_cache_performance(
    details: &ContextCacheDetails,
    hit_color: Rgba,
    colors: &crate::theme::ThemeColors,
) -> Div {
    let written_value = if details.cache_write_tokens > 0 {
        format!(
            "{} tokens ({})",
            format_tokens(details.cache_write_tokens),
            details.cache_write_label
        )
    } else {
        "0 tokens".to_owned()
    };
    let savings_color = if details.estimated_savings > 0.0 {
        colors.success
    } else {
        colors.text
    };

    gpui::div()
        .flex()
        .flex_col()
        .gap_2()
        .child(
            gpui::div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    gpui::div()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(colors.text)
                        .child("Cache Performance"),
                )
                .child(
                    gpui::div()
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(hit_color)
                        .child(details.cache_status_label()),
                ),
        )
        .child(
            gpui::div()
                .flex()
                .flex_col()
                .gap_1p5()
                .child(leader_row(
                    "Cache Read / Hit",
                    format!(
                        "{} tokens ({:.1}%)",
                        format_tokens(details.cache_read_tokens),
                        details.cache_read_percent
                    ),
                    colors.text,
                    colors,
                ))
                .child(leader_row(
                    "Cache Written",
                    written_value,
                    colors.text,
                    colors,
                ))
                .child(leader_row(
                    "Estimated Savings",
                    format!(
                        "${:.4} ({:.1}% saved)",
                        details.estimated_savings, details.savings_percent
                    ),
                    savings_color,
                    colors,
                )),
        )
        .child(
            gpui::div()
                .text_size(px(11.5))
                .text_color(colors.text_muted)
                .child(details.cache_footnote()),
        )
}

fn leader_row(
    label: &'static str,
    value: impl Into<SharedString>,
    value_color: Rgba,
    colors: &crate::theme::ThemeColors,
) -> Div {
    let leader_color = Hsla::from(colors.border).opacity(0.75);
    gpui::div()
        .flex()
        .items_center()
        .gap_2()
        .text_size(px(12.))
        .child(gpui::div().text_color(colors.text_muted).child(label))
        .child(
            gpui::div()
                .flex_1()
                .min_w(px(12.))
                .h(px(1.))
                .bg(leader_color),
        )
        .child(gpui::div().text_color(value_color).child(value.into()))
}

fn render_totals_and_cost(
    details: &ContextCacheDetails,
    colors: &crate::theme::ThemeColors,
) -> Div {
    gpui::div()
        .flex()
        .gap_4()
        .child(
            gpui::div()
                .flex_1()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    gpui::div()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(colors.text)
                        .child("Tokens & Cost"),
                )
                .child(
                    gpui::div()
                        .text_size(px(12.))
                        .text_color(colors.text)
                        .child(format!("Tokens ({})", format_tokens(details.total_tokens))),
                )
                .child(
                    gpui::div()
                        .text_size(px(11.5))
                        .text_color(colors.text_muted)
                        .child(format!(
                            "Input: {} · Output: {}",
                            format_tokens(details.total_input_tokens),
                            format_tokens(details.total_output_tokens)
                        )),
                ),
        )
        .child(
            gpui::div()
                .flex_1()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    gpui::div()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(colors.text)
                        .child("Estimated Cost"),
                )
                .child(
                    gpui::div()
                        .text_size(px(12.))
                        .text_color(colors.text)
                        .child(format!("${:.4}", details.total_cost)),
                )
                .child(
                    gpui::div()
                        .text_size(px(11.5))
                        .text_color(colors.text_muted)
                        .child(format!(
                            "Input: ${:.4} · Output: ${:.4}",
                            details.input_cost, details.output_cost
                        )),
                ),
        )
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::*;

    #[test]
    fn compaction_label_respects_the_exact_limit_and_disabled_sessions() {
        assert_eq!(
            compaction_label(None, 128_000, 90_000),
            "Auto-compaction off"
        );
        assert!(
            compaction_label(Some(111_616), 128_000, 100_000)
                .contains("111,616 (87.2%) · 11,616 tokens left")
        );
        assert!(compaction_label(Some(111_616), 128_000, 111_616).ends_with("0 tokens left"));
        assert!(compaction_label(Some(111_616), 128_000, 111_617).ends_with("over threshold"));
    }

    #[gpui::test]
    fn popover_transition_animates_open_and_close(cx: &mut TestAppContext) {
        let mut transition = PopoverTransition::default();
        assert_eq!(cx.update(|cx| transition.progress(cx)), (0.0, false));

        cx.update(|cx| transition.set_open(true, cx));
        assert_eq!(cx.update(|cx| transition.progress(cx)), (0.0, true));

        cx.executor().advance_clock(POPOVER_DURATION / 2);
        let (mid, moving) = cx.update(|cx| transition.progress(cx));
        assert!(moving && (mid - 0.5).abs() < 1e-3, "mid={mid}");

        cx.executor().advance_clock(POPOVER_DURATION / 2);
        assert_eq!(cx.update(|cx| transition.progress(cx)), (1.0, false));

        // Closing animates smoothly back down to 0.
        cx.update(|cx| transition.set_open(false, cx));
        let (start_close, moving) = cx.update(|cx| transition.progress(cx));
        assert!(moving && (start_close - 1.0).abs() < 1e-3);

        cx.executor().advance_clock(POPOVER_DURATION / 2);
        let (mid_close, moving) = cx.update(|cx| transition.progress(cx));
        assert!(
            moving && (mid_close - 0.5).abs() < 1e-3,
            "mid_close={mid_close}"
        );

        cx.executor().advance_clock(POPOVER_DURATION / 2);
        assert_eq!(cx.update(|cx| transition.progress(cx)), (0.0, false));
    }
}
