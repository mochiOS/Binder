use viewkit::theme::component_metrics::dock as ui_size;
use std::cell::Cell;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use std::time::{Duration, Instant};

use super::{dock, launch_failure, top_bar};

use crate::control_center_preferences::ControlCenterPreferences;
use crate::desktop::WindowResize;
use crate::dock_preferences::DockPreferences;

use crate::platform::ContextMenuModel;
use crate::platform::{AppInfo, DesktopPlatform, ProcessId, RemoteWindowId, SystemBarState};

use crate::window::{DesktopWindows, WindowDrag, WindowId};

use crate::apps;
use viewkit::decoration::metrics as decoration_metrics;
use viewkit::{
    event::{EventContext, EventResult, ViewEvent},
    prelude::*,
    view::{Constraints, MeasureContext, PaintContext},
};

const PLATFORM_REFRESH_INTERVAL: Duration = Duration::from_secs(1);
const LAUNCH_REFRESH_INTERVAL: Duration = Duration::from_millis(100);
use viewkit::theme::desktop_metrics::damage::SYSTEM_OVERLAY_DAMAGE_HEIGHT;
use viewkit::theme::desktop_metrics::damage::DOCK_DAMAGE_HEIGHT;

pub(crate) fn view(
    system_bar: State<SystemBarState>,
    status_area_interaction: Rc<super::status_area::StatusAreaInteraction>,
    platform: Rc<RefCell<dyn DesktopPlatform>>,
    menu_open: State<bool>,
    menu_interaction: Rc<super::popup_menu::PopupMenuInteraction>,
    control_center_open: State<bool>,
    notification_center_open: State<bool>,
    notification_center_interaction: Rc<super::notification_center::NotificationCenterInteraction>,
    control_center_preferences: Rc<RefCell<ControlCenterPreferences>>,
    control_center_interaction: Rc<RefCell<super::control_center::ControlCenterInteraction>>,
    control_center_editor_interaction: Rc<
        RefCell<super::control_center_editor::ControlCenterEditorInteraction>,
    >,
    windows: State<DesktopWindows>,
    window_drag: State<Option<WindowDrag>>,
    resize: State<Option<WindowResize>>,
    apps: State<Vec<AppInfo>>,
    dock_hovered: Rc<Cell<Option<usize>>>,
    dock_pressed: Rc<dock::DockPress>,
    dock_pointer: Rc<Cell<Option<Point>>>,
    dock_visibility: Rc<RefCell<dock::DockVisibility>>,
    dock_running_apps: State<Vec<String>>,
    dock_preferences: State<DockPreferences>,
    app_library_open: State<bool>,
    app_library_interaction: Rc<super::app_library::AppLibraryInteraction>,
    app_switcher: Rc<RefCell<super::app_switcher::AppSwitcherState>>,
    spotlight: Rc<RefCell<super::spotlight::SpotlightState>>,
    pending_app_activation: Rc<RefCell<super::app_library::PendingAppActivation>>,
    fast_poll_until: Rc<Cell<Option<Instant>>>,
    cursor_pointer: Rc<std::cell::Cell<Option<Point>>>,
    cursor_initialized: Rc<Cell<bool>>,
    test_window_states: Rc<RefCell<HashMap<WindowId, super::test::TestWindowState>>>,
    launch_failure_states: Rc<
        RefCell<HashMap<WindowId, super::launch_failure::LaunchFailureWindowState>>,
    >,
    context_menu: State<Option<ContextMenuModel>>,
    context_menu_interaction: &super::context_menu::ContextMenuInteraction,
    wallpaper: super::wallpaper::Wallpaper,
    session_user: String,
    icon_cache: super::AppIcons,
) -> Box<dyn View + 'static> {
    let refresh_driver = PlatformRefreshView::new(
        Rc::clone(&platform),
        system_bar.clone(),
        windows.clone(),
        window_drag.clone(),
        resize.clone(),
        apps.clone(),
        dock_running_apps.clone(),
        Rc::clone(&fast_poll_until),
        Rc::clone(&launch_failure_states),
    );

    let desktop_content = Background::new().background(refresh_driver).content(
        Background::new()
            .background(Rectangle::new().color(RectangleColor::Custom(Color::TRANSPARENT)))
            .content(wallpaper),
    );

    let windowed_desktop = super::window_layer::WindowLayer::new(
        desktop_content,
        windows.clone(),
        window_drag.clone(),
        resize.clone(),
        test_window_states,
        menu_interaction.session_prompt.clone(),
        Rc::clone(&launch_failure_states),
        Rc::clone(&control_center_preferences),
        control_center_editor_interaction,
        apps.clone(),
    );

    let calendar_apps = apps.clone();
    let calendar_activation = pending_app_activation.clone();
    let calendar_menu = menu_open.clone();
    let calendar_controls = control_center_open.clone();
    let calendar_notifications = notification_center_open.clone();
    let chrome = Rc::new(
        top_bar::view(
            system_bar.clone(),
            menu_open.clone(),
            control_center_open.clone(),
            notification_center_open.clone(),
            apps.clone(),
            control_center_preferences.clone(),
            control_center_interaction.clone(),
        )
        .on_clock_click(move || {
            if let Some(calendar) = calendar_apps
                .get()
                .into_iter()
                .find(|app| app.bundle_id == "org.mochios.calendar")
            {
                calendar_menu.set(false);
                calendar_controls.set(false);
                calendar_notifications.set(false);
                calendar_activation.borrow_mut().queue(calendar);
            }
        }),
    );
    let windowed_desktop = super::status_area::StatusAreaLayer::new(
        windowed_desktop,
        chrome.clone(),
        status_area_interaction,
        windows.clone(),
        window_drag,
        resize,
        control_center_preferences.clone(),
        platform.clone(),
        menu_open.clone(),
        control_center_open.clone(),
        notification_center_open.clone(),
    );

    let language = system_bar.with(|state| state.interface_language)
        .unwrap_or(appcore::localization::Language::English);
    let docked_desktop = dock::DockLayer::new(
        windowed_desktop,
        language,
        Rc::clone(&platform),
        windows.clone(),
        apps.clone(),
        dock_hovered,
        dock_pressed,
        dock_pointer,
        Rc::clone(&cursor_pointer),
        dock_visibility,
        dock_running_apps.clone(),
        dock_preferences.clone(),
        app_library_open.clone(),
        Rc::clone(&fast_poll_until),
        Rc::clone(&launch_failure_states),
    )
    .with_icon_cache(icon_cache.clone());

    let notified_desktop = super::notification_center::NotificationCenterLayer::new(
        docked_desktop,
        notification_center_open.clone(),
        Rc::clone(&platform),
        apps.clone(),
        notification_center_interaction,
        Rc::clone(&pending_app_activation),
    )
    .with_icon_cache(icon_cache.clone());
    let root = super::app_library::AppLibraryLayer::new(
        notified_desktop,
        language,
        Rc::clone(&platform),
        windows.clone(),
        apps.clone(),
        dock_preferences,
        app_library_open.clone(),
        app_library_interaction,
        Rc::clone(&pending_app_activation),
        Rc::clone(&fast_poll_until),
        launch_failure_states,
    )
    .with_icon_cache(icon_cache.clone());
    let root = super::app_switcher::AppSwitcherLayer::new(
        root,
        Rc::clone(&platform),
        windows.clone(),
        apps.clone(),
        dock_running_apps,
        app_switcher,
    )
    .with_icon_cache(icon_cache.clone());
    let root = super::context_menu::ContextMenuLayer::new(
        root, Rc::clone(&platform), context_menu, context_menu_interaction,
    );
    let root = super::control_center::ControlCenterLayer::new(
        root,
        control_center_open.clone(),
        notification_center_open.clone(),
        system_bar.clone(),
        control_center_preferences,
        control_center_interaction,
        Rc::clone(&platform),
        Rc::clone(&pending_app_activation),
        apps.clone(),
        Rc::clone(&fast_poll_until),
    );
    let settings_apps = apps.clone();
    let settings_activation = Rc::clone(&pending_app_activation);
    let os_menu = super::menu::view(
        Rc::clone(&platform),
        move || settings_activation
            .borrow_mut()
            .queue_bundle(&settings_apps, crate::apps::SETTINGS_BUNDLE_ID),
        menu_open.clone(),
        windows.clone(),
        session_user,
        language,
        &menu_interaction.items,
    );
    let mut root =
        super::popup_menu::PopupMenu::new(
            root, os_menu, menu_open.clone(), control_center_open.clone(), menu_interaction,
        );
    root.notification_open = Some(notification_center_open.clone());
    root.windows = Some(windows.clone());
    let root = super::spotlight::SpotlightLayer::new(
        root,
        spotlight,
        Rc::clone(&platform),
        windows.clone(),
        apps,
        pending_app_activation,
        menu_open,
        control_center_open,
        notification_center_open,
        app_library_open,
    )
    .with_language(language)
    .with_icon_cache(icon_cache.clone());
    let root = PointerTracker::new(root, Rc::clone(&cursor_pointer)).with_chrome(chrome);

    #[cfg(target_os = "mochios")]
    {
        let _ = cursor_initialized;
        Box::new(root)
    }

    #[cfg(not(target_os = "mochios"))]
    {
        Box::new(super::cursor::CursorLayer::new(
            root,
            cursor_pointer,
            cursor_initialized,
        ))
    }
}

