use std::io;

/// Only a different wallpaper selection invalidates a pending frame.
#[derive(Clone, Default)]
pub(super) struct WallpaperRequest {
    path: Option<String>,
    generation: u64,
}

impl WallpaperRequest {
    pub(super) fn select(
        &mut self,
        path: Option<String>,
        default_path: &str,
    ) -> io::Result<()> {
        // Settings saves the default path even when a different preference changed.
        let path = path.filter(|path| path != default_path);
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

    const DEFAULT: &str = "/system/libraries/wallpapers/default.png";

    #[test]
    fn unrelated_appearance_events_keep_the_in_flight_frame_current() {
        let mut request = WallpaperRequest::default();
        request.select(None, DEFAULT).unwrap();
        let in_flight = request.clone();
        for _ in 0..5 {
            request.select(None, DEFAULT).unwrap();
        }
        assert_eq!(in_flight.generation(), request.generation());
        assert_eq!(request.path(), None);
    }

    #[test]
    fn persisting_the_default_wallpaper_keeps_the_same_frame_generation() {
        let mut request = WallpaperRequest::default();
        request.select(None, DEFAULT).unwrap();
        let initial = request.generation();
        request.select(Some(DEFAULT.into()), DEFAULT).unwrap();
        assert_eq!(request.generation(), initial);
        assert_eq!(request.path(), None);

        request.select(Some("custom.png".into()), DEFAULT).unwrap();
        assert_eq!(request.path(), Some("custom.png"));
        let custom = request.generation();
        request.select(Some(DEFAULT.into()), DEFAULT).unwrap();
        assert_ne!(request.generation(), custom);
        assert_eq!(request.path(), None);
        let restored = request.generation();
        request.select(None, DEFAULT).unwrap();
        assert_eq!(request.generation(), restored);
    }

    #[test]
    fn each_distinct_wallpaper_change_supersedes_the_previous_frame() {
        let mut request = WallpaperRequest::default();
        request.select(Some("wallpaper.png".into()), DEFAULT).unwrap();
        let first = request.clone();
        request.select(Some("other.png".into()), DEFAULT).unwrap();
        assert_ne!(first.generation(), request.generation());
        assert_eq!(request.path(), Some("other.png"));

        request.select(Some("wallpaper.png".into()), DEFAULT).unwrap();
        assert_ne!(first.generation(), request.generation());
        assert_eq!(request.path(), Some("wallpaper.png"));
    }
}
