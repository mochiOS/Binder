use super::{about, control_center_editor, launch_failure, test, window_decoration};
use crate::apps;
use crate::control_center_preferences::ControlCenterPreferences;
use crate::platform::AppInfo;
use crate::window::DesktopWindow;
use std::cell::RefCell;
use std::rc::Rc;
use viewkit::{
    draw_command::DrawCommand,
    event::{EventContext, EventResult, ViewEvent},
    prelude::*,
    view::{Constraints, MeasureContext, PaintContext},
};

struct WindowView {
    decoration: window_decoration::WindowDecoration,
    content: Box<dyn View + 'static>,
    maximized: bool,
    focused: bool,
    integrated: bool,
    titlebar_height: f32,
}

impl WindowView {
    fn title_bar_bounds(&self, bounds: Rect) -> Rect {
        Rect::new(
            bounds.origin.x,
            bounds.origin.y,
            bounds.size.width,
            self.titlebar_height,
        )
    }

    fn content_bounds(&self, bounds: Rect) -> Rect {
        let inset = if self.integrated {
            0.0
        } else {
            self.titlebar_height
        };
        Rect::new(
            bounds.origin.x,
            bounds.origin.y + inset,
            bounds.size.width,
            (bounds.size.height - inset).max(0.0),
        )
    }
}

impl View for WindowView {
    fn measure(&self, constraints: Constraints, context: &mut MeasureContext<'_>) -> Size {
        let inset = if self.integrated {
            0.0
        } else {
            self.titlebar_height
        };
        let maximum_content_height = (constraints.maximum.height - inset).max(0.0);

        let content_size = self.content.measure(
            Constraints::loose(Size::new(constraints.maximum.width, maximum_content_height)),
            context,
        );

        constraints.constrain(Size::new(content_size.width, content_size.height + inset))
    }

    fn paint(&self, bounds: Rect, context: &mut PaintContext<'_>) {
        if bounds.is_empty() {
            return;
        }

        let radius = corner_radius(context.theme, self.maximized);
        let shadow = if self.maximized {
            ShadowStyle::None
        } else if self.focused {
            ShadowStyle::Custom(context.theme.shell.active_window_shadow)
        } else {
            ShadowStyle::Custom(context.theme.shell.inactive_window_shadow)
        };
        Rectangle::new()
            .color(RectangleColor::Custom(Color::TRANSPARENT))
            .radius(CornerRadius::Custom(radius))
            .shadow(shadow)
            .paint(bounds, context);

        context.display_list.push(DrawCommand::PushRoundedClip {
            rect: bounds,
            radius: radius,
        });

        Rectangle::new()
            .color(RectangleColor::Custom(
                context.theme.shell.window_background,
            ))
            .paint(bounds, context);

        context.paint_window_content(self.content_bounds(bounds), self.content.as_ref());
        let mut bar = self.title_bar_bounds(bounds);
        if self.integrated {
            bar.origin.x += (bar.size.width - window_decoration::CONTROLS_WIDTH).max(0.0);
            bar.size.width = bar.size.width.min(window_decoration::CONTROLS_WIDTH);
        }
        self.decoration.paint(bar, context);

        context.display_list.push(DrawCommand::PopClip);

        {
            Rectangle::new()
                .color(RectangleColor::Custom(Color::TRANSPARENT))
                .radius(CornerRadius::Custom(radius))
                .border(BorderStyle::custom(
                    if self.focused {
                        context.theme.shell.window_border
                    } else {
                        context.theme.shell.inactive_window_border
                    },
                    1.0,
                ))
                .paint(bounds, context);
        }
    }

    fn handle_event(
        &self,
        bounds: Rect,
        event: &ViewEvent,

        context: &mut EventContext<'_>,
    ) -> EventResult {
        let decoration_result =
            self.decoration
                .handle_event(self.title_bar_bounds(bounds), event, context);

        let content_result = self
            .content
            .handle_event(self.content_bounds(bounds), event, context);

        decoration_result.merge(content_result)
    }
}

pub(crate) fn view(
    window: &DesktopWindow,
    focused: bool,
    test_state: Option<test::TestWindowState>,
    session_prompt: &super::session_end::Controls,
    launch_failure_state: Option<launch_failure::LaunchFailureWindowState>,
    windows: State<crate::window::DesktopWindows>,
    control_center_preferences: Rc<RefCell<ControlCenterPreferences>>,
    control_center_editor_interaction: Rc<
        RefCell<control_center_editor::ControlCenterEditorInteraction>,
    >,
    apps: State<Vec<AppInfo>>,
) -> impl View + 'static {
    let content = content(
        window,
        test_state,
        session_prompt,
        launch_failure_state,
        windows,
        control_center_preferences,
        control_center_editor_interaction,
        apps,
    );

    let mut decoration =
        window_decoration::WindowDecoration::new(window.title.clone(), window.interaction)
            .active(focused);
    if let Some(config) = window.decoration.filter(|_| window.integrated()) {
        decoration = decoration.integrated(config.background, config.separator);
    }
    WindowView {
        integrated: window.integrated(),
        titlebar_height: window.titlebar_bounds().size.height,
        decoration,

        content,

        maximized: window.restore_frame.is_some(),
        focused,
    }
}

