use std::cell::RefCell;
use std::rc::Rc;

use appcore::localization::Language;

use crate::apps;
use crate::platform::{DesktopPlatform, SystemAction};
use viewkit::prelude::*;

use crate::window::DesktopWindows;

#[derive(Default)]
pub(super) struct ItemInteractions {
    shut_down: ButtonInteractionState,
    sleep: ButtonInteractionState,
    restart: ButtonInteractionState,
    settings: ButtonInteractionState,
    about: ButtonInteractionState,
    log_out: ButtonInteractionState,
}

impl ItemInteractions {
    pub(super) fn reset(&self) {
        for item in [&self.shut_down, &self.sleep, &self.restart, &self.settings, &self.about, &self.log_out] {
            item.reset();
        }
    }
}

pub(super) fn view(
    platform: Rc<RefCell<dyn DesktopPlatform>>,
    open_settings: impl Fn() + 'static,
    menu_open: State<bool>,
    windows: State<DesktopWindows>,
    session_user: String,
    language: Language,
    items: &ItemInteractions,
) -> Menu {
    let about_platform = Rc::clone(&platform);

    let windows_for_about = windows.clone();

    let about_menu_open = menu_open.clone();

    let settings_menu_open = menu_open.clone();

    let action = |action, item: &ButtonInteractionState| {
        system_action_item(language, action, Rc::clone(&platform), menu_open.clone(), item.clone())
    };
    Menu::new()
        .compact()
        .item(action(SystemAction::ShutDown, &items.shut_down))
        .item(action(SystemAction::Sleep, &items.sleep))
        .item(action(SystemAction::Restart, &items.restart))
        .group()
        .item(MenuItem::with_interaction(language.text("Settings", "設定"), items.settings.clone()).on_select(move || {
            settings_menu_open.set(false);
            open_settings();
        }))
        .item(MenuItem::with_interaction(language.text("About", "このシステムについて"), items.about.clone()).on_select(move || {
            about_menu_open.set(false);

            let existing = {
                let desktop = windows_for_about.get();

                desktop.about_window()
            };

            if let Some(window_id) = existing {
                windows_for_about.update(|desktop| {
                    desktop.focus(window_id);
                });

                return;
            }

            let result = about_platform
                .borrow_mut()
                .launch_internal_window(apps::ABOUT_ENTRY);

            if let Err(error) = result {
                binder_error!("failed to launch About: {error:?}",);
            }
        }))
        .group()
        .item(MenuItem::new(session_user).enabled(false))
        .item(MenuItem::with_interaction(language.text("Log Out…", "ログアウト…"), items.log_out.clone())
            .on_select(move || {
                menu_open.set(false);
                let clients = platform.borrow().switch_windows();
                windows.update(|desktop| {
                    desktop.open_logout(system_action_label(SystemAction::LogOut, language));
                    if let Some(prompt) = &mut desktop.logout {
                        prompt.failed = clients.is_err();
                        prompt.external = clients.ok().and_then(|mut list| list.pop());
                    }
                });
            }))
}

pub(super) fn system_action_label(action: SystemAction, language: Language) -> &'static str {
    match action {
        SystemAction::ShutDown => language.text("Shut Down", "システム終了"),
        SystemAction::Sleep => language.text("Sleep", "スリープ"),
        SystemAction::Restart => language.text("Restart", "再起動"),
        SystemAction::LogOut => language.text("Log Out", "ログアウト"),
        SystemAction::LockScreen => language.text("Lock Screen", "画面をロック"),
    }
}

fn system_action_item(
    language: Language,
    action: SystemAction,

    platform: Rc<RefCell<dyn DesktopPlatform>>,

    menu_open: State<bool>,
    interaction: ButtonInteractionState,
) -> MenuItem {
    let item = MenuItem::with_interaction(system_action_label(action, language), interaction);
    if !action.available() {
        return item.enabled(false);
    }
    item.on_select(move || {
        menu_open.set(false);

        if let Err(error) = platform.borrow().perform_system_action(action) {
            binder_error!("failed to perform {action:?}: {error:?}",);
        }
    })
}
