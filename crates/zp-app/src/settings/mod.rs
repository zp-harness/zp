//! The Settings window: General, Models, Providers, Permissions, Appearance and
//! Keybindings. Changes are saved to `~/.zp/settings.json` (keys to the system keychain)
//! and applied to the running app at once.

mod about;
mod jev;
mod keybindings;
mod mcp;
mod models;
mod navigation;
mod profiles;
pub(crate) mod providers;
mod subagents;

use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Focusable, FontWeight, Global,
    IntoElement, Render, SharedString, Subscription, Task, Window, WindowBounds, WindowHandle, div,
    prelude::*, px, size,
};
use gpui_elements::editable_text::{EditableTextState, StringStorage, text_area, text_input};
use zp_ai::{CacheRetention, ThinkingLevel};
use zp_core::permissions::{NetworkAccess, PermissionMode, ReviewBackend};
use zp_core::settings::{BlockDisplay, PanelSide, ThemeChoice, TranscriptSettings};

use crate::review_model_picker::{Purpose, ReviewModelEvent, ReviewModelPicker};
use crate::store::{AppModels, AppSettings};
use crate::theme::ActiveTheme;
use crate::ui::{CUSTOM_TITLE_BAR, title_bar};

#[cfg(test)]
pub use providers::EndpointTest;
pub use providers::ProviderDialog;

const SETTINGS_SIZE: (f32, f32) = (980.0, 700.0);
const SETTINGS_MIN_SIZE: (f32, f32) = (720.0, 480.0);

/// A page of the settings window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    General,
    Models,
    Providers,
    Permissions,
    Subagents,
    Appearance,
    Keybindings,
    Mcp,
    About,
}

impl Page {
    pub const ALL: [Self; 9] = [
        Self::General,
        Self::Models,
        Self::Providers,
        Self::Mcp,
        Self::Permissions,
        Self::Subagents,
        Self::Appearance,
        Self::Keybindings,
        Self::About,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Models => "Models",
            Self::Providers => "Providers",
            Self::Permissions => "Permissions",
            Self::Subagents => "Subagents",
            Self::Appearance => "Appearance",
            Self::Keybindings => "Keybindings",
            Self::Mcp => "MCP Servers",
            Self::About => "About",
        }
    }
}

/// A kind of transcript block whose expansion is configurable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TranscriptBlock {
    Thinking,
    FileEdits,
    Commands,
    OtherTools,
}

impl TranscriptBlock {
    pub const ALL: [Self; 4] = [
        Self::Thinking,
        Self::FileEdits,
        Self::Commands,
        Self::OtherTools,
    ];

    fn id(self) -> &'static str {
        match self {
            Self::Thinking => "transcript-thinking",
            Self::FileEdits => "transcript-file-edits",
            Self::Commands => "transcript-commands",
            Self::OtherTools => "transcript-other-tools",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Thinking => "Thinking",
            Self::FileEdits => "File edits",
            Self::Commands => "Commands",
            Self::OtherTools => "Other tools",
        }
    }

    fn get(self, settings: &TranscriptSettings) -> BlockDisplay {
        match self {
            Self::Thinking => settings.thinking(),
            Self::FileEdits => settings.file_edits(),
            Self::Commands => settings.commands(),
            Self::OtherTools => settings.other_tools(),
        }
    }

    fn set(self, settings: &mut TranscriptSettings, display: BlockDisplay) {
        let slot = match self {
            Self::Thinking => &mut settings.thinking,
            Self::FileEdits => &mut settings.file_edits,
            Self::Commands => &mut settings.commands,
            Self::OtherTools => &mut settings.other_tools,
        };
        *slot = Some(display);
    }
}

/// The open settings window, if any.
#[derive(Default)]
struct OpenSettings(Option<WindowHandle<SettingsWindow>>);

impl Global for OpenSettings {}

pub struct SettingsWindow {
    page: Page,
    nav_search: Entity<EditableTextState>,
    /// A failed change, warning or progress note: the text and whether it is an error.
    notice: Option<(String, bool)>,
    /// The version info was just copied (shows a check on the copy button for a moment).
    version_copied: Option<Task<()>>,
    // General
    model_menu_open: bool,
    model_filter: Entity<EditableTextState>,
    commit_model_picker: Option<Entity<ReviewModelPicker>>,
    commit_model_subscription: Option<Subscription>,
    // Models
    model_search: Entity<EditableTextState>,
    // Providers
    dialog: Option<ProviderDialog>,
    dialog_subscription: Option<Subscription>,
    // Permissions
    review_model_picker: Option<Entity<ReviewModelPicker>>,
    review_model_subscription: Option<Subscription>,
    jev_form: Option<jev::JevForm>,
    allow_commands: Entity<EditableTextState>,
    directories: Entity<EditableTextState>,
    subagent_form: subagents::SubagentForm,
    profile_editor: Option<profiles::ProfileEditor>,
    // Keybindings
    shortcut_search: Entity<EditableTextState>,
    recording: Option<&'static str>,
    _interceptor: Option<Subscription>,
    focus_handle: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

/// Opening the Providers page is an explicit look at the stored keys, so keys that could
/// not be read (a denied or failed keychain read) are read again. Reads never retry on
/// their own, so a denied keychain prompt does not keep coming back.
fn retry_failed_credentials(page: Page, cx: &App) {
    if page == Page::Providers
        && let Some(models) = cx.try_global::<AppModels>()
    {
        models.credentials.retry_failed();
    }
}

fn input(text: impl Into<String>, cx: &mut App) -> Entity<EditableTextState> {
    let text = text.into();
    cx.new(|cx| EditableTextState::new(StringStorage::from(text), cx))
}

impl SettingsWindow {
    /// Opens the settings window, or brings it to the front.
    pub fn open(cx: &mut App) {
        Self::open_at(Page::General, cx).detach();
    }

