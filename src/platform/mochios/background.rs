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
};

use super::background_request::WallpaperRequest;
use crate::ui::wallpaper::{DEFAULT_WALLPAPER_PATH, Wallpaper, configured_wallpaper_path};

pub(super) struct Background {
    requests: SyncSender<()>,
    current_request: Arc<Mutex<WallpaperRequest>>,
    _subscription: UiSubscription,
    _surface: Rc<RefCell<Option<DesktopBackground>>>,
}

impl Background {
    /// Decode during shell initialization; compositor work stays on the UI thread.
    pub(super) fn start() -> io::Result<Self> {
        let (request, requests) = mpsc::sync_channel(1);
        let (result, results) =
            mpsc::sync_channel::<(u64, Option<Result<DesktopBackgroundFrame, MochiOsBackendError>>)>(1);
        let current_request = Arc::new(Mutex::new(WallpaperRequest::default()));
        let surface = Rc::new(RefCell::new(None));
        let current = Arc::clone(&current_request);
        let display = Rc::clone(&surface);
        let subscription = UiSubscription::new(move || {
            while let Ok((version, frame)) = results.try_recv() {
                if current.lock().expect("wallpaper request lock").generation() != version {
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
        let current = Arc::clone(&current_request);
        std::thread::Builder::new()
            .name("binder-wallpaper".into())
            .spawn(move || {
                let mut prepared = None;
                while requests.recv().is_ok() {
                    // One active load and one queued reload, even during rapid
                    // appearance changes. Never publish an obsolete result.
                    let _ = requests.try_recv();
                    let request = current.lock().expect("wallpaper request lock").clone();
                    let version = request.generation();
                    let path = request.path();
                    let prepare_start = std::time::Instant::now();
                    let frame = match DesktopBackground::display_size() {
                        Ok(size) => {
                            // A custom file may be overwritten without changing its configured path.
                            // On filesystems with no modification time, keep reloading the custom file.
                            let fingerprint = match path {
                                None => Some(None),
                                Some(path) => std::fs::metadata(path).ok().and_then(|metadata| {
                                    Some(Some((metadata.len(), metadata.modified().ok()?)))
                                }),
                            };
                            let key = fingerprint.map(|fingerprint| (version, size, fingerprint));
                            if key.is_some() && key == prepared {
                                continue;
                            }
                            let frame = Wallpaper::load_selected_image(path)
                                .map(|image| DesktopBackground::prepare(image, size));
                            prepared = if frame.as_ref().is_some_and(Result::is_ok) { key } else { None };
                            frame
                        }
                        Err(error) => Some(Err(error)),
                    };
                    let _ = mochi_user_platform::logger::write_status_fmt(format_args!(
                        "Binder.app: wallpaper prepared elapsed_ms={} boot_ms={:?}\n",
                        prepare_start.elapsed().as_millis(),
                        mochi_user_platform::time::monotonic_milliseconds()
                    ));
                    if result.send((version, frame)).is_err() || !notify.notify() {
                        break;
                    }
                }
            })?;
        let background = Self {
            requests: request,
            current_request,
            _subscription: subscription,
            _surface: surface,
        };
        background.reload()?;
        Ok(background)
    }

    pub(super) fn reload(&self) -> io::Result<()> {
        let path = configured_wallpaper_path();
        self.current_request
            .lock()
            .expect("wallpaper request lock")
            .select(path, DEFAULT_WALLPAPER_PATH)?;
        match self.requests.try_send(()) {
            Ok(()) | Err(TrySendError::Full(())) => Ok(()),
            Err(TrySendError::Disconnected(())) => {
                Err(io::Error::other("wallpaper worker stopped"))
            }
        }
    }
}
