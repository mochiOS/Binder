use viewkit::theme::component_metrics::damage as ui_size;
use std::cell::RefCell;
use std::collections::HashMap;

use crate::platform::{AppInfo, PlatformError};
use crate::window::{DesktopWindows, WindowId};
use appcore::localization::Language;
use viewkit::{
    event::{EventContext, EventResult, ViewEvent},
    prelude::*,
    view::{Constraints, MeasureContext, PaintContext},
};

#[derive(Clone)]
pub(crate) struct LaunchFailureWindowState {
    language: Language,
    heading: String,
    reason: &'static str,
    guidance: &'static str,
    code: Option<u64>,
    stop: Option<(crate::platform::CloseWindowRequest, String)>,
    force: ButtonInteractionState,
    restart: ButtonInteractionState,
    dismiss: ButtonInteractionState,
    scroll: ScrollState,
}

impl LaunchFailureWindowState {
    pub(super) fn waits_for(&self, request: crate::platform::CloseWindowRequest) -> bool {
        self.stop.as_ref().is_some_and(|(target, _)| *target == request)
    }

    pub(crate) fn new(app: &AppInfo, error: PlatformError) -> Self {
        Self::for_error(&app.name, Some(error), Language::current())
    }

    fn for_error(app: &str, error: Option<PlatformError>, language: Language) -> Self {
        let code = match error {
            Some(PlatformError::ProcessLaunchRejected { errno }) => Some(errno),
            Some(PlatformError::PermissionDenied) => Some(1),
            _ => None,
        };
        let (reason, guidance) = match (error.clone(), code) {
            (Some(PlatformError::ProcessTerminationFailed), _) => (
                language.text("Unable to stop this application.", "アプリを終了できませんでした。"),
                language.text("Check the application before trying again.", "アプリの状態を確認してください。"),
            ),
            (_, Some(12)) => (
                language.text("Memory is running low.", "空きメモリが不足しています。"),
                language.text("Close other applications and try again.", "ほかのアプリを終了してからもう一度開いてください。"),
            ),
            (Some(PlatformError::AppLaunchBusy), _) => (
                language.text(
                    "Several applications are still starting.",
                    "複数のアプリを起動しています。",
                ),
                language.text(
                    "Wait for an application to finish starting, then try again.",
                    "いずれかのアプリの起動が終わってから、もう一度開いてください。",
                ),
            ),
            (_, Some(1)) => (
                language.text(
                    "System policy blocked this application.",
                    "システムの設定により、このアプリを開けません。",
                ),
                language.text(
                    "Ask your administrator to check the app’s permissions.",
                    "アプリの権限について、管理者に確認してください。",
                ),
            ),
            (_, Some(2)) => (
                language.text(
                    "A file required by the application is missing.",
                    "アプリの起動に必要なファイルが見つかりません。",
                ),
                language.text(
                    "Reinstall the application and try again.",
                    "アプリを再インストールしてから、もう一度開いてください。",
                ),
            ),
            _ => (
                language.text(
                    "The application could not start.",
                    "アプリを起動できませんでした。",
                ),
                language.text(
                    "Check that the application is installed correctly and try again.",
                    "アプリが正しくインストールされていることを確認して、もう一度開いてください。",
                ),
            ),
        };
        let heading = if error == Some(PlatformError::ProcessTerminationFailed) {
            app.to_owned()
        } else { match language {
            Language::English => format!("Could not open {app}"),
            Language::Japanese => format!("「{app}」を開けません"),
        }};
        Self {
            language,
            heading,
            reason,
            guidance,
            code,
            stop: None,
            force: ButtonInteractionState::new(),
            restart: ButtonInteractionState::new(),
            dismiss: ButtonInteractionState::new(),
            scroll: ScrollState::new(),
        }
    }

    pub(crate) fn window_title(&self) -> &'static str {
        self.language.text("Application", "アプリ")
    }
}

impl Default for LaunchFailureWindowState {
    fn default() -> Self {
        let language = Language::current();
        Self::for_error(language.text("the application", "アプリ"), None, language)
    }
}

pub(super) fn open(
    app: &AppInfo,
    error: PlatformError,
    desktop: &mut DesktopWindows,
    states: &RefCell<HashMap<WindowId, LaunchFailureWindowState>>,
) {
    binder_error!("failed to launch app {}: {error:?}", app.bundle_id);
    show_failure(LaunchFailureWindowState::new(app, error), desktop, states);
}

