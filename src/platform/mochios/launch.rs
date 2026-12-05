use std::thread::{Builder, JoinHandle};

use super::{AppInfo, PlatformError, ProcessId};

const MAX_PENDING_LAUNCHES: usize = 4;

struct PendingLaunch {
    app: AppInfo,
    worker: JoinHandle<Result<ProcessId, PlatformError>>,
}

#[derive(Default)]
pub(super) struct ApplicationLaunches {
    pending: Vec<PendingLaunch>,
}

impl ApplicationLaunches {
    pub(super) fn start(
        &mut self,
        app: &AppInfo,
        spawn: impl FnOnce(&AppInfo) -> Result<ProcessId, PlatformError> + Send + 'static,
    ) -> Result<(), PlatformError> {
        if self.pending.iter().any(|launch| launch.app.bundle_id == app.bundle_id) {
            return Ok(());
        }
        if self.pending.len() >= MAX_PENDING_LAUNCHES {
            return Err(PlatformError::AppLaunchBusy);
        }

        // Capability checks and executable loading can outlive a UI frame.
        // Keep the launch request off the paint and input handlers.
        let request = app.clone();
        let worker = Builder::new()
            .name("binder-launch".into())
            .spawn(move || spawn(&request))
            .map_err(|_| PlatformError::ProcessLaunchFailed)?;
        self.pending.push(PendingLaunch { app: app.clone(), worker });
        Ok(())
    }

    pub(super) fn take_finished(&mut self) -> Vec<(AppInfo, Result<ProcessId, PlatformError>)> {
        self.pending
            .extract_if(.., |launch| launch.worker.is_finished())
            .map(|launch| {
                let result = launch.worker.join().unwrap_or(Err(PlatformError::ProcessLaunchFailed));
                (launch.app, result)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use super::*;

    fn app(bundle_id: &str) -> AppInfo {
        AppInfo {
            root: Default::default(),
            name: bundle_id.into(),
            bundle_id: bundle_id.into(),
            version: String::new(),
            developer: String::new(),
            entry: String::new(),
            description: String::new(),
            icon: None,
            resources: Vec::new(),
        }
    }

    fn wait_for_one(launches: &mut ApplicationLaunches) -> (AppInfo, Result<ProcessId, PlatformError>) {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let mut finished = launches.take_finished();
            if let Some(result) = finished.pop() {
                assert!(finished.is_empty());
                return result;
            }
            assert!(Instant::now() < deadline, "launch worker did not finish");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn another_application_finishes_while_a_launch_is_waiting() {
        let (release, waiting) = mpsc::channel();
        let mut launches = ApplicationLaunches::default();
        launches.start(&app("slow"), move |_| {
            waiting.recv().unwrap();
            Ok(ProcessId(14))
        }).unwrap();
        assert!(launches.take_finished().is_empty());
        launches.start(&app("slow"), |_| panic!("duplicate launch ran")).unwrap();
        launches.start(&app("fast"), |_| Ok(ProcessId(15))).unwrap();

        let (fast, result) = wait_for_one(&mut launches);
        assert_eq!((fast.bundle_id.as_str(), result), ("fast", Ok(ProcessId(15))));
        assert!(launches.take_finished().is_empty());
        release.send(()).unwrap();
        let (slow, result) = wait_for_one(&mut launches);
        assert_eq!((slow.bundle_id.as_str(), result), ("slow", Ok(ProcessId(14))));
        assert!(launches.take_finished().is_empty());
    }

    #[test]
    fn capacity_is_bounded_and_a_rejection_can_be_retried() {
        let mut launches = ApplicationLaunches::default();
        let mut releases = Vec::new();
        for index in 0..MAX_PENDING_LAUNCHES {
            let (release, waiting) = mpsc::channel();
            releases.push(release);
            launches.start(&app(&format!("app-{index}")), move |_| {
                let _ = waiting.recv();
                Err(PlatformError::ProcessLaunchRejected { errno: 2 })
            }).unwrap();
        }
        assert_eq!(launches.start(&app("other"), |_| panic!("limit ignored")), Err(PlatformError::AppLaunchBusy));
        releases[0].send(()).unwrap();
        let (rejected, result) = wait_for_one(&mut launches);
        assert_eq!(result, Err(PlatformError::ProcessLaunchRejected { errno: 2 }));
        launches.start(&rejected, |_| Ok(ProcessId(14))).unwrap();
        let (completed, result) = wait_for_one(&mut launches);
        assert_eq!(completed, rejected);
        assert_eq!(result, Ok(ProcessId(14)));
        assert!(launches.take_finished().is_empty());
    }
}
