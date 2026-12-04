//! Read/decode off the UI thread; compositor objects remain on their UI owner.
use std::{
    cell::RefCell,
    io,
    rc::Rc,
    sync::{
        Arc, Mutex,
        mpsc::{self, SyncSender, TrySendError},
    },
};

use viewkit::{
    dispatch::UiSubscription,
    platform::mochios::{DesktopBackground, DesktopBackgroundFrame, MochiOsBackendError},
    prelude::Size,
};

#[derive(Clone, Copy)]
struct Request {
    version: u64,
    size: Size,
}

pub(super) struct Background {
    requests: SyncSender<()>,
    latest: Arc<Mutex<Request>>,
    _subscription: UiSubscription,
    _surface: Rc<RefCell<Option<DesktopBackground>>>,
}

impl Background {
    /// Decode during shell initialization; compositor work stays on the UI thread.
    pub(super) fn start() -> io::Result<Self> {
        let (request, requests) = mpsc::sync_channel(1);
        let (result, results) =
            mpsc::sync_channel::<(u64, Option<Result<DesktopBackgroundFrame, MochiOsBackendError>>)>(1);
        let latest = Arc::new(Mutex::new(Request {
            version: 0,
            size: Size::new(0.0, 0.0),
        }));
        let surface = Rc::new(RefCell::new(None));
        let current = Arc::clone(&latest);
        let display = Rc::clone(&surface);
        let subscription = UiSubscription::new(move || {
            while let Ok((version, frame)) = results.try_recv() {
                if !current.lock().is_ok_and(|request| request.version == version) {
                    continue;
                }
                let Some(frame) = frame else {
                    mochi_user_platform::logln!("Binder.app: desktop wallpaper unavailable");
                    continue;
                };
                let present_start = std::time::Instant::now();
                match frame.and_then(DesktopBackground::present) {
                    Ok(background) => {
                        *display.borrow_mut() = Some(background);
                        let _ = mochi_user_platform::logger::write_status_fmt(format_args!(
                            "Binder.app: desktop background presented elapsed_ms={} boot_ms={:?}\n",
                            present_start.elapsed().as_millis(),
                            mochi_user_platform::time::monotonic_milliseconds()
                        ));
                    }
                    Err(error) => mochi_user_platform::logln!(
                        "Binder.app: desktop background failed: {error:?}"
                    ),
                }
            }
        })
        .map_err(io::Error::other)?;
        let notify = subscription.notifier();
        let current = Arc::clone(&latest);
        std::thread::Builder::new()
            .name("binder-wallpaper".into())
            .spawn(move || {
                while requests.recv().is_ok() {
                    // One active load and one queued reload, even during rapid
                    // appearance changes. Never publish an obsolete result.
                    let _ = requests.try_recv();
                    let Ok(request) = current.lock().map(|request| *request) else {
                        break;
                    };
                    let prepare_start = std::time::Instant::now();
                    let frame = crate::ui::wallpaper::Wallpaper::load_default_image()
                        .map(|image| DesktopBackground::prepare(image, request.size));
                    let _ = mochi_user_platform::logger::write_status_fmt(format_args!(
                        "Binder.app: wallpaper prepared elapsed_ms={} boot_ms={:?}\n",
                        prepare_start.elapsed().as_millis(),
                        mochi_user_platform::time::monotonic_milliseconds()
                    ));
                    if result.send((request.version, frame)).is_err() || !notify.notify() {
                        break;
                    }
                }
            })?;
        let background = Self {
            requests: request,
            latest,
            _subscription: subscription,
            _surface: surface,
        };
        background.reload()?;
        Ok(background)
    }

    pub(super) fn reload(&self) -> io::Result<()> {
        let size = DesktopBackground::display_size().map_err(io::Error::other)?;
        {
            let mut latest = self
                .latest
                .lock()
                .map_err(|_| io::Error::other("wallpaper request unavailable"))?;
            latest.version = latest
                .version
                .checked_add(1)
                .ok_or_else(|| io::Error::other("wallpaper generation exhausted"))?;
            latest.size = size;
        }
        match self.requests.try_send(()) {
            Ok(()) | Err(TrySendError::Full(())) => Ok(()),
            Err(TrySendError::Disconnected(())) => {
                Err(io::Error::other("wallpaper worker stopped"))
            }
        }
    }
}