struct PointerTracker<C> {
    content: C,
    position: Rc<Cell<Option<Point>>>,
    chrome: Option<Rc<top_bar::SystemBar>>,
}

impl<C: View> PointerTracker<C> {
    fn with_chrome(mut self, chrome: Rc<top_bar::SystemBar>) -> Self {
        self.chrome = Some(chrome);
        self
    }
    fn new(content: C, position: Rc<Cell<Option<Point>>>) -> Self {
        Self {
            content,
            position,
            chrome: None,
        }
    }
}

impl<C: View> View for PointerTracker<C> {
    fn measure(&self, constraints: Constraints, context: &mut MeasureContext<'_>) -> Size {
        self.content.measure(constraints, context)
    }

    fn paint(&self, bounds: Rect, context: &mut PaintContext<'_>) {
        self.content.paint(bounds, context);
        if let Some(chrome) = &self.chrome
            && let Some(damage) = chrome.sync_pointer(self.position.get())
        {
            context.request_redraw_in_at(damage, Instant::now());
        }
    }

    fn handle_event(
        &self,
        bounds: Rect,
        event: &ViewEvent,
        context: &mut EventContext<'_>,
    ) -> EventResult {
        let next = match event {
            ViewEvent::PointerMoved { position }
            | ViewEvent::PointerPressed { position, .. }
            | ViewEvent::PointerReleased { position, .. } => Some(Some(*position)),
            ViewEvent::PointerLeft | ViewEvent::FocusChanged { focused: false } => Some(None),
            _ => None,
        };
        if let Some(next) = next {
            let previous = self.position.replace(next);
            if previous != next {
                let dock_zone = Rect::new(
                    bounds.origin.x,
                    bounds.origin.y + (bounds.size.height - ui_size::REVEAL_HEIGHT).max(0.0),
                    bounds.size.width,
                    bounds.size.height.min(ui_size::REVEAL_HEIGHT),
                );
                if previous.is_some_and(|point| dock_zone.contains(point))
                    || next.is_some_and(|point| dock_zone.contains(point))
                {
                    context.request_redraw_in(dock_zone);
                }
            }
        }
        if let Some(chrome) = &self.chrome
            && let Some(damage) = chrome.sync_pointer(self.position.get())
        {
            if !chrome.is_hovered() {
                chrome.handle_part(
                    1,
                    Rect::new(
                        bounds.origin.x,
                        bounds.origin.y,
                        bounds.size.width,
                        super::desktop_metrics::SYSTEM_HEIGHT,
                    ),
                    &ViewEvent::PointerLeft,
                    context,
                );
            }
            context.request_redraw_in(damage);
        }
        self.content.handle_event(bounds, event, context)
    }
}