    /// Opens the settings window on `page`.
    pub fn open_at(page: Page, cx: &mut App) -> gpui::Task<Option<WindowHandle<Self>>> {
        if let Some(handle) = cx.try_global::<OpenSettings>().and_then(|open| open.0) {
            let shown = handle
                .update(cx, |this, window, cx| {
                    this.set_page(page, cx);
                    window.activate_window();
                })
                .is_ok();
            if shown {
                return gpui::Task::ready(Some(handle));
            }
        }
        let mut options = crate::workspace::window_options(
            "Settings".to_owned(),
            None,
            SETTINGS_SIZE,
            SETTINGS_MIN_SIZE,
            cx,
        );
        options.window_bounds = Some(WindowBounds::centered(
            None,
            size(px(SETTINGS_SIZE.0), px(SETTINGS_SIZE.1)),
            cx,
        ));
        let open = cx.open_window(options, move |window, cx| {
            cx.new(|cx| Self::new(page, window, cx))
        });
        cx.spawn(async move |cx| match open.await {
            Ok(handle) => {
                cx.update(|cx| cx.set_global(OpenSettings(Some(handle))));
                Some(handle)
            }
            Err(error) => {
                tracing::error!(?error, "could not open the settings window");
                None
            }
        })
    }

    /// A settings view on `page` (screenshots).
    #[cfg(feature = "visual-tests")]
    pub fn new_on(page: Page, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::new(page, window, cx)
    }

    fn new(page: Page, window: &mut Window, cx: &mut Context<Self>) -> Self {
        retry_failed_credentials(page, cx);
        let settings = AppSettings::get(cx).clone();
        let permissions = &settings.permissions;
        let nav_search = input("", cx);
        let shortcut_search = input("", cx);
        let model_filter = input("", cx);
        let model_search = input("", cx);
        let allow_commands = input(permissions.allow_commands.join("\n"), cx);
        let directories = input(permissions.additional_directories.join("\n"), cx);
        let subagent_form = subagents::SubagentForm::new(
            settings.subagents.as_ref().unwrap_or(&Default::default()),
            cx,
        );
        let subscriptions = vec![
            cx.subscribe(
                &shortcut_search,
                |_, _, _: &gpui_elements::editable_text::TextChanged, cx| cx.notify(),
            ),
            cx.subscribe(
                &nav_search,
                |_, _, _: &gpui_elements::editable_text::TextChanged, cx| cx.notify(),
            ),
            cx.subscribe(
                &model_filter,
                |_, _, _: &gpui_elements::editable_text::TextChanged, cx| cx.notify(),
            ),
            cx.subscribe(
                &model_search,
                |_, _, _: &gpui_elements::editable_text::TextChanged, cx| cx.notify(),
            ),
            cx.observe_window_appearance(window, |_, window, cx| {
                if crate::theme::Theme::sync_with_appearance(window.appearance(), cx) {
                    cx.refresh_windows();
                }
            }),
            cx.on_release(|_, cx| cx.set_global(OpenSettings(None))),
        ];
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);
        Self {
            page,
            nav_search,
            shortcut_search,
            notice: None,
            version_copied: None,
            model_menu_open: false,
            model_filter,
            commit_model_picker: None,
            commit_model_subscription: None,
            model_search,
            dialog: None,
            dialog_subscription: None,
            review_model_picker: None,
            review_model_subscription: None,
            jev_form: None,
            allow_commands,
            directories,
            subagent_form,
            profile_editor: None,
            recording: None,
            _interceptor: None,
            focus_handle,
            _subscriptions: subscriptions,
        }
    }

    #[cfg(test)]
    pub fn page(&self) -> Page {
        self.page
    }

    pub fn set_page(&mut self, page: Page, cx: &mut Context<Self>) {
        retry_failed_credentials(page, cx);
        if self.page != page {
            self.page = page;
            self.model_menu_open = false;
            self.notice = None;
            self.dialog = None;
            self.dialog_subscription = None;
            self.review_model_picker = None;
            self.review_model_subscription = None;
            self.commit_model_picker = None;
            self.commit_model_subscription = None;
            self.jev_form = None;
            self.profile_editor = None;
            self.stop_recording();
        }
        cx.notify();
    }

    /// The feedback line (tests).
    #[cfg(test)]
    pub fn notice(&self) -> Option<&(String, bool)> {
        self.notice.as_ref()
    }

    /// Shows a failed change above the page. A change that worked shows itself in the
    /// controls, so it only clears an earlier error.
    fn report(&mut self, result: anyhow::Result<()>, cx: &mut Context<Self>) {
        self.notice = result.err().map(|error| (format!("{error:#}"), true));
        cx.notify();
    }

    // ----- General -------------------------------------------------------------------

    pub fn set_default_model(&mut self, spec: Option<String>, cx: &mut Context<Self>) {
        self.model_menu_open = false;
        let result = AppSettings::update(cx, |settings| settings.default_model = spec);
        self.report(result, cx);
    }

    pub fn set_default_thinking(&mut self, level: ThinkingLevel, cx: &mut Context<Self>) {
        let result = AppSettings::update(cx, |s| s.default_thinking = Some(level));
        self.report(result, cx);
    }

    pub fn set_notifications(&mut self, on: bool, cx: &mut Context<Self>) {
        let result = AppSettings::update(cx, |s| s.notifications = Some(on));
        self.report(result, cx);
    }

    pub fn set_generate_titles(&mut self, on: bool, cx: &mut Context<Self>) {
        let result = AppSettings::update(cx, |s| s.generate_titles = Some(on));
        self.report(result, cx);
    }

    // ----- Permissions -----------------------------------------------------------------

    pub(crate) fn set_network_access(&mut self, access: NetworkAccess, cx: &mut Context<Self>) {
        let result = AppSettings::update(cx, |s| s.permissions.network_access = Some(access));
        self.report(result, cx);
    }