pub(super) fn activation(
    app: &AppInfo,
    error: PlatformError,
    desktop: &mut DesktopWindows,
    states: &RefCell<HashMap<WindowId, LaunchFailureWindowState>>,
) {
    binder_error!("failed to activate app {}: {error:?}", app.bundle_id);
    let mut state = LaunchFailureWindowState::for_error(&app.name, None, Language::current());
    state.reason = state.language.text(
        "The running app could not be brought to the front.",
        "起動中のアプリを前面に表示できませんでした。",
    );
    state.guidance = state.language.text(
        "Wait a moment and try opening the app again.",
        "少し待ってからもう一度アプリを開いてください。",
    );
    show_failure(state, desktop, states);
}

fn show_failure(
    state: LaunchFailureWindowState,
    desktop: &mut DesktopWindows,
    states: &RefCell<HashMap<WindowId, LaunchFailureWindowState>>,
) {
    // The shared dialog can already contain a pending force-quit decision.
    let pending = desktop.windows.iter().find(|window| {
        states.borrow().get(&window.id).is_some_and(|existing| existing.stop.is_some())
    });
    if let Some(window) = pending {
        desktop.focus(window.id);
        return;
    }
    let window_id = desktop.open_launch_failure(state.window_title());
    states.borrow_mut().insert(window_id, state);
}

pub(super) fn waiting(
    app: &AppInfo,
    request: crate::platform::CloseWindowRequest,
    stalled: bool,
    desktop: &mut DesktopWindows,
    states: &RefCell<HashMap<WindowId, LaunchFailureWindowState>>,
) {
    let mut state = LaunchFailureWindowState::default();
    let lang = state.language;
    state.heading = app.name.clone();
    state.reason = if stalled {
        lang.text("The application is not responding.", "アプリが応答していません。")
    } else {
        lang.text("Waiting for the window to close.", "ウィンドウが閉じるのを待っています。")
    };
    state.guidance = lang.text("Check for a save prompt. Forcing the app to quit or restart loses unsaved changes in all its windows.", "保存の確認画面がないかご確認ください。強制終了や再起動をすると、このアプリの全ウィンドウで未保存の変更が失われます。");
    state.stop = Some((request, app.bundle_id.clone()));
    let id = desktop.open_launch_failure(if stalled {
        lang.text("Not responding", "応答なし")
    } else {
        lang.text("Waiting for application", "終了を待っています")
    });
    states.borrow_mut().insert(id, state);
}

pub(crate) fn view(
    state: LaunchFailureWindowState,
    window_id: WindowId,
    windows: State<DesktopWindows>,
) -> impl View + 'static {
    LaunchFailureView {
        state,
        window_id,
        windows,
    }
}

struct LaunchFailureView {
    state: LaunchFailureWindowState,
    window_id: WindowId,
    windows: State<DesktopWindows>,
}

impl LaunchFailureView {
    fn dialog(&self, theme: &Theme) -> impl View + use<> {
        let state = &self.state;
        let mut message = VStack::new()
            .alignment(StackAlignment::Stretch)
            .gap(StackGap::Small)
            .child(
                HStack::new()
                    .alignment(StackAlignment::Center)
                    .gap(StackGap::Small)
                    .child(
                        Icon::new(SymbolName::Error)
                            .size(theme.layout.compact_icon_size)
                            .color(theme.shell.alert),
                    )
                    .child(
                        Text::styled(&state.heading, TextRole::TitleSmall)
                            .layout()
                            .flex_grow(1.0),
                    ),
            )
            .child(Text::body(state.reason))
            .child(Text::body(state.guidance).tone(TextTone::Secondary));
        if let Some(code) = state.code {
            let detail = match state.language {
                Language::English => format!("Error code {code}"),
                Language::Japanese => format!("エラーコード {code}"),
            };
            message = message.child(Text::caption(detail).tone(TextTone::Secondary));
        }
        let confirm = self.windows.clone();
        let dismiss = self.windows.clone();
        let id = self.window_id;
        let button = Button::with_interaction_and_label(
            state.dismiss.clone(),
            if state.stop.is_some() { state.language.text("Wait", "待つ") }
            else { state.language.text("Close", "閉じる") },
        )
        .style(ButtonStyle::Primary)
        .on_click(move || confirm.update(|desktop| desktop.close(id)));
        let mut actions = HStack::new().distribution(StackDistribution::End).gap(StackGap::Small);
        if let Some((request, bundle)) = &state.stop {
            for (restart, interaction, label) in [
                (true, state.restart.clone(), state.language.text("Restart", "再起動")),
                (false, state.force.clone(), state.language.text("Force Quit", "強制終了")),
            ] {
                let windows = self.windows.clone();
                let target = (*request, bundle.clone(), restart);
                actions = actions.child(Button::with_interaction_and_label(interaction, label)
                    .on_click(move || windows.update(|desktop| {
                        desktop.requested_stop = Some(target.clone());
                        desktop.close(id);
                    })));
            }
        }
        Dialog::new()
            .accessibility_label(state.heading.clone())
            .content(
                VStack::new()
                    .alignment(StackAlignment::Stretch)
                    .gap(StackGap::Small)
                    .child(
                        Scroll::new(state.scroll.clone())
                            .content(message)
                            .layout()
                            .flex_grow(1.0),
                    )
                    .child(
                        actions.child(button),
                    ),
            )
            .on_dismiss(move || dismiss.update(|desktop| desktop.close(id)))
    }
}

