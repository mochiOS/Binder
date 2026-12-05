use std::sync::OnceLock;

use crate::window::{WindowControl, WindowInteraction};
use viewkit::{
    prelude::*,
    view::{Constraints, MeasureContext, PaintContext},
};

use viewkit::decoration::metrics;

pub(crate) const TITLE_BAR_HEIGHT: f32 = metrics::TITLE_BAR_HEIGHT as f32;
pub(crate) const CONTROL_WIDTH: f32 = metrics::CONTROL_SIZE as f32;
pub(crate) const CONTROL_GAP: f32 = metrics::CONTROL_GAP as f32;
pub(crate) const CONTROL_INSET: f32 = metrics::CONTROL_INSET as f32;
pub(crate) const CONTROLS_WIDTH: f32 = metrics::CONTROLS_WIDTH as f32;

pub(crate) struct WindowDecoration {
    title: String,
    interaction: WindowInteraction,
    active: bool,
    controls_only: bool,
    background: Option<Color>,
    separator: bool,
}

impl WindowDecoration {
    pub(crate) fn new(title: impl Into<String>, interaction: WindowInteraction) -> Self {
        Self {
            title: title.into(),
            interaction,
            active: true,
            controls_only: false,
            background: None,
            separator: true,
        }
    }

    pub(crate) fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    pub(crate) fn integrated(mut self, background: Color, separator: bool) -> Self {
        self.controls_only = true;
        self.background = Some(background.with_alpha(255));
        self.separator = separator;
        self
    }

    fn control_bounds(bounds: Rect, index: usize) -> Rect {
        Self::control_bounds_with_height(bounds, index, TITLE_BAR_HEIGHT)
    }

    fn control_bounds_with_height(bounds: Rect, index: usize, height: f32) -> Rect {
        Rect::new(
            bounds.origin.x + bounds.size.width - CONTROLS_WIDTH
                + (CONTROL_WIDTH + CONTROL_GAP) * index as f32,
            bounds.origin.y + (height - CONTROL_WIDTH) / 2.0,
            CONTROL_WIDTH,
            CONTROL_WIDTH,
        )
    }

    fn paint_control(
        bounds: Rect,
        hovered: bool,
        pressed: bool,
        active: bool,
        control: WindowControl,
        surface: Color,
        context: &mut PaintContext<'_>,
    ) {
        let material = context.theme.design_system == DesignSystem::Material3Expressive;
        let prominent = context.theme.prominent_window_controls;
        let shell = context.theme.shell;
        let mut foreground = if active || hovered {
            shell.control
        } else {
            shell.inactive_control
        };
        if prominent {
            foreground = surface.readable_foreground();
        }
        let background = if material {
            if foreground.contrast_ratio(surface) < 4.5 {
                foreground = surface.readable_foreground();
            }
            if pressed && control == WindowControl::Close {
                let danger = context.theme.button.danger.pressed;
                foreground = danger.foreground;
                danger.background
            } else if pressed {
                foreground.with_alpha(26)
            } else if hovered {
                foreground.with_alpha(20)
            } else {
                Color::TRANSPARENT
            }
        } else if control == WindowControl::Close && hovered {
            let color = if pressed { shell.close_pressed } else { shell.close_hover };
            foreground = color.readable_foreground();
            color
        } else if pressed && hovered {
            shell.title_bar_border
        } else if hovered {
            shell.control_hover
        } else {
            Color::TRANSPARENT
        };
        let background = if prominent && !(pressed && control == WindowControl::Close) {
            foreground.with_alpha(if pressed { 80 } else if hovered { 60 } else { 32 })
        } else {
            background
        };
        let border = if prominent || context.theme.show_button_boundaries {
            let stroke = Color::TRANSPARENT.contrasting_outline_on(surface);
            let button_surface = background.over(surface);
            if foreground.contrast_ratio(button_surface) < 4.5 {
                foreground = button_surface.readable_foreground();
            }
            let width = if context.theme.show_button_boundaries { 2.0 } else { 1.0 };
            BorderStyle::custom(stroke, width)
        } else {
            BorderStyle::None
        };
        let face = if material {
            Rect::new(
                bounds.origin.x + 2.0,
                bounds.origin.y + 2.0,
                bounds.size.width - 4.0,
                bounds.size.height - 4.0,
            )
        } else {
            bounds
        };
        Rectangle::new()
            .color(RectangleColor::Custom(background))
            .border(border)
            .radius(if material && pressed {
                CornerRadius::Small
            } else {
                CornerRadius::Full
            })
            .paint(face, context);

        let icon_size = if prominent {
            24.0
        } else {
            metrics::CONTROL_ICON_SIZE as f32
        };
        let icon_bounds = Rect::new(
            bounds.origin.x + (bounds.size.width - icon_size) / 2.0,
            bounds.origin.y + (bounds.size.height - icon_size) / 2.0,
            icon_size,
            icon_size,
        );

        Svg::new(control_svg(control).clone())
            .tint(foreground)
            .paint(icon_bounds, context);
    }
}

