use std::cell::RefCell;
use std::rc::Rc;

use appcore::localization::Language;

use crate::apps;
use crate::platform::{DesktopPlatform, SystemAction};
use viewkit::prelude::*;

use crate::window::DesktopWindows;

pub(crate) fn view(
    platform: Rc<RefCell<dyn DesktopPlatform>>,

    menu_open: State<bool>,
    windows: State<DesktopWindows>,
    session_user: String,
    language: Language,
) -> Menu {
    let about_platform = Rc::clone(&platform);

    let windows_for_about = windows.clone();

    let about_menu_open = menu_open.clone();

    let settings_platform = Rc::clone(&platform);

    let settings_menu_open = menu_open.clone();

    Menu::new()
        .compact()
        .item(system_action_item(
            language,
            SystemAction::ShutDown,
            Rc::clone(&platform),
            menu_open.clone(),
        ))
        .item(system_action_item(
            language,
            SystemAction::Sleep,
            Rc::clone(&platform),
            menu_open.clone(),
        ))
        .item(system_action_item(
            language,
            SystemAction::Restart,
            Rc::clone(&platform),
            menu_open.clone(),
        ))
        .group()
        .item(MenuItem::new(language.text("Settings", "設定")).on_select(move || {
            settings_menu_open.set(false);
            if let Err(error) = settings_platform.borrow().open_system_settings() {
                eprintln!("failed to open system settings: {error:?}");
            }
        }))
        .item(MenuItem::new(language.text("About", "このシステムについて")).on_select(move || {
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
                eprintln!("failed to launch About: {error:?}",);
            }
        }))
        .group()
        .item(MenuItem::new(session_user).enabled(false))
        .item(system_action_item(
            language,
            SystemAction::LogOut,
            platform,
            menu_open,
        ))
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
) -> MenuItem {
    MenuItem::new(system_action_label(action, language)).on_select(move || {
        menu_open.set(false);

        if let Err(error) = platform.borrow().perform_system_action(action) {
            eprintln!("failed to perform {action:?}: {error:?}",);
        }
    })
}