impl View for LaunchFailureView {
    fn measure(&self, constraints: Constraints, context: &mut MeasureContext<'_>) -> Size {
        self.dialog(context.theme).measure(constraints, context)
    }

    fn paint(&self, bounds: Rect, context: &mut PaintContext<'_>) {
        self.dialog(context.theme).paint(bounds, context);
    }

    fn handle_event(
        &self,
        bounds: Rect,
        event: &ViewEvent,
        context: &mut EventContext<'_>,
    ) -> EventResult {
        if matches!(
            event,
            ViewEvent::KeyPressed {
                key: Key::Enter,
                ..
            }
        ) {
            self.windows.update(|desktop| desktop.close(self.window_id));
            context.request_redraw_in(bounds.expanded(ui_size::DIALOG_MARGIN));
            return EventResult::Consumed;
        }
        self.dialog(context.theme())
            .handle_event(bounds, event, context);
        EventResult::Consumed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use viewkit::{
        draw_command::{DisplayList, DrawCommand},
        platform::PointerButton,
        typography::TextMeasurer,
    };

    #[test]
    fn long_localized_launch_errors_keep_the_close_button_visible_and_operable() {
        for (language, theme, label) in [
            (Language::English, Theme::LIGHT, "Close"),
            (Language::Japanese, Theme::DARK, "閉じる"),
        ] {
            let state = LaunchFailureWindowState::for_error(
                "Desktop Workspace Calendar and Scheduling "
                    .repeat(5)
                    .as_str(),
                Some(PlatformError::ProcessLaunchRejected { errno: 2 }),
                language,
            );
            let mut desktop = DesktopWindows::default();
            let id = desktop.open_launch_failure(state.window_title());
            let windows = State::new(desktop);
            let view = view(state, id, windows.clone());
            let bounds = Rect::new(0.0, 0.0, 300.0, 188.0);
            let mut text = TextMeasurer::new();
            let mut list = DisplayList::new();
            view.paint(
                bounds,
                &mut PaintContext::new(&mut list, &theme, &theme.typography, &mut text),
            );
            let button_label = list
                .commands()
                .iter()
                .find_map(|command| match command {
                    DrawCommand::DrawText { command } if command.text == label => {
                        Some(command.bounds)
                    }
                    _ => None,
                })
                .expect("visible close button");
            let center = Point::new(
                button_label.origin.x + button_label.size.width / 2.0,
                button_label.origin.y + button_label.size.height / 2.0,
            );
            assert!(bounds.contains(center), "{language:?} {button_label:?}");
            let mut context = EventContext::new(&theme, &theme.typography, &mut text);
            for event in [
                ViewEvent::PointerPressed {
                    position: center,
                    button: PointerButton::Primary,
                },
                ViewEvent::PointerReleased {
                    position: center,
                    button: PointerButton::Primary,
                },
            ] {
                assert!(
                    view.handle_event(bounds, &event, &mut context)
                        .is_consumed()
                );
            }
            assert!(windows.get().windows.iter().all(|window| window.id != id));
        }
    }
}
