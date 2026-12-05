use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};
use appcore::localization::Language;
use viewkit::{dispatch::UiSubscription, prelude::State};

use super::{AppInfo, read_apps};

pub(super) struct ApplicationCatalog {
    requests: mpsc::SyncSender<()>,
    busy: Arc<AtomicBool>,
    _subscription: UiSubscription,
}

impl ApplicationCatalog {
    pub(super) fn start(apps: State<Vec<AppInfo>>, language: State<Option<Language>>) -> io::Result<Self> {
        let (requests, pending) = mpsc::sync_channel(1);
        let (updates, results) = mpsc::sync_channel(1);
        let busy = Arc::new(AtomicBool::new(false));
        let active = busy.clone();
        let subscription = UiSubscription::new(move || {
            if let Ok((discovered, current_language)) = results.try_recv() {
                apps.set_if_changed(discovered);
                language.set_if_changed(Some(current_language));
                active.store(false, Ordering::Release);
            }
        })
        .map_err(io::Error::other)?;
        let notify = subscription.notifier();
        std::thread::Builder::new()
            .name("binder-applications".into())
            .spawn(move || {
                while pending.recv().is_ok() {
                    let current_language = Language::current();
                    if updates.send((read_apps(), current_language)).is_err() || !notify.notify() {
                        break;
                    }
                }
            })?;
        let catalog = Self {
            requests,
            busy,
            _subscription: subscription,
        };
        catalog.scan();
        Ok(catalog)
    }

    pub(super) fn scan(&self) {
        if !self.busy.swap(true, Ordering::AcqRel) && self.requests.try_send(()).is_err() {
            self.busy.store(false, Ordering::Release);
        }
    }
}