    pub fn set_permission_mode(
        &mut self,
        mode: PermissionMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if mode == PermissionMode::AutoReview {
            let permissions = &AppSettings::get(cx).permissions;
            let models = &cx.global::<AppModels>().models;
            match permissions.review_backend.unwrap_or_default() {
                ReviewBackend::Llm
                    if !permissions
                        .review_model
                        .as_deref()
                        .is_some_and(|spec| models.inference_model(spec).is_some()) =>
                {
                    self.open_review_model_picker(true, window, cx);
                    return;
                }
                ReviewBackend::Jev
                    if permissions
                        .review_jev
                        .as_ref()
                        .is_some_and(|config| config.endpoint().is_err()) =>
                {
                    self.show_jev_configuration(jev::OnJevSave::EnableAutoReview, cx);
                    return;
                }
                _ => {}
            }
        }
        let result = AppSettings::update(cx, |s| s.permissions.mode = Some(mode));
        self.report(result, cx);
    }

    pub(crate) fn open_review_model_picker(
        &mut self,
        enable_review: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = AppSettings::get(cx).permissions.review_model.clone();
        let picker = cx.new(|cx| ReviewModelPicker::new(current, window, cx));
        self.review_model_subscription = Some(cx.subscribe_in(
            &picker,
            window,
            move |this, _, event: &ReviewModelEvent, window, cx| {
                if let ReviewModelEvent::Selected(spec) = event {
                    this.set_review_model(spec, enable_review, cx);
                }
                this.review_model_picker = None;
                this.review_model_subscription = None;
                this.focus_handle.focus(window, cx);
                cx.notify();
            },
        ));
        self.review_model_picker = Some(picker);
        cx.notify();
    }

    pub(crate) fn set_review_model(
        &mut self,
        spec: &str,
        enable_review: bool,
        cx: &mut Context<Self>,
    ) {
        let models = &cx.global::<AppModels>().models;
        let result = if models.inference_model(spec).is_none() {
            Err(anyhow::anyhow!("unavailable review model `{spec}`"))
        } else {
            AppSettings::update(cx, |s| {
                s.permissions.review_model = Some(spec.to_owned());
                if enable_review {
                    s.permissions.mode = Some(PermissionMode::AutoReview);
                }
            })
        };
        self.report(result, cx);
    }

    pub fn set_review_thinking(&mut self, level: ThinkingLevel, cx: &mut Context<Self>) {
        let result = AppSettings::update(cx, |s| s.permissions.review_thinking = Some(level));
        self.report(result, cx);
    }

    #[cfg(any(test, feature = "visual-tests"))]
    pub(crate) fn review_model_picker(&self) -> Option<Entity<ReviewModelPicker>> {
        self.review_model_picker.clone()
    }