#[cfg(test)]
mod pointer_tracker_tests {
    use super::*;

    struct ConsumingView;

    impl View for ConsumingView {
        fn measure(&self, constraints: Constraints, _context: &mut MeasureContext<'_>) -> Size {
            constraints.maximum
        }

        fn paint(&self, _bounds: Rect, _context: &mut PaintContext<'_>) {}

        fn handle_event(
            &self,
            _bounds: Rect,
            _event: &ViewEvent,
            _context: &mut EventContext<'_>,
        ) -> EventResult {
            EventResult::Consumed
        }
    }

    #[test]
    fn removes_status_hover_even_when_a_menu_consumes_pointer_motion() {
        let position = Rc::new(Cell::new(None));
        let interaction = Rc::new(RefCell::new(
            super::super::control_center::ControlCenterInteraction::default(),
        ));
        let chrome = Rc::new(top_bar::view(
            State::new(SystemBarState::default()),
            State::new(false),
            State::new(true),
            State::new(false),
            State::new(Vec::new()),
            Rc::new(RefCell::new(ControlCenterPreferences::default())),
            interaction.clone(),
        ));
        let bounds = Rect::new(0.0, 0.0, 1280.0, 800.0);
        let strip = Rect::new(
            0.0,
            0.0,
            1280.0,
            super::super::desktop_metrics::SYSTEM_HEIGHT,
        );
        chrome.set_presented_frame(Some(chrome.pill(strip)));
        let layer = PointerTracker::new(ConsumingView, position).with_chrome(chrome.clone());
        let theme = Theme::current();
        let mut measurer = viewkit::typography::TextMeasurer::new();
        let mut context = EventContext::new(&theme, &theme.typography, &mut measurer);
        let inside = ViewEvent::PointerMoved {
            position: Point::new(chrome.pill(strip).origin.x + 60.0, 27.0),
        };
        chrome.handle_part(1, strip, &inside, &mut context);
        layer.handle_event(bounds, &inside, &mut context);
        assert!(chrome.is_hovered());
        assert!(interaction.borrow().status_buttons["chrome.clock"].is_hovered());
        layer.handle_event(
            bounds,
            &ViewEvent::PointerMoved {
                position: Point::new(1100.0, 180.0),
            },
            &mut context,
        );
        assert!(!chrome.is_hovered());
        assert!(!interaction.borrow().status_buttons["chrome.clock"].is_hovered());
    }