impl View for WindowDecoration {
    fn measure(&self, constraints: Constraints, _context: &mut MeasureContext<'_>) -> Size {
        constraints.constrain(Size::new(constraints.maximum.width, TITLE_BAR_HEIGHT))
    }

    fn paint(&self, bounds: Rect, context: &mut PaintContext<'_>) {
        let material = context.theme.design_system == DesignSystem::Material3Expressive;
        let shell = context.theme.shell;
        let surface = self.background.unwrap_or(if material && !self.active {
            shell.window_background
        } else {
            shell.title_bar_background
        });
        Rectangle::new()
            .color(RectangleColor::Custom(surface))
            .radius(CornerRadius::None)
            .paint(bounds, context);

        if self.separator && (!material || self.controls_only) {
            let border_bounds = Rect::new(
                bounds.origin.x,
                bounds.origin.y + bounds.size.height - 1.0,
                bounds.size.width,
                1.0,
            );
            let separator = if material {
                shell.control.with_alpha(26)
            } else {
                shell.title_bar_border
            };
            Rectangle::new()
                .color(RectangleColor::Custom(separator))
                .paint(border_bounds, context);
        }

        if !self.controls_only {
            let title_role = if material {
                TextRole::TitleSmall
            } else {
                TextRole::Label
            };
            let title = Text::styled(self.title.clone(), title_role)
                .weight(context.typography.style(title_role).weight.0)
                .center_visible_ink(true)
                .single_line(material)
                .color(if self.active {
                    context.theme.shell.primary_text
                } else {
                    context.theme.shell.inactive_title
                });
            let measured = title.measure(
                Constraints::loose(Size::new(f32::INFINITY, TITLE_BAR_HEIGHT)),
                &mut MeasureContext {
                    theme: context.theme,
                    typography: context.typography,
                    text_measurer: context.text_measurer,
                },
            );
            let (title_bounds, centered) = title_bounds(bounds, measured.width, context.theme.spacing.medium);
            if material {
                context.display_list.push(viewkit::draw_command::DrawCommand::PushClip { rect: title_bounds });
            }
            title
                .alignment(if centered {
                    TextAlignment::Center
                } else {
                    TextAlignment::Start
                })
                .paint(title_bounds, context);
            if material {
                context.display_list.push(viewkit::draw_command::DrawCommand::PopClip);
            }
        }

        let controls = [0, 1, 2]
            .map(|index| Self::control_bounds_with_height(bounds, index, bounds.size.height));
        let minimize_hovered = self.interaction.hovered == Some(WindowControl::Minimize);

        let maximize_hovered = self.interaction.hovered == Some(WindowControl::Maximize);

        let close_hovered = self.interaction.hovered == Some(WindowControl::Close);

        Self::paint_control(
            controls[0],
            minimize_hovered,
            minimize_hovered && self.interaction.pressed == Some(WindowControl::Minimize),
            self.active,
            WindowControl::Minimize,
            surface,
            context,
        );

        Self::paint_control(
            controls[1],
            maximize_hovered,
            maximize_hovered && self.interaction.pressed == Some(WindowControl::Maximize),
            self.active,
            WindowControl::Maximize,
            surface,
            context,
        );

        Self::paint_control(
            controls[2],
            close_hovered,
            close_hovered && self.interaction.pressed == Some(WindowControl::Close),
            self.active,
            WindowControl::Close,
            surface,
            context,
        );
    }
}