    /// Opens the model list for the commit message model.
    pub(crate) fn open_commit_model_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current = AppSettings::get(cx).commit_model.clone();
        let picker =
            cx.new(|cx| ReviewModelPicker::for_purpose(Purpose::Commit, current, window, cx));
        self.commit_model_subscription = Some(cx.subscribe_in(
            &picker,
            window,
            move |this, _, event: &ReviewModelEvent, window, cx| {
                if let ReviewModelEvent::Selected(spec) = event {
                    this.set_commit_model(Some(spec), cx);
                }
                this.commit_model_picker = None;
                this.commit_model_subscription = None;
                this.focus_handle.focus(window, cx);
                cx.notify();
            },
        ));
        self.commit_model_picker = Some(picker);
        cx.notify();
    }

    /// Saves the model that writes commit messages; `None` uses the default model.
    pub(crate) fn set_commit_model(&mut self, spec: Option<&str>, cx: &mut Context<Self>) {
        let models = &cx.global::<AppModels>().models;
        let result = if spec.is_some_and(|spec| models.inference_model(spec).is_none()) {
            Err(anyhow::anyhow!(
                "unavailable commit model `{}`",
                spec.unwrap_or_default()
            ))
        } else {
            AppSettings::update(cx, |s| s.commit_model = spec.map(str::to_owned))
        };
        self.report(result, cx);
    }

    #[cfg(test)]
    pub(crate) fn commit_model_picker(&self) -> Option<Entity<ReviewModelPicker>> {
        self.commit_model_picker.clone()
    }

    /// Saves the allowed commands and directories.
    pub fn save_permission_lists(&mut self, cx: &mut Context<Self>) {
        let lines = |input: &Entity<EditableTextState>, cx: &App| -> Vec<String> {
            input
                .read(cx)
                .as_str()
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(str::to_owned)
                .collect()
        };
        let commands = lines(&self.allow_commands, cx);
        let directories = lines(&self.directories, cx);
        let result = AppSettings::update(cx, |s| {
            s.permissions.allow_commands = commands;
            s.permissions.additional_directories = directories;
        });
        self.report(result, cx);
    }

    /// The permission text inputs (tests).
    #[cfg(test)]
    pub fn permission_inputs(&self) -> [Entity<EditableTextState>; 2] {
        [self.allow_commands.clone(), self.directories.clone()]
    }

    // ----- Appearance ------------------------------------------------------------------

    pub fn set_theme(&mut self, theme: ThemeChoice, cx: &mut Context<Self>) {
        let result = AppSettings::update(cx, |s| s.theme = Some(theme));
        self.report(result, cx);
    }

    /// Docks the sessions sidebar (`sessions`) or the changes panel to `side`.
    pub fn set_panel_side(&mut self, sessions: bool, side: PanelSide, cx: &mut Context<Self>) {
        let result = AppSettings::update(cx, |s| {
            if sessions {
                s.panels.sessions = Some(side);
            } else {
                s.panels.changes = Some(side);
            }
        });
        self.report(result, cx);
    }

    /// Sets whether `block`s start expanded and collapse when done.
    pub fn set_transcript_display(
        &mut self,
        block: TranscriptBlock,
        display: BlockDisplay,
        cx: &mut Context<Self>,
    ) {
        let result = AppSettings::update(cx, |s| block.set(&mut s.transcript, display));
        self.report(result, cx);
    }

    // ----- rendering -------------------------------------------------------------------

    fn render_heading(&self, cx: &mut Context<Self>) -> gpui::Div {
        let heading = div()
            .px_6()
            .h(px(64.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_size(px(21.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.page.label()),
            );
        match self.page {
            Page::Providers => heading.child(
                button("add-provider", "+  Add Provider", ButtonKind::Primary, cx)
                    .debug_selector(|| "add-provider".into())
                    .on_click(cx.listener(|this, _, window, cx| this.open_add_dialog(window, cx))),
            ),
            Page::Models => {
                let running = cx.global::<AppModels>().sync.running;
                heading.child(
                    button(
                        "refresh-all",
                        if running {
                            "Refreshing…"
                        } else {
                            "Refresh All"
                        },
                        ButtonKind::Normal,
                        cx,
                    )
                    .when(!running, |b| {
                        b.on_click(cx.listener(|this, _, _, cx| this.refresh_all(cx)))
                    }),
                )
            }
            Page::Mcp => heading.child(
                button("edit-mcp", "Edit mcp.json", ButtonKind::Normal, cx)
                    .on_click(cx.listener(|this, _, _, cx| this.edit_mcp_config(cx))),
            ),
            _ => heading,
        }
    }

    fn render_general(&self, compact: bool, cx: &mut Context<Self>) -> AnyElement {
        let settings = AppSettings::get(cx).clone();
        let colors = cx.theme().colors.clone();
        let current = settings.default_model.clone();
        let acp = AppModels::default_model(cx).is_some_and(|model| model.api == zp_ai::Api::Acp);
        let model_button = button(
            "default-model",
            format!(
                "{} ▾",
                current
                    .clone()
                    .unwrap_or_else(|| "Last used model".to_owned())
            ),
            ButtonKind::Normal,
            cx,
        )
        .max_w(px(if compact { 245. } else { 340. }))
        .truncate()
        .on_click(cx.listener(|this, _, window, cx| {
            this.model_menu_open = !this.model_menu_open;
            if this.model_menu_open {
                this.model_filter
                    .update(cx, |filter, cx| filter.emplace("", cx));
                this.model_filter
                    .read(cx)
                    .focus_handle(cx)
                    .focus(window, cx);
            }
            cx.notify();
        }));
        let menu = self.model_menu_open.then(|| {
            let filter = self.model_filter.read(cx).as_str().trim().to_lowercase();
            let models = &cx.global::<AppModels>().models;
            let choices: Vec<String> = models
                .available_providers()
                .iter()
                .flat_map(|p| models.models(Some(p.id())))
                .map(|m| m.qualified_id())
                .filter(|id| {
                    filter
                        .split_whitespace()
                        .all(|word| id.to_lowercase().contains(word))
                })
                .take(200)
                .collect();
            div()
                .mt_1()
                .w_full()
                .flex()
                .flex_col()
                .p_1()
                .rounded(px(6.))
                .border_1()
                .border_color(colors.border)
                .bg(colors.surface)
                .child(text_field(&self.model_filter, "Filter models…", cx))
                .child(
                    div()
                        .id("default-model-list")
                        .max_h(px(260.))
                        .overflow_y_scroll()
                        .child(
                            menu_item("model-auto", "Last used model", current.is_none(), cx)
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.set_default_model(None, cx)),
                                ),
                        )
                        .children(choices.into_iter().enumerate().map(|(index, id)| {
                            let selected = current.as_deref() == Some(id.as_str());
                            let spec = id.clone();
                            menu_item(("model", index), id, selected, cx).on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.set_default_model(Some(spec.clone()), cx)
                                },
                            ))
                        })),
                )
        });
        let thinking = settings.default_thinking.unwrap_or(ThinkingLevel::High);
        let levels = [
            ThinkingLevel::Off,
            ThinkingLevel::Minimal,
            ThinkingLevel::Low,
            ThinkingLevel::Medium,
            ThinkingLevel::High,
            ThinkingLevel::XHigh,
        ];
        let cache_retention = settings.cache_retention.unwrap_or_default();
        let cache_choices = [
            ("Default", CacheRetention::Short),
            ("Extended", CacheRetention::Long),
            ("Off", CacheRetention::None),
        ];
        let titles = settings.generate_titles.unwrap_or(true);
        let notifications = settings.notifications.unwrap_or(true);
        let commit_model = settings.commit_model.clone();
        let models = &cx.global::<AppModels>().models;
        let commit_model_label = commit_model
            .as_deref()
            .map(|spec| {
                let usable = models.inference_model(spec).is_some();
                format!(
                    "{}{}",
                    crate::ui::model_display_name(spec),
                    if usable { "" } else { " (unavailable)" }
                )
            })
            .or_else(|| {
                AppModels::default_model(cx)
                    .filter(|model| model.api != zp_ai::Api::Acp)
                    .map(|model| {
                        let spec = model.qualified_id();
                        format!("Default: {}", crate::ui::model_display_name(&spec))
                    })
            })
            .unwrap_or_else(|| "Choose a model".to_owned());
        let thinking_control = segmented(
            "thinking",
            levels
                .iter()
                .map(|level| (level.as_str().to_owned(), *level == thinking)),
            cx,
            move |this, index, cx| this.set_default_thinking(levels[index], cx),
        )
        .into_any_element();
        let cache_control = segmented(
            "cache-retention",
            cache_choices
                .iter()
                .map(|(label, value)| (label.to_string(), *value == cache_retention)),
            cx,
            move |this, index, cx| {
                let result = AppSettings::update(cx, |settings| {
                    settings.cache_retention = Some(cache_choices[index].1);
                });
                this.report(result, cx);
            },
        )
        .into_any_element();
        let commit_control = div()
            .flex()
            .flex_col()
            .items_end()
            .gap_1()
            .child(
                button(
                    "commit-model-button",
                    format!("{} ▾", commit_model_label),
                    ButtonKind::Normal,
                    cx,
                )
                .debug_selector(|| "commit-model-button".into())
                .max_w(px(if compact { 245. } else { 340. }))
                .truncate()
                .on_click(
                    cx.listener(|this, _, window, cx| this.open_commit_model_picker(window, cx)),
                ),
            )
            .when(commit_model.is_some(), |this| {
                this.child(
                    div()
                        .id("commit-model-default")
                        .debug_selector(|| "commit-model-default".into())
                        .text_size(px(12.))
                        .text_color(colors.accent)
                        .cursor_pointer()
                        .hover(|s| s.underline())
                        .child("Use default model")
                        .on_click(cx.listener(|this, _, _, cx| this.set_commit_model(None, cx))),
                )
            });
        page_body()
            .child(group_label("New conversations",cx))
            .child(group(cx)
                .child(preference("Default model", if acp { "ACP agents manage their own thinking and prompt cache." } else {"You can switch models in any conversation."},model_button,false,cx))
                .when_some(menu,|box_,menu|box_.child(div().px_4().pb_3().child(menu)))
                .child(divider(cx))
                .child(preference("Thinking level","Models use the closest supported level.",thinking_control,compact,cx))
                .child(divider(cx))
                .child(preference("Prompt cache","Extended keeps prompts longer and may cost more. Off disables cache writes.",cache_control,compact,cx))
            )
            .child(group_label("Automation",cx))
            .child(group(cx)
                .child(preference("Generate titles","Name conversations after the first reply. Skipped for ACP agents.",
                    toggle("generate-titles",titles,cx).on_click(cx.listener(move |this,_,_,cx|this.set_generate_titles(!titles,cx))),false,cx))
                .child(divider(cx))
                .child(preference("Commit message model","Used when you generate a message in the Git panel.",commit_control,false,cx))
                .child(divider(cx))
                .child(preference("System notifications","Notify me when a background conversation finishes or needs approval.",
                    toggle("notifications",notifications,cx).on_click(cx.listener(move |this,_,_,cx|this.set_notifications(!notifications,cx))),false,cx))
            )
            .into_any_element()
    }

    fn render_permissions(&self, cx: &mut Context<Self>) -> AnyElement {
        let network = AppSettings::get(cx)
            .permissions
            .network_access
            .unwrap_or_default();
        let current = AppSettings::get(cx).permissions.mode.unwrap_or_default();
        let backend = AppSettings::get(cx)
            .permissions
            .review_backend
            .unwrap_or_default();
        let review_thinking = AppSettings::get(cx)
            .permissions
            .review_thinking
            .unwrap_or_default();
        let levels = [
            ThinkingLevel::Off,
            ThinkingLevel::Minimal,
            ThinkingLevel::Low,
            ThinkingLevel::Medium,
            ThinkingLevel::High,
        ];
        page_body()
            .child(section(
                "Default permission mode",
                "Projects can override this in the conversation menu or .zp/settings.json.",
                cx,
            ))
            .children(PermissionMode::ALL.into_iter().enumerate().map(|(index, mode)| {
                radio(("permission-mode", index), mode.label(), mode.description(), mode == current, cx)
                    .on_click(cx.listener(move |this, _, window, cx| this.set_permission_mode(mode, window, cx)))
            }))
            .child(section(
                "Network sandbox",
                if zp_tools::sandbox::SUPPORTED {
                    "Applies to new agent commands, ! commands and delegated processes. Model connections, MCP servers and the interactive terminal are separate."
                } else {
                    "No OS sandbox on this platform. Blocking network access prevents command launches."
                },
                cx,
            ))
            .child(div().flex().child(segmented(
                "network-access",
                [("Allow network".to_owned(), network == NetworkAccess::Allow), ("Block network".to_owned(), network == NetworkAccess::Block)].into_iter(),
                cx,
                |this, index, cx| this.set_network_access(if index == 0 { NetworkAccess::Allow } else { NetworkAccess::Block }, cx),
            )))
            .child(section(
                "Review model",
                "Auto-review uses this model to assess tool calls.",
                cx,
            ))
            .child(self.render_review_backend(backend, cx))
            .children(self.render_jev_configuration(cx))
            .when(backend == ReviewBackend::Llm, |body| body.child(div().flex().child(
                button(
                    "review-model-button",
                    format!("{} \u{25be}", AppSettings::get(cx).permissions.review_model.as_deref().map(crate::ui::model_display_name).unwrap_or("Choose a model")),
                    ButtonKind::Normal,
                    cx,
                )
                .debug_selector(|| "review-model-button".into())
                .max_w_full()
                .truncate()
                .on_click(cx.listener(|this, _, window, cx| this.open_review_model_picker(false, window, cx))),
            ))
            .child(section(
                "Review thinking level",
                "Higher levels can take longer and cost more. Models use the closest supported level.",
                cx,
            ))
            .child(div().flex().child(segmented(
                "review-thinking",
                levels.iter().map(|level| (level.as_str().to_owned(), *level == review_thinking)),
                cx,
                move |this, index, cx| this.set_review_thinking(levels[index], cx),
            ))))
            .child(section(
                "Allowed commands",
                "Enter one command prefix per line. Destructive commands still require approval.",
                cx,
            ))
            .child(text_block(&self.allow_commands, "One prefix per line, e.g. cargo test", cx))
            .child(section(
                "Additional directories",
                "Directories outside a project that tools may read and write without asking, one per line.",
                cx,
            ))
            .child(text_block(&self.directories, "One directory per line, e.g. ~/notes", cx))
            .child(
                div().pt_2().flex().child(
                    button("save-permissions", "Save", ButtonKind::Primary, cx).on_click(
                        cx.listener(|this, _, _, cx| this.save_permission_lists(cx)),
                    ),
                ),
            )
            .into_any_element()
    }

    fn render_appearance(&self, cx: &mut Context<Self>) -> AnyElement {
        let current = AppSettings::get(cx).theme.unwrap_or_default();
        let transcript = AppSettings::transcript(cx);
        let panels = AppSettings::panels(cx);
        let themes = [
            (ThemeChoice::System, "System"),
            (ThemeChoice::Light, "Light"),
            (ThemeChoice::Dark, "Dark"),
        ];
        let panels = [
            (true, "panel-sessions", "Session list", panels.sessions()),
            (false, "panel-changes", "Changes", panels.changes()),
        ];
        page_body()
            .child(group_label("Theme", cx))
            .child(
                div()
                    .flex()
                    .gap_3()
                    .children(
                        themes
                            .into_iter()
                            .enumerate()
                            .map(|(index, (theme, label))| {
                                theme_option(index, theme, label, theme == current, cx).on_click(
                                    cx.listener(move |this, _, _, cx| this.set_theme(theme, cx)),
                                )
                            }),
                    ),
            )
            .child(group_label("Panel positions", cx))
            .child(group(cx).children(panels.into_iter().enumerate().map(
                |(index, (sessions, id, label, current))| {
                    let control = segmented(
                        id,
                        PanelSide::ALL
                            .iter()
                            .map(|side| (side.label().to_owned(), *side == current)),
                        cx,
                        move |this, index, cx| {
                            this.set_panel_side(sessions, PanelSide::ALL[index], cx)
                        },
                    )
                    .into_any_element();
                    option_line(index, label, control, cx)
                },
            )))
            .child(group_label("Conversation details", cx))
            .child(
                group(cx).children(TranscriptBlock::ALL.into_iter().enumerate().map(
                    |(index, block)| {
                        let current = block.get(&transcript);
                        let control = segmented(
                            block.id(),
                            BlockDisplay::ALL
                                .iter()
                                .map(|display| (display.label().to_owned(), *display == current)),
                            cx,
                            move |this, index, cx| {
                                this.set_transcript_display(block, BlockDisplay::ALL[index], cx)
                            },
                        )
                        .into_any_element();
                        option_line(index, block.label(), control, cx)
                    },
                )),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(cx.theme().colors.text_muted)
                    .child("Failed tools always start expanded."),
            )
            .into_any_element()
    }
}

