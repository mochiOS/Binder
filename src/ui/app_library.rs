use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use appcore::localization::Language;
use crate::dock_preferences::DockPreferences;
use crate::platform::{AppInfo, AppLaunch, DesktopPlatform};
use crate::window::DesktopWindows;
use viewkit::{
    accessibility::{AccessibilityIdentity, AccessibilityNode, AccessibilityRole},
    components::TextFieldInteractionState,
    event::{EventContext, EventResult, ViewEvent},
    platform::{PointerButton, TouchPhase},
    prelude::*,
    view::{Constraints, MeasureContext, PaintContext},
};

const PANEL_WIDTH: f32 = 760.0;
const PANEL_HEIGHT: f32 = 540.0;
const PANEL_PADDING: f32 = 16.0;

const APP_LIST_WIDTH: f32 = 240.0;
const APP_ROW_HEIGHT: f32 = 40.0;
const APP_ROW_ICON_SIZE: f32 = 24.0;

const PINNED_COLUMNS: usize = 3;
const PINNED_ITEM_HEIGHT: f32 = 96.0;
const PINNED_ICON_SIZE: f32 = 40.0;

const HEADER_HEIGHT: f32 = 64.0;

const GRID_COLUMNS: usize = 5;
const GRID_ROWS: usize = 3;
const PAGE_SIZE: usize = GRID_COLUMNS * GRID_ROWS;

const ITEM_WIDTH: f32 = 132.0;
const ITEM_HEIGHT: f32 = 108.0;
const ICON_SIZE: f32 = 60.0;

const SEARCH_WIDTH: f32 = 310.0;
const PAGE_BUTTON_SIZE: f32 = 30.0;

const MENU_WIDTH: f32 = 190.0;
const MENU_HEIGHT: f32 = 80.0;

#[derive(Default)]
struct PageMotion {
    position: f32,
    target: usize,
    spring: Option<viewkit::animation::SpringAnimation>,
}

