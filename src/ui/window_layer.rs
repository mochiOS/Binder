use viewkit::theme::component_metrics::window as ui_size;
use viewkit::theme::SpacingTokens as UiSpacing;
use viewkit::theme::desktop_metrics::window_layer::{RESIZE_HANDLE_OUTER_SIZE, RESIZE_HANDLE_INNER_SIZE, RESIZE_CORNER_LENGTH, MINIMUM_WINDOW_WIDTH, MINIMUM_WINDOW_HEIGHT};
use crate::control_center_preferences::ControlCenterPreferences;
use crate::desktop::{ResizeEdge, WindowResize};
use crate::platform::AppInfo;
use crate::window::{DesktopWindow, DesktopWindows, WindowControl, WindowDrag};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Instant;
use viewkit::{
    event::{EventContext, EventResult, ViewEvent},
    platform::PointerButton,
    prelude::*,
    view::{Constraints, MeasureContext, PaintContext},
};

use super::{test::TestWindowState, window, window_decoration};

const DESKTOP_TOP_INSET: f32 = super::desktop_metrics::SYSTEM_HEIGHT;
use viewkit::theme::desktop_metrics::WINDOW_EFFECT_EXTENT;
const WINDOW_REVEAL_TRAVEL: f32 = window_decoration::TITLE_BAR_HEIGHT;

pub(super) fn window_reveal_damage(frame: Rect) -> Rect {
    let mut damage = frame.expanded(WINDOW_EFFECT_EXTENT);
    damage.size.height += WINDOW_REVEAL_TRAVEL;
    damage
}

fn desktop_area(mut bounds: Rect, pinned: bool) -> Rect {
    if pinned {
        bounds.size.height = (bounds.size.height - super::desktop_metrics::DOCK_HEIGHT).max(1.);
    }
    bounds
}

pub(crate) fn window_work_area(bounds: Rect, pinned: bool) -> Rect {
    // Keep the clock visible on first placement. Users can still drag to the screen edge.
    let mut area = desktop_area(bounds, pinned);
    let top = (DESKTOP_TOP_INSET + super::status_area::OVERLAP_MARGIN).min((area.size.height - 1.0).max(0.0));
    area.origin.y += top;
    area.size.height = (area.size.height - top).max(1.0);
    let width = area.size.width.max(1.0);
    let side = ui_size::SIDE_INSET.min((width - 1.0) / 2.0);
    let bottom = if pinned { 0.0 } else { UiSpacing::DEFAULT.large };
    Rect::new(
        area.origin.x + side,
        area.origin.y,
        width - side * 2.0,
        (area.size.height - bottom).max(1.0),
    )
}

pub(crate) struct WindowLayer<C> {
    content: C,
    session_prompt: super::session_end::Controls,
    windows: State<DesktopWindows>,
    drag: State<Option<WindowDrag>>,
    resize: State<Option<WindowResize>>,
    test_window_states: Rc<RefCell<HashMap<crate::window::WindowId, TestWindowState>>>,
    launch_failure_states: Rc<
        RefCell<HashMap<crate::window::WindowId, super::launch_failure::LaunchFailureWindowState>>,
    >,
    control_center_preferences: Rc<RefCell<ControlCenterPreferences>>,
    control_center_editor_interaction:
        Rc<RefCell<super::control_center_editor::ControlCenterEditorInteraction>>,
    apps: State<Vec<AppInfo>>,
}

#[derive(Clone, Copy)]
enum WindowKeyboardCommand {
    Minimize,
    Close,
    Cycle,
}

