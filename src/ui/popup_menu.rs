use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Instant,
};

use viewkit::{
    animation::VisibilityTransition,
    draw_command::PaintTransform,
    event::{EventContext, EventResult, ViewEvent},
    platform::PointerButton,
    prelude::*,
    view::{Constraints, MeasureContext, PaintContext},
};

#[derive(Default)]
pub(crate) struct PopupMenuInteraction {
    transition: RefCell<VisibilityTransition>,
    presented: Cell<Option<PaintTransform>>,
    pub(super) session_prompt: super::session_end::Controls,
    pub(super) items: super::menu::ItemInteractions,
}

fn presentation(bounds: Rect, amount: f32, closed_scale: f32) -> PaintTransform {
    PaintTransform {
        anchor: bounds.origin,
        scale: closed_scale + (1.0 - closed_scale) * amount,
        offset: Point::new(0.0, 0.0),
        opacity: amount,
    }
}

pub(super) fn logical_event(event: &ViewEvent, transform: PaintTransform) -> ViewEvent {
    let mut event = event.clone();
    match &mut event {
        ViewEvent::PointerMoved { position }
        | ViewEvent::PointerPressed { position, .. }
        | ViewEvent::PointerReleased { position, .. }
        | ViewEvent::PointerFocusRequested { position }
        | ViewEvent::Scroll { position, .. } => *position = transform.inverse_point(*position),
        ViewEvent::FileDragEntered { position, .. } | ViewEvent::FileDropped { position, .. } => {
            *position = position.map(|point| transform.inverse_point(point));
        }
        _ => {}
    }
    event
}

pub(crate) struct PopupMenu<C> {
    content: C,
    menu: Menu,

    pub(super) notification_open: Option<State<bool>>,
    pub(super) windows: Option<State<crate::window::DesktopWindows>>,
    open: State<bool>,
    control_center_open: State<bool>,
    interaction: Rc<PopupMenuInteraction>,

    trigger_frame: Rect,
}

impl<C> PopupMenu<C>
where
    C: View,
{
    pub(crate) fn new(
        content: C,
        menu: Menu,
        open: State<bool>,
        control_center_open: State<bool>,
        interaction: Rc<PopupMenuInteraction>,
    ) -> Self {
        Self {
            content,
            notification_open: None,
            windows: None,
            menu,
            open,
            control_center_open,
            interaction,

            trigger_frame: {
                use viewkit::theme::component_metrics::status::{LOGO_TARGET, TRIGGER_INSET};
                Rect::new(TRIGGER_INSET, TRIGGER_INSET, LOGO_TARGET, LOGO_TARGET)
            },
        }
    }

    fn absolute_frame(bounds: Rect, frame: Rect) -> Rect {
        Rect::new(
            bounds.origin.x + frame.origin.x,
            bounds.origin.y + frame.origin.y,
            frame.size.width,
            frame.size.height,
        )
    }

    fn menu_bounds(&self, bounds: Rect, context: &mut MeasureContext<'_>) -> Rect {
        use super::desktop_metrics::{LOGO_INSET, OS_MENU_TOP, OS_MENU_WIDTH};

        let menu_size = self.menu.measure(
            Constraints::loose(Size::new(f32::INFINITY, f32::INFINITY)), context,
        );
        let max_width = (bounds.size.width - LOGO_INSET * 2.0).max(0.0)
            .min(context.theme.layout.content_max_width);
        let width = menu_size.width.max(OS_MENU_WIDTH).min(max_width);
        let max_height = (bounds.size.height - OS_MENU_TOP - LOGO_INSET).max(0.0);
        let height = self.menu.measure(
            Constraints::new(Size::new(width, 0.0), Size::new(width, max_height)), context,
        ).height;
        Rect::new(bounds.origin.x + LOGO_INSET, bounds.origin.y + OS_MENU_TOP, width, height)
    }

    fn redraw_frame(&self, bounds: Rect, menu: Rect, theme: &Theme) -> Rect {
        let margin = theme.surface.shadow_outset(&theme.shadows) + 2.0;
        Self::absolute_frame(bounds, self.trigger_frame).union(menu.expanded(margin))
    }
}

