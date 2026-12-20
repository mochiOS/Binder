use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::platform::{ContextMenuModel, DesktopPlatform};
use viewkit::{
    accessibility::{AccessibilityNode, AccessibilityRole},
    event::{EventContext, EventResult, ViewEvent},
    platform::PointerButton,
    prelude::*,
    view::{Constraints, MeasureContext, PaintContext},
};

const MENU_MINIMUM_WIDTH: f32 = 220.0;
const MENU_REDRAW_MARGIN: f32 = 16.0;

#[derive(Default)]
pub(crate) struct ContextMenuInteraction {
    presentation: RefCell<Option<Rc<MenuPresentation>>>,
}

struct MenuPresentation {
    model: ContextMenuModel,
    menu: Menu,
    selected: Rc<Cell<Option<u32>>>,
}

impl ContextMenuInteraction {
    fn presentation(&self, model: Option<ContextMenuModel>) -> Option<Rc<MenuPresentation>> {
        let mut presentation = self.presentation.borrow_mut();
        let Some(model) = model else {
            *presentation = None;
            return None;
        };
        if let Some(current) = presentation.as_ref()
            && current.model == model
        {
            return Some(Rc::clone(current));
        }

        let selected = Rc::new(Cell::new(None));
        let mut menu = Menu::new().scrollable();
        for entry in &model.entries {
            if entry.separator {
                menu = menu.separator();
                continue;
            }
            let selected_for_item = Rc::clone(&selected);
            let command_id = entry.command_id;
            menu = menu.item(
                MenuItem::new(&entry.label)
                    .checked(entry.checked)
                    .enabled(entry.enabled)
                    .danger(entry.destructive)
                    .on_select(move || selected_for_item.set(Some(command_id))),
            );
        }
        let current = Rc::new(MenuPresentation { model, menu, selected });
        *presentation = Some(Rc::clone(&current));
        Some(current)
    }
}

pub(crate) struct ContextMenuLayer<C> {
    content: C,
    platform: Rc<RefCell<dyn DesktopPlatform>>,
    state: State<Option<ContextMenuModel>>,
    presentation: Option<Rc<MenuPresentation>>,
}

impl<C> ContextMenuLayer<C>
where
    C: View,
{
    pub(crate) fn new(
        content: C,
        platform: Rc<RefCell<dyn DesktopPlatform>>,
        state: State<Option<ContextMenuModel>>,
        interaction: &ContextMenuInteraction,
    ) -> Self {
        let presentation = interaction.presentation(state.get());
        Self { content, platform, state, presentation }
    }

    fn active_menu(&self) -> Option<&MenuPresentation> {
        let presentation = self.presentation.as_deref()?;
        self.state
            .with(|pending| pending.as_ref() == Some(&presentation.model))
            .then_some(presentation)
    }

    fn menu_bounds(
        bounds: Rect,
        position: Point,
        menu: &Menu,
        context: &mut MeasureContext<'_>,
    ) -> Rect {
        let maximum_width = bounds.size.width.min(context.theme.layout.navigation_sidebar_width * 2.0);
        let minimum_width = MENU_MINIMUM_WIDTH.min(maximum_width);
        let size = menu.measure(
            Constraints::new(Size::new(minimum_width, 0.0), Size::new(maximum_width, bounds.size.height)),
            context,
        );
        let maximum_x = (bounds.origin.x + bounds.size.width - size.width).max(bounds.origin.x);
        let maximum_y = (bounds.origin.y + bounds.size.height - size.height).max(bounds.origin.y);
        Rect::new(
            position.x.clamp(bounds.origin.x, maximum_x),
            position.y.clamp(bounds.origin.y, maximum_y),
            size.width,
            size.height,
        )
    }

    fn complete(
        &self,
        request_id: u64,
        command_id: Option<u32>,
        bounds: Rect,
        menu_bounds: Rect,
        context: &mut EventContext<'_>,
    ) {
        if let Err(error) = self
            .platform
            .borrow_mut()
            .complete_context_menu(request_id, command_id)
        {
            binder_error!("failed to complete context menu: {error:?}");
        }
        self.state.set(None);
        context.request_redraw_in(
            menu_bounds
                .expanded(MENU_REDRAW_MARGIN)
                .intersection(bounds)
                .unwrap_or(bounds),
        );
    }
}