impl Focusable for SettingsWindow {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for SettingsWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors.clone();
        let font_size = theme.metrics.font_size;
        let body = match self.page {
            Page::General => self.render_general(window.viewport_size().width < px(870.), cx),
            Page::Models => self.render_models(cx),
            Page::Providers => self.render_providers(cx),
            Page::Permissions => self.render_permissions(cx),
            Page::Subagents => self.render_subagents(cx),
            Page::Appearance => self.render_appearance(cx),
            Page::Keybindings => self.render_keybindings(cx),
            Page::Mcp => self.render_mcp(cx),
            Page::About => self.render_about(cx),
        };
        let notice = self.notice.clone().filter(|(text, _)| !text.is_empty());
        div()
            .id("settings")
            .key_context(if self.recording.is_some() {
                "Keybindings"
            } else if self.profile_editor.is_some() && self.review_model_picker.is_none() {
                "ProfileEditor"
            } else {
                "Settings"
            })
            .track_focus(&self.focus_handle)
            .on_action(
                cx.listener(|this, _: &crate::actions::SearchSettings, window, cx| {
                    if this.dialog.is_none()
                        && this.profile_editor.is_none()
                        && this.review_model_picker.is_none()
                        && this.commit_model_picker.is_none()
                    {
                        this.nav_search.read(cx).focus_handle(cx).focus(window, cx);
                    }
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::actions::CancelRecording, _, cx| {
                    this.stop_recording();
                    cx.notify();
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::actions::CloseCompletion, window, cx| {
                    if this.profile_editor.is_some() && this.review_model_picker.is_none() {
                        this.close_profile_editor(window, cx);
                    } else {
                        this.close_dialog(cx);
                    }
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::actions::AcceptCompletion, _, cx| this.save_key(cx)),
            )
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(colors.background)
            .text_color(colors.text)
            .font(crate::ui::ui_font())
            .text_size(font_size)
            .when(CUSTOM_TITLE_BAR, |this| {
                this.child(
                    title_bar("settings-title")
                        .bg(colors.surface)
                        .border_b_1()
                        .border_color(colors.border)
                        .child(
                            div()
                                .flex_1()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("Settings"),
                        )
                        .children(crate::updates::title_bar_button(false, cx)),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(self.render_nav(window, cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(self.render_heading(cx))
                            .when_some(notice, |this, (text, error)| {
                                this.child(
                                    div()
                                        .mx_6()
                                        .mb_2()
                                        .px_3()
                                        .py_1p5()
                                        .rounded(px(6.))
                                        .text_size(px(12.))
                                        .bg(colors.surface)
                                        .text_color(if error {
                                            colors.error
                                        } else {
                                            colors.text_muted
                                        })
                                        .child(text),
                                )
                            })
                            .child(
                                div()
                                    .id(("settings-page", self.page as usize))
                                    .flex_1()
                                    .min_h_0()
                                    .overflow_y_scroll()
                                    .child(body),
                            ),
                    ),
            )
            .children(self.render_provider_dialog(window, cx))
            .children(self.render_profile_editor(window, cx))
            .children(self.review_model_picker.clone())
            .children(self.commit_model_picker.clone())
    }
}

// ----- shared controls -------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ButtonKind {
    Normal,
    Primary,
    Danger,
}

fn group_label(label: &'static str, cx: &App) -> gpui::Div {
    div()
        .pt_1()
        .text_size(px(13.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(cx.theme().colors.text)
        .child(label)
}

fn group(cx: &App) -> gpui::Div {
    let colors = &cx.theme().colors;
    div()
        .flex()
        .flex_col()
        .mb_2()
        .rounded(px(10.))
        .border_1()
        .border_color(colors.border)
        .bg(gpui::Hsla::from(colors.surface).opacity(0.55))
}

fn divider(cx: &App) -> gpui::Div {
    div()
        .mx_4()
        .h(px(1.))
        .flex_shrink_0()
        .bg(cx.theme().colors.border)
}

fn preference(
    label: &'static str,
    detail: &'static str,
    control: impl IntoElement,
    stacked: bool,
    cx: &App,
) -> gpui::Div {
    div()
        .flex()
        .px_4()
        .py_3()
        .gap_3()
        .when(stacked, |s| s.flex_col().items_start())
        .when(!stacked, |s| s.items_center().justify_between())
        .child(
            div()
                .flex()
                .flex_col()
                .gap_0p5()
                .min_w_0()
                .when(!stacked, |s| s.flex_1())
                .child(div().font_weight(FontWeight::MEDIUM).child(label))
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(cx.theme().colors.text_muted)
                        .child(detail),
                ),
        )
        .child(control)
}

fn option_line(index: usize, label: &'static str, control: AnyElement, cx: &App) -> gpui::Div {
    div().when(index > 0, |s| s.child(divider(cx))).child(
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .px_4()
            .py_1p5()
            .child(label)
            .child(control),
    )
}

fn toggle(id: &'static str, checked: bool, cx: &App) -> gpui::Stateful<gpui::Div> {
    let colors = &cx.theme().colors;
    div()
        .id(id)
        .debug_selector(move || id.into())
        .flex()
        .items_center()
        .cursor_pointer()
        .py_1()
        .child(
            div()
                .w(px(34.))
                .h(px(20.))
                .flex()
                .items_center()
                .px(px(3.))
                .rounded_full()
                .bg(if checked {
                    colors.accent
                } else {
                    colors.text_muted
                })
                .when(checked, |s| s.justify_end())
                .child(div().size(px(14.)).rounded_full().bg(colors.accent_text)),
        )
}

fn theme_option(
    index: usize,
    theme: ThemeChoice,
    label: &'static str,
    selected: bool,
    cx: &App,
) -> gpui::Stateful<gpui::Div> {
    use crate::theme::Theme;
    let colors = cx.theme().colors.clone();
    let light = Theme::light().colors;
    let dark = Theme::dark().colors;
    let (left, right) = match theme {
        ThemeChoice::Light => (&light, &light),
        ThemeChoice::Dark => (&dark, &dark),
        ThemeChoice::System => (&light, &dark),
    };
    let bar = |width, color| {
        div()
            .w(gpui::relative(width))
            .h(px(4.))
            .rounded_full()
            .bg(color)
    };
    let preview = div()
        .flex()
        .h(px(58.))
        .rounded(px(5.))
        .overflow_hidden()
        .border_1()
        .border_color(colors.border)
        .child(
            div()
                .w(gpui::relative(0.33))
                .bg(left.surface)
                .flex()
                .flex_col()
                .p_2()
                .gap_1p5()
                .child(bar(0.7, left.text_muted))
                .child(bar(1., left.accent))
                .child(bar(0.8, left.border)),
        )
        .child(
            div()
                .flex_1()
                .flex()
                .flex_col()
                .p_2()
                .gap_1p5()
                .bg(right.background)
                .child(bar(0.55, right.text_muted))
                .child(bar(1., right.border))
                .child(bar(0.8, right.border))
                .child(bar(0.42, right.accent)),
        );
    div()
        .id(("theme", index))
        .debug_selector(move || format!("theme-{label}"))
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap_1p5()
        .p_2()
        .rounded(px(9.))
        .border_1()
        .border_color(if selected {
            colors.accent
        } else {
            colors.border
        })
        .when(selected, |s| {
            s.bg(gpui::Hsla::from(colors.accent).opacity(0.08))
        })
        .cursor_pointer()
        .hover(|s| s.border_color(colors.accent))
        .child(preview)
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .px_1()
                .child(label)
                .when(selected, |row| {
                    row.child(navigation::line_icon("M4 12l5 5L20 6").text_color(colors.accent))
                }),
        )
}

fn page_body() -> gpui::Div {
    div().w_full().flex().flex_col().gap_2().px_6().pb_6()
}

pub(super) fn section(title: &str, description: &str, cx: &App) -> impl IntoElement {
    let colors = &cx.theme().colors;
    div()
        .pt_1()
        .flex()
        .flex_col()
        .gap_0p5()
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .child(title.to_owned()),
        )
        .when(!description.is_empty(), |this| {
            this.child(
                div()
                    .text_size(px(12.))
                    .text_color(colors.text_muted)
                    .child(description.to_owned()),
            )
        })
}

pub(super) fn button(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    kind: ButtonKind,
    cx: &App,
) -> gpui::Stateful<gpui::Div> {
    let colors = cx.theme().colors.clone();
    let base = div()
        .id(id)
        .flex_shrink_0()
        .px_3()
        .py_1()
        .rounded(px(6.))
        .cursor_pointer()
        .text_size(px(12.))
        .border_1()
        .child(label.into());
    match kind {
        ButtonKind::Primary => base
            .bg(colors.accent)
            .border_color(colors.accent)
            .text_color(colors.accent_text)
            .hover(|s| s.opacity(0.86)),
        ButtonKind::Danger => base
            .border_color(colors.border)
            .text_color(colors.error)
            .hover(move |s| s.bg(colors.surface_hover)),
        ButtonKind::Normal => base
            .border_color(colors.border)
            .bg(colors.surface)
            .hover(move |s| s.bg(colors.surface_hover)),
    }
}

fn menu_item(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    selected: bool,
    cx: &App,
) -> gpui::Stateful<gpui::Div> {
    let colors = cx.theme().colors.clone();
    div()
        .id(id)
        .flex()
        .gap_2()
        .px_2()
        .py_1()
        .rounded(px(4.))
        .cursor_pointer()
        .text_size(px(12.))
        .hover(move |s| s.bg(colors.surface_hover))
        .child(
            div()
                .w(px(12.))
                .flex_shrink_0()
                .child(if selected { "✓" } else { "" }),
        )
        .child(label.into())
}

fn radio(
    id: impl Into<gpui::ElementId>,
    label: &str,
    description: &str,
    selected: bool,
    cx: &App,
) -> gpui::Stateful<gpui::Div> {
    let colors = cx.theme().colors.clone();
    div()
        .id(id)
        .flex()
        .items_start()
        .gap_2()
        .px_3()
        .py_2()
        .rounded(px(9.))
        .border_1()
        .border_color(if selected {
            colors.accent
        } else {
            colors.border
        })
        .when(selected, |s| {
            s.bg(gpui::Hsla::from(colors.accent).opacity(0.07))
        })
        .cursor_pointer()
        .hover(move |s| s.bg(colors.surface_hover))
        .child(
            div()
                .mt(px(3.))
                .size(px(14.))
                .flex_shrink_0()
                .rounded_full()
                .border_1()
                .border_color(if selected {
                    colors.accent
                } else {
                    colors.text_muted
                })
                .when(selected, |s| {
                    s.p(px(2.))
                        .child(div().size_full().rounded_full().bg(colors.accent))
                }),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .child(label.to_owned()),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(colors.text_muted)
                        .child(description.to_owned()),
                ),
        )
}

fn segmented(
    id: &'static str,
    options: impl Iterator<Item = (String, bool)>,
    cx: &mut Context<SettingsWindow>,
    on_select: impl Fn(&mut SettingsWindow, usize, &mut Context<SettingsWindow>) + Clone + 'static,
) -> impl IntoElement {
    let colors = cx.theme().colors.clone();
    div()
        .flex()
        .p_0p5()
        .gap_0p5()
        .rounded(px(6.))
        .bg(colors.surface)
        .border_1()
        .border_color(colors.border)
        .w_auto()
        .children(options.enumerate().map(|(index, (label, selected))| {
            let on_select = on_select.clone();
            div()
                .id((id, index))
                .debug_selector(move || format!("{id}-{index}"))
                .px_2p5()
                .py_1()
                .rounded(px(5.))
                .cursor_pointer()
                .text_size(px(12.))
                // Keep text metrics constant so switching segments never moves a boundary.
                .font_weight(FontWeight::MEDIUM)
                .when(selected, |this| {
                    this.bg(colors.surface_hover).text_color(colors.text)
                })
                .when(!selected, |this| {
                    this.text_color(colors.text_muted)
                        .hover(|s| s.text_color(colors.text))
                })
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| on_select(this, index, cx)))
        }))
}