impl<C> WindowLayer<C>
where
    C: View,
{
    pub(crate) fn new(
        content: C,
        windows: State<DesktopWindows>,
        drag: State<Option<WindowDrag>>,
        resize: State<Option<WindowResize>>,
        test_window_states: Rc<RefCell<HashMap<crate::window::WindowId, TestWindowState>>>,
        session_prompt: super::session_end::Controls,
        launch_failure_states: Rc<
            RefCell<
                HashMap<crate::window::WindowId, super::launch_failure::LaunchFailureWindowState>,
            >,
        >,
        control_center_preferences: Rc<RefCell<ControlCenterPreferences>>,
        control_center_editor_interaction: Rc<
            RefCell<super::control_center_editor::ControlCenterEditorInteraction>,
        >,
        apps: State<Vec<AppInfo>>,
    ) -> Self {
        Self {
            content,
            windows,
            drag,
            resize,
            test_window_states,
            session_prompt,
            launch_failure_states,
            control_center_preferences,
            control_center_editor_interaction,
            apps,
        }
    }

    fn test_state(&self, window: &DesktopWindow) -> Option<TestWindowState> {
        if window.renderer != crate::apps::TEST_ENTRY {
            return None;
        }
        Some(
            self.test_window_states
                .borrow_mut()
                .entry(window.id)
                .or_default()
                .clone(),
        )
    }

    fn dispatch_window_event(
        &self,
        window: &DesktopWindow,
        focused: bool,
        event: &ViewEvent,
        context: &mut EventContext<'_>,
    ) -> EventResult {
        window::view(
            window,
            focused,
            self.test_state(window),
            &self.session_prompt,
            self.launch_failure_states.borrow().get(&window.id).cloned(),
            self.windows.clone(),
            Rc::clone(&self.control_center_preferences),
            Rc::clone(&self.control_center_editor_interaction),
            self.apps.clone(),
        )
        .handle_event(window.frame, event, context)
    }

    fn topmost_window_at(desktop: &DesktopWindows, position: Point) -> Option<DesktopWindow> {
        let theme = Theme::current();
        desktop
            .windows
            .iter()
            .rev()
            .find(|desktop_window| {
                !desktop_window.minimized && window::contains(desktop_window, position, &theme)
            })
            .cloned()
    }

    fn move_dragged_window(&self, _bounds: Rect, drag: WindowDrag, pointer: Point) -> Option<Rect> {
        let delta_x = pointer.x - drag.pointer_origin.x;

        let delta_y = pointer.y - drag.pointer_origin.y;

        let previous = self.windows.with(|desktop| {
            desktop
                .windows
                .iter()
                .find(|window| window.id == drag.window)
                .map(|window| window.frame)
        })?;
        let x = drag.window_origin.x + delta_x;
        let y = drag.window_origin.y + delta_y;
        let next = Rect::new(x, y, previous.size.width, previous.size.height);

        if next == previous {
            return None;
        }

        self.windows.update_for_repaint(|desktop| {
            if let Some(window) = desktop
                .windows
                .iter_mut()
                .find(|window| window.id == drag.window)
            {
                window.frame = next;
            }
        });

        Some(previous.union(next).expanded(WINDOW_EFFECT_EXTENT))
    }

    fn window_effect_damage(&self, window_id: crate::window::WindowId) -> Option<Rect> {
        self.windows.with(|desktop| {
            desktop
                .windows
                .iter()
                .find(|window| window.id == window_id)
                .map(|window| window.frame.expanded(WINDOW_EFFECT_EXTENT))
        })
    }

    fn visible_windows_damage(&self) -> Option<Rect> {
        self.windows.with(|desktop| {
            desktop
                .windows
                .iter()
                .filter(|window| !window.minimized)
                .map(|window| window_reveal_damage(window.frame))
                .reduce(Rect::union)
        })
    }

    fn request_window_state_damage(
        before: Option<Rect>,
        after: Option<Rect>,
        context: &mut EventContext<'_>,
    ) {
        let dirty = match (before, after) {
            (Some(before), Some(after)) => Some(before.union(after)),
            (Some(dirty), None) | (None, Some(dirty)) => Some(dirty),
            (None, None) => None,
        };

        if let Some(dirty) = dirty {
            context.request_redraw_in(dirty);
        }
    }

    fn control_at(frame: Rect, position: Point) -> Option<WindowControl> {
        window_decoration::control_at_titlebar(window_decoration::title_bar_bounds(frame), position)
    }

    fn update_hovered_control(&self, position: Point) -> Option<Rect> {
        let (target, damage) = self.windows.with(|desktop| {
            let target = Self::topmost_window_at(desktop, position).and_then(|window| {
                window_decoration::control_at_titlebar(window.controls_bounds(), position)
                    .map(|control| (window.id, control))
            });
            let damage = desktop
                .windows
                .iter()
                .filter_map(|window| {
                    let expected = match target {
                        Some((id, control)) if id == window.id => Some(control),
                        _ => None,
                    };
                    (window.interaction.hovered != expected)
                        .then_some(window.frame.expanded(WINDOW_EFFECT_EXTENT))
                })
                .reduce(Rect::union);
            (target, damage)
        });

        if damage.is_some() {
            self.windows.update(|desktop| {
                desktop.set_hovered_control(target);
            });
        }

        damage
    }

    fn clear_interactions(&self) -> Option<Rect> {
        let damage = self.windows.with(|desktop| {
            desktop
                .windows
                .iter()
                .filter(|window| {
                    window.interaction.hovered.is_some() || window.interaction.pressed.is_some()
                })
                .map(|window| window.frame.expanded(WINDOW_EFFECT_EXTENT))
                .reduce(Rect::union)
        });

        if damage.is_some() {
            self.windows.update(|desktop| {
                desktop.clear_interactions();
            });
        }

        damage
    }

    fn desktop_work_area(&self, bounds: Rect) -> Rect {
        self.windows.with(|windows| desktop_area(bounds, windows.dock_always_visible))
    }

    fn resize_edge_at(frame: Rect, position: Point) -> Option<ResizeEdge> {
        let left = frame.origin.x;
        let top = frame.origin.y;
        let right = left + frame.size.width;
        let bottom = top + frame.size.height;

        let outer_left = left - RESIZE_HANDLE_OUTER_SIZE;

        let outer_top = top - RESIZE_HANDLE_OUTER_SIZE;

        let outer_right = right + RESIZE_HANDLE_OUTER_SIZE;

        let outer_bottom = bottom + RESIZE_HANDLE_OUTER_SIZE;

        if position.x < outer_left
            || position.x > outer_right
            || position.y < outer_top
            || position.y > outer_bottom
        {
            return None;
        }

        let in_left_band =
            position.x >= outer_left && position.x <= left + RESIZE_HANDLE_INNER_SIZE;

        let in_right_band =
            position.x >= right - RESIZE_HANDLE_INNER_SIZE && position.x <= outer_right;

        let in_top_band = position.y >= outer_top && position.y <= top + RESIZE_HANDLE_INNER_SIZE;

        let in_bottom_band =
            position.y >= bottom - RESIZE_HANDLE_INNER_SIZE && position.y <= outer_bottom;

        let top_left = (in_left_band && position.y <= top + RESIZE_CORNER_LENGTH)
            || (in_top_band && position.x <= left + RESIZE_CORNER_LENGTH);

        let top_right = (in_right_band && position.y <= top + RESIZE_CORNER_LENGTH)
            || (in_top_band && position.x >= right - RESIZE_CORNER_LENGTH);

        let bottom_left = (in_left_band && position.y >= bottom - RESIZE_CORNER_LENGTH)
            || (in_bottom_band && position.x <= left + RESIZE_CORNER_LENGTH);

        let bottom_right = (in_right_band && position.y >= bottom - RESIZE_CORNER_LENGTH)
            || (in_bottom_band && position.x >= right - RESIZE_CORNER_LENGTH);

        if top_left {
            return Some(ResizeEdge::TopLeft);
        }

        if top_right {
            return Some(ResizeEdge::TopRight);
        }

        if bottom_left {
            return Some(ResizeEdge::BottomLeft);
        }

        if bottom_right {
            return Some(ResizeEdge::BottomRight);
        }

        if in_left_band {
            return Some(ResizeEdge::Left);
        }

        if in_right_band {
            return Some(ResizeEdge::Right);
        }

        if in_top_band {
            return Some(ResizeEdge::Top);
        }

        if in_bottom_band {
            return Some(ResizeEdge::Bottom);
        }

        None
    }

    fn cursor_for_resize_edge(edge: ResizeEdge) -> CursorIcon {
        match edge {
            ResizeEdge::Left | ResizeEdge::Right => CursorIcon::EwResize,

            ResizeEdge::Top | ResizeEdge::Bottom => CursorIcon::NsResize,

            ResizeEdge::TopLeft | ResizeEdge::BottomRight => CursorIcon::NwseResize,

            ResizeEdge::TopRight | ResizeEdge::BottomLeft => CursorIcon::NeswResize,
        }
    }

    fn topmost_resize_window_at(
        desktop: &DesktopWindows,
        position: Point,
    ) -> Option<(DesktopWindow, ResizeEdge)> {
        desktop.windows.iter().rev().find_map(|window| {
            if window.minimized || !window.resizable || window.restore_frame.is_some() {
                return None;
            }

            Self::resize_edge_at(window.frame, position).map(|edge| (window.clone(), edge))
        })
    }

    fn update_resize_cursor(
        &self,
        position: Point,
        context: &mut EventContext<'_>,
    ) -> Option<ResizeEdge> {
        let edge = self.windows.with(|desktop| {
            Self::topmost_resize_window_at(desktop, position).map(|(_, edge)| edge)
        });

        let cursor = match edge {
            Some(edge) => Self::cursor_for_resize_edge(edge),

            None => CursorIcon::Default,
        };

        context.set_cursor(cursor);

        edge
    }

    fn resize_window(&self, bounds: Rect, resize: WindowResize, pointer: Point) -> Option<Rect> {
        let delta_x = pointer.x - resize.pointer_origin.x;

        let delta_y = pointer.y - resize.pointer_origin.y;

        let work_area = self.desktop_work_area(bounds);

        let work_left = work_area.origin.x;

        let work_top = work_area.origin.y;

        let work_right = work_area.origin.x + work_area.size.width;

        let work_bottom = work_area.origin.y + work_area.size.height;

        let start_left = resize.frame_origin.x;

        let start_top = resize.frame_origin.y;

        let start_right = resize.frame_origin.x + resize.frame_size.width;

        let start_bottom = resize.frame_origin.y + resize.frame_size.height;

        let resize_left = matches!(
            resize.edge,
            ResizeEdge::Left | ResizeEdge::TopLeft | ResizeEdge::BottomLeft
        );

        let resize_right = matches!(
            resize.edge,
            ResizeEdge::Right | ResizeEdge::TopRight | ResizeEdge::BottomRight
        );

        let resize_top = matches!(
            resize.edge,
            ResizeEdge::Top | ResizeEdge::TopLeft | ResizeEdge::TopRight
        );

        let resize_bottom = matches!(
            resize.edge,
            ResizeEdge::Bottom | ResizeEdge::BottomLeft | ResizeEdge::BottomRight
        );

        let mut left = start_left;
        let mut top = start_top;
        let mut right = start_right;
        let mut bottom = start_bottom;

        if resize_left {
            let maximum_left = (start_right - MINIMUM_WINDOW_WIDTH).max(work_left);

            left = (start_left + delta_x).clamp(work_left, maximum_left);
        }

        if resize_right {
            let minimum_right = (start_left + MINIMUM_WINDOW_WIDTH).min(work_right);

            right = (start_right + delta_x).clamp(minimum_right, work_right);
        }

        if resize_top {
            let maximum_top = (start_bottom - MINIMUM_WINDOW_HEIGHT).max(work_top);

            top = (start_top + delta_y).clamp(work_top, maximum_top);
        }

        if resize_bottom {
            let minimum_bottom = (start_top + MINIMUM_WINDOW_HEIGHT).min(work_bottom);

            bottom = (start_bottom + delta_y).clamp(minimum_bottom, work_bottom);
        }

        let width = (right - left).max(MINIMUM_WINDOW_WIDTH);

        let height = (bottom - top).max(MINIMUM_WINDOW_HEIGHT);

        let next = Rect::new(left, top, width, height);
        let previous = self.windows.with(|desktop| {
            desktop
                .windows
                .iter()
                .find(|window| {
                    window.id == resize.window && window.resizable && window.restore_frame.is_none()
                })
                .map(|window| window.frame)
        })?;

        if next == previous {
            return None;
        }

        self.windows.update_for_repaint(|desktop| {
            if let Some(window) = desktop
                .windows
                .iter_mut()
                .find(|window| window.id == resize.window)
            {
                window.frame = next;
            }
        });

        Some(previous.union(next).expanded(WINDOW_EFFECT_EXTENT))
    }
}