fn control_svg(control: WindowControl) -> &'static SvgData {
    static MINIMIZE: OnceLock<SvgData> = OnceLock::new();
    static MAXIMIZE: OnceLock<SvgData> = OnceLock::new();
    static CLOSE: OnceLock<SvgData> = OnceLock::new();

    let (cached, source) = match control {
        WindowControl::Minimize => (
            &MINIMIZE,
            include_bytes!("../../resources/minimize.svg").as_slice(),
        ),
        WindowControl::Maximize => (
            &MAXIMIZE,
            include_bytes!("../../resources/maximize.svg").as_slice(),
        ),
        WindowControl::Close => (
            &CLOSE,
            include_bytes!("../../resources/close.svg").as_slice(),
        ),
    };
    cached.get_or_init(|| SvgData::decode(source).expect("invalid window control icon"))
}

// Centre when the title fits symmetrically; narrow utility windows retain a
// leading title instead of losing it to two fixed 144px reserved regions.
fn title_bounds(bounds: Rect, width: f32, gap: f32) -> (Rect, bool) {
    let symmetric_inset = CONTROLS_WIDTH + gap;
    if width <= (bounds.size.width - symmetric_inset * 2.0).max(0.0) {
        (
            Rect::new(
                bounds.origin.x + symmetric_inset,
                bounds.origin.y,
                (bounds.size.width - symmetric_inset * 2.0).max(0.0),
                bounds.size.height,
            ),
            true,
        )
    } else {
        (
            Rect::new(
                bounds.origin.x + gap,
                bounds.origin.y,
                (bounds.size.width - CONTROLS_WIDTH - gap * 2.0).max(0.0),
                bounds.size.height,
            ),
            false,
        )
    }
}

pub(crate) fn title_bar_bounds(frame: Rect) -> Rect {
    Rect::new(
        frame.origin.x,
        frame.origin.y,
        frame.size.width,
        TITLE_BAR_HEIGHT,
    )
}

pub(crate) fn minimize_bounds(frame: Rect) -> Rect {
    WindowDecoration::control_bounds(frame, 0)
}

pub(crate) fn maximize_bounds(frame: Rect) -> Rect {
    WindowDecoration::control_bounds(frame, 1)
}

pub(crate) fn close_bounds(frame: Rect) -> Rect {
    WindowDecoration::control_bounds(frame, 2)
}

pub(crate) fn control_at(frame: Rect, point: Point) -> Option<WindowControl> {
    [
        (minimize_bounds(frame), WindowControl::Minimize),
        (maximize_bounds(frame), WindowControl::Maximize),
        (close_bounds(frame), WindowControl::Close),
    ]
    .into_iter()
    .find_map(|(bounds, control)| bounds.contains(point).then_some(control))
}

