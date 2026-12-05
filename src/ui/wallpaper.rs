use viewkit::draw_command::ImageSampling;
use viewkit::prelude::*;
use viewkit::view::{Constraints, MeasureContext, PaintContext};

const SETTINGS_PATH: &str = "/var/config/appearance/settings.conf";
pub(crate) const DEFAULT_WALLPAPER_PATH: &str = "/system/libraries/wallpapers/default.png";
const WALLPAPER_PATHS: [&str; 2] = [
    DEFAULT_WALLPAPER_PATH,
    "/system/libraries/wallpapers/default.jpeg",
];

#[derive(Clone, Default)]
pub(crate) struct Wallpaper {
    image: Option<ImageData>,
}

impl Wallpaper {
    fn load_default_image() -> Option<ImageData> {
        Self::load_selected_image(configured_wallpaper_path().as_deref())
    }

    pub(crate) fn load_selected_image(configured: Option<&str>) -> Option<ImageData> {
        if let Some(path) = configured
            && let Ok(image) = ImageData::from_path(path)
        {
            return Some(image);
        }
        #[cfg(target_os = "linux")]
        if let Some(path) = std::env::var_os("MOCHIOS_PREVIEW_WALLPAPER") {
            if let Ok(image) = ImageData::from_path(path) {
                return Some(image);
            }
        }
        for path in WALLPAPER_PATHS {
            if let Ok(image) = ImageData::from_path(path) {
                return Some(image);
            }
        }
        None
    }

    pub(crate) fn load_default() -> Self {
        Self {
            image: Self::load_default_image(),
        }
    }
}

pub(crate) fn configured_wallpaper_path() -> Option<String> {
    let path = std::path::PathBuf::from(SETTINGS_PATH);
    #[cfg(target_os = "linux")]
    let path = std::env::var_os("MOCHIOS_PREVIEW_CONFIG_ROOT")
        .map(|root| std::path::PathBuf::from(root).join("appearance/settings.conf"))
        .unwrap_or(path);
    let text = std::fs::read_to_string(path).ok()?;
    text.lines().find_map(|line| {
        let (key, value) = line.split_once('=')?;
        let value = value.trim();
        (key.trim() == "wallpaper" && !value.is_empty()).then(|| value.to_owned())
    })
}

impl View for Wallpaper {
    fn measure(&self, constraints: Constraints, _context: &mut MeasureContext<'_>) -> Size {
        constraints.maximum
    }

    fn paint(&self, bounds: Rect, context: &mut PaintContext<'_>) {
        let Some(image) = self.image.clone() else {
            return;
        };
        Image::new(image)
            .content_mode(ImageContentMode::Fill)
            .sampling(ImageSampling::Bicubic)
            .paint(bounds, context);
    }
}