    #[test]
    fn desktop_rebuild_preserves_pending_status_click() {
        let position = Point::new(1220.0, 26.0);
        let cursor = Rc::new(Cell::new(Some(position)));
        let controls = State::new(false);
        let interaction = Rc::new(RefCell::new(
            super::super::control_center::ControlCenterInteraction::default(),
        ));
        let chrome = || Rc::new(top_bar::view(
            State::new(SystemBarState::default()),
            State::new(false),
            controls.clone(),
            State::new(false),
            State::new(Vec::new()),
            Rc::new(RefCell::new(ControlCenterPreferences::default())),
            interaction.clone(),
        ));
        let bounds = Rect::new(0.0, 0.0, 1280.0, 800.0);
        let strip = Rect::new(0.0, 0.0, 1280.0, super::super::desktop_metrics::SYSTEM_HEIGHT);
        let before = chrome();
        before.set_presented_frame(Some(before.pill(strip)));
        let theme = Theme::MATERIAL_DARK;
        let mut text = viewkit::typography::TextMeasurer::new();
        let mut context = EventContext::new(&theme, &theme.typography, &mut text);
        before.handle_part(1, strip, &ViewEvent::PointerPressed {
            position, button: viewkit::platform::PointerButton::Primary,
        }, &mut context);
        assert!(before.is_hovered());

        let after = chrome();
        let tracker = PointerTracker::new(ConsumingView, cursor).with_chrome(after.clone());
        tracker.handle_event(bounds, &ViewEvent::FocusVisibilityChanged { visible: false }, &mut context);
        after.handle_part(1, strip, &ViewEvent::PointerReleased {
            position, button: viewkit::platform::PointerButton::Primary,
        }, &mut context);

        assert!(controls.get(), "the same visible status button still owns the click");
        assert!(interaction.borrow().pending_status_item.is_some());
    }

    #[test]
    fn tracks_pointer_even_when_child_consumes_motion() {
        let position = Rc::new(Cell::new(None));
        let layer = PointerTracker::new(ConsumingView, Rc::clone(&position));
        let theme = Theme::current();
        let mut measurer = viewkit::typography::TextMeasurer::new();
        let mut context = EventContext::new(&theme, &theme.typography, &mut measurer);
        let result = layer.handle_event(
            Rect::new(0.0, 0.0, 1280.0, 800.0),
            &ViewEvent::PointerMoved {
                position: Point::new(640.0, 790.0),
            },
            &mut context,
        );
        assert_eq!(result, EventResult::Consumed);
        assert_eq!(position.get(), Some(Point::new(640.0, 790.0)));
    }
}

pub(super) struct PlatformRefreshView {
    platform: Rc<RefCell<dyn DesktopPlatform>>,

    system_bar: State<SystemBarState>,

    windows: State<DesktopWindows>,
    window_drag: State<Option<WindowDrag>>,
    resize: State<Option<WindowResize>>,

    apps: State<Vec<AppInfo>>,

    dock_running_apps: State<Vec<String>>,
    fast_poll_until: Rc<Cell<Option<Instant>>>,
    launch_failure_states: Rc<RefCell<HashMap<WindowId, launch_failure::LaunchFailureWindowState>>>,
    last_refresh: Cell<Option<Instant>>,
}

impl PlatformRefreshView {
    pub(super) fn new(
        platform: Rc<RefCell<dyn DesktopPlatform>>,

        system_bar: State<SystemBarState>,

        windows: State<DesktopWindows>,
        window_drag: State<Option<WindowDrag>>,
        resize: State<Option<WindowResize>>,

        apps: State<Vec<AppInfo>>,

        dock_running_apps: State<Vec<String>>,
        fast_poll_until: Rc<Cell<Option<Instant>>>,
        launch_failure_states: Rc<RefCell<HashMap<WindowId, launch_failure::LaunchFailureWindowState>>>,
    ) -> Self {
        Self {
            platform,
            system_bar,
            windows,
            window_drag,
            resize,
            apps,
            dock_running_apps,
            fast_poll_until,
            launch_failure_states,
            last_refresh: Cell::new(None),
        }
    }