impl<C> View for ContextMenuLayer<C>
where
    C: View,
{
    fn measure(&self, constraints: Constraints, context: &mut MeasureContext<'_>) -> Size {
        self.content.measure(constraints, context)
    }

    fn paint(&self, bounds: Rect, context: &mut PaintContext<'_>) {
        self.content.paint(bounds, context);
        let Some(presentation) = self.active_menu() else {
            return;
        };
        let MenuPresentation { model, menu, .. } = presentation;
        let menu_bounds = Self::menu_bounds(bounds, model.position, menu, &mut MeasureContext {
            theme: context.theme,
            typography: context.typography,
            text_measurer: &mut *context.text_measurer,
        });
        let mut focus_scope = AccessibilityNode::new(AccessibilityRole::Group, menu_bounds);
        focus_scope.focus_scope = true;
        context.record_accessibility(focus_scope);
        menu.paint(menu_bounds, context);
    }

    fn handle_event(
        &self,
        bounds: Rect,
        event: &ViewEvent,
        context: &mut EventContext<'_>,
    ) -> EventResult {
        let Some(presentation) = self.active_menu() else {
            return self.content.handle_event(bounds, event, context);
        };
        let MenuPresentation { model, menu, selected } = presentation;
        let menu_bounds = Self::menu_bounds(
            bounds, model.position, menu, &mut context.measure_context(),
        );
        let dispatch_choice = |context: &mut EventContext<'_>| {
            let result = menu.handle_event(menu_bounds, event, context);
            if let Some(command_id) = selected.replace(None) {
                self.complete(model.request_id, Some(command_id), bounds, menu_bounds, context);
            }
            result.merge(EventResult::Consumed)
        };
        match event {
            ViewEvent::KeyPressed {
                key: Key::Escape, ..
            }
            | ViewEvent::FocusChanged { focused: false } => {
                menu.handle_event(menu_bounds, &ViewEvent::PointerLeft, context);
                self.complete(model.request_id, None, bounds, menu_bounds, context);
                EventResult::Consumed
            }
            ViewEvent::PointerMoved { position } => {
                if menu_bounds.contains(*position) {
                    menu.handle_event(menu_bounds, event, context)
                        .merge(EventResult::Consumed)
                } else {
                    menu.handle_event(menu_bounds, &ViewEvent::PointerLeft, context);
                    EventResult::Consumed
                }
            }
            ViewEvent::PointerPressed {
                position,
                button: PointerButton::Primary,
            } if menu_bounds.contains(*position) => menu
                .handle_event(menu_bounds, event, context)
                .merge(EventResult::Consumed),
            ViewEvent::PointerReleased {
                position,
                button: PointerButton::Primary,
            } if menu_bounds.contains(*position) => dispatch_choice(context),
            ViewEvent::Scroll { position, .. } if menu_bounds.contains(*position) => {
                menu.handle_event(menu_bounds, event, context).merge(EventResult::Consumed)
            }
            ViewEvent::KeyPressed { .. } => dispatch_choice(context),
            ViewEvent::KeyboardFocusRequested { .. } | ViewEvent::FocusVisibilityChanged { .. } => {
                menu.handle_event(menu_bounds, event, context).merge(EventResult::Consumed)
            }
            ViewEvent::PointerPressed { .. } => {
                self.complete(model.request_id, None, bounds, menu_bounds, context);
                EventResult::Consumed
            }
            ViewEvent::PointerLeft => menu
                .handle_event(menu_bounds, event, context)
                .merge(EventResult::Consumed),
            _ => EventResult::Consumed,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::{ContextMenuEntry, PlatformError, SystemAction, SystemBarState};
    use viewkit::{
        draw_command::DisplayList,
        event::EventDispatcher,
        platform::{Key, KeyModifiers, PlatformEvent},
        theme::Theme,
        typography::TextMeasurer,
    };

    type Completion = Rc<Cell<Option<(u64, Option<u32>)>>>;

    struct MenuPlatform(Completion);

    impl DesktopPlatform for MenuPlatform {
        fn system_bar_state(&self) -> Result<SystemBarState, PlatformError> {
            Ok(SystemBarState::default())
        }

        fn open_system_settings(&self) -> Result<(), PlatformError> {
            Ok(())
        }

        fn perform_system_action(&self, _: SystemAction) -> Result<(), PlatformError> {
            Ok(())
        }

        fn refresh(&mut self) -> Result<bool, PlatformError> {
            Ok(false)
        }

        fn complete_context_menu(
            &mut self,
            request_id: u64,
            command_id: Option<u32>,
        ) -> Result<(), PlatformError> {
            assert_eq!(self.0.replace(Some((request_id, command_id))), None);
            Ok(())
        }
    }

    #[test]
    fn app_menu_measures_large_localized_labels_and_stays_inside_the_screen() {
        let label = "ファイルを別のアプリケーションで開く";
        let model = State::new(Some(ContextMenuModel {
            request_id: 11,
            position: Point::new(303.0, 254.0),
            entries: vec![ContextMenuEntry {
                command_id: 8,
                label: label.into(),
                enabled: true,
                checked: true,
                destructive: false,
                separator: false,
            }],
        }));
        let platform = Rc::new(RefCell::new(MenuPlatform(Rc::new(Cell::new(None)))));
        let interaction = ContextMenuInteraction::default();
        let layer = ContextMenuLayer::new(Rectangle::new(), platform, model, &interaction);
        let theme = Theme::MATERIAL_DARK;
        let mut typography = theme.typography;
        typography.label.size = 24.0;
        typography.label.line_height = 31.0;
        let viewport = Rect::new(10.0, 20.0, 300.0, 240.0);
        let mut text = TextMeasurer::new();
        let mut nodes = Vec::new();
        let mut display = DisplayList::new();
        layer.paint(viewport, &mut PaintContext::new(
            &mut display, &theme, &typography, &mut text,
        ).with_accessibility_nodes(&mut nodes));
        let scope = nodes.iter().find(|node| node.focus_scope).unwrap();
        assert_eq!(viewport.intersection(scope.bounds), Some(scope.bounds));
        let item = nodes.iter().find(|node| node.role == AccessibilityRole::MenuItem).unwrap();
        assert_eq!(item.label.as_deref(), Some(label));
        assert_eq!(item.checked, Some(true));
        assert!(item.bounds.size.height >= typography.label.line_height * 2.0);
    }

    #[test]
    fn app_context_menu_preserves_keyboard_selection_across_desktop_rebuild() {
        use viewkit::accessibility::AccessibilityNode;

        let completion = Rc::new(Cell::new(None));
        let platform = Rc::new(RefCell::new(MenuPlatform(completion.clone())));
        let entries = [(20, "CPU", true), (21, "Unavailable", false), (22, "ネットワーク", true)];
        let model = State::new(Some(ContextMenuModel {
            request_id: 31,
            position: Point::new(20.0, 30.0),
            entries: entries.into_iter().map(|(command_id, label, enabled)| ContextMenuEntry {
                command_id,
                label: label.into(),
                enabled,
                checked: command_id == 20,
                destructive: false,
                separator: false,
            }).collect(),
        }));
        let interaction = ContextMenuInteraction::default();
        let layer = ContextMenuLayer::new(Rectangle::new(), platform, model.clone(), &interaction);
        let bounds = Rect::new(0.0, 0.0, 640.0, 480.0);
        let theme = Theme::MATERIAL_LIGHT;
        let mut text = TextMeasurer::new();
        let mut dispatcher = EventDispatcher::new();
        let mut display = DisplayList::new();
        let mut nodes: Vec<AccessibilityNode> = Vec::new();
        layer.paint(bounds, &mut PaintContext::new(
            &mut display, &theme, &theme.typography, &mut text,
        ).with_accessibility_nodes(&mut nodes));
        assert!(nodes.iter().any(|node| node.focus_scope), "the menu owns keyboard focus");
        let mut input = EventContext::new(&theme, &theme.typography, &mut text);
        let pressed = |key| PlatformEvent::KeyPressed {
            key, modifiers: KeyModifiers::default(),
        };
        dispatcher.dispatch(&layer, bounds, &PlatformEvent::Focused(true), &mut input);
        dispatcher.set_accessibility_nodes(&nodes);
        dispatcher.dispatch(&layer, bounds, &pressed(Key::End), &mut input);
        dispatcher.set_accessibility_nodes(&nodes);

        // A clock or system status update can rebuild the desktop between keys.
        let layer = ContextMenuLayer::new(
            Rectangle::new(), layer.platform.clone(), model.clone(), &interaction,
        );
        nodes.clear();
        layer.paint(bounds, &mut PaintContext::new(
            &mut display, &theme, &theme.typography, &mut text,
        ).with_accessibility_nodes(&mut nodes));
        dispatcher.set_accessibility_nodes(&nodes);
        let mut input = EventContext::new(&theme, &theme.typography, &mut text);
        dispatcher.dispatch(&layer, bounds, &pressed(Key::Enter), &mut input);
        assert_eq!(completion.get(), Some((31, Some(22))));
        assert!(model.get().is_none());
        dispatcher.dispatch(&layer, bounds, &pressed(Key::Enter), &mut input);
        assert_eq!(completion.get(), Some((31, Some(22))));
    }
}
