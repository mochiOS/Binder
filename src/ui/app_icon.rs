//! Application icon presentation owned by the desktop, using ViewKit's
//! continuous-corner image clipping rather than a separate mask implementation.

use crate::platform::AppIcon;
use viewkit::theme::desktop_metrics::app_icon::RADIUS_RATIO;
use std::sync::{OnceLock, mpsc};
use viewkit::dispatch::UiSubscription;
use std::{
    cell::RefCell,
    rc::Rc,
};

const FALLBACK_APP_ICON_SVG: &[u8] = include_bytes!("../../resources/appicon.svg");

use viewkit::{draw_command::ImageSampling, prelude::*, view::PaintContext};

#[derive(Clone)]
enum CachedIcon {
    Raster(ImageData),
    Missing,
}

/// UI-thread-owned, bounded rasters retained across desktop view reconstruction.
#[derive(Clone, Default)]
pub(crate) struct AppIcons {
    entries: Rc<RefCell<Vec<(IconKey, CachedIcon)>>>,
    pending: Rc<RefCell<Option<UiSubscription>>>,
}

type IconKey = (AppIcon, u32);

pub(super) struct IconBatch<'a> {
    owner: &'a AppIcons,
    missing: Vec<IconKey>,
}

fn raster_size(bounds: Rect, scale: f64) -> u32 {
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let size = (bounds.size.width.max(bounds.size.height) as f64 * scale)
        .ceil()
        .clamp(16.0, 1024.0) as u32;
    // Stable 16px buckets avoid reallocating an SVG on every magnification frame.
    size.div_ceil(16) * 16
}

impl AppIcons {
    pub fn paint(
        &self,
        app: &crate::platform::AppInfo,
        bounds: Rect,
        context: &mut PaintContext<'_>,
    ) {
        let Some(path) = &app.icon else {
            return paint_fallback_icon(bounds, context);
        };
        if let Some(data) = self.load(path, bounds, context.scale_factor()) {
            paint(data, bounds, context);
        } else {
            paint_fallback_icon(bounds, context);
        }
    }

    /// Loads a bounded, physical-size raster shared by desktop presentations.
    pub(super) fn load(&self, path: &AppIcon, bounds: Rect, scale: f64) -> Option<ImageData> {
        self.load_at_size(path, raster_size(bounds, scale))
    }

    /// Preserve a caller's existing raster resolution while sharing its lifetime.
    pub(super) fn load_at_size(&self, path: &AppIcon, size: u32) -> Option<ImageData> {
        if !(1..=1024).contains(&size) {
            return None;
        }
        let key = (path.clone(), size);
        if let Some(hit) = self.lookup(&key) {
            return hit;
        }
        let data = decode_icon(path, size);
        Self::insert(&mut self.entries.borrow_mut(), key, data.clone());
        data
    }

    pub(super) fn batch(&self) -> IconBatch<'_> {
        IconBatch { owner: self, missing: Vec::new() }
    }

    fn lookup(&self, key: &IconKey) -> Option<Option<ImageData>> {
        let mut cache = self.entries.borrow_mut();
        let index = cache.iter().position(|(k, _)| k == key)?;
        let entry = cache.remove(index);
        let result = match &entry.1 {
            CachedIcon::Raster(data) => Some(data.clone()),
            CachedIcon::Missing => None,
        };
        cache.push(entry);
        Some(result)
    }

    fn insert(cache: &mut Vec<(IconKey, CachedIcon)>, key: IconKey, data: Option<ImageData>) {
        if cache.iter().any(|(k, _)| k == &key) {
            return;
        }
        let cached = data
            .map(CachedIcon::Raster)
            .unwrap_or(CachedIcon::Missing);
        let bytes = |icon: &CachedIcon| match icon {
            CachedIcon::Raster(image) => image.premultiplied_rgba8().len(),
            CachedIcon::Missing => 0,
        };
        let cost = bytes(&cached);
        let mut used: usize = cache.iter().map(|(_, icon)| bytes(icon)).sum();
        while !cache.is_empty() && (cache.len() >= 64 || used + cost > 16 * 1024 * 1024) {
            used = used.saturating_sub(bytes(&cache.remove(0).1));
        }
        cache.push((key, cached));
    }
}

fn decode_icon(source: &AppIcon, size: u32) -> Option<ImageData> {
    let path = &source.path;
    let image = if path.extension().is_some_and(|e| e == "svg") {
        SvgData::from_path(path).ok()
            .and_then(|svg| ImageData::from_svg(&svg, size, size).ok())
    } else {
        ImageData::thumbnail_from_path(path, size, size).ok()
    }?;
    source.still_current().then_some(image)
}

