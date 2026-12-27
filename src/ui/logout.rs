use crate::platform::{DesktopPlatform, SystemAction};
use crate::window::{DesktopWindows, LogoutAction, WindowId};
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
        let action = desktop.logout_action();
        let title = desktop
            .windows
            .iter()
            .find(|w| action == LogoutAction::Review(w.id))
            .map(|w| w.title.clone())
            .or_else(|| {
                desktop
                    .logout
                    .as_ref()?
                    .external
                    .as_ref()
                    .map(|w| w.title.clone())
            })
            .unwrap_or_default();
        (
            action,
            title,
            desktop.logout.as_ref().is_some_and(|p| p.failed),
        )
    });
    let (heading, message, label, button) = match action {
        LogoutAction::Review(_) | LogoutAction::Activate(..) => (
            lang.text("Close open windows first", "開いているウィンドウがあります"),
            match lang {
                Language::Japanese => format!(
                    "「{title}」などの作業を保存し、すべてのウィンドウを閉じてから、もう一度ログアウトしてください。"
                ),
                Language::English => format!(
                    "Save your work in “{title}” and any other open windows. Close them before logging out again."
                ),
            },
            lang.text("Show App", "アプリを表示"),
            &controls.review,
        ),
        LogoutAction::Confirm => (
            lang.text("Log out?", "ログアウトしますか？"),
            lang.text(
                "Running applications will quit and you’ll return to the login screen.",
                "実行中のアプリを終了し、ログイン画面に戻ります。",
            )
            .to_owned(),
            lang.text("Log Out", "ログアウト"),
            &controls.confirm,
        ),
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
                        if let Some(prompt) = d.logout.as_mut().filter(|p| p.id == id) {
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
    if !windows.with(|d| d.logout.is_some()) {
        return false;
    }
    // On pointer desktops the compositor owns application windows. In tablet
    // mode these windows are already part of DesktopWindows.
    let clients = platform.borrow().switch_windows();
    windows.update_for_repaint(|desktop| {
        let prompt = desktop.logout.as_mut().unwrap();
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
        let Some(action) = desktop.take_logout_action() else {
            return changed;
        };
        let success = match action {
            LogoutAction::Confirm => platform
                .borrow()
                .perform_system_action(SystemAction::LogOut)
                .is_ok(),
            LogoutAction::Review(_) => true,
            LogoutAction::Activate(process, token) => platform
                .borrow()
                .activate_switch_window(process, token)
                .is_ok(),
        };
        if let Some(prompt) = &mut desktop.logout {
            prompt.failed = !success;
            if success {
                let id = prompt.id;
                desktop.close(id);
                if let LogoutAction::Review(target) = action {
                    desktop.focus(target);
                }
            }
        }
        true
    })
}
