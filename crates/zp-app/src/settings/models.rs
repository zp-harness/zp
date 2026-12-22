//! The Models page: catalog sync status, a forced refresh, and every model offered by the
//! configured providers with where it comes from.

use std::collections::HashMap;

use gpui::{AnyElement, App, Context, IntoElement, div, prelude::*, px};
use zp_ai::{Model, ModelSource};
use zp_core::model_catalog::{SyncOutcome, SyncReport};

use super::{SettingsWindow, ago, page_body, text_field};
use crate::store::AppModels;
use crate::theme::ActiveTheme;

/// A model as listed.
#[derive(Clone, Debug, PartialEq)]
pub struct ModelRow {
    pub id: String,
    pub name: String,
    pub context: u64,
    pub price: Option<(f64, f64)>,
    pub source: ModelSource,
    /// The provider was added by the user.
    pub custom: bool,
}

fn outcome_text(outcome: &SyncOutcome) -> String {
    match outcome {
        SyncOutcome::Updated { models } => format!("updated ({models} models)"),
        SyncOutcome::NotModified => "unchanged".into(),
        SyncOutcome::Fresh => "up to date".into(),
        SyncOutcome::Skipped(why) => format!("skipped: {why}"),
        SyncOutcome::Failed(error) => format!("failed: {error}"),
    }
}

/// One line per layer of a sync report.
pub fn report_lines(report: &SyncReport) -> Vec<(String, bool)> {
    let failed = |o: &SyncOutcome| matches!(o, SyncOutcome::Failed(_));
    report
        .models_dev
        .iter()
        .map(|outcome| {
            (
                format!("models.dev: {}", outcome_text(outcome)),
                failed(outcome),
            )
        })
        .chain(report.upstream.iter().map(|(provider, outcome)| {
            (
                format!("{provider}: {}", outcome_text(outcome)),
                failed(outcome),
            )
        }))
        .collect()
}

fn tokens(count: u64) -> String {
    match count {
        0 => "—".into(),
        n if n >= 1_000_000 => format!("{:.1}M", n as f64 / 1e6),
        n => format!("{}k", n / 1000),
    }
}

fn price(model: &Model) -> Option<(f64, f64)> {
    (model.cost.input > 0.0 || model.cost.output > 0.0)
        .then_some((model.cost.input, model.cost.output))
}

fn price_key(id: &str) -> String {
    id.rsplit_once('/')
        .map_or(id, |(_, name)| name)
        .to_ascii_lowercase()
}

impl SettingsWindow {
    /// Models of providers with credentials, matching the search.
    pub fn model_rows(&self, cx: &App) -> Vec<ModelRow> {
        let models = &cx.global::<AppModels>().models;
        let custom: Vec<String> = crate::store::AppSettings::get(cx)
            .providers
            .iter()
            .map(|p| p.id.clone())
            .collect();
        let query = self.model_search.read(cx).as_str().trim().to_lowercase();
        let catalog = models.models(None);
        let mut prices: HashMap<String, (f64, f64)> = catalog
            .iter()
            .filter_map(|model| price(model).map(|price| (model.id.to_ascii_lowercase(), price)))
            .collect();
        // Prefer a bare catalog id over a reseller's prefixed id for fallback prices.
        for model in &catalog {
            if let Some(price) = price(model) {
                prices.entry(price_key(&model.id)).or_insert(price);
            }
        }
        models
            .available_providers()
            .iter()
            .flat_map(|provider| models.models(Some(provider.id())))
            .filter(|model: &Model| {
                let haystack = format!("{} {}", model.qualified_id(), model.name).to_lowercase();
                query.split_whitespace().all(|word| haystack.contains(word))
            })
            .map(|model| ModelRow {
                source: models.model_source(&model),
                custom: custom.contains(&model.provider),
                id: model.qualified_id(),
                name: model.name.clone(),
                context: model.context_window,
                price: price(&model).or_else(|| prices.get(&price_key(&model.id)).copied()),
            })
            .collect()
    }

    /// Refreshes models.dev and every provider list, ignoring cache ages.
    pub fn refresh_all(&mut self, cx: &mut Context<Self>) {
        AppModels::sync(cx, Vec::new(), true);
        self.notice = Some(("Refreshing the model catalog…".into(), false));
        cx.notify();
    }