fn decode_batch(jobs: Vec<IconKey>) -> Vec<(IconKey, Option<ImageData>)> {
    // Limit the completed rasters waiting for the UI, independently of the LRU.
    let mut remaining_bytes = 4 * 1024 * 1024;
    let mut images = Vec::new();
    for key in jobs.into_iter().take(32) {
        let (path, size) = &key;
        let cost = size * size * 4;
        if cost > remaining_bytes {
            break;
        }
        remaining_bytes -= cost;
        let image = decode_icon(path, *size);
        // A replacement will get its own catalogue key. A negative entry
        // prevents retries for the obsolete key while awaiting that update.
        images.push((key, image));
    }
    images
}

impl IconBatch<'_> {
    pub(super) fn paint(
        &mut self,
        source: Option<&AppIcon>,
        bounds: Rect,
        context: &mut PaintContext<'_>,
    ) {
        if let Some(image) = source.and_then(|icon| self.load(icon, bounds, context.scale_factor())) {
            paint(image, bounds, context);
        } else {
            paint_fallback_icon(bounds, context);
        }
    }

    pub(super) fn load(&mut self, path: &AppIcon, bounds: Rect, scale: f64) -> Option<ImageData> {
        self.load_at_size(path, raster_size(bounds, scale))
    }

    pub(super) fn load_at_size(&mut self, path: &AppIcon, size: u32) -> Option<ImageData> {
        if !(1..=1024).contains(&size) {
            return None;
        }
        let key = (path.clone(), size);
        if let Some(hit) = self.owner.lookup(&key) {
            return hit;
        }
        if self.owner.pending.borrow().is_none() && !self.missing.contains(&key) {
            self.missing.push(key);
        }
        // While a new physical size is pending, keep the same artwork
        // through magnification. Never substitute a different file generation.
        self.owner.entries.borrow().iter().filter_map(|((source, side), cached)| {
            match cached {
                CachedIcon::Raster(image) if source == path => Some((side.abs_diff(size), image)),
                _ => None,
            }
        }).min_by_key(|(distance, _)| *distance).map(|(_, image)| image.clone())
    }

    // One worker and one redraw for a group of visible icons. During a scan
    // later frames queue nothing: the completion redraw samples the current list.
    pub(super) fn submit(self) {
        if self.missing.is_empty() || self.owner.pending.borrow().is_some() {
            return;
        }
        let entries = Rc::downgrade(&self.owner.entries);
        let pending = Rc::downgrade(&self.owner.pending);
        let (send, recv) = mpsc::sync_channel::<Vec<(IconKey, Option<ImageData>)>>(1);
        let Ok(subscription) = UiSubscription::new(move || {
            if let Some(slot) = pending.upgrade() {
                slot.borrow_mut().take();
            }
            if let (Some(cache), Ok(images)) = (entries.upgrade(), recv.try_recv()) {
                let mut cache = cache.borrow_mut();
                for (key, data) in images {
                    AppIcons::insert(&mut cache, key, data);
                }
            }
        }) else { return };
        let notify = subscription.notifier();
        let jobs = self.missing;
        let worker = std::thread::Builder::new().name("binder-icons".into()).spawn(move || {
            let images = decode_batch(jobs);
            if send.send(images).is_ok() {
                notify.notify();
            }
        });
        if worker.is_ok() {
            *self.owner.pending.borrow_mut() = Some(subscription);
        }
    }
}

pub(super) fn fallback_app_icon() -> Option<&'static SvgData> {
    static ICON: OnceLock<Option<SvgData>> = OnceLock::new();
    ICON.get_or_init(|| SvgData::decode(FALLBACK_APP_ICON_SVG).ok())
        .as_ref()
}

pub(super) fn paint_fallback_icon(bounds: Rect, context: &mut PaintContext<'_>) {
    if let Some(icon) = fallback_app_icon() {
        Svg::new(icon.clone())
            .radius(radius(bounds))
            .paint(bounds, context);
        return;
    }

    Rectangle::new()
        .color(RectangleColor::Custom(context.theme.colors.surface_muted))
        .radius(radius(bounds))
        .border(BorderStyle::Standard { width: 1.0 })
        .paint(bounds, context);
}


/// アイコンの表示サイズに比例する連続角丸の半径を返す。
pub(super) fn radius(bounds: Rect) -> CornerRadius {
    CornerRadius::Custom(corner_radius(bounds))
}

