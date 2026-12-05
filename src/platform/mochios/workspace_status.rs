//! Bounded workspace status polling. The UI never waits on a workspace IPC read.
use std::{
    io,
    sync::mpsc::{self, Receiver, SyncSender, TryRecvError},
    thread,
    time::{Duration, Instant},
};

use crate::platform::{ControlCenterCard, NotificationSettings, UserNotification};

#[derive(Default)]
pub(super) struct Snapshot {
    pub cards: Option<Vec<ControlCenterCard>>,
    pub notifications: Option<Vec<UserNotification>>,
    pub notification_settings: Option<NotificationSettings>,
}

pub(super) struct Reader {
    requests: SyncSender<u64>,
    updates: Receiver<(u64, Snapshot)>,
    generation: u64,
    pending: bool,
    next_read: Option<Instant>,
}

impl Reader {
    pub(super) fn start(mut read: impl FnMut() -> Snapshot + Send + 'static) -> io::Result<Self> {
        let (requests, work) = mpsc::sync_channel(1);
        let (results, updates) = mpsc::sync_channel(1);
        thread::Builder::new().name("binder-workspace-status".into()).spawn(move || {
            while let Ok(generation) = work.recv() {
                if results.send((generation, read())).is_err() {
                    break;
                }
            }
        })?;
        Ok(Self { requests, updates, generation: 0, pending: false, next_read: None })
    }

    pub(super) fn poll(&mut self, now: Instant) -> Option<Snapshot> {
        let snapshot = match self.updates.try_recv() {
            Ok((generation, snapshot)) => {
                self.pending = false;
                (generation == self.generation).then_some(snapshot)
            }
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => return None,
        };
        if !self.pending
            && self.next_read.is_none_or(|next| now >= next)
            && self.requests.try_send(self.generation).is_ok()
        {
            self.pending = true;
            self.next_read = Some(now + Duration::from_secs(1));
        }
        snapshot
    }

    // The reply to an earlier read must not overwrite a local mutation.
    pub(super) fn invalidate(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.next_read = None;
    }
}

#[cfg(target_os = "mochios")]
pub(super) fn read() -> Snapshot {
    use crate::platform::ControlCenterCardRow;
    use mochi_user_platform::workspace;

    Snapshot {
        cards: workspace::control_center_cards().ok().map(|cards| cards.into_iter()
            .map(|card| ControlCenterCard {
                bundle_id: card.bundle_id,
                item_id: card.item_id,
                title: card.title,
                rows: card.rows.into_iter().map(|row| ControlCenterCardRow {
                    label: row.label, value: row.value,
                }).collect(),
            }).collect()),
        notifications: workspace::notifications().ok().map(|notifications| notifications.into_iter()
            .map(|notification| UserNotification {
                id: notification.id,
                created_at: notification.created_at,
                read: notification.read,
                bundle_id: notification.bundle_id,
                title: notification.title,
                body: notification.body,
            }).collect()),
        notification_settings: workspace::notification_settings().ok().map(|settings| NotificationSettings {
            focus_enabled: settings.focus_enabled,
            disabled_bundle_ids: settings.disabled_bundle_ids,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stalled_workspace_keeps_one_read_in_flight_and_stale_results_are_discarded() {
        let (began, observed) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        let mut reader = Reader::start(move || {
            began.send(()).unwrap();
            let focus_enabled = resume.recv().unwrap();
            Snapshot {
                notification_settings: Some(NotificationSettings {
                    focus_enabled, ..NotificationSettings::default()
                }),
                ..Snapshot::default()
            }
        }).unwrap();
        let now = Instant::now();
        assert!(reader.poll(now).is_none());
        observed.recv_timeout(Duration::from_secs(2)).unwrap();
        for seconds in 1..12 {
            assert!(reader.poll(now + Duration::from_secs(seconds)).is_none());
        }
        assert!(observed.try_recv().is_err());

        reader.invalidate();
        release.send(false).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            assert!(reader.poll(now + Duration::from_secs(12)).is_none());
            if observed.try_recv().is_ok() {
                break;
            }
            assert!(Instant::now() < deadline, "fresh read was never requested");
            thread::yield_now();
        }
        release.send(true).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if let Some(snapshot) = reader.poll(now + Duration::from_secs(12)) {
                assert!(snapshot.notification_settings.unwrap().focus_enabled);
                break;
            }
            assert!(Instant::now() < deadline, "fresh read was never published");
            thread::yield_now();
        }
    }
}