    pub(super) fn render_models(&self, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors.clone();
        let app = cx.global::<AppModels>();

        let last = app.sync.last.clone();
        let status = AppModels::catalog_cache(cx).map(|cache| cache.status(&app.models));
        let models_dev = match status.as_ref().and_then(|s| s.models_dev) {
            Some((at, count)) => format!("models.dev: {count} models, checked {}", ago(at)),
            None => "models.dev: not synced yet".to_owned(),
        };
        let rows = self.model_rows(cx);
        let count = rows.len();
        let current = crate::store::AppSettings::get(cx).default_model.clone();
        let columns = || {
            div()
                .w_full()
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .text_size(px(12.))
        };
        let column = |width| div().w(px(width)).flex_shrink_0().truncate();
        let list = div()
            .w_full()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .border_1()
            .border_color(colors.border)
            .rounded(px(9.))
            .overflow_hidden()
            .child(
                columns()
                    .py_2()
                    .bg(colors.surface)
                    .text_color(colors.text_muted)
                    .child(div().flex_1().pl_1().child("Model"))
                    .child(column(54.).child("Context"))
                    .child(column(108.).child("In / out per 1M"))
                    .child(column(72.).child("Source"))
                    .child(column(24.)),
            )
            .children(rows.into_iter().enumerate().map(|(index, row)| {
                let selected = current.as_deref() == Some(row.id.as_str());
                let color = match row.source {
                    ModelSource::BuiltIn => colors.text_muted,
                    ModelSource::ModelsDev => colors.accent,
                    ModelSource::Upstream => colors.success,
                };
                let source = if row.custom && row.source == ModelSource::BuiltIn {
                    "custom"
                } else {
                    row.source.label()
                };
                columns()
                    .border_t_1()
                    .border_color(colors.border)
                    .py_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .pl_1()
                            .flex()
                            .flex_col()
                            .child(div().text_size(px(13.)).truncate().child(row.name))
                            .child(
                                div()
                                    .id(("model-id", index))
                                    .text_color(colors.text_muted)
                                    .truncate()
                                    .tooltip(crate::ui::tooltip(row.id.clone()))
                                    .child(row.id.clone()),
                            ),
                    )
                    .child(column(54.).child(tokens(row.context)))
                    .child(
                        column(108.).child(
                            row.price
                                .map(|(i, o)| format!("${i:.2} / ${o:.2}"))
                                .unwrap_or_else(|| "—".into()),
                        ),
                    )
                    .child(column(72.).text_color(color).child(source))
                    .child(
                        div()
                            .id(("set-default", index))
                            .debug_selector(move || format!("set-default-{index}"))
                            .size(px(24.))
                            .flex_shrink_0()
                            .flex()
                            .justify_center()
                            .items_center()
                            .cursor_pointer()
                            .rounded(px(5.))
                            .hover(|s| s.bg(colors.surface_hover))
                            .tooltip(crate::ui::tooltip(if selected {
                                "Use last model instead"
                            } else {
                                "Set as default model"
                            }))
                            .child(
                                super::navigation::line_icon("M12 2l3 6.4 7 .9-5.1 4.9 1.3 7L12 18l-6.2 3.2 1.3-7L2 9.3l7-.9z")
                                    .size(px(15.))
                                    .text_color(if selected {
                                        colors.accent
                                    } else {
                                        colors.text_muted
                                    }),
                            )
                            .when(selected, |s| {
                                s.bg(gpui::Hsla::from(colors.accent).opacity(0.15))
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_default_model((!selected).then(|| row.id.clone()), cx)
                            })),
                    )
            }));
        let count_label = if count == 1 {
            "1 model".to_owned()
        } else {
            format!("{count} models")
        };
        let empty = if self.model_search.read(cx).as_str().trim().is_empty() {
            "Add a provider or refresh its model list to get started."
        } else {
            "No matching models."
        };
        let note = |text: String| {
            div()
                .text_size(px(12.))
                .text_color(colors.text_muted)
                .child(text)
        };
        page_body()
            .child(div().flex().gap_3().items_center()
                .child(div().flex_1().min_w_0().child(text_field(&self.model_search, "Search models or providers…",cx)))
                .child(note(count_label)))
            .when(count>0, |s|s.child(list))
            .when(count==0,|s|s.child(note(empty.into()).py_4()))
            .when(count>0,|s|s.child(note("Select a star to set the default model. Prices are per million input and output tokens.".into())))
            .child(note(format!("Daily refresh · {models_dev}")))
            .when_some(last, |this, (at, report)| {
                this.child(
                    div()
                        .flex()
                        .flex_col()
                        .text_size(px(12.))
                        .child(
                            div()
                                .text_color(colors.text_muted)
                                .child(format!("Last refresh {}:", ago(at))),
                        )
                        .children(report_lines(&report).into_iter().map(|(line, failed)| {
                            div()
                                .pl_3()
                                .text_color(if failed { colors.error } else { colors.text_muted })
                                .child(line)
                        })),
                )
            })
            .into_any_element()
    }
}