pub(super) fn corner_radius(bounds: Rect) -> f32 {
    bounds.size.width.min(bounds.size.height).max(0.0) * RADIUS_RATIO
}

/// 同じマスクと補間規則でアプリアイコンを描画する。
pub(super) fn paint(image: ImageData, bounds: Rect, context: &mut PaintContext<'_>) {
    Image::new(image)
        .content_mode(ImageContentMode::Fit)
        .sampling(ImageSampling::Bicubic)
        .radius(radius(bounds))
        .paint(bounds, context);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{path::PathBuf, time::SystemTime};
    struct Directory(PathBuf);
    impl Directory {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "binder-icons-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(SystemTime::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }
        fn svg(&self, name: &str, color: &str) -> PathBuf {
            let path = self.0.join(name);
            std::fs::write(&path,format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><rect width="8" height="8" fill="{color}"/></svg>"#)).unwrap();
            path
        }
    }
    impl Drop for Directory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    #[test]
    fn rebuilt_views_reuse_rasters_and_replaced_files_invalidate_them() {
        let directory = Directory::new();
        let path = directory.svg("icon.svg", "red");
        let owner = AppIcons::default();
        let original = AppIcon::discover(path.clone());
        let before = owner.clone().load_at_size(&original, 72).unwrap();
        let rebuilt = owner.clone();
        assert_eq!(rebuilt.load_at_size(&AppIcon::discover(path.clone()), 72).unwrap(), before);
        let replacement = directory.svg("replacement.svg", "tan");
        assert_eq!(
            std::fs::metadata(&path).unwrap().len(),
            std::fs::metadata(&replacement).unwrap().len()
        );
        std::fs::rename(replacement, &path).unwrap();
        // A paint between scans must use the same catalogue snapshot even
        // if the underlying file has already changed.
        assert_eq!(rebuilt.load_at_size(&original, 72).unwrap(), before);
        let replacement = AppIcon::discover(path.clone());
        assert_ne!(original, replacement);
        let after = rebuilt.load_at_size(&replacement, 72).unwrap();
        assert_ne!(after, before);
        assert_ne!(after.premultiplied_rgba8(), before.premultiplied_rgba8());
        assert_eq!(owner.load_at_size(&AppIcon::discover(path.clone()), 72).unwrap(), after);
        std::fs::remove_file(&path).unwrap();
        assert!(owner.load_at_size(&AppIcon::discover(path.clone()), 72).is_none());
    }
    #[test]
    fn visible_icons_are_deduplicated_and_replacements_do_not_use_old_keys() {
        let directory = Directory::new();
        let path = directory.svg("icon.svg", "red");
        let owner = AppIcons::default();
        let mut batch = owner.batch();
        for _ in 0..2 {
            assert!(batch.load_at_size(&AppIcon::discover(path.clone()), 72).is_none());
        }
        assert_eq!(batch.missing.len(), 1);
        assert!(owner.entries.borrow().is_empty());
        let replacement = directory.svg("replacement.svg", "tan");
        std::fs::rename(replacement, &path).unwrap();
        assert!(decode_batch(batch.missing).pop().unwrap().1.is_none());
        let mut next = owner.batch();
        assert!(next.load_at_size(&AppIcon::discover(path.clone()), 72).is_none());
        let mut images = decode_batch(next.missing);
        let (key, image) = images.pop().unwrap();
        let expected = image.clone().unwrap();
        AppIcons::insert(&mut owner.entries.borrow_mut(), key, image);
        let mut cached = owner.batch();
        assert_eq!(cached.load_at_size(&AppIcon::discover(path.clone()), 72).unwrap(), expected);
        assert!(cached.missing.is_empty());
    }

    #[test]
    fn desktop_layers_share_deferred_rasters_across_paints() {
        use viewkit::{draw_command::DisplayList, typography::TextMeasurer};
        let directory = Directory::new();
        let source = AppIcon::discover(directory.svg("icon.svg", "red"));
        let dock = AppIcons::default();
        let switcher = dock.clone();
        let bounds = Rect::new(0., 0., 48., 48.);
        let theme = Theme::LIGHT;
        let mut text = TextMeasurer::new();
        let mut draw = |icons: &AppIcons| {
            let mut list = DisplayList::new();
            let mut batch = icons.batch();
            batch.paint(
                Some(&source),
                bounds,
                &mut PaintContext::new(&mut list, &theme, &theme.typography, &mut text),
            );
            (list, batch.missing)
        };
        let (placeholder, jobs) = draw(&dock);
        assert_eq!(jobs.len(), 1);
        assert!(dock.entries.borrow().is_empty());
        for (key, image) in decode_batch(jobs) {
            assert!(image.is_some());
            AppIcons::insert(&mut dock.entries.borrow_mut(), key, image);
        }
        let (ready, jobs) = draw(&switcher);
        assert!(jobs.is_empty());
        assert_ne!(placeholder.commands(), ready.commands());
    }

    #[test]
    fn magnification_keeps_the_nearest_raster_until_the_new_size_is_ready() {
        let directory = Directory::new();
        let path = directory.svg("icon.svg", "red");
        let source = AppIcon::discover(path.clone());
        let cache = AppIcons::default();
        cache.load_at_size(&source, 16).unwrap();
        let normal = cache.load_at_size(&source, 48).unwrap();
        let mut batch = cache.batch();
        assert_eq!(batch.load_at_size(&source, 64), Some(normal));
        assert_eq!(batch.missing, vec![(source, 64)]);
        std::fs::rename(directory.svg("next.svg", "blue"), &path).unwrap();
        assert!(batch.load_at_size(&AppIcon::discover(path), 64).is_none());
    }

    #[test]
    fn invalid_raster_is_not_requeued_on_every_repaint() {
        let directory = Directory::new();
        let path = directory.0.join("icon.png");
        std::fs::write(&path, b"invalid").unwrap();
        let owner = AppIcons::default();
        let mut batch = owner.batch();
        assert!(batch.load_at_size(&AppIcon::discover(path.clone()), 72).is_none());
        let (key, image) = decode_batch(batch.missing).pop().unwrap();
        assert!(image.is_none());
        AppIcons::insert(&mut owner.entries.borrow_mut(), key, image);
        let mut next = owner.batch();
        assert!(next.load_at_size(&AppIcon::discover(path.clone()), 72).is_none());
        assert!(next.missing.is_empty());
    }

    #[test]
    fn shared_rasters_remain_within_the_existing_memory_budget() {
        let directory = Directory::new();
        let cache = AppIcons::default();
        for i in 0..20 {
            let path = directory.svg(&format!("{i}.svg"), "red");
            assert!(cache.load_at_size(&AppIcon::discover(path.clone()), 512).is_some());
        }
        let entries = cache.entries.borrow();
        assert!(entries.len() <= 64);
        let bytes: usize = entries
            .iter()
            .map(|(_, icon)| match icon {
                CachedIcon::Raster(image) => image.premultiplied_rgba8().len(),
                CachedIcon::Missing => 0,
            })
            .sum();
        assert!(bytes <= 16 * 1024 * 1024);
    }
    #[test]
    fn absent_missing_and_invalid_app_icons_all_use_binders_own_artwork() {
        use viewkit::{draw_command::DisplayList, typography::TextMeasurer};
        let bounds = Rect::new(0., 0., 56., 56.);
        let theme = Theme::LIGHT;
        let mut text = TextMeasurer::new();
        let mut expected = DisplayList::new();
        paint_fallback_icon(
            bounds,
            &mut PaintContext::new(&mut expected, &theme, &theme.typography, &mut text),
        );
        assert!(fallback_app_icon().is_some());
        let icons = AppIcons::default();
        for icon in [
            None,
            Some(PathBuf::from("/nonexistent/mochios-missing-icon.png")),
            Some(PathBuf::from(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/Cargo.toml"
            ))),
        ] {
            let app = crate::platform::AppInfo {
                root: PathBuf::new(),
                name: "No Artwork".into(),
                bundle_id: "org.example.no-artwork".into(),
                version: "1".into(),
                developer: String::new(),
                entry: String::new(),
                description: String::new(),
                icon: icon.map(AppIcon::discover),
                resources: Vec::new(),
            };
            let mut actual = DisplayList::new();
            icons.paint(
                &app,
                bounds,
                &mut PaintContext::new(&mut actual, &theme, &theme.typography, &mut text),
            );
            assert_eq!(actual.commands(), expected.commands());
        }
    }
    #[test]
    fn raster_buckets_follow_physical_size_without_unbounded_growth() {
        let r = Rect::new(0., 0., 44., 44.);
        assert_eq!(raster_size(r, 1.), 48);
        assert_eq!(raster_size(r, 2.), 96);
        assert_eq!(raster_size(Rect::new(0., 0., 99999., 99999.), 2.), 1024);
        assert_eq!(raster_size(r, f64::NAN), 48);
        let shape = radius(r).resolve(&Theme::LIGHT.radius, 44., 44.);
        assert!((shape - 13.2).abs() < 0.001);
    }
}
