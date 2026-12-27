use crate::platform::{DesktopPlatform, SystemAction};
use crate::window::{DesktopWindows, SessionDecision, WindowId};
use appcore::localization::Language;
use std::{cell::RefCell, rc::Rc};
use viewkit::prelude::*;

#[derive(Clone, Default)]
pub(super) struct Controls {
    cancel: ButtonInteractionState,
    review: ButtonInteractionState,
    confirm: ButtonInteractionState,
    scroll: ScrollState,
}

pub(super) fn view(
    id: WindowId,
    windows: State<DesktopWindows>,
    controls: &Controls,
) -> impl View + use<> {
    let lang = Language::current();
    let (action, title, failed) = windows.with(|desktop| {
        let action = desktop.session_decision();
        let title = desktop
            .windows
            .iter()
            .find(|w| action == SessionDecision::Review(w.id))
            .map(|w| w.title.clone())
            .or_else(|| {
                desktop
                    .session_prompt
                    .as_ref()?
                    .external
                    .as_ref()
                    .map(|w| w.title.clone())
            })
            .unwrap_or_default();
        (
            action,
            title,
            desktop.session_prompt.as_ref().is_some_and(|p| p.failed),
        )
    });
    let (heading, message, label, button) = match action {
        SessionDecision::Review(_) | SessionDecision::Activate(..) => (
            lang.text("Close open windows first", "開いているウィンドウがあります"),
            match lang {
                Language::Japanese => format!(
                    "「{title}」などの作業を保存し、すべてのウィンドウを閉じてから、もう一度操作してください。"
                ),
                Language::English => format!(
                    "Save your work in “{title}” and any other open windows. Close them and try again."
                ),
            },
            lang.text("Show App", "アプリを表示"),
            &controls.review,
        ),
        SessionDecision::Confirm(operation) => {
            let (heading, message) = match operation {
                SystemAction::LogOut => (
                    lang.text("Log out?", "ログアウトしますか？"),
                    lang.text(
                        "Running applications will quit and you’ll return to the login screen.",
                        "実行中のアプリを終了し、ログイン画面に戻ります。",
                    ),
                ),
                SystemAction::Restart => (
                    lang.text("Restart?", "再起動しますか？"),
                    lang.text(
                        "Running applications will quit and the computer will restart.",
                        "実行中のアプリを終了し、コンピュータを再起動します。",
                    ),
                ),
                SystemAction::ShutDown => (
                    lang.text("Shut down?", "システムを終了しますか？"),
                    lang.text(
                        "Running applications will quit and the computer will turn off.",
                        "実行中のアプリを終了し、コンピュータの電源を切ります。",
                    ),
                ),
                _ => unreachable!("only session-ending actions open a prompt"),
            };
            (
                heading,
                message.to_owned(),
                super::menu::system_action_label(operation, lang),
                &controls.confirm,
            )
        }
    };
    let mut body = VStack::new()
        .alignment(StackAlignment::Stretch)
        .gap(StackGap::Small)
        .child(Text::styled(heading, TextRole::TitleSmall))
        .child(Text::body(message));
    if failed {
        body = body.child(Text::body(lang.text(
            "Could not complete the request. Try again.",
            "操作できませんでした。もう一度お試しください。",
        )));
    }
    let cancel = windows.clone();
    let request = windows.clone();
    let actions = HStack::new()
        .distribution(StackDistribution::End)
        .gap(StackGap::Small)
        .child(
            Button::with_interaction_and_label(
                controls.cancel.clone(),
                lang.text("Cancel", "キャンセル"),
            )
            .on_click(move || cancel.update(|d| d.close(id))),
        )
        .child(
            Button::with_interaction_and_label(button.clone(), label)
                .style(ButtonStyle::Primary)
                .on_click(move || {
                    request.update(|d| {
                        if let Some(prompt) = d.session_prompt.as_mut().filter(|p| p.id == id) {
                            prompt.pending = Some(action);
                        }
                    })
                }),
        );
    Dialog::new()
        .accessibility_label(heading.to_owned())
        .content(
            VStack::new()
                .alignment(StackAlignment::Stretch)
                .gap(StackGap::Small)
                .child(
                    Scroll::new(controls.scroll.clone())
                        .content(body)
                        .layout()
                        .flex_grow(1.0),
                )
                .child(actions),
        )
        .on_dismiss(move || windows.update(|d| d.close(id)))
}