    fn check_dispatch(&self, now: Instant, bounds: Rect, context: &mut PaintContext<'_>) {
        if self.windows.with(|d| d.dispatch_poll.is_some_and(|last|
            now.saturating_duration_since(last) < Duration::from_secs(1))) { return; }
        let platform = self.platform.borrow();
        let stalled = platform.stalled_window();
        let mut changed = false;
        self.windows.update_for_repaint(|desktop| {
            desktop.dispatch_poll = Some(now);
            if let Some((old, id)) = desktop.stall_prompt {
                if Some(old) == stalled { return; }
                desktop.stall_prompt = None;
                if self.launch_failure_states.borrow().get(&id).is_some_and(|s| s.waits_for(old)) {
                    desktop.close(id);
                    changed = true;
                }
            }
            if let Some(request) = stalled
                && !desktop.windows.iter().any(|w| w.renderer == apps::LAUNCH_FAILURE_ENTRY)
            {
                self.apps.with(|apps| {
                    if let Some(app) = apps.iter().find(|app|
                        platform.process_id_for_bundle(&app.bundle_id) == Some(request.process_id))
                    {
                        launch_failure::waiting(app, request, true, desktop, &self.launch_failure_states);
                        desktop.stall_prompt = desktop.focused.map(|id| (request, id));
                        changed = true;
                    }
                });
            }
        });
        if changed { context.request_redraw_in_at(bounds, now); }
    }

    fn refresh_interval(&self) -> Duration {
        #[cfg(target_os = "linux")]
        if std::env::var_os("MOCHIOS_PREVIEW_APPS").is_some() {
            return Duration::from_millis(16);
        }
        if self
            .fast_poll_until
            .get()
            .is_some_and(|until| Instant::now() < until)
        {
            LAUNCH_REFRESH_INTERVAL
        } else {
            PLATFORM_REFRESH_INTERVAL
        }
    }

    fn system_bar_damage(bounds: Rect) -> Rect {
        Rect::new(
            bounds.origin.x,
            bounds.origin.y,
            bounds.size.width,
            SYSTEM_OVERLAY_DAMAGE_HEIGHT.min(bounds.size.height),
        )
    }

    fn dock_damage(bounds: Rect) -> Rect {
        let height = DOCK_DAMAGE_HEIGHT.min(bounds.size.height);
        Rect::new(
            bounds.origin.x,
            bounds.origin.y + bounds.size.height - height,
            bounds.size.width,
            height,
        )
    }

    fn visible_windows_damage(&self) -> Option<Rect> {
        self.windows.with(|desktop| {
            desktop
                .windows
                .iter()
                .filter(|window| !window.minimized)
                .map(|window| super::window_layer::window_reveal_damage(window.frame))
                .reduce(Rect::union)
        })
    }