pub(super) fn text_field(
    state: &Entity<EditableTextState>,
    placeholder: &'static str,
    cx: &App,
) -> impl IntoElement {
    let colors = &cx.theme().colors;
    text_input(("field", state.entity_id()))
        .state(state.downgrade())
        .placeholder(placeholder)
        .placeholder_color(gpui::Hsla::from(colors.text_muted))
        .caret_color(gpui::Hsla::from(colors.text))
        .selection_color(gpui::Hsla::from(colors.accent).opacity(0.35))
        .w_full()
        .px_2()
        .py_1()
        .rounded(px(5.))
        .border_1()
        .border_color(colors.border)
        .bg(colors.surface)
        .text_size(px(13.))
        .whitespace_nowrap()
}

/// A single-line field showing dots instead of its text (API keys). The text is drawn
/// invisibly in a monospace font with the dots over it, so the caret still lines up.
pub(super) fn secret_field(
    state: &Entity<EditableTextState>,
    placeholder: &'static str,
    cx: &App,
) -> impl IntoElement {
    let colors = &cx.theme().colors;
    let mono = cx.theme().metrics.mono_font.clone();
    let length = state.read(cx).as_str().chars().count();
    div()
        .relative()
        .w_full()
        .child(
            text_input(("secret", state.entity_id()))
                .state(state.downgrade())
                .placeholder(placeholder)
                .placeholder_color(gpui::Hsla::from(colors.text_muted))
                .caret_color(gpui::Hsla::from(colors.text))
                .selection_color(gpui::Hsla::from(colors.accent).opacity(0.35))
                .text_color(gpui::transparent_black())
                .font_family(mono.clone())
                .w_full()
                .px_2()
                .py_1()
                .rounded(px(5.))
                .border_1()
                .border_color(colors.border)
                .bg(colors.surface)
                .text_size(px(13.))
                .whitespace_nowrap()
                .overflow_hidden(),
        )
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .bottom_0()
                .px_2()
                .py_1()
                .border_1()
                .border_color(gpui::transparent_black())
                .overflow_hidden()
                .whitespace_nowrap()
                .font_family(mono)
                .text_size(px(13.))
                .text_color(colors.text)
                .child("•".repeat(length)),
        )
}

fn text_block(
    state: &Entity<EditableTextState>,
    placeholder: &'static str,
    cx: &App,
) -> impl IntoElement {
    let colors = &cx.theme().colors;
    text_area(("block", state.entity_id()))
        .state(state.downgrade())
        .placeholder(placeholder)
        .placeholder_color(gpui::Hsla::from(colors.text_muted))
        .caret_color(gpui::Hsla::from(colors.text))
        .selection_color(gpui::Hsla::from(colors.accent).opacity(0.35))
        .w_full()
        .min_h(px(72.))
        .max_h(px(180.))
        .overflow_y_scroll()
        .px_2()
        .py_1()
        .rounded(px(5.))
        .border_1()
        .border_color(colors.border)
        .bg(colors.surface)
        .font_family(cx.theme().metrics.mono_font.clone())
        .text_size(px(12.))
}

/// `ms` as "just now", "5 min ago", "3 h ago" or a date.
pub(super) fn ago(ms: i64) -> String {
    crate::ui::relative_time(ms, zp_ai::now_ms())
}