impl<C> View for WindowLayer<C>
where
    C: View,
{
    fn measure(&self, constraints: Constraints, context: &mut MeasureContext<'_>) -> Size {
        self.content.measure(constraints, context)
    }

    fn paint(&self, bounds: Rect, context: &mut PaintContext<'_>) {
        self.content.paint(bounds, context);

        // New remote windows are registered during the desktop paint above.
        // Fit them before their first visible frame, then promptly notify the
        // application of any resized surface on the next paint.
        let pinned = self.windows.with(|windows| windows.dock_always_visible);
        let work_area = window_work_area(bounds, pinned);
        if self
            .windows
            .with(|desktop| desktop.needs_work_area_fit(work_area))
        {
            let mut changed = false;
            self.windows.update(|desktop| {
                changed = desktop.fit_new_windows(work_area);
                let maximized = desktop_area(bounds, pinned);
                for window in &mut desktop.windows {
                    if window.restore_frame.is_some() && window.frame != maximized {
                        window.frame = maximized;
                        changed = true;
                    }
                }
            });
            if changed {
                context.request_redraw_in_at(bounds, Instant::now());
            }
        }

        self.windows.with(|desktop| {
            self.test_window_states.borrow_mut().retain(|id, _| {
                desktop
                    .windows
                    .iter()
                    .any(|window| window.id == *id && window.renderer == crate::apps::TEST_ENTRY)
            });

            self.launch_failure_states.borrow_mut().retain(|id, _| {
                desktop.windows.iter().any(|window| {
                    window.id == *id && window.renderer == crate::apps::LAUNCH_FAILURE_ENTRY
                })
            });

            for desktop_window in &desktop.windows {
                if desktop_window.minimized || desktop_window.externally_composited() {
                    continue;
                }

                let focused = desktop.focused == Some(desktop_window.id);
                let ready = {
                    #[cfg(target_os = "linux")]
                    { !desktop_window.renderer.starts_with("host-preview:") ||
                        crate::platform::linux::preview::surface(&desktop_window.renderer)
                            .is_some_and(|surface| surface.borrow().has_frame) }
                    #[cfg(not(target_os = "linux"))]
                    { true }
                };
                let now = Instant::now();
                let immediate = context.theme.motion.standard.duration.is_zero();
                let (opacity, active) =
                    desktop.opening_opacity(desktop_window.id, ready, immediate, now);
                let opacity = f32::from(opacity) / 255.0;
                if active {
                    context.request_redraw_in_at(
                        window_reveal_damage(desktop_window.frame),
                        now + viewkit::animation::DEFAULT_FRAME_INTERVAL,
                    );
                }
                let transform = viewkit::draw_command::PaintTransform {
                    anchor: desktop_window.frame.origin,
                    scale: 1.0,
                    offset: Point::new(0.0, WINDOW_REVEAL_TRAVEL * (1.0 - opacity)),
                    opacity,
                };

                context.with_presentation(transform, true, |context| window::view(
                    desktop_window,
                    focused,
                    self.test_state(desktop_window),
                    &self.session_prompt,
                    self.launch_failure_states
                        .borrow()
                        .get(&desktop_window.id)
                        .cloned(),
                    self.windows.clone(),
                    Rc::clone(&self.control_center_preferences),
                    Rc::clone(&self.control_center_editor_interaction),
                    self.apps.clone(),
                )
                .paint(desktop_window.frame, context));
            }
        });
    }

    fn handle_event(
        &self,
        bounds: Rect,
        event: &ViewEvent,
        context: &mut EventContext<'_>,
    ) -> EventResult {
        if let ViewEvent::KeyPressed { key, modifiers } = event {
            let command = if modifiers.shortcut() {
                match key {
                    Key::Character(character) if character.eq_ignore_ascii_case(&'m') => {
                        Some(WindowKeyboardCommand::Minimize)
                    }
                    Key::Character(character) if character.eq_ignore_ascii_case(&'w') => {
                        Some(WindowKeyboardCommand::Close)
                    }
                    _ => None,
                }
            } else if modifiers.alt() && *key == Key::Tab {
                Some(WindowKeyboardCommand::Cycle)
            } else {
                None
            };

            if let Some(command) = command {
                let before = self.visible_windows_damage();
                let mut changed = false;
                self.windows.update(|desktop| match command {
                    WindowKeyboardCommand::Minimize => {
                        if let Some(window) = desktop.focused {
                            desktop.minimize(window);
                            changed = true;
                        }
                    }
                    WindowKeyboardCommand::Close => {
                        if let Some(window) = desktop.focused {
                            desktop.close(window);
                            changed = true;
                        }
                    }
                    WindowKeyboardCommand::Cycle => changed = desktop.focus_next_visible(),
                });

                if changed {
                    Self::request_window_state_damage(
                        before,
                        self.visible_windows_damage(),
                        context,
                    );
                }
                return EventResult::Consumed;
            }
        }

        /*
         * リサイズ操作中。
         */
        if let Some(resize) = self.resize.get() {
            return match event {
                ViewEvent::PointerMoved { position } => {
                    context.set_cursor(Self::cursor_for_resize_edge(resize.edge));

                    if let Some(dirty) = self.resize_window(bounds, resize, *position) {
                        context.request_redraw_in(dirty);
                    }

                    EventResult::Consumed
                }

                ViewEvent::PointerReleased {
                    position,
                    button: PointerButton::Primary,
                } => {
                    let dirty = self.window_effect_damage(resize.window);
                    self.resize.set(None);

                    self.update_resize_cursor(*position, context);

                    if let Some(dirty) = dirty {
                        context.request_redraw_in(dirty);
                    }

                    EventResult::Consumed
                }

                ViewEvent::PointerLeft | ViewEvent::FocusChanged { focused: false } => {
                    let dirty = self.window_effect_damage(resize.window);
                    self.resize.set(None);

                    context.set_cursor(CursorIcon::Default);

                    if let Some(dirty) = dirty {
                        context.request_redraw_in(dirty);
                    }

                    EventResult::Consumed
                }

                _ => EventResult::Consumed,
            };
        }

        /*
         * ウィンドウ移動中。
         */
        if let Some(drag) = self.drag.get() {
            return match event {
                ViewEvent::PointerMoved { position } => {
                    context.set_cursor(CursorIcon::Default);

                    if let Some(dirty) = self.move_dragged_window(bounds, drag, *position) {
                        context.request_redraw_in(dirty);
                    }

                    EventResult::Consumed
                }

                ViewEvent::PointerReleased {
                    position,
                    button: PointerButton::Primary,
                } => {
                    let dirty = self.window_effect_damage(drag.window);
                    self.drag.set(None);

                    self.update_resize_cursor(*position, context);

                    if let Some(dirty) = dirty {
                        context.request_redraw_in(dirty);
                    }

                    EventResult::Consumed
                }

                ViewEvent::PointerLeft | ViewEvent::FocusChanged { focused: false } => {
                    let dirty = self.window_effect_damage(drag.window);
                    self.drag.set(None);

                    context.set_cursor(CursorIcon::Default);

                    if let Some(dirty) = dirty {
                        context.request_redraw_in(dirty);
                    }

                    EventResult::Consumed
                }

                _ => EventResult::Consumed,
            };
        }

        match event {
            ViewEvent::PointerMoved { position } => {
                let resize_edge = self.update_resize_cursor(*position, context);

                if let Some(dirty) = self.update_hovered_control(*position) {
                    context.request_redraw_in(dirty);
                }

                let hovered_window = self.windows.with(|desktop| {
                    Self::topmost_window_at(desktop, *position).map(|window| {
                        let focused = desktop.focused == Some(window.id);
                        (window, focused)
                    })
                });

                if resize_edge.is_some() {
                    EventResult::Consumed
                } else if let Some((window, focused)) = hovered_window {
                    self.dispatch_window_event(&window, focused, event, context);
                    EventResult::Consumed
                } else {
                    self.content.handle_event(bounds, event, context)
                }
            }

            ViewEvent::PointerPressed {
                position,
                button: PointerButton::Primary,
            } => {
                /*
                 * リサイズ領域は通常の
                 * 角丸ヒットテストより先に調べる。
                 */
                let resize_target = self
                    .windows
                    .with(|desktop| Self::topmost_resize_window_at(desktop, *position));

                if let Some((resize_window, edge)) = resize_target {
                    let before = self.visible_windows_damage();
                    context.set_cursor(Self::cursor_for_resize_edge(edge));

                    self.windows.update(|desktop| {
                        desktop.focus(resize_window.id);

                        desktop.clear_pressed_controls();
                    });

                    self.resize.set(Some(WindowResize {
                        window: resize_window.id,

                        edge,

                        pointer_origin: *position,

                        frame_origin: resize_window.frame.origin,

                        frame_size: resize_window.frame.size,
                    }));

                    self.drag.set(None);

                    Self::request_window_state_damage(
                        before,
                        self.visible_windows_damage(),
                        context,
                    );

                    return EventResult::Consumed;
                }

                context.set_cursor(CursorIcon::Default);

                let hit_window = self
                    .windows
                    .with(|desktop| Self::topmost_window_at(desktop, *position));

                let Some(hit_window) = hit_window else {
                    let is_desktop_area = position.y >= bounds.origin.y + DESKTOP_TOP_INSET;

                    /*
                     * トップバーを押したときは
                     * Window関連Stateを変更しない。
                     */
                    if is_desktop_area {
                        let changed = self.windows.with(|desktop| {
                            desktop.focused.is_some()
                                || desktop.windows.iter().any(|window| {
                                    window.interaction.hovered.is_some()
                                        || window.interaction.pressed.is_some()
                                })
                        });

                        if changed {
                            let before = self.visible_windows_damage();
                            self.windows.update(|desktop| {
                                desktop.focused = None;

                                desktop.clear_interactions();
                            });

                            Self::request_window_state_damage(
                                before,
                                self.visible_windows_damage(),
                                context,
                            );
                        }
                    }

                    return self.content.handle_event(bounds, event, context);
                };

                let control =
                    window_decoration::control_at_titlebar(hit_window.controls_bounds(), *position);
                let before = self.visible_windows_damage();

                self.windows.update(|desktop| {
                    desktop.focus(hit_window.id);

                    desktop.clear_pressed_controls();

                    if let Some(control) = control {
                        desktop.press_control(hit_window.id, control);
                    }
                });

                let in_title_bar = hit_window.controls_bounds().contains(*position);

                if control.is_none() && in_title_bar && hit_window.restore_frame.is_none() {
                    self.drag.set(Some(WindowDrag {
                        window: hit_window.id,

                        pointer_origin: *position,

                        window_origin: hit_window.frame.origin,
                    }));

                    self.resize.set(None);
                }

                Self::request_window_state_damage(before, self.visible_windows_damage(), context);

                if control.is_none() && !in_title_bar {
                    self.dispatch_window_event(&hit_window, true, event, context);
                }

                EventResult::Consumed
            }

            ViewEvent::PointerReleased {
                position,
                button: PointerButton::Primary,
            } => {
                let pressed = self.windows.with(|desktop| {
                    desktop.windows.iter().find_map(|window| {
                        window
                            .interaction
                            .pressed
                            .map(|control| (window.id, control, window.controls_bounds()))
                    })
                });

                if let Some((window_id, pressed_control, frame)) = pressed {
                    let before = self.visible_windows_damage();
                    let released_control = window_decoration::control_at_titlebar(frame, *position);

                    let activate = released_control == Some(pressed_control);

                    let work_area = self.desktop_work_area(bounds);

                    self.windows.update(|desktop| {
                        desktop.clear_pressed_controls();

                        if !activate {
                            return;
                        }

                        match pressed_control {
                            WindowControl::Minimize => {
                                desktop.minimize(window_id);
                            }

                            WindowControl::Maximize => {
                                desktop.toggle_maximize(window_id, work_area);
                            }

                            WindowControl::Close => {
                                desktop.close(window_id);
                            }
                        }
                    });

                    let _ = self.update_hovered_control(*position);

                    self.update_resize_cursor(*position, context);

                    Self::request_window_state_damage(
                        before,
                        self.visible_windows_damage(),
                        context,
                    );

                    return EventResult::Consumed;
                }

                let resize_edge = self.update_resize_cursor(*position, context);

                let hovered_window = self.windows.with(|desktop| {
                    Self::topmost_window_at(desktop, *position).map(|window| {
                        let focused = desktop.focused == Some(window.id);
                        (window, focused)
                    })
                });

                if resize_edge.is_some() {
                    EventResult::Consumed
                } else if let Some((window, focused)) = hovered_window {
                    self.dispatch_window_event(&window, focused, event, context);
                    EventResult::Consumed
                } else {
                    self.content.handle_event(bounds, event, context)
                }
            }

            ViewEvent::PointerLeft | ViewEvent::FocusChanged { focused: false } => {
                context.set_cursor(CursorIcon::Default);

                if let Some(dirty) = self.clear_interactions() {
                    context.request_redraw_in(dirty);
                }

                let windows = self.windows.with(|desktop| {
                    desktop
                        .windows
                        .iter()
                        .filter(|window| !window.minimized)
                        .cloned()
                        .map(|window| {
                            let focused = desktop.focused == Some(window.id);
                            (window, focused)
                        })
                        .collect::<Vec<_>>()
                });
                for (window, focused) in windows {
                    self.dispatch_window_event(&window, focused, event, context);
                }

                self.content.handle_event(bounds, event, context)
            }

            _ => {
                if let Some(position) = event.position() {
                    let (resize_hit, window_hit) = self.windows.with(|desktop| {
                        (
                            Self::topmost_resize_window_at(desktop, position).is_some(),
                            Self::topmost_window_at(desktop, position).map(|window| {
                                let focused = desktop.focused == Some(window.id);
                                (window, focused)
                            }),
                        )
                    });

                    if resize_hit {
                        return EventResult::Consumed;
                    }

                    if let Some((window, focused)) = window_hit {
                        self.dispatch_window_event(&window, focused, event, context);
                        return EventResult::Consumed;
                    }
                } else {
                    let focused_window = self.windows.with(|desktop| {
                        desktop
                            .focused
                            .and_then(|id| desktop.windows.iter().find(|window| window.id == id))
                            .cloned()
                    });
                    if let Some(window) = focused_window {
                        return self.dispatch_window_event(&window, true, event, context);
                    }
                }

                self.content.handle_event(bounds, event, context)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use viewkit::{draw_command::DisplayList, typography::TextMeasurer};

    struct StatusProbe(Rc<Cell<usize>>);
    impl View for StatusProbe {
        fn measure(&self, c: Constraints, _: &mut MeasureContext<'_>) -> Size {
            c.constrain(Size::new(1280.0, 800.0))
        }
        fn paint(&self, _: Rect, _: &mut PaintContext<'_>) {}
        fn handle_event(&self, _: Rect, _: &ViewEvent, _: &mut EventContext<'_>) -> EventResult {
            self.0.set(self.0.get() + 1);
            EventResult::Ignored
        }
    }

    #[test]
    fn windows_reach_screen_top_survive_paint_and_take_input_before_status_area() {
        let bounds = Rect::new(0.0, 0.0, 1280.0, 800.0);
        let mut desktop = DesktopWindows::default();
        let (id, _) =
            desktop.open_test(crate::platform::ProcessId(1), "Test".into(), 640, 480, true);
        desktop.fit_new_windows(window_work_area(bounds, true));
        let origin = desktop.windows[0].frame.origin;
        let calls = Rc::new(Cell::new(0));
        let layer = WindowLayer::new(
            StatusProbe(calls.clone()),
            State::new(desktop),
            State::new(None),
            State::new(None),
            Rc::new(RefCell::new(HashMap::new())),
            Default::default(),
            Rc::new(RefCell::new(HashMap::new())),
            Rc::new(RefCell::new(ControlCenterPreferences::default())),
            Rc::new(RefCell::new(
                super::super::control_center_editor::ControlCenterEditorInteraction::default(),
            )),
            State::new(Vec::new()),
        );
        layer.move_dragged_window(
            bounds,
            WindowDrag {
                window: id,
                pointer_origin: origin,
                window_origin: origin,
            },
            Point::new(origin.x, 0.0),
        );
        assert_eq!(layer.windows.get().windows[0].frame.origin.y, 0.0);
        let theme = Theme::current();
        let mut measurer = TextMeasurer::new();
        let mut list = DisplayList::new();
        layer.paint(
            bounds,
            &mut PaintContext::new(&mut list, &theme, &theme.typography, &mut measurer),
        );
        assert_eq!(layer.windows.get().windows[0].frame.origin.y, 0.0);
        let mut context = EventContext::new(&theme, &theme.typography, &mut measurer);
        layer.handle_event(
            bounds,
            &ViewEvent::PointerMoved {
                position: Point::new(origin.x + 100.0, 20.0),
            },
            &mut context,
        );
        assert_eq!(
            calls.get(),
            0,
            "covered StatusArea must not receive pointer input"
        );
        layer.handle_event(
            bounds,
            &ViewEvent::PointerMoved {
                position: Point::new(100.0, 20.0),
            },
            &mut context,
        );
        assert_eq!(calls.get(), 1, "uncovered StatusArea remains interactive");
        for destination in [Point::new(-200.0, -100.0), Point::new(1100.0, 700.0)] {
            layer.move_dragged_window(
                bounds,
                WindowDrag {
                    window: id,
                    pointer_origin: origin,
                    window_origin: origin,
                },
                destination,
            );
            for _ in 0..2 {
                list.clear();
                layer.paint(
                    bounds,
                    &mut PaintContext::new(&mut list, &theme, &theme.typography, &mut measurer),
                );
                assert_eq!(layer.windows.get().windows[0].frame.origin, destination);
                assert!(
                    !layer
                        .windows
                        .get()
                        .needs_work_area_fit(window_work_area(bounds, true))
                );
            }
        }
        layer.resize_window(
            bounds,
            WindowResize {
                window: id,
                edge: ResizeEdge::Top,
                pointer_origin: Point::new(origin.x, 100.0),
                frame_origin: Point::new(origin.x, 100.0),
                frame_size: Size::new(640.0, 480.0),
            },
            Point::new(origin.x, -100.0),
        );
        assert_eq!(layer.windows.get().windows[0].frame.origin.y, 0.0);
        layer.windows.update(|desktop| {
            desktop.toggle_maximize(id, desktop_area(bounds, desktop.dock_always_visible))
        });
        assert_eq!(layer.windows.get().windows[0].frame, desktop_area(bounds, true));
        // The complete button cells meet the display edges; aiming at the
        // symbol itself is unnecessary, including the very top-right pixel.
        let start = bounds.origin.x + bounds.size.width - window_decoration::CONTROLS_WIDTH;
        for (point, control) in [
            (Point::new(1279.0, 0.0), WindowControl::Close),
            (Point::new(1279.0, 20.0), WindowControl::Close),
            (
                Point::new(
                    start + window_decoration::CONTROL_WIDTH * 1.5 + window_decoration::CONTROL_GAP,
                    0.0,
                ),
                WindowControl::Maximize,
            ),
            (
                Point::new(start + window_decoration::CONTROL_WIDTH * 0.5, 0.0),
                WindowControl::Minimize,
            ),
        ] {
            assert_eq!(
                WindowLayer::<StatusProbe>::control_at(bounds, point),
                Some(control)
            );
            assert!(
                WindowLayer::<StatusProbe>::topmost_resize_window_at(&layer.windows.get(), point)
                    .is_none()
            );
        }
    }

    #[test]
    fn new_windows_leave_the_status_bar_visible() {
        let screen = Rect::new(10.0, 20.0, 1280.0, 800.0);
        for pinned in [true, false] {
            let area = window_work_area(screen, pinned);
            assert_eq!(area.origin.y, screen.origin.y + DESKTOP_TOP_INSET + super::super::status_area::OVERLAP_MARGIN);
            let dock = if pinned { super::super::desktop_metrics::DOCK_HEIGHT } else { 0.0 };
            assert!(area.origin.y + area.size.height <= screen.origin.y + screen.size.height - dock);
        }
    }

    #[test]
    fn initial_work_area_stays_inside_even_a_small_display() {
        for display in [
            Rect::new(0.0, 0.0, 1280.0, 800.0),
            Rect::new(10.0, 20.0, 40.0, 40.0),
        ] {
            let area = window_work_area(display, true);
            assert!(area.size.width > 0.0 && area.size.height > 0.0);
            assert!(area.origin.x >= display.origin.x && area.origin.y >= display.origin.y);
            assert!(area.origin.x + area.size.width <= display.origin.x + display.size.width);
            assert!(area.origin.y + area.size.height <= display.origin.y + display.size.height);
        }
    }
}