// Only dispatch after incorporating this tick's compositor and process events.
pub(super) fn dispatch(
    windows: &State<DesktopWindows>,
    platform: &Rc<RefCell<dyn DesktopPlatform>>,
    current: bool,
) -> bool {
    if !windows.with(|d| d.session_prompt.is_some()) {
        return false;
    }
    // On pointer desktops the compositor owns application windows. In tablet
    // mode these windows are already part of DesktopWindows.
    let clients = platform.borrow().switch_windows();
    windows.update_for_repaint(|desktop| {
        let prompt = desktop.session_prompt.as_mut().unwrap();
        let changed = match clients {
            Ok(mut list) if current => {
                let next = list.pop();
                let changed = prompt.external != next;
                prompt.external = next;
                changed
            }
            _ => {
                let changed = !prompt.failed;
                prompt.failed = true;
                prompt.pending = None;
                return changed;
            }
        };
        let Some(action) = desktop.take_session_decision() else {
            return changed;
        };
        let success = match action {
            SessionDecision::Confirm(operation) => {
                let platform = platform.borrow();
                platform.system_action_available(operation)
                    && platform.perform_system_action(operation).is_ok()
            }
            SessionDecision::Review(_) => true,
            SessionDecision::Activate(process, token) => platform
                .borrow()
                .activate_switch_window(process, token)
                .is_ok(),
        };
        if let Some(prompt) = &mut desktop.session_prompt {
            prompt.failed = !success;
            if success {
                let id = prompt.id;
                desktop.close(id);
                if let SessionDecision::Review(target) = action {
                    desktop.focus(target);
                }
            }
        }
        true
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::{PlatformError, SystemBarState};
    use std::cell::Cell;

    #[derive(Default, Clone)]
    struct Platform {
        supported: Rc<Cell<bool>>,
        performed: Rc<Cell<Option<SystemAction>>>,
    }

    impl DesktopPlatform for Platform {
        fn system_bar_state(&self) -> Result<SystemBarState, PlatformError> {
            Ok(SystemBarState::default())
        }
        fn refresh(&mut self) -> Result<bool, PlatformError> {
            Ok(false)
        }
        fn system_action_available(&self, action: SystemAction) -> bool {
            action.available() || self.supported.get()
        }
        fn perform_system_action(&self, action: SystemAction) -> Result<(), PlatformError> {
            assert!(self.performed.replace(Some(action)).is_none());
            Ok(())
        }
    }

    #[test]
    fn power_actions_require_support_confirmation_and_a_current_window_list() {
        for operation in [SystemAction::ShutDown, SystemAction::Restart] {
            let windows = State::new(DesktopWindows::default());
            let probe = Platform::default();
            let platform: Rc<RefCell<dyn DesktopPlatform>> = Rc::new(RefCell::new(probe.clone()));
            let request = || {
                super::super::menu::request_action(
                    &platform,
                    &windows,
                    operation,
                    Language::English,
                )
            };
            request();
            assert!(windows.with(|d| d.session_prompt.is_none()));
            probe.supported.set(true);
            request();
            assert!(windows.with(|d| d.session_prompt.is_some()));
            assert_eq!(probe.performed.get(), None);
            let confirm = || {
                windows.update(|d| {
                    d.session_prompt.as_mut().unwrap().pending = Some(d.session_decision());
                })
            };
            confirm();
            dispatch(&windows, &platform, false);
            dispatch(&windows, &platform, true);
            assert_eq!(probe.performed.get(), None);
            confirm();
            probe.supported.set(false);
            dispatch(&windows, &platform, true);
            assert_eq!(probe.performed.get(), None);
            assert!(windows.with(|d| d.session_prompt.as_ref().unwrap().failed));
            probe.supported.set(true);
            confirm();
            dispatch(&windows, &platform, true);
            assert_eq!(probe.performed.get(), Some(operation));
            assert!(windows.with(|d| d.session_prompt.is_none()));
        }
    }
}
