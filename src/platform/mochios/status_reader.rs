//! One in-flight status read per service, with nonblocking UI updates.
use std::io;
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

pub(super) struct Reader<T> {
    requests: SyncSender<u64>,
    updates: Receiver<(u64, T)>,
    generation: u64,
    pending: bool,
    next_read: Option<Instant>,
}

impl<T: Send + 'static> Reader<T> {
    pub(super) fn start(
        name: &str,
        mut read: impl FnMut() -> T + Send + 'static,
    ) -> io::Result<Self> {
        let (requests, work) = mpsc::sync_channel(1);
        let (results, updates) = mpsc::sync_channel(1);
        thread::Builder::new().name(name.into()).spawn(move || {
            while let Ok(generation) = work.recv() {
                if results.send((generation, read())).is_err() {
                    break;
                }
            }
        })?;
        Ok(Self {
            requests,
            updates,
            generation: 0,
            pending: false,
            next_read: None,
        })
    }

    pub(super) fn poll(&mut self, now: Instant) -> Option<T> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::NetworkState;

    #[test]
    fn stalled_network_status_does_not_block_workspace_updates() {
        let (started, observed) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        let mut network = Reader::start("binder-network-test", move || {
            started.send(()).unwrap();
            resume.recv().unwrap()
        })
        .unwrap();

        let now = Instant::now();
        assert!(network.poll(now).is_none());
        observed.recv_timeout(Duration::from_secs(2)).unwrap();

        let mut workspace = Reader::start("binder-workspace-test", || 7).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            assert!(network.poll(now + Duration::from_secs(5)).is_none());
            if workspace.poll(now) == Some(7) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "workspace status waited for network status"
            );
            thread::yield_now();
        }

        assert!(observed.try_recv().is_err());
        release.send(NetworkState::Unavailable).unwrap();
    }
}