impl<C> View for PopupMenu<C>
where
    C: View,
{
    fn measure(&self, constraints: Constraints, context: &mut MeasureContext<'_>) -> Size {
        self.content.measure(constraints, context)
    }

    fn paint(&self, bounds: Rect, context: &mut PaintContext<'_>) {
        self.content.paint(bounds, context);

        let open = self.open.get();
        let (amount, next) = self.interaction.transition.borrow_mut().sample(
            open,
            if open {
                context.theme.motion.menu
            } else {
                context.theme.motion.menu_dismiss
            },
            Instant::now(),
        );
        if amount <= 0.0 && next.is_none() {
            self.interaction.presented.set(None);
            return;
        }
        let menu_bounds = self.menu_bounds(bounds, &mut MeasureContext {
            theme: context.theme,
            typography: context.typography,
            text_measurer: context.text_measurer,
        });
        if let Some(deadline) = next {
            context.request_redraw_in_at(self.redraw_frame(bounds, menu_bounds, context.theme), deadline);
        }
        let transform = presentation(menu_bounds, amount, context.theme.motion.menu_closed_scale);
        self.interaction.presented.set(Some(transform));
        if amount <= 0.0 {
            return;
        }
        context.with_presentation(transform, open, |context| {
            self.menu.paint(menu_bounds, context)
        });
    }

    fn handle_event(
        &self,
        bounds: Rect,
        event: &ViewEvent,
        context: &mut EventContext<'_>,
    ) -> EventResult {
        // Hand off keyboard capture from the system menu to its confirmation.
        // An accepted action is dispatched during the next platform refresh.
        let capture = || self.open.get() || self.windows.as_ref().is_some_and(|windows| {
            windows.with(|d| d.session_prompt.as_ref().is_some_and(|p| {
                d.focused == Some(p.id) && p.pending.is_none()
            }))
        });
        let was_open = capture();
        let result = self.handle_input(bounds, event, context);
        let is_open = capture();
        if was_open != is_open {
            context.set_keyboard_capture(is_open || self.control_center_open.get()
                || self.notification_open.as_ref().is_some_and(|open| open.get()));
        }
        result
    }
}

