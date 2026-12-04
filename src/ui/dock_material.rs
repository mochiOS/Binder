//! The Dock adapts the selected theme's surface to the current wallpaper.

use viewkit::theme::{Color, ShadowSet, Theme};

#[derive(Clone, Copy)]
pub(super) struct DockMaterial {
    pub(super) background: Color,
    pub(super) border: Color,
    pub(super) separator: Color,
    pub(super) item_hover: Color,
    pub(super) app_library_icon_background: Color,
    pub(super) app_library_icon_border: Color,
    pub(super) app_library_icon_tile: Color,
    pub(super) running_indicator: Color,
    pub(super) shadow: ShadowSet,
}

impl DockMaterial {
    /// Matches the actual wallpaper rather than assuming the app appearance
    /// describes the desktop. Keeps the existing translucency and icon artwork.
    pub(super) fn for_backdrop(background: Color, theme: &Theme) -> Self {
        let foreground = background.readable_foreground();
        let shell = theme.design_system.theme(foreground == Color::WHITE);
        let mut material = Self::for_theme(&shell);
        let surface = material.background.over(background);
        // A low-contrast wallpaper needs only an edge adjustment, not a new
        // opaque plate. Bound the outline rather than adding decorative layers.
        let edge = surface.readable_foreground();
        let (mut low, mut high) = (material.border.alpha, 96);
        while low < high {
            let middle = low + (high - low) / 2;
            if edge
                .with_alpha(middle)
                .over(surface)
                .contrast_ratio(surface)
                < 1.25
            {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
        material.border = edge.with_alpha(low);
        material.running_indicator = surface.readable_foreground().with_alpha(230);
        material.separator = surface.readable_foreground().with_alpha(48);
        material
    }

    pub(super) fn for_theme(theme: &Theme) -> Self {
        Self {
            background: theme.shell.bar_background,
            border: theme.colors.border_strong.with_alpha(40),
            separator: theme.colors.text_primary.with_alpha(48),
            item_hover: theme.shell.item_hover,
            app_library_icon_background: theme.colors.elevated_surface,
            app_library_icon_border: theme.colors.border,
            app_library_icon_tile: theme.shell.selection_soft,
            running_indicator: theme.colors.text_primary,
            shadow: theme.shell.inactive_window_shadow,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dock_keeps_indicators_and_edge_visible_on_light_and_dark_wallpapers() {
        for v in 0..=255 {
            let bg = Color::rgb(v, v, v);
            let m = DockMaterial::for_backdrop(bg, &Theme::DEFAULT);
            let surface = m.background.over(bg);
            assert!(m.running_indicator.over(surface).contrast_ratio(surface) >= 4.5);
            assert!(m.border.over(surface).contrast_ratio(surface) >= 1.2);
            assert!(m.background.alpha < 255);
        }
    }
}