/// Content and lifecycle are shared by floating and fullscreen presentations.
pub(super) fn content(
    window: &DesktopWindow,
    test_state: Option<test::TestWindowState>,
    session_prompt: &super::session_end::Controls,
    launch_failure_state: Option<launch_failure::LaunchFailureWindowState>,
    windows: State<crate::window::DesktopWindows>,
    control_center_preferences: Rc<RefCell<ControlCenterPreferences>>,
    control_center_editor_interaction: Rc<
        RefCell<control_center_editor::ControlCenterEditorInteraction>,
    >,
    apps: State<Vec<AppInfo>>,
) -> Box<dyn View + 'static> {
    match window.renderer.as_str() {
        apps::SESSION_END_ENTRY
            if windows.with(|d| d.session_prompt.as_ref().is_some_and(|p| p.id == window.id)) =>
        {
            Box::new(super::session_end::view(window.id, windows, session_prompt))
        }
        apps::ABOUT_ENTRY => Box::new(about::view()),
        apps::LAUNCH_FAILURE_ENTRY => Box::new(launch_failure::view(
            launch_failure_state.unwrap_or_default(),
            window.id,
            windows,
        )),
        apps::CONTROL_CENTER_EDITOR_ENTRY => Box::new(control_center_editor::view(
            control_center_preferences,
            control_center_editor_interaction,
            apps,
        )),
        apps::TEST_ENTRY => Box::new(test::view(test_state.unwrap_or_default())),
        _ => remote_content_view(&window.renderer),
    }
}

fn corner_radius(theme: &Theme, maximized: bool) -> f32 {
    if maximized {
        0.0
    } else {
        theme.shell.desktop_corner_radius
    }
}

pub(crate) fn contains(window: &DesktopWindow, point: Point, theme: &Theme) -> bool {
    window.frame.contains_rounded(
        corner_radius(theme, window.restore_frame.is_some()), point,
    )
}

fn remote_content_view(renderer: &str) -> Box<dyn View> {
    if renderer == "kagami" {
        return Box::new(viewkit::components::EmptyView);
    }
    #[cfg(target_os = "linux")]
    if let Some(surface) = super::host_surface::HostSurface::for_renderer(renderer) {
        return Box::new(surface);
    }
    let _ = renderer;
    Box::new(remote_placeholder_view())
}

fn remote_placeholder_view() -> impl View + 'static {
    VStack::new()
        .alignment(StackAlignment::Center)
        .distribution(StackDistribution::Center)
        .gap(StackGap::Small)
        .child(
            Text::styled("RemoteSurface", TextRole::TitleMedium)
                .alignment(TextAlignment::Center)
                .color(Theme::current().shell.control),
        )
        .child(
            Text::styled("No compositor surface attached", TextRole::Label)
                .alignment(TextAlignment::Center)
                .color(Theme::current().shell.tertiary_text),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use viewkit::{draw_command::DisplayList, typography::TextMeasurer};
    #[test]
    fn maximizing_and_restoring_match_paint_clip_and_hit_test() {
        let mut desktop = crate::window::DesktopWindows::default();
        let (id, _) =
            desktop.open_test(crate::platform::ProcessId(1), "Test".into(), 640, 480, true);
        let display = Rect::new(0.0, 0.0, 1280.0, 800.0);
        let mut theme = Theme::MATERIAL_LIGHT;
        theme.shell.desktop_corner_radius = 23.0;
        for maximized in [false, true, false] {
            if desktop.windows[0].restore_frame.is_some() != maximized {
                desktop.toggle_maximize(id, display);
            }
            let window = &desktop.windows[0];
            let radius = corner_radius(&theme, maximized);
            assert_eq!(radius, if maximized { 0.0 } else { 23.0 });
            assert_eq!(
                contains(
                    window,
                    Point::new(window.frame.origin.x + 0.01, window.frame.origin.y + 0.01),
                    &theme,
                ),
                maximized
            );
            let view = WindowView {
                integrated: false,
                titlebar_height: 40.0,
                decoration: window_decoration::WindowDecoration::new("Test", window.interaction),
                content: Box::new(Rectangle::new()),
                maximized,
                focused: true,
            };
            let mut measurer = TextMeasurer::new();
            let mut list = DisplayList::new();
            view.paint(
                window.frame,
                &mut PaintContext::new(&mut list, &theme, &theme.typography, &mut measurer),
            );
            assert!(list.commands().iter().any(|command| matches!(command,
                DrawCommand::PushRoundedClip { rect, radius: actual }
                if *rect == window.frame && *actual == radius
            )));
        }
    }

    #[test]
    fn changing_the_shell_provider_updates_visible_corners_and_pointer_hits() {
        let mut desktop = crate::window::DesktopWindows::default();
        desktop.open_test(crate::platform::ProcessId(1), "Test".into(), 640, 480, true);
        let window = &desktop.windows[0];
        for (mut theme, radius) in [(Theme::MATERIAL_DARK, 8.0), (Theme::LIGHT, 23.0)] {
            theme.shell.desktop_corner_radius = radius;
            let drawn = viewkit::continuous_corner::shape(window.frame, [radius; 4]);
            let mut inside = 0;
            for y in 0..28 {
                for x in 0..28 {
                    let point = Point::new(
                        window.frame.origin.x + x as f32 + 0.5,
                        window.frame.origin.y + y as f32 + 0.5,
                    );
                    let hit = contains(window, point, &theme);
                    assert_eq!(hit, drawn.contains((point.x, point.y)));
                    inside += usize::from(hit);
                }
            }
            assert!(inside > 0 && inside < 28 * 28);
        }
    }
}
