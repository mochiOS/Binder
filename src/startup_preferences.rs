//! Apply persisted preferences after the shell is usable.
use std::cell::RefCell;
#[cfg(target_os = "mochios")]
use std::rc::Rc;

use crate::{
    control_center_preferences::ControlCenterPreferences, dock_preferences::DockPreferences,
};
use viewkit::prelude::State;

struct Preferences {
    dock: DockPreferences,
    control_center: ControlCenterPreferences,
}

impl Preferences {
    fn apply(
        self,
        dock: &State<DockPreferences>,
        control_center: &RefCell<ControlCenterPreferences>,
    ) {
        dock.set_if_changed(self.dock);
        *control_center.borrow_mut() = self.control_center;
    }
}

#[cfg(target_os = "mochios")]
pub(super) fn load(
    dock: State<DockPreferences>,
    control_center: Rc<RefCell<ControlCenterPreferences>>,
    tablet: Option<Rc<RefCell<crate::ui::tablet::TabletState>>>,
) -> std::io::Result<viewkit::dispatch::UiSubscription> {
    use std::{io, sync::mpsc};
    use viewkit::dispatch::UiSubscription;

    use crate::ui::tablet::HomeLayout;

    let load_tablet = tablet.is_some();
    let (ready, results) = mpsc::sync_channel::<(Preferences, Option<io::Result<HomeLayout>>)>(1);
    let subscription = UiSubscription::new(move || {
        if let Ok((loaded, home)) = results.try_recv() {
            if let (Some(tablet), Some(home)) = (&tablet, home) {
                tablet.borrow_mut().apply_home_layout(home);
            }
            loaded.apply(&dock, &control_center);
        }
    })
    .map_err(io::Error::other)?;
    let notify = subscription.notifier();
    std::thread::Builder::new()
        .name("binder-preferences".into())
        .spawn(move || {
            if ready
                .send((
                    Preferences {
                        dock: DockPreferences::load(),
                        control_center: ControlCenterPreferences::load(),
                    },
                    load_tablet.then(HomeLayout::load),
                ))
                .is_ok()
            {
                notify.notify();
            }
        })?;
    Ok(subscription)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preferences_are_editable_after_saved_values_replace_the_startup_defaults() {
        let dock = State::new(DockPreferences::loading());
        let control_center = RefCell::new(ControlCenterPreferences::loading());
        assert!(!dock.update(|preferences| preferences.pin("org.mochios.local-edit")));
        control_center.borrow_mut().set_always_show_status(true);
        assert!(!control_center.borrow().always_show_status());
        let mut saved_dock = DockPreferences::default();
        assert!(saved_dock.pin("org.mochios.saved"));
        let saved = Preferences {
            dock: saved_dock,
            control_center: ControlCenterPreferences::default(),
        };
        saved.apply(&dock, &control_center);
        assert!(dock.get().is_pinned("org.mochios.saved"));
        assert!(dock.update(|preferences| preferences.pin("org.mochios.local-edit")));
        control_center.borrow_mut().set_always_show_status(true);
        assert!(control_center.borrow().always_show_status());
    }
}
