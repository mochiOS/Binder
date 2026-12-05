use std::io;

/// Only a different wallpaper selection invalidates a pending frame.
#[derive(Clone, Default)]
pub(super) struct WallpaperRequest {
    path: Option<String>,
    generation: u64,
}

impl WallpaperRequest {
    pub(super) fn select(&mut self, path: Option<String>) -> io::Result<()> {
        if self.generation != 0 && self.path == path {
            return Ok(());
        }
        self.generation = self.generation.checked_add(1)
            .ok_or_else(|| io::Error::other("wallpaper generation exhausted"))?;
        self.path = path;
        Ok(())
    }

    pub(super) fn path(&self) -> Option<&str> {
        self.path.as_deref()
    }

    pub(super) fn generation(&self) -> u64 {
        self.generation
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unrelated_appearance_events_keep_the_in_flight_frame_current() {
        let mut request = WallpaperRequest::default();
        request.select(None).unwrap();
        let in_flight = request.clone();
        for _ in 0..5 {
            request.select(None).unwrap();
        }
        assert_eq!(in_flight.generation(), request.generation());
        assert_eq!(request.path(), None);
    }

    #[test]
    fn each_distinct_wallpaper_change_supersedes_the_previous_frame() {
        let mut request = WallpaperRequest::default();
        request.select(Some("wallpaper.png".into())).unwrap();
        let first = request.clone();
        request.select(Some("other.png".into())).unwrap();
        assert_ne!(first.generation(), request.generation());
        assert_eq!(request.path(), Some("other.png"));

        request.select(Some("wallpaper.png".into())).unwrap();
        assert_ne!(first.generation(), request.generation());
        assert_eq!(request.path(), Some("wallpaper.png"));
    }
}