    fn window_change_damage(before: Option<Rect>, after: Option<Rect>) -> Option<Rect> {
        match (before, after) {
            (Some(before), Some(after)) => Some(before.union(after)),
            (Some(dirty), None) | (None, Some(dirty)) => Some(dirty),
            (None, None) => None,
        }
    }
}

impl View for PlatformRefreshView {
    fn paint(&self, bounds: Rect, context: &mut PaintContext<'_>) {
        let poll_wake_region = Rect::new(bounds.origin.x, bounds.origin.y, 1.0, 1.0);
        let needs_notifications = self
            .windows
            .with(DesktopWindows::has_pending_platform_notifications);

        let now = Instant::now();
        let interval = self.refresh_interval();
        if !needs_notifications
            && let Some(last) = self.last_refresh.get()
            && let Some(next) = last.checked_add(interval)
            && now < next
        {
            context.request_redraw_in_at(poll_wake_region, next);
            return;
        }
        self.last_refresh.set(Some(now));

        let (pending_close_requests, resized_notifications, focus_notifications) =
            if needs_notifications {
                let mut close_requests = Vec::new();

                let mut resized = Vec::new();

                let mut focus_changed = Vec::new();

                self.windows.update_for_repaint(|desktop| {
                    close_requests = desktop.take_pending_close_requests();

                    (resized, focus_changed) = desktop.take_window_state_notifications();
                });

                (close_requests, resized, focus_changed)
            } else {
                (Vec::new(), Vec::new(), Vec::new())
            };

        let mut current = true;
        let active_processes = self.windows.with(DesktopWindows::process_ids);

        let (
            system_bar_changed,
            create_requests,
            close_requests,
            exited_processes,
            failed_close_requests,
            running_apps,
            discovered_apps,
            launch_failures,
        ) =
            {
                let mut platform = self.platform.borrow_mut();

                let mut failed_close_requests = Vec::new();

                for request in pending_close_requests {
                    if let Err(error) =
                        platform.request_window_close(request.process_id, request.window)
                    {
                        binder_error!("failed to request window close: {error:?}",);

                        failed_close_requests.push(request);
                    }
                }

                for notification in resized_notifications {
                    if let Err(error) = platform.notify_window_resized(notification) {
                        binder_error!("failed to notify window resize: {error:?}",);
                    }
                }

                for notification in focus_notifications {
                    if let Err(error) = platform.notify_window_focus_changed(notification) {
                        binder_error!("failed to notify window focus: {error:?}",);
                    }
                }

                if let Err(error) = platform.synchronize_applications(&active_processes) {
                    current = false;
                    binder_error!("failed to synchronize applications: {error:?}",);
                }

                let system_bar_changed = platform.refresh().unwrap_or_else(|error| {
                    current = false;
                    binder_error!("failed to refresh platform: {error:?}",);

                    false
                });

                match platform.native_window_snapshot() {
                    Ok(Some(snapshot)) => {
                        if self
                            .windows
                            .update_for_repaint(|desktop| desktop.synchronize_native(&snapshot))
                        {
                            context.request_redraw_in_at(bounds, Instant::now());
                        }
                    }
                    Ok(None) => {}
                    Err(error) => {
                        current = false;
                        binder_error!("failed to refresh native windows: {error:?}");
                    }
                }

                if platform.take_content_changed() {
                    if let Some(dirty) = self.visible_windows_damage() {
                        context.request_redraw_in_at(dirty, Instant::now());
                    }
                }
                let decorations = platform.take_window_decorations();
                if !decorations.is_empty() {
                    self.windows.update(|desktop| {
                        for (pid, remote, config) in decorations {
                            if let Some(window) = desktop.windows.iter_mut().find(|w| {
                                w.process_id == Some(pid) && w.remote_window == Some(remote)
                            }) {
                                let was = window.integrated();
                                let integrated =
                                    config.mode == viewkit::decoration::DecorationMode::Integrated;
                                if was != integrated {
                                    window.frame.size.height = (window.frame.size.height
                                        + if integrated {
                                            -(decoration_metrics::TITLE_BAR_HEIGHT as f32)
                                        } else {
                                            decoration_metrics::TITLE_BAR_HEIGHT as f32
                                        })
                                    .max(1.0);
                                }
                                if integrated {
                                    window.frame.size.width = window
                                        .frame
                                        .size
                                        .width
                                        .max(decoration_metrics::CONTROLS_WIDTH as f32);
                                    window.frame.size.height = window.frame.size.height.max(
                                        config
                                            .height
                                            .max(decoration_metrics::TITLE_BAR_HEIGHT as f32),
                                    );
                                }
                                window.resizable = config.resizable;
                                window.decoration = Some(config);
                            }
                        }
                    });
                    context.request_redraw_at(Instant::now());
                }
                let states = self.windows.with(|desktop| {
                    desktop
                        .windows
                        .iter()
                        .filter_map(|w| {
                            let pid = w.process_id?;
                            let remote = w.remote_window?;
                            let integrated = w.integrated();
                            Some((
                                pid,
                                remote,
                                viewkit::decoration::DecorationLayout {
                                    height: if integrated {
                                        w.titlebar_bounds().size.height
                                    } else {
                                        0.0
                                    },
                                    controls_width: if integrated {
                                        decoration_metrics::CONTROLS_WIDTH as f32
                                    } else {
                                        0.0
                                    },
                                    state: if w.minimized {
                                        viewkit::decoration::WindowState::Minimized
                                    } else if w.restore_frame.is_some() {
                                        viewkit::decoration::WindowState::Maximized
                                    } else {
                                        viewkit::decoration::WindowState::Normal
                                    },
                                },
                            ))
                        })
                        .collect::<Vec<_>>()
                });
                for (pid, remote, layout) in states {
                    let _ = platform.notify_decoration_state(pid, remote, layout);
                }
                for (pid, remote, point, edge) in platform.take_window_gestures() {
                    if let Some(window) = self.windows.with(|d| {
                        d.windows
                            .iter()
                            .find(|w| {
                                w.process_id == Some(pid)
                                    && w.remote_window == Some(remote)
                                    && !w.minimized
                            })
                            .cloned()
                    }) {
                        if window.restore_frame.is_some() {
                            continue;
                        }
                        let origin = Point::new(
                            window.frame.origin.x + point.x,
                            window.frame.origin.y
                                + point.y
                                + if window.integrated() {
                                    0.0
                                } else {
                                    decoration_metrics::TITLE_BAR_HEIGHT as f32
                                },
                        );
                        if edge == 0 {
                            self.window_drag.set(Some(crate::window::WindowDrag {
                                window: window.id,
                                pointer_origin: origin,
                                window_origin: window.frame.origin,
                            }));
                            self.resize.set(None);
                        } else if window.resizable {
                            let edge = match edge {
                                1 => crate::desktop::ResizeEdge::Left,
                                2 => crate::desktop::ResizeEdge::Right,
                                4 => crate::desktop::ResizeEdge::Top,
                                8 => crate::desktop::ResizeEdge::Bottom,
                                5 => crate::desktop::ResizeEdge::TopLeft,
                                6 => crate::desktop::ResizeEdge::TopRight,
                                9 => crate::desktop::ResizeEdge::BottomLeft,
                                _ => crate::desktop::ResizeEdge::BottomRight,
                            };
                            self.resize.set(Some(crate::desktop::WindowResize {
                                window: window.id,
                                edge,
                                pointer_origin: origin,
                                frame_origin: window.frame.origin,
                                frame_size: window.frame.size,
                            }));
                            self.window_drag.set(None);
                        }
                    }
                }
                let titles = platform.take_window_titles();
                if !titles.is_empty() {
                    self.windows.update(|desktop| {
                        for (process, remote, title) in titles {
                            if let Some(window) = desktop.windows.iter_mut().find(|window| {
                                window.process_id == Some(process)
                                    && window.remote_window == Some(remote)
                            }) {
                                window.title = title;
                            }
                        }
                    });
                }

                failed_close_requests.extend(platform.take_cancelled_closes());
                let activations = platform.take_activation_requests();
                if !activations.is_empty() {
                    let before = self.visible_windows_damage();
                    self.windows.update(|desktop| {
                        for process in activations {
                            desktop.activate_process(process);
                        }
                    });
                    if let Some(dirty) =
                        Self::window_change_damage(before, self.visible_windows_damage())
                    {
                        context.request_redraw_in_at(dirty, Instant::now());
                    }
                }
                let running_apps = platform.running_app_bundle_ids();

                let discovered_apps = platform.get_apps();

                let create_requests = platform.take_create_window_requests();

                let close_requests = platform.take_close_window_requests();

                let exited_processes = platform.take_exited_processes();

                (
                    system_bar_changed,
                    create_requests,
                    close_requests,
                    exited_processes,
                    failed_close_requests,
                    running_apps,
                    discovered_apps,
                    platform.take_app_launch_failures(),
                )
            };

        if self.apps.with(|apps| apps != &discovered_apps) {
            self.apps.set(discovered_apps);
            context.request_redraw_in_at(Self::dock_damage(bounds), Instant::now());
        }

        if self
            .dock_running_apps
            .with(|current| current != &running_apps)
        {
            self.dock_running_apps.set(running_apps);
            context.request_redraw_in_at(Self::dock_damage(bounds), Instant::now());
        }

        let has_window_changes = !create_requests.is_empty()
            || !close_requests.is_empty()
            || !exited_processes.is_empty()
            || !failed_close_requests.is_empty()
            || !launch_failures.is_empty();

        let mut registrations: Vec<(ProcessId, RemoteWindowId)> = Vec::new();

        if has_window_changes {
            let before = self.visible_windows_damage();
            let work_area = self.windows.with(|desktop| super::window_layer::window_work_area(bounds, desktop.dock_always_visible));
            self.windows.update(|desktop| {
                for request in create_requests {
                    match request.renderer.as_str() {
                        apps::ABOUT_ENTRY => {
                            let (_window_id, remote_window) = desktop.open_about(
                                request.process_id,
                                request.title,
                                request.width,
                                request.height,
                                request.resizable,
                            );

                            registrations.push((request.process_id, remote_window));
                        }

                        apps::TEST_ENTRY => {
                            let (_window_id, remote_window) = desktop.open_test(
                                request.process_id,
                                request.title,
                                request.width,
                                request.height,
                                request.resizable,
                            );

                            registrations.push((request.process_id, remote_window));
                        }

                        _ => {
                            let (_window_id, remote_window) = desktop.open_window(
                                request.process_id,
                                request.renderer,
                                request.title,
                                request.width,
                                request.height,
                                request.resizable,
                            );

                            registrations.push((request.process_id, remote_window));
                        }
                    }
                }

                for request in close_requests {
                    desktop.close_remote(request.process_id, request.window);
                }

                for process_id in exited_processes {
                    desktop.close_process(process_id);
                }

                for request in failed_close_requests {
                    desktop.cancel_close_request(request.process_id, request.window);
                }
                for (app, error) in launch_failures {
                    launch_failure::open(&app, error, desktop, &self.launch_failure_states);
                }
                // Clamp a newly spawned frame before registering its remote
                // surface or rendering its first visible frame.
                desktop.fit_new_windows(work_area);
            });
            if let Some(dirty) = Self::window_change_damage(before, self.visible_windows_damage()) {
                context.request_redraw_in_at(dirty, Instant::now());
            }
        }

        if super::session_end::dispatch(&self.windows, &self.platform, current) {
            context.request_redraw_in_at(bounds, Instant::now());
        }
        self.check_dispatch(now, bounds, context);
        if self.windows.with(|d| !d.closing.is_empty() || d.requested_stop.is_some()
            || !d.restart_after_exit.is_empty()) {
            let before = self.visible_windows_damage();
            self.windows.update_for_repaint(|desktop| {
                let mut platform = self.platform.borrow_mut();
                self.apps.with(|apps| {
                    if let Some((request, bundle, restart)) = desktop.requested_stop.take()
                        && (desktop.has_target(request) || platform.stalled_window() == Some(request))
                        && let Some(app) = apps.iter().find(|app| app.bundle_id == bundle)
                        && platform.process_id_for_bundle(&bundle) == Some(request.process_id)
                    {
                        match platform.stop_managed_app(request.process_id, &bundle) {
                            Ok(()) if restart => desktop.restart_after_exit.push((request.process_id, bundle, now)),
                            Ok(()) => {}
                            Err(error) => launch_failure::open(app, error, desktop, &self.launch_failure_states),
                        }
                    }
                    for (pid, bundle, started) in std::mem::take(&mut desktop.restart_after_exit) {
                        match platform.process_id_for_bundle(&bundle) {
                            Some(current) if current == pid => {
                                if now.saturating_duration_since(started).as_secs() < 10 {
                                    desktop.restart_after_exit.push((pid, bundle, started));
                                } else if let Some(app) = apps.iter().find(|app| app.bundle_id == bundle) {
                                    launch_failure::open(app, crate::platform::PlatformError::ProcessTerminationFailed, desktop, &self.launch_failure_states);
                                }
                            }
                            None => {
                                if let Some(app) = apps.iter().find(|app| app.bundle_id == bundle)
                                    && let Err(error) = platform.launch_app(app)
                                {
                                    launch_failure::open(app, error, desktop, &self.launch_failure_states);
                                }
                            }
                            _ => {}
                        }
                    }
                    if let Some(request) = desktop.overdue_close(now)
                        && let Some(app) = apps.iter().find(|app|
                            platform.process_id_for_bundle(&app.bundle_id) == Some(request.process_id))
                    {
                        launch_failure::waiting(app, request, false, desktop, &self.launch_failure_states);
                    }
                });
            });
            if let Some(dirty) = Self::window_change_damage(before, self.visible_windows_damage()) {
                context.request_redraw_in_at(dirty, Instant::now());
            }
        }

        let mut failed_registrations = Vec::new();

        if !registrations.is_empty() {
            let mut platform = self.platform.borrow_mut();

            for (process_id, remote_window) in registrations {
                if let Err(error) = platform.register_window(process_id, remote_window) {
                    binder_error!("failed to register window: {error:?}",);

                    failed_registrations.push(process_id);
                }
            }
        }

        if !failed_registrations.is_empty() {
            let before = self.visible_windows_damage();
            self.windows.update(|desktop| {
                for process_id in failed_registrations {
                    desktop.close_process(process_id);
                }
            });
            if let Some(dirty) = Self::window_change_damage(before, self.visible_windows_damage()) {
                context.request_redraw_in_at(dirty, Instant::now());
            }
        }

        if !system_bar_changed {
            context
                .request_redraw_in_at(poll_wake_region, Instant::now() + self.refresh_interval());
            return;
        }

        let next_state = {
            let platform = self.platform.borrow();

            platform.system_bar_state()
        };

        let Ok(next_state) = next_state else {
            return;
        };

        if self.system_bar.get() != next_state {
            self.system_bar.set(next_state);
            context.request_redraw_in_at(Self::system_bar_damage(bounds), Instant::now());
        }

        context.request_redraw_in_at(poll_wake_region, Instant::now() + self.refresh_interval());
    }
}
