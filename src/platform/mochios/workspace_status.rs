//! Bounded workspace status polling. The UI never waits on a workspace IPC read.
use crate::platform::{ControlCenterCard, NotificationSettings, UserNotification};

#[derive(Default)]
pub(super) struct Snapshot {
    pub cards: Option<Vec<ControlCenterCard>>,
    pub notifications: Option<Vec<UserNotification>>,
    pub notification_settings: Option<NotificationSettings>,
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
    use crate::platform::mochios::status_reader::Reader;
    use std::{sync::mpsc, thread, time::{Duration, Instant}};

    #[test]
    fn a_stalled_workspace_keeps_one_read_in_flight_and_stale_results_are_discarded() {
        let (began, observed) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        let mut reader = Reader::start("binder-workspace-test", move || {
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