impl<C: View> PopupMenu<C> {
    fn handle_input(
        &self,
        bounds: Rect,
        event: &ViewEvent,
        context: &mut EventContext<'_>,
    ) -> EventResult {
        if !self.open.get() {
            let result = self.content.handle_event(bounds, event, context);
            if self.open.get() {
                self.interaction.items.reset();
                let menu_bounds = self.menu_bounds(bounds, &mut context.measure_context());
                self.menu.handle_event(menu_bounds, &ViewEvent::FocusVisibilityChanged {
                    visible: context.focus_visible(),
                }, context);
                context.request_redraw_in(self.redraw_frame(bounds, menu_bounds, context.theme()));
            }
            return result;
        }

        let menu_bounds = self.menu_bounds(bounds, &mut context.measure_context());

        let trigger_bounds = Self::absolute_frame(bounds, self.trigger_frame);
        let transform = self.interaction.presented.get().unwrap_or_else(|| {
            presentation(menu_bounds, 1.0, context.theme().motion.menu_closed_scale)
        });
        let menu_event = logical_event(event, transform);

        match event {
            ViewEvent::KeyPressed {
                key: Key::Escape, ..
            } => {
                self.open.set(false);
                context.request_redraw_in(self.redraw_frame(bounds, menu_bounds, context.theme()));
                EventResult::Consumed
            }

            ViewEvent::FocusChanged { focused: false } | ViewEvent::KeyboardCaptureDenied => {
                self.open.set(false);
                context.request_redraw_in(self.redraw_frame(bounds, menu_bounds, context.theme()));
                EventResult::Consumed
            }

            ViewEvent::PointerFocusRequested { .. } => EventResult::Consumed,
            ViewEvent::FocusVisibilityChanged { .. }
            | ViewEvent::KeyboardFocusRequested { .. } | ViewEvent::KeyPressed { .. } => self
                .menu
                .handle_event(menu_bounds, &menu_event, context)
                .merge(EventResult::Consumed),

            ViewEvent::PointerMoved { position } => {
                if self.menu.contains(
                    menu_bounds,
                    transform.inverse_point(*position),
                    context.theme(),
                ) {
                    let result = self.menu.handle_event(menu_bounds, &menu_event, context);

                    return result.merge(EventResult::Consumed);
                }

                if trigger_bounds.contains(*position) {
                    return self.content.handle_event(bounds, event, context);
                }

                self.menu.handle_event(menu_bounds, &menu_event, context);

                EventResult::Consumed
            }

            ViewEvent::PointerPressed {
                position,
                button: PointerButton::Primary,
            } => {
                if self.menu.contains(
                    menu_bounds,
                    transform.inverse_point(*position),
                    context.theme(),
                ) {
                    return self
                        .menu
                        .handle_event(menu_bounds, &menu_event, context)
                        .merge(EventResult::Consumed);
                }

                if trigger_bounds.contains(*position) {
                    return self.content.handle_event(bounds, event, context);
                }

                if position.y < bounds.origin.y + super::desktop_metrics::SYSTEM_HEIGHT {
                    return self.content.handle_event(bounds, event, context);
                }
                self.open.set(false);
                context.request_redraw_in(self.redraw_frame(bounds, menu_bounds, context.theme()));
                EventResult::Consumed
            }

            ViewEvent::PointerReleased {
                position,
                button: PointerButton::Primary,
            } => {
                if self.menu.contains(
                    menu_bounds,
                    transform.inverse_point(*position),
                    context.theme(),
                ) {
                    let result = self.menu.handle_event(menu_bounds, &menu_event, context);

                    if !self.open.get() {
                        context.request_redraw_in(self.redraw_frame(bounds, menu_bounds, context.theme()));
                    }

                    return result.merge(EventResult::Consumed);
                }

                if trigger_bounds.contains(*position) {
                    return self.content.handle_event(bounds, event, context);
                }

                if position.y < bounds.origin.y + super::desktop_metrics::SYSTEM_HEIGHT {
                    return self.content.handle_event(bounds, event, context);
                }
                EventResult::Consumed
            }

            ViewEvent::PointerLeft => self
                .menu
                .handle_event(menu_bounds, &menu_event, context)
                .merge(EventResult::Consumed),

            _ => {
                if let Some(position) = event.position() {
                    if self.menu.contains(
                        menu_bounds,
                        transform.inverse_point(position),
                        context.theme(),
                    ) {
                        return self
                            .menu
                            .handle_event(menu_bounds, &menu_event, context)
                            .merge(EventResult::Consumed);
                    }
                }

                EventResult::Consumed
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use viewkit::{
        accessibility::AccessibilityNode, draw_command::DisplayList, theme::Theme,
        typography::TextMeasurer, view::RedrawSchedule,
    };

    #[test]
    fn closing_keeps_painting_but_releases_focus_and_final_frame_disappears() {
        let theme = Theme::current();
        let open = State::new(true);
        let interaction = Rc::new(PopupMenuInteraction::default());
        let now = Instant::now();
        // Start well in the past so the first assertion is independent of wall-clock speed.
        interaction.transition.borrow_mut().sample(
            true,
            theme.motion.menu,
            now - theme.motion.menu.duration * 2,
        );
        let popup = PopupMenu::new(
            Rectangle::new(),
            Menu::new().compact().item(MenuItem::new("Example")),
            open.clone(),
            State::new(false),
            Rc::clone(&interaction),
        );
        let bounds = Rect::new(0.0, 0.0, 800.0, 600.0);
        let mut measurer = TextMeasurer::new();
        let paint = |list: &mut DisplayList,
                     nodes: &mut Vec<AccessibilityNode>,
                     schedule: &mut RedrawSchedule,
                     measurer: &mut TextMeasurer| {
            popup.paint(
                bounds,
                &mut PaintContext::new(list, &theme, &theme.typography, measurer)
                    .with_accessibility_nodes(nodes)
                    .with_redraw_schedule(schedule),
            );
        };
        let mut list = DisplayList::new();
        let mut nodes = Vec::new();
        let mut schedule = RedrawSchedule::new();
        paint(&mut list, &mut nodes, &mut schedule, &mut measurer);
        let open_commands = list.commands().len();
        assert!(nodes.iter().any(|node| node.focus_scope));
        assert!(schedule.deadline().is_none());
        open.set(false);
        list.clear();
        nodes.clear();
        paint(&mut list, &mut nodes, &mut schedule, &mut measurer);
        assert_eq!(list.commands().len(), open_commands);
        assert!(nodes.is_empty());
        assert!(schedule.deadline().is_some());
        // Finish the close deterministically, with the same persistent state a rebuilt root uses.
        let mut transition = VisibilityTransition::default();
        transition.sample(
            true,
            theme.motion.menu,
            now - theme.motion.menu.duration * 3,
        );
        transition.sample(
            false,
            theme.motion.menu_dismiss,
            now - theme.motion.menu.duration,
        );
        *interaction.transition.borrow_mut() = transition;
        list.clear();
        nodes.clear();
        schedule = RedrawSchedule::new();
        paint(&mut list, &mut nodes, &mut schedule, &mut measurer);
        assert_eq!(list.commands().len(), 1); // Desktop only.
        assert!(schedule.deadline().is_none());
    }

    #[test]
    fn pointer_coordinates_follow_presentation_while_keyboard_focus_stays_stable() {
        let bounds = Rect::new(15.0, 47.0, 150.0, 144.0);
        let transform = presentation(bounds, 0.5, 0.92);
        let logical = Point::new(55.0, 90.0);
        let event = ViewEvent::PointerReleased {
            position: transform.point(logical),
            button: PointerButton::Primary,
        };
        let mapped = logical_event(&event, transform).position().unwrap();
        assert!((mapped.x - logical.x).abs() < 0.001);
        assert!((mapped.y - logical.y).abs() < 0.001);
        let focus = ViewEvent::KeyboardFocusRequested {
            bounds: Some(bounds),
        };
        assert_eq!(logical_event(&focus, transform), focus);
        // Semantic commands already use the dispatcher's logical focus coordinates.
        let command = ViewEvent::Command {
            command: viewkit::command::CommandId::new("example"),
            target: Some(logical),
        };
        assert_eq!(logical_event(&command, transform), command);
        assert_eq!(presentation(bounds, 1.0, 0.92).rect(bounds), bounds);
        assert_eq!(presentation(bounds, 0.0, 0.92).opacity, 0.0);
    }
    #[test]
    fn translated_labels_can_widen_the_popup_and_keep_its_bottom_item_accessible() {
        let theme = Theme::current();
        let popup = PopupMenu::new(
            Rectangle::new(),
            Menu::new().compact()
                .item(MenuItem::new("このシステムについての詳細情報を表示"))
                .item(MenuItem::new("設定")),
            State::new(true),
            State::new(false),
            Rc::new(PopupMenuInteraction::default()),
        );
        let mut text = TextMeasurer::new();
        let display = Rect::new(0.0, 0.0, 640.0, 480.0);
        let mut measure = MeasureContext {
            theme: &theme, typography: &theme.typography, text_measurer: &mut text,
        };
        let wide = popup.menu_bounds(display, &mut measure);
        let narrow = popup.menu_bounds(Rect::new(0.0, 0.0, 180.0, 480.0), &mut measure);
        assert!(wide.size.width > super::super::desktop_metrics::OS_MENU_WIDTH);
        assert!(narrow.size.width < wide.size.width);
        assert!(narrow.size.height > wide.size.height);
        assert!(narrow.origin.x + narrow.size.width <= 180.0);
    }

    #[test]
    fn denied_keyboard_capture_closes_the_system_menu() {
        let open = State::new(true);
        let popup = PopupMenu::new(
            Rectangle::new(),
            Menu::new().compact().item(MenuItem::new("Example")),
            open.clone(),
            State::new(false),
            Rc::new(PopupMenuInteraction::default()),
        );
        let theme = Theme::MATERIAL_LIGHT;
        let mut text = TextMeasurer::new();
        let mut events = EventContext::new(&theme, &theme.typography, &mut text);
        let result = popup.handle_event(
            Rect::new(0.0, 0.0, 800.0, 600.0),
            &ViewEvent::KeyboardCaptureDenied,
            &mut events,
        );
        assert!(result.is_consumed());
        assert!(!open.get());
    }

    #[test]
    fn keyboard_focus_survives_menu_rebuild_and_paints_an_outline() {
        use viewkit::accessibility::AccessibilityRole;
        use viewkit::draw_command::DrawCommand;
        use viewkit::event::EventDispatcher;
        use viewkit::platform::{KeyModifiers, PlatformEvent};

        for mut theme in [Theme::MATERIAL_LIGHT, Theme::MATERIAL_DARK] {
            theme.menu.compact_font_size = 24.0;
            theme.menu.compact_row_height = 44.0;
            let shared = Rc::new(PopupMenuInteraction::default());
            let open = State::new(true);
            let now = Instant::now();
            shared.transition.borrow_mut().sample(
                true,
                theme.motion.menu,
                now - theme.motion.menu.duration * 2,
            );
            let bounds = Rect::new(0.0, 0.0, 800.0, 600.0);
            let states: [ButtonInteractionState; 3] = Default::default();
            let build = || PopupMenu::new(
                Rectangle::new(),
                Menu::new().compact()
                    .item(MenuItem::with_interaction("システム終了", states[0].clone()))
                    .item(MenuItem::with_interaction("スリープ", states[1].clone()))
                    .item(MenuItem::new("Disabled").enabled(false))
                    .item(MenuItem::with_interaction("再起動", states[2].clone())),
                open.clone(),
                State::new(false),
                Rc::clone(&shared),
            );
            let mut text = TextMeasurer::new();
            let mut dispatcher = EventDispatcher::new();
            let dispatch = |dispatcher: &mut EventDispatcher,
                            popup: &PopupMenu<Rectangle>,
                            text: &mut TextMeasurer,
                            event: PlatformEvent| {
                dispatcher.dispatch(
                    popup, bounds, &event,
                    &mut EventContext::new(&theme, &theme.typography, text),
                );
            };
            let paint = |popup: &PopupMenu<Rectangle>, text: &mut TextMeasurer| {
                let mut list = DisplayList::new();
                let mut nodes = Vec::new();
                popup.paint(bounds, &mut PaintContext::new(&mut list, &theme, &theme.typography, text)
                    .with_accessibility_nodes(&mut nodes));
                let outline = list.commands().iter().any(|command| matches!(command,
                    DrawCommand::StrokeRoundedRect { color, .. }
                    | DrawCommand::StrokeInsideRoundedRect { color, .. }
                    | DrawCommand::StrokeInsideRoundedCornersRect { color, .. }
                        if *color == theme.button.focus_ring));
                (nodes, outline)
            };
            let key = |key| PlatformEvent::KeyPressed { key, modifiers: KeyModifiers::default() };
            let mut popup = build();
            dispatch(&mut dispatcher, &popup, &mut text, PlatformEvent::Focused(true));
            let (initial, outline) = paint(&popup, &mut text);
            assert!(!outline);
            dispatcher.set_accessibility_nodes(&initial);

            for (arrow, expected) in [
                (Key::ArrowDown, "スリープ"),
                (Key::ArrowDown, "再起動"),
                (Key::ArrowUp, "スリープ"),
            ] {
                dispatch(&mut dispatcher, &popup, &mut text, key(arrow));
                popup = build();
                let (layout, _) = paint(&popup, &mut text);
                dispatcher.set_accessibility_nodes(&layout);
                dispatch(&mut dispatcher, &popup, &mut text, PlatformEvent::KeyReleased {
                    key: arrow,
                    modifiers: KeyModifiers::default(),
                });
                let (painted, outline) = paint(&popup, &mut text);
                let focused: Vec<_> = painted.iter()
                    .filter(|node| node.role == AccessibilityRole::MenuItem && node.focused)
                    .filter_map(|node| node.label.as_deref())
                    .collect();
                assert_eq!(focused, [expected], "menu focus moved to the wrong item after rebuilding");
                assert!(outline, "keyboard focus outline was not painted");
            }
            dispatch(&mut dispatcher, &popup, &mut text, key(Key::Escape));
            assert!(!open.get());
            let (closed, _) = paint(&popup, &mut text);
            assert!(!closed.iter().any(|node| node.role == AccessibilityRole::MenuItem));
        }
    }

    #[test]
    fn clicking_a_scaled_item_uses_its_visible_position() {
        let theme = Theme::current();
        let calls = Rc::new(Cell::new(0));
        let callback = Rc::clone(&calls);
        let interaction = Rc::new(PopupMenuInteraction::default());
        let popup = PopupMenu::new(
            Rectangle::new(),
            Menu::new()
                .compact()
                .item(MenuItem::new("Example").on_select(move || callback.set(callback.get() + 1))),
            State::new(true),
            State::new(false),
            Rc::clone(&interaction),
        );
        let mut measurer = TextMeasurer::new();
        let mut context = EventContext::new(&theme, &theme.typography, &mut measurer);
        let bounds = Rect::new(0.0, 0.0, 800.0, 600.0);
        let menu = popup.menu_bounds(bounds, &mut context.measure_context());
        let transform = presentation(menu, 0.5, theme.motion.menu_closed_scale);
        interaction.presented.set(Some(transform));
        let logical = Point::new(
            menu.origin.x + theme.menu.compact_padding + 0.1,
            menu.origin.y
                + theme.menu.compact_padding
                + theme.menu.compact_row_height * 0.5,
        );
        let visible = transform.point(logical);
        // The visible left edge falls outside the untransformed item.
        assert!(visible.x < logical.x - 0.1);
        popup.handle_event(
            bounds,
            &ViewEvent::PointerPressed {
                position: visible,
                button: PointerButton::Primary,
            },
            &mut context,
        );
        popup.handle_event(
            bounds,
            &ViewEvent::PointerReleased {
                position: visible,
                button: PointerButton::Primary,
            },
            &mut context,
        );
        assert_eq!(calls.get(), 1);
    }
}