pub(crate) fn control_at_titlebar(bounds: Rect, point: Point) -> Option<WindowControl> {
    // The cells include the gaps and outside padding. Symbols and hover
    // shapes keep their original size; screen-edge clicks need no precision.
    if !bounds.contains(point) {
        return None;
    }
    let start = (bounds.origin.x + bounds.size.width - CONTROLS_WIDTH).max(bounds.origin.x);
    if point.x < start {
        return None;
    }
    let index = ((point.x - start) / (CONTROL_WIDTH + CONTROL_GAP)).floor() as usize;
    Some(match index {
        0 => WindowControl::Minimize,
        1 => WindowControl::Maximize,
        _ => WindowControl::Close,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use viewkit::{
        draw_command::{DisplayList, DrawCommand},
        typography::TextMeasurer,
    };

    #[test]
    fn material_caption_uses_omochi_icons_at_the_original_size() {
        let bounds = Rect::new(0.0, 0.0, 400.0, TITLE_BAR_HEIGHT);
        let controls = [
            (WindowControl::Minimize, minimize_bounds(bounds)),
            (WindowControl::Maximize, maximize_bounds(bounds)),
            (WindowControl::Close, close_bounds(bounds)),
        ];
        let size = metrics::CONTROL_ICON_SIZE as f32;
        for theme in [Theme::MATERIAL_LIGHT, Theme::MATERIAL_DARK] {
            let mut list = DisplayList::new();
            let mut text = TextMeasurer::new();
            WindowDecoration::new("Settings", WindowInteraction::default()).paint(
                bounds,
                &mut PaintContext::new(&mut list, &theme, &theme.typography, &mut text),
            );
            let icons: Vec<_> = list
                .commands()
                .iter()
                .filter_map(|command| match command {
                    DrawCommand::DrawSvg { command } => Some(command),
                    _ => None,
                })
                .collect();
            assert_eq!(icons.len(), controls.len());
            for (icon, (control, target)) in icons.into_iter().zip(controls) {
                assert_eq!(&icon.svg, control_svg(control));
                assert_eq!(
                    icon.bounds,
                    Rect::new(
                        target.origin.x + (target.size.width - size) / 2.0,
                        target.origin.y + (target.size.height - size) / 2.0,
                        size,
                        size,
                    )
                );
                assert_eq!(icon.tint, Some(theme.shell.control));
            }
        }
    }

    #[test]
    fn prominent_buttons_keep_distinct_omochi_glyphs_and_high_contrast() {
        let bounds = Rect::new(0.0, 0.0, 400.0, TITLE_BAR_HEIGHT);
        let controls = [WindowControl::Minimize, WindowControl::Maximize, WindowControl::Close];
        for mut theme in [Theme::MATERIAL_LIGHT, Theme::MATERIAL_DARK, Theme::LIGHT, Theme::DARK] {
            theme.prominent_window_controls = true;
            let surface = theme.shell.window_background;
            let mut list = DisplayList::new();
            let mut text = TextMeasurer::new();
            WindowDecoration::new("Settings", WindowInteraction::default())
                .active(false)
                .integrated(surface, false)
                .paint(
                    bounds,
                    &mut PaintContext::new(&mut list, &theme, &theme.typography, &mut text),
                );
            let buttons: Vec<_> = list.commands().iter().filter_map(|command| match command {
                DrawCommand::FillRoundedRect { color, .. } => Some(color.over(surface)),
                _ => None,
            }).collect();
            let outlines: Vec<_> = list.commands().iter().filter_map(|command| match command {
                DrawCommand::StrokeInsideRoundedRect { color, .. } => Some(*color),
                _ => None,
            }).collect();
            let icons: Vec<_> = list.commands().iter().filter_map(|command| match command {
                DrawCommand::DrawSvg { command } => Some(command),
                _ => None,
            }).collect();
            assert_eq!(icons.len(), 3);
            assert_eq!(buttons.len(), 3);
            assert_eq!(outlines.len(), 3);
            for (index, control) in controls.into_iter().enumerate() {
                assert_eq!(&icons[index].svg, control_svg(control));
                assert_eq!(icons[index].bounds.size, Size::new(24.0, 24.0));
                assert!(icons[index].tint.unwrap().contrast_ratio(buttons[index]) >= 4.5);
                assert!(outlines[index].contrast_ratio(surface) >= 3.0);
            }
        }
    }

    #[test]
    fn button_boundary_preference_outlines_inactive_window_controls_at_standard_size() {
        for (mut theme, surface) in [(Theme::MATERIAL_LIGHT, Color::BLACK), (Theme::MATERIAL_DARK, Color::WHITE)] {
            theme.show_button_boundaries = true;
            let mut list = DisplayList::new();
            let mut text = TextMeasurer::new();
            WindowDecoration::new("Settings", WindowInteraction::default())
                .active(false)
                .integrated(surface, false)
                .paint(
                    Rect::new(0.0, 0.0, 400.0, TITLE_BAR_HEIGHT),
                    &mut PaintContext::new(&mut list, &theme, &theme.typography, &mut text),
                );
            let outlines = list.commands().iter().filter_map(|command| match command {
                DrawCommand::StrokeInsideRoundedRect { color, width, .. } => Some((*color, *width)),
                _ => None,
            }).collect::<Vec<_>>();
            assert_eq!(outlines.len(), 3);
            assert!(outlines.iter().all(|(color, width)| *width == 2.0 && color.contrast_ratio(surface) >= 3.0));
            let icons = list.commands().iter().filter_map(|command| match command {
                DrawCommand::DrawSvg { command } => Some(command),
                _ => None,
            }).collect::<Vec<_>>();
            assert_eq!(icons.len(), 3);
            assert!(icons.iter().all(|icon| icon.bounds.size.width == metrics::CONTROL_ICON_SIZE as f32));
        }
    }

    #[test]
    fn controls_share_hit_and_paint_geometry_with_small_fixed_icons() {
        for width in [240., 800., 1920.] {
            let frame = Rect::new(10., 20., width, TITLE_BAR_HEIGHT);
            let buttons = [
                minimize_bounds(frame),
                maximize_bounds(frame),
                close_bounds(frame),
            ];
            for (index, bounds) in buttons.iter().enumerate() {
                assert_eq!(bounds.size, Size::new(28., 28.));
                assert_eq!(bounds.origin.y + bounds.size.height / 2., 36.);
                assert!(
                    control_at(
                        frame,
                        Point::new(bounds.origin.x + 1., bounds.origin.y + 1.)
                    )
                    .is_some()
                );
                if index > 0 {
                    assert_eq!(
                        bounds.origin.x - (buttons[index - 1].origin.x + 28.),
                        CONTROL_GAP
                    );
                }
            }
            assert_eq!(
                frame.origin.x + width - (buttons[2].origin.x + 28.),
                CONTROL_INSET
            );
            assert_eq!(
                control_at(frame, Point::new(buttons[0].origin.x + 29., 36.)),
                None
            );
            assert_eq!(control_at(frame, Point::new(11., 21.)), None);
        }
    }

    #[test]
    fn inactive_titles_are_quieter_and_resting_controls_have_no_background() {
        for theme in [Theme::LIGHT, Theme::DARK] {
            let mut list = DisplayList::new();
            let mut text = TextMeasurer::new();
            WindowDecoration::new("Inactive", WindowInteraction::default())
                .active(false)
                .paint(
                    Rect::new(0., 0., 400., TITLE_BAR_HEIGHT),
                    &mut PaintContext::new(&mut list, &theme, &theme.typography, &mut text),
                );
            assert!(list.commands().iter().any(|cmd| matches!(cmd,
                DrawCommand::DrawText { command } if command.text == "Inactive" && command.color == theme.shell.inactive_title)));
            assert!(!list.commands().iter().any(|cmd| matches!(cmd,
                DrawCommand::FillRoundedRect { color, .. } if *color != Color::TRANSPARENT)));
        }
    }

    #[test]
    fn narrow_utility_titles_remain_visible_and_never_overlap_controls() {
        for width in [240., 280., 360., 800.] {
            let bounds = Rect::new(10., 20., width, TITLE_BAR_HEIGHT);
            let (title, _) = title_bounds(bounds, 80., 12.);
            assert!(title.size.width > 0.);
            assert!(title.origin.x + title.size.width <= bounds.origin.x + width - CONTROLS_WIDTH);
        }
        let (title, centered) = title_bounds(Rect::new(0., 0., 800., 40.), 80., 12.);
        assert!(centered);
        assert_eq!(title.origin.x + title.size.width * 0.5, 400.);
    }
    #[test]
    fn decoration_uses_context_material_and_native_label_weight() {
        for theme in [Theme::LIGHT, Theme::DARK] {
            let mut list = DisplayList::new();
            let mut text = TextMeasurer::new();
            WindowDecoration::new("Calculator", WindowInteraction::default()).paint(
                Rect::new(0., 0., 280., 40.),
                &mut PaintContext::new(&mut list, &theme, &theme.typography, &mut text),
            );
            assert!(list.commands().iter().any(|cmd| matches!(cmd,DrawCommand::FillRect {color,..} if *color==theme.shell.title_bar_background)));
            assert!(list.commands().iter().any(|cmd| matches!(cmd,DrawCommand::DrawText {command} if command.text=="Calculator" && command.bounds.size.width>0. && command.weight==theme.typography.label.weight.0 && command.color==theme.shell.primary_text)));
        }
    }

    #[test]
    fn material_caption_uses_a_tonal_surface_for_the_active_window() {
        let bounds = Rect::new(0.0, 0.0, 400.0, TITLE_BAR_HEIGHT);
        for theme in [Theme::MATERIAL_LIGHT, Theme::MATERIAL_DARK] {
            let shell = theme.shell;
            assert_ne!(shell.title_bar_background, shell.window_background);
            for (active, surface, title, control) in [
                (
                    true,
                    shell.title_bar_background,
                    shell.primary_text,
                    shell.control,
                ),
                (
                    false,
                    shell.window_background,
                    shell.inactive_title,
                    shell.inactive_control,
                ),
            ] {
                let mut list = DisplayList::new();
                let mut text = TextMeasurer::new();
                WindowDecoration::new("Settings", WindowInteraction::default())
                    .active(active)
                    .paint(
                        bounds,
                        &mut PaintContext::new(&mut list, &theme, &theme.typography, &mut text),
                    );
                assert!(list.commands().iter().any(|cmd| matches!(cmd,
                    DrawCommand::FillRect { rect, color } if *rect == bounds && *color == surface)));
                assert!(!list.commands().iter().any(|cmd| matches!(cmd,
                    DrawCommand::FillRect { rect, .. } if rect.size.width == 400.0 && rect.size.height == 1.0)));
                assert!(!list.commands().iter().any(|cmd| matches!(cmd,
                    DrawCommand::FillRoundedRect { color, .. } if *color != Color::TRANSPARENT)));
                assert!(list.commands().iter().any(|cmd| matches!(cmd,
                    DrawCommand::DrawText { command }
                        if command.weight == theme.typography.title_small.weight.0 && command.color == title)));
                assert!(title.contrast_ratio(surface) >= 4.5);
                assert!(control.contrast_ratio(surface) >= 4.5);
            }
        }
    }

    #[test]
    fn material_close_hover_is_quiet_and_press_uses_the_error_container() {
        let bounds = Rect::new(0.0, 0.0, 400.0, TITLE_BAR_HEIGHT);
        for theme in [Theme::MATERIAL_LIGHT, Theme::MATERIAL_DARK] {
            for pressed in [false, true] {
                let mut interaction = WindowInteraction::default();
                interaction.hovered = Some(WindowControl::Close);
                interaction.pressed = pressed.then_some(WindowControl::Close);
                let mut list = DisplayList::new();
                let mut text = TextMeasurer::new();
                WindowDecoration::new("Settings", interaction).paint(
                    bounds,
                    &mut PaintContext::new(&mut list, &theme, &theme.typography, &mut text),
                );
                let faces: Vec<_> = list.commands().iter().filter_map(|cmd| match cmd {
                    DrawCommand::FillRoundedRect { rect, radius, color } if *color != Color::TRANSPARENT =>
                        Some((*rect, *radius, *color)),
                    _ => None,
                }).collect();
                let danger = theme.button.danger.pressed;
                let target = close_bounds(bounds);
                let face = Rect::new(
                    target.origin.x + 2.0,
                    target.origin.y + 2.0,
                    target.size.width - 4.0,
                    target.size.height - 4.0,
                );
                let target_margin = Point::new(target.origin.x + 0.5, target.origin.y + 0.5);
                assert!(!face.contains(target_margin));
                assert_eq!(
                    control_at_titlebar(bounds, target_margin),
                    Some(WindowControl::Close),
                );
                let (radius, color, foreground) = if pressed {
                    (CornerRadius::Small, danger.background, danger.foreground)
                } else {
                    (CornerRadius::Full, theme.shell.control.with_alpha(20), theme.shell.control)
                };
                assert_eq!(faces, [(face, radius.resolve(&theme.radius, face.size.width, face.size.height), color)]);
                assert!(foreground.contrast_ratio(color.over(theme.shell.title_bar_background)) >= 4.5);
            }
        }
    }

    #[test]
    fn material_long_titles_elide_without_covering_controls() {
        let theme = Theme::MATERIAL_LIGHT;
        let bounds = Rect::new(0.0, 0.0, 240.0, TITLE_BAR_HEIGHT);
        let mut list = DisplayList::new();
        let mut text = TextMeasurer::new();
        WindowDecoration::new("Quarterly engineering report — settings and preferences", WindowInteraction::default()).paint(
            bounds,
            &mut PaintContext::new(&mut list, &theme, &theme.typography, &mut text),
        );
        assert!(list.commands().iter().any(|cmd| matches!(cmd,
            DrawCommand::DrawText { command } if command.text.ends_with('…')
                && command.bounds.origin.x + command.bounds.size.width < minimize_bounds(bounds).origin.x)));
    }

    #[test]
    fn material_integrated_decoration_honors_application_surface_and_divider() {
        let theme = Theme::MATERIAL_LIGHT;
        let mut list = DisplayList::new();
        let mut text = TextMeasurer::new();
        let surface = Color::from_rgb_hex(0xE4E9EC);
        WindowDecoration::new("App", WindowInteraction::default())
            .integrated(surface, true)
            .paint(
                Rect::new(0.0, 0.0, 400.0, 48.0),
                &mut PaintContext::new(&mut list, &theme, &theme.typography, &mut text),
            );
        assert!(list.commands().iter().any(|cmd| matches!(cmd,
            DrawCommand::FillRect { rect, color } if rect.size.height == 48.0 && *color == surface)));
        assert!(list.commands().iter().any(|cmd| matches!(cmd,
            DrawCommand::FillRect { rect, color } if rect.origin.y == 47.0 && *color == theme.shell.control.with_alpha(26))));
        assert!(
            !list
                .commands()
                .iter()
                .any(|cmd| matches!(cmd, DrawCommand::DrawText { .. }))
        );
    }
}