impl PageMotion {
    fn sample(
        &mut self,
        target: usize,
        motion: viewkit::theme::Motion,
        now: Instant,
    ) -> (f32, Option<Instant>) {
        if motion.duration.is_zero() {
            self.position = target as f32;
            self.target = target;
            self.spring = None;
            return (self.position, None);
        }
        let previous = self.spring.map(|spring| spring.sample(now));
        if target != self.target {
            self.spring = Some(viewkit::animation::SpringAnimation::new(
                previous.map_or(self.position, |sample| sample.value),
                target as f32,
                previous.map_or(0., |sample| sample.velocity),
                now,
                motion.duration,
            ));
            self.target = target;
        }
        if let Some(spring) = self.spring {
            let sample = spring.sample(now);
            self.position = sample.value;
            if sample.next_redraw_at.is_none() {
                self.spring = None;
            }
            (self.position, sample.next_redraw_at)
        } else {
            (self.position, None)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MenuAction {
    Open,
    Pin,
    Unpin,
}

#[derive(Debug, PartialEq, Eq)]
enum PrimaryTarget {
    Backdrop,
    Page(usize),
    Application(usize, String),
    Blank,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KeyboardTarget {
    Application(usize),
    PreviousPage,
    NextPage,
}

#[derive(Default)]
struct LibraryKeyboard {
    targets: Vec<(Rect, KeyboardTarget)>,
    application_identities: HashMap<String, AccessibilityIdentity>,
    previous: AccessibilityIdentity,
    next: AccessibilityIdentity,
    focused: Option<KeyboardTarget>,
    show_ring: bool,
}

impl LibraryKeyboard {
    fn record(
        &mut self,
        bounds: Rect,
        target: KeyboardTarget,
        label: &str,
        bundle_id: Option<&str>,
        enabled: bool,
        selected: bool,
        context: &mut PaintContext<'_>,
    ) -> bool {
        let identity = match target {
            KeyboardTarget::Application(_) => *self.application_identities
                .entry(bundle_id.expect("application target requires an identifier").to_owned())
                .or_default(),
            KeyboardTarget::PreviousPage => self.previous,
            KeyboardTarget::NextPage => self.next,
        };
        let focused = enabled && self.focused == Some(target);
        if enabled {
            self.targets.push((bounds, target));
        }
        let mut node = AccessibilityNode::new(AccessibilityRole::Button, bounds);
        node.identity = Some(identity);
        node.label = Some(label.into());
        node.enabled = enabled;
        node.focusable = enabled;
        node.focused = focused;
        node.selected = selected;
        context.record_accessibility(node);
        focused && self.show_ring
    }
}

#[derive(Default)]
pub(crate) struct PendingAppActivation {
    app: Option<AppInfo>,
    closed_frame_drawn: bool,
}

impl PendingAppActivation {
    pub(crate) fn queue(&mut self, app: AppInfo) {
        self.app = Some(app);
        self.closed_frame_drawn = false;
    }

    pub(super) fn advance(&mut self) -> PendingActivationStep {
        if self.app.is_none() {
            return PendingActivationStep::Idle;
        }
        if !self.closed_frame_drawn {
            self.closed_frame_drawn = true;
            return PendingActivationStep::PresentClosedFrame;
        }
        PendingActivationStep::Launch(self.app.take().unwrap())
    }
}

pub(super) enum PendingActivationStep {
    Idle,
    PresentClosedFrame,
    Launch(AppInfo),
}

/// Retained for the lifetime of the desktop, including between view rebuilds.
#[derive(Default)]
pub(crate) struct AppLibraryInteraction {
    hovered: Cell<Option<usize>>,
    pressed: Cell<Option<usize>>,
    touch: RefCell<Option<(u64, PrimaryTarget)>>,
    selected: Cell<Option<usize>>,
    search: TextFieldInteractionState,
    keyboard: RefCell<LibraryKeyboard>,
    search_touch: Cell<Option<u64>>,
    page: Cell<usize>,
    page_motion: RefCell<PageMotion>,
    was_open: Cell<bool>,
    menu_index: Cell<Option<usize>>,
    menu_position: Cell<Option<Point>>,
    menu_action: Rc<Cell<Option<MenuAction>>>,
}

pub(crate) struct AppLibraryLayer<C> {
    content: C,
    language: Language,
    platform: Rc<RefCell<dyn DesktopPlatform>>,
    windows: State<DesktopWindows>,
    apps: State<Vec<AppInfo>>,
    preferences: State<DockPreferences>,
    open: State<bool>,
    pending_activation: Rc<RefCell<PendingAppActivation>>,
    fast_poll_until: Rc<Cell<Option<Instant>>>,
    launch_failure_states: Rc<
        RefCell<HashMap<crate::window::WindowId, super::launch_failure::LaunchFailureWindowState>>,
    >,
    interaction: Rc<AppLibraryInteraction>,
    pin_menu: Menu,
    unpin_menu: Menu,
    icon_cache: super::app_icon::AppIcons,
}

impl<C> AppLibraryLayer<C>
where
    C: View,
{
    pub(crate) fn new(
        content: C,
        language: Language,
        platform: Rc<RefCell<dyn DesktopPlatform>>,
        windows: State<DesktopWindows>,
        apps: State<Vec<AppInfo>>,
        preferences: State<DockPreferences>,
        open: State<bool>,
        interaction: Rc<AppLibraryInteraction>,
        pending_activation: Rc<RefCell<PendingAppActivation>>,
        fast_poll_until: Rc<Cell<Option<Instant>>>,
        launch_failure_states: Rc<
            RefCell<
                HashMap<crate::window::WindowId, super::launch_failure::LaunchFailureWindowState>,
            >,
        >,
    ) -> Self {
        let menu_action = &interaction.menu_action;
        let open_action = Rc::clone(menu_action);
        let pin_action = Rc::clone(menu_action);
        let open_unpin_action = Rc::clone(menu_action);
        let unpin_action = Rc::clone(menu_action);
        Self {
            content,
            language,
            platform,
            windows,
            apps,
            preferences,
            open,
            pending_activation,
            fast_poll_until,
            launch_failure_states,
            interaction,
            pin_menu: Menu::new()
                .item(MenuItem::new(language.text("Open", "開く")).on_select(move || {
                    open_action.set(Some(MenuAction::Open));
                }))
                .item(MenuItem::new(language.text("Pin to Dock", "Dockに固定")).on_select(move || {
                    pin_action.set(Some(MenuAction::Pin));
                })),
            unpin_menu: Menu::new()
                .item(MenuItem::new(language.text("Open", "開く")).on_select(move || {
                    open_unpin_action.set(Some(MenuAction::Open));
                }))
                .item(MenuItem::new(language.text("Unpin from Dock", "Dockの固定を解除")).on_select(move || {
                    unpin_action.set(Some(MenuAction::Unpin));
                })),
            icon_cache: super::app_icon::AppIcons::default(),
        }
    }

    pub(super) fn with_icon_cache(mut self, cache: super::app_icon::AppIcons) -> Self {
        self.icon_cache = cache;
        self
    }

    fn panel_rect(bounds: Rect, visible_count: usize, has_multiple_pages: bool) -> Rect {
        let width = PANEL_WIDTH.min(bounds.size.width - 64.0).max(320.0);
        let rows = if has_multiple_pages {
            GRID_ROWS
        } else {
            visible_count.div_ceil(GRID_COLUMNS).max(1).min(GRID_ROWS)
        };
        let desired_height =
            HEADER_HEIGHT + rows as f32 * ITEM_HEIGHT + if has_multiple_pages { 60.0 } else { 34.0 };
        let height = desired_height.min((bounds.size.height - 120.0).max(220.0));
        Rect::new(
            bounds.origin.x
                + super::desktop_metrics::DOCK_SIDE_MARGIN,

            bounds.origin.y
                + bounds.size.height
                - super::desktop_metrics::DOCK_BOTTOM
                - super::desktop_metrics::DOCK_HEIGHT
                - 8.0
                - height,

            width,
            height,
        )
    }

    fn item_rect(panel: Rect, index: usize) -> Rect {
        let columns = GRID_COLUMNS;
        let row = index / columns;
        let column = index % columns;
        let grid_width = ITEM_WIDTH * columns as f32;
        let x = panel.origin.x + (panel.size.width - grid_width) / 2.0 + column as f32 * ITEM_WIDTH;
        let y = panel.origin.y + HEADER_HEIGHT + row as f32 * ITEM_HEIGHT;
        Rect::new(x, y, ITEM_WIDTH, ITEM_HEIGHT)
    }

    fn search_field(&self) -> SearchBar {
        SearchBar::with_interaction(self.interaction.search.clone()).placeholder(
            self.language.text("Search applications", "アプリケーションを検索"),
        )
    }

    fn search_rect(panel: Rect, context: &MeasureContext<'_>) -> Rect {
        let width = SEARCH_WIDTH.min(panel.size.width / 2.0 - 24.0);
        let height = SearchBar::preferred_height(
            context.theme,
            context.typography.style(TextRole::Body).line_height,
            context.text_measurer.font_scale(),
        ).min(HEADER_HEIGHT - 8.0);
        Rect::new(
            panel.origin.x + panel.size.width - width - 30.0,
            panel.origin.y + (HEADER_HEIGHT - height) * 0.5,
            width,
            height,
        )
    }

    fn previous_page_rect(panel: Rect) -> Rect {
        Rect::new(
            panel.origin.x + panel.size.width / 2.0 - 78.0,
            panel.origin.y + panel.size.height - 46.0,
            PAGE_BUTTON_SIZE,
            PAGE_BUTTON_SIZE,
        )
    }

    fn next_page_rect(panel: Rect) -> Rect {
        Rect::new(
            panel.origin.x + panel.size.width / 2.0 + 48.0,
            panel.origin.y + panel.size.height - 46.0,
            PAGE_BUTTON_SIZE,
            PAGE_BUTTON_SIZE,
        )
    }

    fn filtered_indices(&self) -> Vec<usize> {
        matching_app_indices(&self.apps.get(), &self.interaction.search.value())
    }

    fn page_count(&self, filtered: &[usize]) -> usize {
        page_count(filtered.len())
    }

    fn clamp_page(&self, filtered: &[usize]) {
        let last_page = self.page_count(filtered).saturating_sub(1);
        if self.interaction.page.get() > last_page {
            self.interaction.page.set(last_page);
        }
    }

    fn visible_indices(&self, filtered: &[usize]) -> Vec<usize> {
        let start = self.interaction.page.get().saturating_mul(PAGE_SIZE);
        filtered
            .iter()
            .skip(start)
            .take(PAGE_SIZE)
            .copied()
            .collect()
    }

    fn reset_selection(&self) {
        let filtered = self.filtered_indices();
        self.interaction.page.set(0);
        *self.interaction.page_motion.borrow_mut() = PageMotion::default();
        self.interaction.selected.set(filtered.first().copied());
        self.interaction.hovered.set(None);
        self.interaction.pressed.set(None);
        self.interaction.touch.borrow_mut().take();
        self.close_menu();
    }

    fn ensure_open_session(&self) {
        if self.interaction.was_open.replace(true) {
            return;
        }
        self.interaction.search.set_value("");
        self.interaction.search.set_focused(true);
        self.interaction.keyboard.borrow_mut().focused = None;
        self.interaction.search_touch.set(None);
        self.reset_selection();
        self.interaction.selected.set(None);
    }

    fn select_page(&self, page: usize) {
        let filtered = self.filtered_indices();
        let last_page = self.page_count(&filtered).saturating_sub(1);
        let page = page.min(last_page);
        self.interaction.page.set(page);
        self.interaction.selected
            .set(filtered.get(page.saturating_mul(PAGE_SIZE)).copied());
        self.interaction.hovered.set(None);
        self.interaction.pressed.set(None);
        self.interaction.touch.borrow_mut().take();
        self.close_menu();
    }

    fn move_selection(&self, offset: isize) {
        let filtered = self.filtered_indices();
        let selected = adjacent_selection(&filtered, self.interaction.selected.get(), offset);
        self.interaction.selected.set(selected);
        if let Some(selected) = selected
            && let Some(position) = filtered.iter().position(|index| *index == selected)
        {
            self.interaction.page.set(position / PAGE_SIZE);
        }
        self.interaction.hovered.set(None);
    }

    fn hit_index(&self, panel: Rect, position: Point) -> Option<usize> {
        let filtered = self.filtered_indices();
        if !Self::grid_rect(panel, self.page_count(&filtered) > 1).contains(position) {
            return None;
        }
        let presented = self.interaction.page_motion.borrow().position;
        filtered
            .into_iter()
            .enumerate()
            .find(|(index, _)| {
                let mut item = Self::item_rect(panel, *index % PAGE_SIZE);
                item.origin.x +=
                    (*index / PAGE_SIZE) as f32 * panel.size.width - presented * panel.size.width;
                item.contains(position)
            })
            .map(|(_, app_index)| app_index)
    }

    fn grid_rect(panel: Rect, paginated: bool) -> Rect {
        Rect::new(
            panel.origin.x + 24.,
            panel.origin.y + HEADER_HEIGHT,
            (panel.size.width - 48.).max(0.),
            (panel.size.height - HEADER_HEIGHT - if paginated { 60. } else { 34. }).max(0.),
        )
    }

    fn menu_bounds(&self, bounds: Rect) -> Option<Rect> {
        let position = self.interaction.menu_position.get()?;
        let x = position.x.clamp(
            bounds.origin.x,
            bounds.origin.x + bounds.size.width - MENU_WIDTH,
        );
        let y = position.y.clamp(
            bounds.origin.y,
            bounds.origin.y + bounds.size.height - MENU_HEIGHT,
        );
        Some(Rect::new(x, y, MENU_WIDTH, MENU_HEIGHT))
    }

    fn active_menu(&self) -> &Menu {
        let pinned = self.interaction
            .menu_index
            .get()
            .and_then(|index| self.apps.get().get(index).cloned())
            .is_some_and(|app| self.preferences.get().is_pinned(&app.bundle_id));
        if pinned {
            &self.unpin_menu
        } else {
            &self.pin_menu
        }
    }

    fn close_menu(&self) {
        self.interaction.menu_index.set(None);
        self.interaction.menu_position.set(None);
        self.interaction.menu_action.set(None);
    }

    fn apply_menu_action(&self, context: &mut EventContext<'_>, bounds: Rect) {
        let Some(action) = self.interaction.menu_action.replace(None) else {
            return;
        };
        let app = self.interaction
            .menu_index
            .get()
            .and_then(|index| self.apps.get().get(index).cloned());
        self.close_menu();
        let Some(app) = app else {
            return;
        };
        match action {
            MenuAction::Open => self.activate(&app, context),
            MenuAction::Pin => self.update_pin(&app.bundle_id, true),
            MenuAction::Unpin => self.update_pin(&app.bundle_id, false),
        }
        context.request_redraw_in(bounds);
    }

    fn update_pin(&self, bundle_id: &str, pin: bool) {
        self.preferences.update(|preferences| {
            let changed = if pin {
                preferences.pin(bundle_id)
            } else {
                preferences.unpin(bundle_id)
            };
            if changed && let Err(error) = preferences.save() {
                eprintln!("failed to save Dock preferences: {error}");
            }
        });
    }

    fn close(&self, context: &mut EventContext<'_>) {
        self.open.set(false);
        self.interaction.was_open.set(false);
        self.interaction.keyboard.borrow_mut().focused = None;
        self.interaction.touch.borrow_mut().take();
        self.interaction.pressed.set(None);
        self.close_menu();
        context.set_keyboard_capture(false);
        context.request_redraw();
    }

    fn primary_target(&self, panel: Rect, position: Point, pages: usize) -> PrimaryTarget {
        if !panel.contains_rounded(22.0, position) {
            return PrimaryTarget::Backdrop;
        }
        if pages > 1 && Self::previous_page_rect(panel).contains(position) {
            return PrimaryTarget::Page(self.interaction.page.get().saturating_sub(1));
        }
        if pages > 1 && Self::next_page_rect(panel).contains(position) {
            return PrimaryTarget::Page(self.interaction.page.get().saturating_add(1));
        }
        self.hit_index(panel, position)
            .and_then(|index| self.apps.with(|apps| {
                apps.get(index).map(|app| PrimaryTarget::Application(index, app.bundle_id.clone()))
            }))
            .unwrap_or(PrimaryTarget::Blank)
    }

    fn select_primary_target(&self, bounds: Rect, panel: Rect, target: PrimaryTarget,
                             context: &mut EventContext<'_>) {
        match target {
            PrimaryTarget::Backdrop => self.close(context),
            PrimaryTarget::Page(page) => {
                self.select_page(page);
                context.request_redraw_in(bounds);
            }
            PrimaryTarget::Application(index, bundle_id) => {
                self.interaction.pressed.set(Some(index));
                self.interaction.selected.set(Some(index));
                let app = self.apps.with(|apps| apps.get(index)
                    .filter(|app| app.bundle_id == bundle_id).cloned());
                if let Some(app) = app {
                    self.activate(&app, context);
                } else {
                    context.request_redraw_in(panel);
                }
            }
            PrimaryTarget::Blank => {
                self.interaction.pressed.set(None);
                self.interaction.selected.set(None);
                context.request_redraw_in(panel);
            }
        }
    }

    fn handle_touch(&self, bounds: Rect, panel: Rect, pages: usize, event: &ViewEvent,
                    context: &mut EventContext<'_>) {
        let ViewEvent::Touch { id, phase, position } = *event else { return };
        let mut touch = self.interaction.touch.borrow_mut();
        if phase == TouchPhase::Started && touch.is_none() {
            let target = self.primary_target(panel, position, pages);
            self.interaction.pressed.set(match target {
                PrimaryTarget::Application(index, _) => Some(index),
                _ => None,
            });
            *touch = Some((id, target));
            context.request_redraw_in(panel);
            return;
        }
        let Some((owner, target)) = touch.as_ref() else { return };
        if *owner != id {
            return;
        }
        let same_target = phase != TouchPhase::Cancelled
            && *target == self.primary_target(panel, position, pages);
        if phase == TouchPhase::Moved && same_target {
            return;
        }
        let (_, target) = touch.take().unwrap();
        drop(touch);
        self.interaction.pressed.set(None);
        context.request_redraw_in(panel);
        if phase == TouchPhase::Ended && same_target {
            self.select_primary_target(bounds, panel, target, context);
        }
    }

    fn activate(&self, app: &AppInfo, context: &mut EventContext<'_>) {
        self.pending_activation.borrow_mut().queue(app.clone());
        self.close(context);
    }

    fn perform_activation(&self, app: &AppInfo) {
        perform_activation(
            app,
            &self.platform,
            &self.windows,
            &self.fast_poll_until,
            &self.launch_failure_states,
        );
    }

    fn advance_pending_activation(&self, context: &mut PaintContext<'_>) {
        let step = self.pending_activation.borrow_mut().advance();
        match step {
            PendingActivationStep::Idle => {}
            PendingActivationStep::PresentClosedFrame => {
                context.request_redraw_at(Instant::now());
            }
            PendingActivationStep::Launch(app) => {
                self.perform_activation(&app);
                context.request_redraw_at(Instant::now());
            }
        }
    }

    fn paint_icon(&self, app: &AppInfo, bounds: Rect, context: &mut PaintContext<'_>) {
        if let Some(path) = app.icon.as_deref()
            && let Some(image) = self.icon_cache.load_at_size(path, 72)
        {
            super::app_icon::paint(image, bounds, context);
            return;
        }
        super::app_icon::paint_fallback_icon(bounds, context);
    }
}

impl<C> View for AppLibraryLayer<C>
where
    C: View,
{
    fn measure(&self, constraints: Constraints, context: &mut MeasureContext<'_>) -> Size {
        self.content.measure(constraints, context)
    }

    fn paint(&self, bounds: Rect, context: &mut PaintContext<'_>) {
        self.content.paint(bounds, context);
        if !self.open.get() {
            self.interaction.was_open.set(false);
            self.advance_pending_activation(context);
            return;
        }
        // A modal shell panel must own its backdrop on native compositors too.
        context.display_list.add_input_region(bounds);
        self.ensure_open_session();
        Rectangle::new()
            .color(RectangleColor::Custom(context.theme.dialog.backdrop))
            .paint(bounds, context);
        let apps = self.apps.get();
        let filtered = matching_app_indices(&apps, &self.interaction.search.value());
        self.clamp_page(&filtered);
        let visible = self.visible_indices(&filtered);
        let page_count = self.page_count(&filtered);
        let panel = Self::panel_rect(
            bounds,
            if page_count > 1 {
                PAGE_SIZE
            } else {
                visible.len()
            },
            page_count > 1,
        );
        Surface::floating()
            .paint(panel, context);
        let search = Self::search_rect(panel, &MeasureContext {
            theme: context.theme,
            typography: context.typography,
            text_measurer: context.text_measurer,
        });
        let title_x = panel.origin.x + 34.0;
        Text::styled(
            self.language.text("Applications", "アプリケーション"),
            TextRole::TitleSmall,
        )
        .single_line(true)
        .center_visible_ink(true)
        .paint(
            Rect::new(title_x, panel.origin.y, search.origin.x - title_x - 16.0, HEADER_HEIGHT),
            context,
        );
        // The scope uses stable window bounds while filtering changes the panel height.
        let mut scope = AccessibilityNode::new(AccessibilityRole::Dialog, bounds);
        scope.label = Some(self.language.text("Applications", "アプリケーション").into());
        scope.focus_scope = true;
        context.record_accessibility(scope);
        self.search_field().paint(search, context);
        let mut keyboard = self.interaction.keyboard.borrow_mut();
        keyboard.targets.clear();

        let (presented, deadline) = self.interaction.page_motion.borrow_mut().sample(
            self.interaction.page.get(),
            context.theme.motion.standard,
            Instant::now(),
        );
        if let Some(deadline) = deadline {
            context.request_redraw_in_at(panel, deadline);
        }
        let grid = Self::grid_rect(panel, page_count > 1);
        context
            .display_list
            .push(viewkit::draw_command::DrawCommand::PushClip { rect: grid });
        for (index, app_index) in filtered.iter().copied().enumerate() {
            let Some(app) = apps.get(app_index) else {
                continue;
            };
            let mut item = Self::item_rect(panel, index % PAGE_SIZE);
            item.origin.x +=
                (index / PAGE_SIZE) as f32 * panel.size.width - presented * panel.size.width;
            let Some(visible_item) = item.intersection(grid) else {
                continue;
            };
            let selected = self.interaction.selected.get() == Some(app_index);
            let focus_ring = keyboard.record(
                visible_item, KeyboardTarget::Application(app_index), &app.name,
                Some(&app.bundle_id), true, selected, context,
            );
            if selected || focus_ring {
                let selected_hovered =
                    self.interaction.hovered.get() == Some(app_index) || self.interaction.pressed.get() == Some(app_index);
                Rectangle::new()
                    .color(RectangleColor::Custom(context.theme.shell.item_enabled))
                    .radius(CornerRadius::Custom(14.0))
                    .border(if focus_ring {
                        let tokens = context.theme.button;
                        BorderStyle::custom(tokens.focus_ring, tokens.focus_ring_width)
                    } else if selected_hovered {
                        BorderStyle::custom(context.theme.shell.field_border, 1.0)
                    } else {
                        BorderStyle::None
                    })
                    .paint(item, context);
            } else if self.interaction.hovered.get() == Some(app_index) || self.interaction.pressed.get() == Some(app_index)
            {
                Rectangle::new()
                    .color(RectangleColor::Custom(context.theme.shell.item_hover))
                    .radius(CornerRadius::Custom(14.0))
                    .paint(item, context);
            }
            let icon = Rect::new(
                item.origin.x + (item.size.width - ICON_SIZE) / 2.0,
                item.origin.y + 6.0,
                ICON_SIZE,
                ICON_SIZE,
            );
            self.paint_icon(app, icon, context);
            Text::styled(app.name.clone(), TextRole::Caption)
                .accessibility_hidden(true)
                .alignment(TextAlignment::Center)
                .paint(
                    Rect::new(
                        item.origin.x + 4.0,
                        item.origin.y + 70.0,
                        item.size.width - 8.0,
                        30.0,
                    ),
                    context,
                );
        }

        context
            .display_list
            .push(viewkit::draw_command::DrawCommand::PopClip);
        if filtered.is_empty() {
            Text::styled(self.language.text("No applications found", "アプリケーションが見つかりません"), TextRole::Body)
                .alignment(TextAlignment::Center)
                .color(context.theme.shell.tertiary_text)
                .paint(
                    Rect::new(
                        panel.origin.x + 80.0,
                        panel.origin.y + 110.0,
                        panel.size.width - 160.0,
                        28.0,
                    ),
                    context,
                );
        }

        let page = self.interaction.page.get();
        if page_count > 1 {
            let previous = Self::previous_page_rect(panel);
            let next = Self::next_page_rect(panel);
            for (button, enabled, label, target, description) in [
                (previous, page > 0, "<", KeyboardTarget::PreviousPage,
                    self.language.text("Previous page", "前のページ")),
                (next, page + 1 < page_count, ">", KeyboardTarget::NextPage,
                    self.language.text("Next page", "次のページ")),
            ] {
                let focus_ring = keyboard.record(
                    button, target, description, None, enabled, false, context,
                );
                Rectangle::new()
                    .color(RectangleColor::Custom(if enabled {
                        context.theme.shell.item_enabled
                    } else {
                        context.theme.shell.item_disabled
                    }))
                    .radius(CornerRadius::Custom(PAGE_BUTTON_SIZE / 2.0))
                    .border(if focus_ring {
                        let tokens = context.theme.button;
                        BorderStyle::custom(tokens.focus_ring, tokens.focus_ring_width)
                    } else {
                        BorderStyle::None
                    })
                    .paint(button, context);
                Text::styled(label, TextRole::Label).accessibility_hidden(true)
                    .weight(700)
                    .alignment(TextAlignment::Center)
                    .color(if enabled {
                        context.theme.shell.primary_text
                    } else {
                        context.theme.shell.tertiary_text.with_alpha(70)
                    })
                    .paint(
                        Rect::new(
                            button.origin.x,
                            button.origin.y + 4.0,
                            button.size.width,
                            22.0,
                        ),
                        context,
                    );
            }
            Text::styled(format!("{} / {}", page + 1, page_count), TextRole::Caption)
                .alignment(TextAlignment::Center)
                .color(context.theme.shell.tertiary_text)
                .paint(
                    Rect::new(
                        panel.origin.x + panel.size.width / 2.0 - 42.0,
                        panel.origin.y + panel.size.height - 40.0,
                        84.0,
                        20.0,
                    ),
                    context,
                );
        }
        if let Some(menu_bounds) = self.menu_bounds(bounds) {
            self.active_menu().paint(menu_bounds, context);
        }
    }

    fn handle_event(
        &self,
        bounds: Rect,
        event: &ViewEvent,
        context: &mut EventContext<'_>,
    ) -> EventResult {
        if !self.open.get() {
            self.interaction.was_open.set(false);
            let result = self.content.handle_event(bounds, event, context);
            if self.open.get() {
                context.set_keyboard_capture(true);
            }
            return result;
        }
        if matches!(
            event,
            ViewEvent::KeyboardCaptureDenied | ViewEvent::FocusChanged { focused: false }
        ) {
            self.close(context);
            return EventResult::Consumed;
        }
        self.ensure_open_session();
        if let Some(menu_bounds) = self.menu_bounds(bounds) {
            if matches!(event, ViewEvent::Touch { .. }) {
                return EventResult::Ignored;
            }
            match event {
                ViewEvent::PointerMoved { position }
                | ViewEvent::PointerPressed {
                    position,
                    button: PointerButton::Primary,
                }
                | ViewEvent::PointerReleased {
                    position,
                    button: PointerButton::Primary,
                } if menu_bounds
                    .contains_rounded(Theme::current().menu.compact_radius, *position) =>
                {
                    let result = self.active_menu().handle_event(menu_bounds, event, context);
                    self.apply_menu_action(context, bounds);
                    return result.merge(EventResult::Consumed);
                }
                ViewEvent::KeyPressed {
                    key: Key::Escape, ..
                } => {
                    self.close_menu();
                    context.request_redraw_in(bounds);
                    return EventResult::Consumed;
                }
                ViewEvent::PointerPressed { .. } => {
                    self.close_menu();
                    context.request_redraw_in(bounds);
                    return EventResult::Consumed;
                }
                _ => return EventResult::Consumed,
            }
        }
        let filtered = self.filtered_indices();
        self.clamp_page(&filtered);
        let panel = Self::panel_rect(
            bounds,
            self.visible_indices(&filtered).len(),
            self.page_count(&filtered) > 1,
        );
        let search_bounds = Self::search_rect(panel, &context.measure_context());
        match event {
            ViewEvent::KeyboardFocusRequested { bounds: target } => {
                self.search_field().handle_event(search_bounds, event, context);
                let mut keyboard = self.interaction.keyboard.borrow_mut();
                keyboard.focused = target.and_then(|bounds| keyboard.targets.iter()
                    .find_map(|&(rect, target)| (rect == bounds).then_some(target)));
                if let Some(KeyboardTarget::Application(index)) = keyboard.focused {
                    self.interaction.selected.set(Some(index));
                }
                context.request_redraw_in(panel);
                return EventResult::Consumed;
            }
            ViewEvent::FocusVisibilityChanged { visible } => {
                self.interaction.keyboard.borrow_mut().show_ring = *visible;
                self.search_field().handle_event(search_bounds, event, context);
                context.request_redraw_in(panel);
                return EventResult::Consumed;
            }
            _ => {}
        }
        if matches!(event, ViewEvent::KeyPressed { key: Key::Tab, .. }) {
            return EventResult::Ignored;
        }
        let keyboard_target = self.interaction.keyboard.borrow().focused;
        if let ViewEvent::KeyPressed { key: Key::Enter | Key::Space, .. } = event {
            match keyboard_target {
                Some(KeyboardTarget::PreviousPage) => self.select_page(self.interaction.page.get().saturating_sub(1)),
                Some(KeyboardTarget::NextPage) => self.select_page(self.interaction.page.get() + 1),
                Some(KeyboardTarget::Application(index)) => {
                    if let Some(app) = self.apps.with(|apps| apps.get(index).cloned()) {
                        self.activate(&app, context);
                    }
                }
                None => {}
            }
            if keyboard_target.is_some() {
                context.request_redraw_in(bounds);
                return EventResult::Consumed;
            }
        }
        if matches!(event, ViewEvent::TextInput { text } if !text.contains(['\r', '\n']))
            && !self.interaction.search.is_focused()
        {
            self.interaction.keyboard.borrow_mut().focused = None;
            self.interaction.search.set_focused(true);
            context.request_keyboard_focus(search_bounds);
        }
        if let ViewEvent::Touch { id, phase, position } = *event {
            if let Some(owner) = self.interaction.search_touch.get() {
                if owner != id {
                    return EventResult::Consumed;
                }
                if matches!(phase, TouchPhase::Ended | TouchPhase::Cancelled) {
                    self.interaction.search_touch.set(None);
                }
                return EventResult::Ignored;
            }
            if phase == TouchPhase::Started && search_bounds.contains(position)
                && self.interaction.touch.borrow().is_none()
            {
                // The dispatcher supplies a pointer to the text field for
                // the entire primary contact, including a drag outside it.
                self.interaction.search_touch.set(Some(id));
                return EventResult::Ignored;
            }
        }
        let previous_query = self.interaction.search.value();
        let editing = match event {
            ViewEvent::PointerPressed { position, .. } => search_bounds.contains(*position),
            ViewEvent::PointerMoved { .. }
            | ViewEvent::PointerReleased { .. }
            | ViewEvent::PointerLeft
            | ViewEvent::Backspace
            | ViewEvent::Delete
            | ViewEvent::Home
            | ViewEvent::End
            | ViewEvent::SelectLeft
            | ViewEvent::SelectRight
            | ViewEvent::SelectHome
            | ViewEvent::SelectEnd
            | ViewEvent::SelectAll => true,
            ViewEvent::TextInput { text } => !text.contains(['\r', '\n']),
            ViewEvent::KeyPressed { key, .. } => !matches!(key, Key::Escape | Key::Enter),
            _ => false,
        };
        if editing
            && self.search_field().handle_event(search_bounds, event, context).is_consumed()
        {
            if self.interaction.search.value() != previous_query {
                self.reset_selection();
                context.request_redraw_in(bounds);
            }
            return EventResult::Consumed;
        }

        match event {
            ViewEvent::KeyPressed {
                key: Key::Escape, ..
            } => {
                self.close(context);
            }
            ViewEvent::ArrowLeft => {
                self.move_selection(-1);
                context.request_redraw_in(bounds);
            }
            ViewEvent::ArrowRight => {
                self.move_selection(1);
                context.request_redraw_in(bounds);
            }
            ViewEvent::KeyPressed {
                key: Key::ArrowUp, ..
            } => {
                self.move_selection(-(GRID_COLUMNS as isize));
                context.request_redraw_in(bounds);
            }
            ViewEvent::KeyPressed {
                key: Key::ArrowDown,
                ..
            } => {
                self.move_selection(GRID_COLUMNS as isize);
                context.request_redraw_in(bounds);
            }
            ViewEvent::KeyPressed {
                key: Key::PageUp, ..
            } => {
                self.select_page(self.interaction.page.get().saturating_sub(1));
                context.request_redraw_in(bounds);
            }
            ViewEvent::KeyPressed {
                key: Key::PageDown, ..
            } => {
                self.select_page(self.interaction.page.get().saturating_add(1));
                context.request_redraw_in(bounds);
            }
            ViewEvent::KeyPressed {
                key: Key::Enter, ..
            } => {
                let app = self.interaction
                    .selected
                    .get()
                    .and_then(|index| self.apps.get().get(index).cloned());
                if let Some(app) = app {
                    self.activate(&app, context);
                }
            }
            ViewEvent::TextInput { text } if text.contains(['\r', '\n']) && keyboard_target.is_none() => {
                let app = self.interaction
                    .selected
                    .get()
                    .and_then(|index| self.apps.get().get(index).cloned());
                if let Some(app) = app {
                    self.activate(&app, context);
                }
            }
            ViewEvent::PointerMoved { position } => {
                self.interaction.hovered.set(self.hit_index(panel, *position));
                context.set_cursor(if self.interaction.hovered.get().is_some() {
                    CursorIcon::Pointer
                } else {
                    CursorIcon::Default
                });
                context.request_redraw_in(panel);
            }
            ViewEvent::PointerPressed {
                position,
                button: PointerButton::Primary,
            } => {
                self.interaction.touch.borrow_mut().take();
                let target = self.primary_target(panel, *position, self.page_count(&filtered));
                self.select_primary_target(bounds, panel, target, context);
            }
            ViewEvent::Touch { .. } => {
                self.handle_touch(bounds, panel, self.page_count(&filtered), event, context);
            }
            ViewEvent::PointerReleased {
                position: _,
                button: PointerButton::Primary,
            } => {
                self.interaction.pressed.set(None);
                context.request_redraw_in(bounds);
            }
            ViewEvent::PointerPressed {
                position,
                button: PointerButton::Secondary,
            } => {
                if let Some(index) = self.hit_index(panel, *position) {
                    self.interaction.selected.set(Some(index));
                    self.interaction.menu_index.set(Some(index));
                    self.interaction.menu_position.set(Some(*position));
                    self.interaction.menu_action.set(None);
                    context.request_redraw_in(bounds);
                }
            }
            ViewEvent::Scroll {
                position, delta_y, ..
            } if panel.contains_rounded(22.0, *position) && *delta_y != 0.0 => {
                if *delta_y > 0.0 {
                    self.select_page(self.interaction.page.get().saturating_sub(1));
                } else {
                    self.select_page(self.interaction.page.get().saturating_add(1));
                }
                context.request_redraw_in(bounds);
            }
            _ => {}
        }
        EventResult::Consumed
    }
}

pub(super) fn matching_app_indices(apps: &[AppInfo], query: &str) -> Vec<usize> {
    let query = query.trim().to_lowercase();
    apps.iter()
        .enumerate()
        .filter_map(|(index, app)| {
            let matches = query.is_empty()
                || app.name.to_lowercase().contains(&query)
                || app.bundle_id.to_lowercase().contains(&query)
                || app.developer.to_lowercase().contains(&query);
            matches.then_some(index)
        })
        .collect()
}

fn page_count(item_count: usize) -> usize {
    item_count.div_ceil(PAGE_SIZE).max(1)
}

fn adjacent_selection(filtered: &[usize], selected: Option<usize>, offset: isize) -> Option<usize> {
    let Some(current) =
        selected.and_then(|selected| filtered.iter().position(|index| *index == selected))
    else {
        return filtered.first().copied();
    };
    let target = current
        .saturating_add_signed(offset)
        .min(filtered.len().saturating_sub(1));
    filtered.get(target).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct InputPlatform;
    impl DesktopPlatform for InputPlatform {
        fn system_bar_state(
            &self,
        ) -> Result<crate::platform::SystemBarState, crate::platform::PlatformError> {
            Ok(crate::platform::SystemBarState::default())
        }
        fn refresh(&mut self) -> Result<bool, crate::platform::PlatformError> {
            Ok(false)
        }
        fn open_system_settings(&self) -> Result<(), crate::platform::PlatformError> {
            panic!("input tests cannot launch settings")
        }
        fn perform_system_action(
            &self,
            _: crate::platform::SystemAction,
        ) -> Result<(), crate::platform::PlatformError> {
            panic!("input tests cannot perform system actions")
        }
    }
    fn input_layer(open: bool, language: Language) -> AppLibraryLayer<Rectangle> {
        AppLibraryLayer::new(
            Rectangle::new(),
            language,
            Rc::new(RefCell::new(InputPlatform)),
            State::new(DesktopWindows::default()),
            State::new(Vec::new()),
            State::new(DockPreferences::default()),
            State::new(open),
            Rc::new(AppLibraryInteraction::default()),
            Rc::new(RefCell::new(PendingAppActivation::default())),
            Rc::new(Cell::new(None)),
            Rc::new(RefCell::new(HashMap::new())),
        )
    }
    #[test]
    fn app_library_paints_localized_search_and_application_commands() {
        use viewkit::{draw_command::{DisplayList, DrawCommand}, typography::TextMeasurer};

        for (language, body, menus) in [
            (Language::English, ["Applications", "Search applications", "No applications found"],
             ["Open", "Pin to Dock", "Unpin from Dock"]),
            (Language::Japanese, ["アプリケーション", "アプリケーションを検索", "アプリケーションが見つかりません"],
             ["開く", "Dockに固定", "Dockの固定を解除"]),
        ] {
            let layer = input_layer(true, language);
            for theme in [Theme::MATERIAL_LIGHT, Theme::MATERIAL_DARK] {
                let mut text = TextMeasurer::new();
                let mut list = DisplayList::new();
                let bounds = Rect::new(0., 0., 1280., 800.);
                let mut paint = PaintContext::new(&mut list, &theme, &theme.typography, &mut text);
                layer.paint(bounds, &mut paint);
                let menu = Rect::new(0., 0., 190., 80.);
                layer.pin_menu.paint(menu, &mut paint);
                layer.unpin_menu.paint(menu, &mut paint);
                let labels: Vec<_> = list.commands().iter().filter_map(|draw| match draw {
                    DrawCommand::DrawText { command } => Some(command.text.as_str()),
                    _ => None,
                }).collect();
                for expected in body.into_iter().chain(menus) {
                    assert!(labels.contains(&expected), "missing {expected} in {labels:?}");
                }
            }
        }
    }

    #[test]
    fn rebuilding_the_desktop_preserves_library_search_and_keyboard_identity() {
        use viewkit::{draw_command::DisplayList, typography::TextMeasurer};
        let first = input_layer(true, Language::English);
        first.apps.set(vec![
            app("Files", "org.mochios.files", "mochiOS"),
            app("Terminal", "org.mochios.terminal", "mochiOS"),
        ]);
        let bounds = Rect::new(0., 0., 1280., 800.);
        let theme = Theme::MATERIAL_LIGHT;
        let mut text = TextMeasurer::new();
        first.handle_event(bounds, &ViewEvent::TextInput { text: "files".into() },
            &mut EventContext::new(&theme, &theme.typography, &mut text));
        assert_eq!(first.filtered_indices(), vec![0]);

        let paint = |layer: &AppLibraryLayer<Rectangle>, text: &mut TextMeasurer| {
            let mut list = DisplayList::new();
            let mut nodes = Vec::new();
            layer.paint(bounds,
                &mut PaintContext::new(&mut list, &theme, &theme.typography, text)
                    .with_accessibility_nodes(&mut nodes));
            nodes
        };
        let original = paint(&first, &mut text);
        let mut second = input_layer(true, Language::English);
        second.apps = first.apps.clone();
        second.interaction = Rc::clone(&first.interaction);
        let rebuilt = paint(&second, &mut text);
        assert_eq!(second.filtered_indices(), vec![0], "desktop rebuild reset the query");
        let identity = |nodes: &[AccessibilityNode]| {
            nodes.iter().find(|node| node.label.as_deref() == Some("Search applications"))
                .and_then(|node| node.identity).unwrap()
        };
        assert_eq!(identity(&original), identity(&rebuilt));
    }

    #[test]
    fn library_focus_stays_in_the_dialog_and_announces_the_selected_application() {
        use viewkit::{
            accessibility::AccessibilityRole, draw_command::DisplayList,
            event::EventDispatcher, platform::PlatformEvent, typography::TextMeasurer,
        };

        for theme in [Theme::MATERIAL_LIGHT, Theme::MATERIAL_DARK] {
            let layer = input_layer(true, Language::English);
            layer.apps.set(vec![
                app("Files", "org.mochios.files", "mochiOS"),
                app("Terminal", "org.mochios.terminal", "mochiOS"),
            ]);
            let bounds = Rect::new(0., 0., 1280., 800.);
            let mut text = TextMeasurer::new();
            let mut dispatcher = EventDispatcher::new();
            dispatcher.dispatch(&layer, bounds, &PlatformEvent::Focused(true),
                &mut EventContext::new(&theme, &theme.typography, &mut text));
            let mut list = DisplayList::new();
            let mut nodes = Vec::new();
            layer.paint(bounds,
                &mut PaintContext::new(&mut list, &theme, &theme.typography, &mut text)
                    .with_accessibility_nodes(&mut nodes));
            assert!(nodes.iter().any(|node| node.role == AccessibilityRole::Dialog
                && node.focus_scope && node.label.as_deref() == Some("Applications")),
                "the application library must provide a modal focus scope");
            dispatcher.set_accessibility_nodes(&nodes);
            let press = |key| PlatformEvent::KeyPressed { key, modifiers: KeyModifiers::default() };
            dispatcher.dispatch(&layer, bounds, &press(Key::Tab),
                &mut EventContext::new(&theme, &theme.typography, &mut text));
            dispatcher.dispatch(&layer, bounds, &press(Key::Tab),
                &mut EventContext::new(&theme, &theme.typography, &mut text));

            nodes.clear();
            list.clear();
            layer.paint(bounds,
                &mut PaintContext::new(&mut list, &theme, &theme.typography, &mut text)
                    .with_accessibility_nodes(&mut nodes));
            assert!(nodes.iter().any(|node| node.role == AccessibilityRole::Button
                && node.focused && node.label.as_deref() == Some("Terminal")));
            assert!(!nodes.iter().any(|node| node.role == AccessibilityRole::TextField
                && node.focused));
            dispatcher.dispatch(&layer, bounds, &press(Key::Space),
                &mut EventContext::new(&theme, &theme.typography, &mut text));
            assert!(!layer.open.get());
            assert_eq!(layer.pending_activation.borrow().app.as_ref().unwrap().bundle_id,
                "org.mochios.terminal");
        }
    }

    #[test]
    fn app_library_search_follows_the_design_provider_and_accepts_keyboard_input() {
        use viewkit::{
            accessibility::AccessibilityRole, draw_command::DisplayList,
            typography::TextMeasurer,
        };

        for theme in [Theme::MATERIAL_LIGHT, Theme::MATERIAL_DARK] {
            let layer = input_layer(true, Language::English);
            layer.apps.set(vec![
                app("Files", "org.mochios.files", "mochiOS"),
                app("Terminal", "org.mochios.terminal", "mochiOS"),
            ]);
            let bounds = Rect::new(0., 0., 1280., 800.);
            let mut text = TextMeasurer::new();
            let mut list = DisplayList::new();
            let mut nodes = Vec::new();
            layer.paint(
                bounds,
                &mut PaintContext::new(&mut list, &theme, &theme.typography, &mut text)
                    .with_accessibility_nodes(&mut nodes),
            );
            let search = nodes.iter()
                .find(|node| node.role == AccessibilityRole::TextField
                    && node.label.as_deref() == Some("Search applications"))
                .expect("the library search must be an accessible text field");
            assert_eq!(search.bounds.size.height, 56.0);
            assert!(search.focusable);

            let mut context = EventContext::new(&theme, &theme.typography, &mut text);
            layer.handle_event(bounds, &ViewEvent::TextInput { text: "terminal".into() }, &mut context);
            assert_eq!(layer.filtered_indices(), vec![1]);
            layer.handle_event(bounds, &ViewEvent::SelectAll, &mut context);
            layer.handle_event(bounds, &ViewEvent::TextInput { text: "files".into() }, &mut context);
            assert_eq!(layer.filtered_indices(), vec![0]);
        }
    }

    #[test]
    fn modal_library_claims_the_backdrop_only_while_open() {
        use viewkit::{draw_command::DisplayList, typography::TextMeasurer};
        let layer = input_layer(true, Language::English);
        let bounds = Rect::new(0., 0., 1280., 800.);
        let theme = Theme::LIGHT;
        let mut text = TextMeasurer::new();
        let mut list = DisplayList::new();
        layer.paint(
            bounds,
            &mut PaintContext::new(&mut list, &theme, &theme.typography, &mut text),
        );
        assert!(list.input_regions().contains(&bounds));
        layer.open.set(false);
        list.clear();
        layer.paint(
            bounds,
            &mut PaintContext::new(&mut list, &theme, &theme.typography, &mut text),
        );
        assert!(!list.input_regions().contains(&bounds));
    }
    #[test]
    fn library_closes_on_escape_outside_click_and_capture_preemption() {
        use viewkit::typography::TextMeasurer;
        let theme = Theme::LIGHT;
        let mut text = TextMeasurer::new();
        let bounds = Rect::new(0., 0., 1280., 800.);
        for event in [
            ViewEvent::KeyPressed {
                key: Key::Escape,
                modifiers: KeyModifiers::default(),
            },
            ViewEvent::PointerPressed {
                position: Point::new(1., 400.),
                button: PointerButton::Primary,
            },
            ViewEvent::KeyboardCaptureDenied,
            ViewEvent::FocusChanged { focused: false },
        ] {
            let layer = input_layer(true, Language::English);
            let mut context = EventContext::new(&theme, &theme.typography, &mut text);
            layer.handle_event(bounds, &event, &mut context);
            assert!(!layer.open.get(), "panel remained open after {event:?}");
        }
    }

    #[test]
    fn touch_launches_the_pressed_application_only_on_matching_release() {
        use viewkit::{
            event::EventDispatcher,
            platform::{PlatformEvent, TouchPhase},
            typography::TextMeasurer,
        };

        let layer = input_layer(true, Language::English);
        layer.apps.set(vec![
            app("Files", "org.mochios.files", "mochiOS"),
            app("Terminal", "org.mochios.terminal", "mochiOS"),
        ]);
        let bounds = Rect::new(0., 0., 1280., 800.);
        let panel = AppLibraryLayer::<Rectangle>::panel_rect(bounds, 2, false);
        let files = AppLibraryLayer::<Rectangle>::item_rect(panel, 0);
        let terminal = AppLibraryLayer::<Rectangle>::item_rect(panel, 1);
        let theme = Theme::MATERIAL_LIGHT;
        let mut text = TextMeasurer::new();
        let mut context = EventContext::new(&theme, &theme.typography, &mut text);
        let mut dispatcher = EventDispatcher::new();
        let mut send = |id, phase, item: Rect| {
            dispatcher.dispatch(
                &layer,
                bounds,
                &PlatformEvent::Touch {
                    id,
                    phase,
                    x: (item.origin.x + item.size.width / 2.) as _,
                    y: (item.origin.y + item.size.height / 2.) as _,
                },
                &mut context,
            );
        };

        send(1, TouchPhase::Started, files);
        assert_eq!(layer.interaction.pressed.get(), Some(0));
        send(2, TouchPhase::Started, terminal);
        send(2, TouchPhase::Ended, terminal);
        assert!(layer.pending_activation.borrow().app.is_none());
        send(1, TouchPhase::Moved, terminal);
        send(1, TouchPhase::Ended, files);
        assert!(layer.open.get());
        assert!(layer.pending_activation.borrow().app.is_none());

        send(3, TouchPhase::Started, files);
        send(3, TouchPhase::Cancelled, files);
        assert!(layer.interaction.pressed.get().is_none());
        assert!(layer.pending_activation.borrow().app.is_none());

        send(4, TouchPhase::Started, files);
        assert!(layer.pending_activation.borrow().app.is_none());
        send(4, TouchPhase::Ended, files);
        assert!(!layer.open.get());
        let pending = layer.pending_activation.borrow();
        assert_eq!(pending.app.as_ref().unwrap().bundle_id, "org.mochios.files");
    }

    #[test]
    fn page_motion_retargets_without_jumping_and_reduced_motion_is_immediate() {
        let now = Instant::now();
        let motion = Theme::LIGHT.motion.standard;
        let mut page = PageMotion::default();
        assert_eq!(page.sample(1, motion, now).0, 0.);
        let time = now + Duration::from_millis(50);
        let (between, deadline) = page.sample(1, motion, time);
        assert!(between > 0. && between < 1. && deadline.is_some());
        assert!((page.sample(0, motion, time).0 - between).abs() < 0.0001);
        let (end, deadline) = page.sample(0, motion, now + Duration::from_secs(4));
        assert_eq!(end, 0.);
        assert!(deadline.is_none());
        assert_eq!(
            page.sample(1, Theme::LIGHT.motion.reduced().standard, now),
            (1., None)
        );
        let bounds = Rect::new(0., 0., 1920., 1080.);
        assert_eq!(
            AppLibraryLayer::<Rectangle>::panel_rect(bounds, 2, true),
            AppLibraryLayer::<Rectangle>::panel_rect(bounds, PAGE_SIZE, true)
        );
    }

    fn app(name: &str, bundle_id: &str, developer: &str) -> AppInfo {
        AppInfo {
            root: PathBuf::new(),
            name: name.to_owned(),
            bundle_id: bundle_id.to_owned(),
            version: String::from("1.0.0"),
            developer: developer.to_owned(),
            entry: String::from("entry.elf"),
            description: String::new(),
            icon: None,
            resources: Vec::new(),
        }
    }

    #[test]
    fn search_matches_name_bundle_and_developer_case_insensitively() {
        let apps = vec![
            app("Files", "org.mochios.files", "mochiOS"),
            app("Terminal", "org.mochios.terminal", "System Team"),
        ];
        assert_eq!(matching_app_indices(&apps, "FILE"), vec![0]);
        assert_eq!(matching_app_indices(&apps, "terminal"), vec![1]);
        assert_eq!(matching_app_indices(&apps, "system team"), vec![1]);
        assert_eq!(matching_app_indices(&apps, "missing"), Vec::<usize>::new());
    }

    #[test]
    fn embedded_fallback_application_icon_is_valid_svg() {
        assert!(super::super::app_icon::fallback_app_icon().is_some());
    }

    #[test]
    fn development_test_app_is_listed_and_searchable() {
        let apps = vec![
            app("ViewKit Test", "org.mochios.viewkit-test", "mochiOS"),
            app("Files", "org.mochios.files", "mochiOS"),
        ];
        assert_eq!(matching_app_indices(&apps, ""), vec![0, 1]);
        assert_eq!(matching_app_indices(&apps, "viewkit"), vec![0]);
    }

    #[test]
    fn page_count_keeps_an_empty_page_and_rounds_up() {
        assert_eq!(page_count(0), 1);
        assert_eq!(page_count(PAGE_SIZE), 1);
        assert_eq!(page_count(PAGE_SIZE + 1), 2);
    }

    #[test]
    fn panel_height_follows_the_number_of_visible_rows() {
        let bounds = Rect::new(0.0, 0.0, 1280.0, 800.0);
        let one_row = AppLibraryLayer::<Rectangle>::panel_rect(bounds, 5, false);
        let two_rows = AppLibraryLayer::<Rectangle>::panel_rect(bounds, 6, false);
        let paginated = AppLibraryLayer::<Rectangle>::panel_rect(bounds, PAGE_SIZE, true);
        assert_eq!(one_row.size.height, 226.0);
        assert_eq!(two_rows.size.height, 334.0);
        assert_eq!(paginated.size.height, 468.0);
    }

    #[test]
    fn selection_navigation_uses_filtered_app_indices() {
        let filtered = vec![2, 5, 9];
        assert_eq!(adjacent_selection(&filtered, None, 1), Some(2));
        assert_eq!(adjacent_selection(&filtered, Some(5), 1), Some(9));
        assert_eq!(adjacent_selection(&filtered, Some(5), -1), Some(2));
        assert_eq!(adjacent_selection(&filtered, Some(9), 1), Some(9));
        assert_eq!(adjacent_selection(&[], None, 1), None);
    }

    #[test]
    fn pending_activation_waits_for_a_closed_frame_before_launching() {
        let expected = app("Terminal", "org.mochios.terminal", "mochiOS");
        let mut pending = PendingAppActivation::default();
        assert!(matches!(pending.advance(), PendingActivationStep::Idle));
        pending.queue(expected.clone());
        assert!(matches!(
            pending.advance(),
            PendingActivationStep::PresentClosedFrame
        ));
        let PendingActivationStep::Launch(actual) = pending.advance() else {
            panic!("activation did not advance after the closed frame");
        };
        assert_eq!(actual, expected);
        assert!(matches!(pending.advance(), PendingActivationStep::Idle));
    }
}

/// Shared launch/activation path for both shell presentations.
pub(super) fn perform_activation(
    app: &AppInfo,
    platform: &Rc<RefCell<dyn DesktopPlatform>>,
    windows: &State<DesktopWindows>,
    fast_poll_until: &Rc<Cell<Option<Instant>>>,
    launch_failure_states: &Rc<
        RefCell<HashMap<crate::window::WindowId, super::launch_failure::LaunchFailureWindowState>>,
    >,
) {
    let running_process = platform.borrow().process_id_for_bundle(&app.bundle_id);
    let process_id = match running_process {
        Some(process_id) => process_id,
        None => match platform.borrow_mut().launch_app(app) {
            Ok(launch) => {
                fast_poll_until.set(Some(Instant::now() + Duration::from_secs(5)));
                match launch {
                    AppLaunch::Ready(process_id) => process_id,
                    AppLaunch::Starting => return,
                }
            }
            Err(error) => {
                windows.update(|desktop| {
                    super::launch_failure::open(app, error, desktop, launch_failure_states);
                });
                return;
            }
        },
    };
    if running_process.is_some()
        && let Err(error) = platform.borrow().activate_application(process_id)
    {
        eprintln!("failed to activate app {}: {error:?}", app.bundle_id);
    }
    windows.update(|desktop| {
        desktop.activate_process(process_id);
    });
}
