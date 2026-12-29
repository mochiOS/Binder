use viewkit::theme::component_metrics::inbox as ui_size;
use viewkit::theme::SpacingTokens as UiSpacing;
use viewkit::theme::desktop_metrics::notification_center::{PANEL_WIDTH, PANEL_TOP, PANEL_MARGIN, PANEL_PADDING, HEADER_HEIGHT, ROW_HEIGHT};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::time::{Duration, Instant};
#[cfg(not(target_os = "mochios"))]
use std::time::{SystemTime, UNIX_EPOCH};

use crate::platform::{AppInfo, DesktopPlatform, UserNotification};
use viewkit::{
    accessibility::{AccessibilityNode, AccessibilityRole},
    animation::{Animation, Easing, interpolate},
    event::{EventContext, EventResult, ViewEvent},
    platform::PointerButton,
    prelude::*,
    view::{Constraints, MeasureContext, PaintContext},
};

const BANNER_ENTER_DURATION: Duration = Duration::from_millis(360);
const BANNER_VISIBLE_DURATION: Duration = Duration::from_secs(5);
const BANNER_EXIT_DURATION: Duration = Duration::from_millis(240);

#[derive(Clone, Copy, Debug)]
struct NotificationBanner {
    id: u64,
    presented_at: Instant,
    expires_at: Instant,
    dismiss_started_at: Option<Instant>,
    paused_remaining: Option<Duration>,
}

// Store measurements, not screen coordinates: the panel moves during its transition.
#[derive(Clone, Copy, Default)]
struct HeaderSizes {
    title: Size,
    focus: Size,
    clear: Size,
}

struct Header {
    title: Rect,
    focus: Rect,
    clear: Rect,
    height: f32,
}

impl HeaderSizes {
    fn layout(self, panel: Rect, theme: &Theme) -> Header {
        let inset = ui_size::HEADER_INSET;
        let gap = theme.spacing.small;
        let available = (panel.size.width - 2.0 * inset).max(0.0);
        let mut focus = self.focus.width.max(ui_size::CLEAR_WIDTH);
        let mut clear = self.clear.width;
        let between = if clear > 0.0 { gap } else { 0.0 };
        let room = (available - between).max(0.0);
        if focus + clear > room {
            let ratio = room / (focus + clear);
            focus *= ratio;
            clear *= ratio;
        }
        let x = panel.origin.x + panel.size.width - inset - clear;
        let left = x - between - focus;
        let title_x = panel.origin.x + PANEL_PADDING;
        let stacked = title_x + self.title.width + gap > left;
        let height = self.focus.height.max(self.clear.height).max(ui_size::CLEAR_HEIGHT);
        let y = panel.origin.y + inset + if stacked { self.title.height + gap } else { 0.0 };
        let title_y = if stacked { panel.origin.y + inset } else { y + (height - self.title.height) * 0.5 };
        Header {
            title: Rect::new(title_x, title_y, if stacked {
                (panel.size.width - 2.0 * PANEL_PADDING).max(0.0)
            } else {
                (left - gap - title_x).max(0.0)
            }, self.title.height),
            focus: Rect::new(left, y, focus, height),
            clear: Rect::new(x, y, clear, height),
            height: (y - panel.origin.y + height + gap).max(HEADER_HEIGHT),
        }
    }
}

#[derive(Clone, Copy)]
struct RowText {
    caption: f32,
    title: f32,
    title_top: f32,
    body_top: f32,
    body: f32,
}

impl RowText {
    fn new(theme: &Theme, scale: f32) -> Self {
        let caption = (theme.typography.caption.line_height * scale).ceil();
        let title = (theme.typography.label.line_height * scale).ceil();
        let title_top = ui_size::TITLE_TOP.max(UiSpacing::DEFAULT.small + caption + theme.spacing.extra_small);
        let body_top = ui_size::BODY_TOP.max(title_top + title + theme.spacing.extra_small);
        Self { caption, title, title_top, body_top, body: 2.0 * caption }
    }

    fn height(self, theme: &Theme) -> f32 {
        ROW_HEIGHT.max(self.body_top + self.body + theme.spacing.medium + theme.spacing.small)
    }
}

// Use one geometry for the painted surface, animation damage and pointer events.
struct BannerLayout {
    metrics: viewkit::theme::BannerMetrics,
    source: f32,
    title_top: f32,
    title: f32,
    body_top: f32,
    body: f32,
    enter: Duration,
    exit: Duration,
}

impl BannerLayout {
    fn new(theme: &Theme, scale: f32) -> Self {
        let mut metrics = theme.banner_metrics();
        let caption = (theme.typography.caption.line_height * scale).ceil();
        let source = ui_size::SOURCE_HEIGHT.max(caption);
        let title_top = ui_size::BANNER_TITLE_TOP.max(ui_size::HEADER_INSET + source);
        let title = ui_size::BANNER_TITLE_HEIGHT.max((theme.typography.label.line_height * scale).ceil());
        let body_top = ui_size::BANNER_BODY_TOP.max(title_top + title);
        let body = ui_size::BANNER_BODY_HEIGHT.max(2.0 * caption);
        metrics.height = metrics.height.max(body_top + body + theme.spacing.small);
        let reduced = theme.motion.standard.duration.is_zero();
        Self {
            metrics, source, title_top, title, body_top, body,
            enter: if reduced { Duration::ZERO } else { BANNER_ENTER_DURATION },
            exit: if reduced { Duration::ZERO } else { BANNER_EXIT_DURATION },
        }
    }

    fn contains(&self, rect: Rect, point: Point) -> bool {
        let radius = self.metrics.radius.resolve(&Theme::current().radius, rect.size.width, rect.size.height);
        rect.contains_rounded(radius, point)
    }

    fn target(&self, bounds: Rect) -> Rect {
        let metrics = self.metrics;
        let margin = metrics.margin.min(bounds.size.width * 0.5);
        let width = metrics.width.min(bounds.size.width - margin * 2.0);
        Rect::new(
            bounds.origin.x + bounds.size.width - width - margin,
            bounds.origin.y + super::desktop_metrics::SYSTEM_HEIGHT + metrics.margin,
            width,
            metrics.height,
        )
    }

    fn rect(
        &self,
        bounds: Rect,
        banner: NotificationBanner,
        now: Instant,
    ) -> (Rect, Option<Instant>) {
        let target = self.target(bounds);
        let hidden_y = bounds.origin.y - target.size.height - self.metrics.margin;
        let animation = if let Some(started_at) = banner.dismiss_started_at {
            Animation::new(started_at, self.exit).easing(Easing::EaseInOutCubic)
        } else {
            Animation::new(banner.presented_at, self.enter).easing(Easing::EaseOutCubic)
        };
        let sample = animation.sample(now);
        let y = if banner.dismiss_started_at.is_some() {
            interpolate(target.origin.y, hidden_y, sample.progress)
        } else {
            interpolate(hidden_y, target.origin.y, sample.progress)
        };
        (
            Rect::new(target.origin.x, y, target.size.width, target.size.height),
            sample.next_redraw_at,
        )
    }
}

#[derive(Default)]
pub(crate) struct NotificationCenterInteraction {
    header: Cell<HeaderSizes>,
    font_scale: Cell<f32>,
    known_notification_ids: RefCell<Option<HashSet<u64>>>,
    failure: Cell<Option<NotificationFailure>>,
    reveal_sender: Cell<Option<u64>>,
    pending_banners: RefCell<VecDeque<u64>>,
    banner: RefCell<Option<NotificationBanner>>,
    banner_hovered: Cell<bool>,
    banner_pressed: Cell<Option<u64>>,
    panel_motion: RefCell<VisibilityTransition>,
    expanded_groups: RefCell<HashSet<String>>,
    scroll: Cell<f32>,
    controls: RefCell<HashMap<Hit, ButtonInteractionState>>,
    was_open: Cell<bool>,
    keyboard_row: Cell<Option<Hit>>,
}

impl NotificationCenterInteraction {
    fn track_deliveries(&self, loaded: bool, items: &[UserNotification], focus: bool) {
        if !loaded {
            return;
        }
        // Snapshots are newest first, but preview IDs include the sender PID.
        // Only the prefix before the first known item represents new arrivals.
        // Older records can become visible at the tail after a deletion.
        let mut history = self.known_notification_ids.borrow_mut();
        let Some(known) = history.as_mut() else {
            *history = Some(items.iter().map(|item| item.id).collect());
            return;
        };
        let mut pending = self.pending_banners.borrow_mut();
        pending.retain(|id| items.iter().any(|item| item.id == *id && !item.read));
        if !focus {
            let count = items.iter().take_while(|item| !known.contains(&item.id)).count();
            pending.extend(items[..count].iter().rev().filter(|item| !item.read).map(|item| item.id));
        }
        known.clear();
        known.extend(items.iter().map(|item| item.id));
    }
}

#[derive(Clone, Copy)]
enum NotificationFailure {
    Sender(u64),
    Focus,
    Read,
    Clear,
    Remove,
}

impl NotificationFailure {
    fn message(self, language: appcore::localization::Language) -> &'static str {
        match self {
            Self::Sender(_) => language.text("Cannot open sender app", "送信元アプリを開けません"),
            Self::Focus => language.text("Couldn’t change Focus", "集中モードを変更できません"),
            Self::Read => language.text("Couldn’t mark as read", "既読にできません"),
            Self::Clear => language.text("Couldn’t clear notifications", "通知を全消去できません"),
            Self::Remove => language.text("Couldn’t delete notification", "通知を削除できません"),
        }
    }
}

impl NotificationBanner {
    fn new(id: u64, now: Instant, enter: Duration) -> Self {
        Self {
            id,
            presented_at: now,
            expires_at: now + enter + BANNER_VISIBLE_DURATION,
            dismiss_started_at: None,
            paused_remaining: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Hit {
    Focus,
    Clear,
    Remove(u64),
    Notification(u64),
    Group(u64),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum CenterEntry {
    Group {
        latest: u64,
        bundle: String,
        count: usize,
    },
    Notification(u64),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CenterPresentation {
    Panel,
    Tablet,
}

impl CenterEntry {
    fn hit(&self) -> Hit {
        match self {
            Self::Group { latest, .. } => Hit::Group(*latest),
            Self::Notification(id) => Hit::Notification(*id),
        }
    }

    fn height(&self, theme: &Theme, presentation: CenterPresentation, scale: f32) -> f32 {
        if presentation == CenterPresentation::Tablet {
            return match self {
                Self::Group { .. } => theme.controls.touch_height + theme.spacing.small,
                Self::Notification(_) => {
                    theme.spacing.medium * 2.0
                        + theme.typography.caption.line_height
                        + theme.typography.label.line_height
                        + theme.typography.body.line_height * 2.0
                        + theme.spacing.extra_small * 2.0
                        + theme.spacing.small
                }
            };
        }
        match self {
            Self::Group { .. } => theme.layout.control_height.max(
                theme.typography.label.line_height * scale + theme.spacing.small
            ) + theme.spacing.small,
            Self::Notification(_) => RowText::new(theme, scale).height(theme),
        }
    }
}

fn grouped_entries(
    notifications: &[UserNotification],
    expanded: &HashSet<String>,
) -> Vec<CenterEntry> {
    // The service snapshot is newest-first. Its delivery order also remains
    // valid across boots, unlike the native service's boot-relative ticks.
    let mut groups: Vec<(&str, Vec<u64>)> = Vec::new();
    for item in notifications {
        if let Some((_, ids)) = groups
            .iter_mut()
            .find(|(bundle, _)| *bundle == item.bundle_id)
        {
            ids.push(item.id);
        } else {
            groups.push((&item.bundle_id, vec![item.id]));
        }
    }
    let mut rows = Vec::new();
    for (bundle, ids) in groups {
        if ids.len() > 1 {
            rows.push(CenterEntry::Group {
                latest: ids[0],
                bundle: bundle.to_owned(),
                count: ids.len(),
            });
        }
        let count = if expanded.contains(bundle) {
            ids.len()
        } else {
            1
        };
        rows.extend(ids.into_iter().take(count).map(CenterEntry::Notification));
    }
    rows
}

pub(crate) struct NotificationCenterLayer<C> {
    presentation: CenterPresentation,
    content: C,
    open: State<bool>,
    platform: Rc<RefCell<dyn DesktopPlatform>>,
    apps: State<Vec<AppInfo>>,
    hovered: Cell<Option<Hit>>,
    pressed: Cell<Option<Hit>>,
    icon_cache: super::app_icon::AppIcons,
    interaction: Rc<NotificationCenterInteraction>,
    activation: Rc<RefCell<super::app_library::PendingAppActivation>>,
}

impl<C: View> NotificationCenterLayer<C> {
    pub(crate) fn new(
        content: C,
        open: State<bool>,
        platform: Rc<RefCell<dyn DesktopPlatform>>,
        apps: State<Vec<AppInfo>>,
        interaction: Rc<NotificationCenterInteraction>,
        activation: Rc<RefCell<super::app_library::PendingAppActivation>>,
    ) -> Self {
        Self {
            presentation: CenterPresentation::Panel,
            content,
            open,
            platform,
            apps,
            hovered: Cell::new(None),
            pressed: Cell::new(None),
            icon_cache: super::app_icon::AppIcons::default(),
            interaction,
            activation,
        }
    }

    pub(super) fn with_icon_cache(mut self, cache: super::AppIcons) -> Self {
        self.icon_cache = cache;
        self
    }

    pub(super) fn with_tablet_presentation(mut self) -> Self {
        self.presentation = CenterPresentation::Tablet;
        self
    }

    fn is_tablet(&self) -> bool {
        self.presentation == CenterPresentation::Tablet
    }

    fn frame(&self, bounds: Rect) -> Rect {
        if self.is_tablet() {
            bounds
        } else {
            Self::panel(bounds)
        }
    }

    pub(super) fn scroll_bounds(&self, bounds: Rect) -> Rect {
        self.body_rect(self.frame(bounds))
    }

    pub(super) fn scroll_offset(&self) -> f32 {
        self.interaction.scroll.get()
    }

    pub(super) fn set_scroll_offset(&self, bounds: Rect, offset: f32) -> f32 {
        let notifications = self.platform.borrow().notifications();
        let maximum = self.maximum_scroll(self.frame(bounds), &self.entries(&notifications));
        let offset = offset.clamp(0.0, maximum);
        self.interaction.scroll.set(offset);
        offset
    }

    pub(super) fn banner_contains(&self, bounds: Rect, position: Point) -> bool {
        self.interaction
            .banner
            .borrow()
            .as_ref()
            .is_some_and(|banner| {
                let layout = self.banner_layout();
                layout.contains(layout.rect(bounds, *banner, Instant::now()).0, position)
            })
    }

    fn banner_damage(&self, bounds: Rect) -> Rect {
        let extent = Self::floating_extent();
        let target = self.banner_layout().target(bounds);
        let left = (target.origin.x - extent).max(bounds.origin.x);
        Rect::new(
            left,
            bounds.origin.y,
            bounds.origin.x + bounds.size.width - left,
            target.origin.y - bounds.origin.y + target.size.height + extent,
        )
    }

    fn floating_extent() -> f32 {
        let theme = Theme::current();
        theme.surface.shadow_outset(&theme.shadows)
    }

    fn banner_layout(&self) -> BannerLayout {
        BannerLayout::new(&Theme::current(), self.interaction.font_scale.get().max(1.0))
    }

    fn synchronize_banners(
        &self,
        notifications: &[UserNotification],
        focus_enabled: bool,
        now: Instant,
    ) {
        self.interaction.track_deliveries(
            self.platform.borrow().notifications_loaded(),
            notifications,
            focus_enabled,
        );

        if self.open.get() || focus_enabled {
            self.interaction.banner.replace(None);
            self.interaction.pending_banners.borrow_mut().clear();
            self.interaction.banner_hovered.set(false);
            self.interaction.banner_pressed.set(None);
            return;
        }

        if self
            .interaction
            .banner
            .borrow()
            .is_some_and(|banner| !notifications.iter().any(|item| item.id == banner.id && !item.read))
        {
            self.interaction.banner.replace(None);
            self.interaction.banner_hovered.set(false);
            self.interaction.banner_pressed.set(None);
        }

        if self.interaction.banner.borrow().is_none() {
            while let Some(id) = self.interaction.pending_banners.borrow_mut().pop_front() {
                if notifications
                    .iter()
                    .any(|notification| notification.id == id)
                {
                    self.interaction
                        .banner
                        .replace(Some(NotificationBanner::new(id, now, self.banner_layout().enter)));
                    break;
                }
            }
        }
    }

    fn advance_banner(
        &self,
        notifications: &[UserNotification],
        focus_enabled: bool,
        now: Instant,
    ) {
        let mut banner = self.interaction.banner.borrow_mut();
        let Some(active) = banner.as_mut() else {
            return;
        };
        if active.dismiss_started_at.is_none()
            && active.paused_remaining.is_none()
            && now >= active.expires_at
        {
            active.dismiss_started_at = Some(now);
        }
        if active.dismiss_started_at.is_some_and(|started_at| {
            now.saturating_duration_since(started_at) >= self.banner_layout().exit
        }) {
            *banner = None;
            self.interaction.banner_hovered.set(false);
            self.interaction.banner_pressed.set(None);
        }
        drop(banner);

        if self.interaction.banner.borrow().is_none() {
            self.synchronize_banners(notifications, focus_enabled, now);
        }
    }

    fn set_banner_hovered(&self, hovered: bool, now: Instant) {
        if self.interaction.banner_hovered.replace(hovered) == hovered {
            return;
        }
        let mut banner = self.interaction.banner.borrow_mut();
        let Some(active) = banner.as_mut() else {
            return;
        };
        if active.dismiss_started_at.is_some() {
            return;
        }
        if hovered {
            active.paused_remaining = Some(active.expires_at.saturating_duration_since(now));
        } else if let Some(remaining) = active.paused_remaining.take() {
            active.expires_at = now + remaining;
        }
    }

    fn panel(bounds: Rect) -> Rect {
        let height = (bounds.size.height - PANEL_TOP - PANEL_MARGIN).clamp(0.0, ui_size::PANEL_MAX_HEIGHT);
        let width = PANEL_WIDTH.min((bounds.size.width - PANEL_MARGIN * 2.0).max(0.0));
        Rect::new(
            bounds.origin.x + (bounds.size.width - width - PANEL_MARGIN).max(0.0),
            bounds.origin.y + PANEL_TOP,
            width,
            height,
        )
    }

    fn panel_damage(&self, bounds: Rect) -> Rect {
        if self.is_tablet() {
            return bounds;
        }
        let target = Self::panel(bounds);
        let extent = Self::floating_extent();
        Rect::new(
            target.origin.x - extent,
            bounds.origin.y,
            target.size.width + PANEL_MARGIN + extent,
            bounds.size.height,
        )
        .intersection(bounds)
        .unwrap_or(bounds)
    }

    fn panel_presentation(&self, bounds: Rect, now: Instant) -> (Rect, f32, Option<Instant>) {
        if self.is_tablet() {
            return (
                self.frame(bounds),
                if self.open.get() { 1.0 } else { 0.0 },
                None,
            );
        }
        let (amount, next) = self.interaction.panel_motion.borrow_mut().sample(
            self.open.get(),
            Theme::current().motion.standard,
            now,
        );
        let mut panel = Self::panel(bounds);
        panel.origin.x = interpolate(
            bounds.origin.x + bounds.size.width + PANEL_MARGIN,
            panel.origin.x,
            amount,
        );
        (panel, amount, next)
    }

    fn language(&self) -> appcore::localization::Language {
        self.platform.borrow().system_bar_state().ok().and_then(|bar| bar.interface_language)
            .unwrap_or(appcore::localization::Language::English)
    }

    fn focus_rect(&self, panel: Rect) -> Rect {
        if !self.is_tablet() {
            return self.interaction.header.get().layout(panel, &Theme::current()).focus;
        }
        let mut rect = self.clear_rect(panel);
        rect.origin.x -= ui_size::CLEAR_WIDTH + Theme::current().spacing.small;
        rect.size.width = ui_size::CLEAR_WIDTH;
        rect
    }

    fn focus_control(&self) -> Button {
        let enabled = self.platform.borrow().notification_settings().focus_enabled;
        let language = self.language();
        self.control(Hit::Focus, if enabled { language.text("Focus on", "集中オン") } else { language.text("Focus off", "集中オフ") })
    }

    fn clear_rect(&self, panel: Rect) -> Rect {
        if self.is_tablet() {
            let size = Theme::current().controls.touch_height;
            return Rect::new(
                panel.origin.x + panel.size.width - size,
                panel.origin.y,
                size,
                size,
            );
        }
        self.interaction.header.get().layout(panel, &Theme::current()).clear
    }

    fn feedback_height(&self) -> f32 {
        if self.is_tablet() || self.interaction.failure.get().is_none() {
            return 0.0;
        }
        let theme = Theme::current();
        theme.typography.caption.line_height * self.interaction.font_scale.get() + theme.spacing.medium
    }

    fn body_rect(&self, panel: Rect) -> Rect {
        if self.is_tablet() {
            let theme = Theme::current();
            let header = theme.controls.touch_height + theme.spacing.small;
            return Rect::new(
                panel.origin.x,
                panel.origin.y + header,
                panel.size.width,
                (panel.size.height - header).max(0.0),
            );
        }
        let header = self.interaction.header.get().layout(panel, &Theme::current()).height;
        Rect::new(
            panel.origin.x + PANEL_PADDING,
            panel.origin.y + header,
            (panel.size.width - PANEL_PADDING * 2.0).max(0.0),
            (panel.size.height - header - PANEL_PADDING - self.feedback_height()).max(0.0),
        )
    }

    fn entries(&self, notifications: &[UserNotification]) -> Vec<CenterEntry> {
        grouped_entries(notifications, &self.interaction.expanded_groups.borrow())
    }

    fn control_visible(&self, body: Rect, control: Rect) -> bool {
        if self.is_tablet() {
            return control.intersection(body) == Some(control);
        }
        // Comparing a reconstructed intersection size loses precision at fractional text scales.
        control.origin.x >= body.origin.x && control.origin.y >= body.origin.y
            && control.origin.x + control.size.width <= body.origin.x + body.size.width
            && control.origin.y + control.size.height <= body.origin.y + body.size.height
    }

    fn row_in_view(&self, panel: Rect, notices: &[UserNotification], hit: Hit) -> bool {
        let body = self.body_rect(panel);
        self.visible_entries(panel, notices).iter().any(|(entry, row)| {
            entry.hit() == hit && row.origin.y >= body.origin.y - 0.5
                && row.origin.y + row.size.height.min(body.size.height)
                    <= body.origin.y + body.size.height + 0.5
        })
    }

    fn select_row(&self, panel: Rect, entries: &[CenterEntry], index: usize, context: &mut EventContext<'_>) {
        let Some(entry) = entries.get(index) else {
            self.interaction.keyboard_row.set(None);
            context.clear_keyboard_focus();
            context.request_redraw();
            return;
        };
        self.reveal_row(panel, entries, index);
        let hit = entry.hit();
        self.interaction.keyboard_row.set(Some(hit));
        let identity = self.interaction.controls.borrow_mut().entry(hit).or_default().identity();
        context.request_keyboard_focus_after_layout(identity);
    }

    fn reveal_row(&self, panel: Rect, entries: &[CenterEntry], index: usize) {
        let entry = &entries[index];
        let theme = Theme::current();
        let height = |e: &CenterEntry| e.height(&theme, self.presentation, self.interaction.font_scale.get().max(1.0));
        let top = entries[..index].iter().map(height).sum::<f32>();
        let bottom = top + height(entry);
        let scroll = self.interaction.scroll.get().max(bottom - self.body_rect(panel).size.height).min(top);
        self.interaction.scroll.set(scroll);
    }

    fn maximum_scroll(&self, panel: Rect, entries: &[CenterEntry]) -> f32 {
        let theme = Theme::current();
        (entries
            .iter()
            .map(|entry| entry.height(&theme, self.presentation, self.interaction.font_scale.get().max(1.0)))
            .sum::<f32>()
            - self.body_rect(panel).size.height)
            .max(0.0)
    }

    fn visible_entries(
        &self,
        panel: Rect,
        notifications: &[UserNotification],
    ) -> Vec<(CenterEntry, Rect)> {
        let entries = self.entries(notifications);
        let theme = Theme::current();
        let offset = self
            .interaction
            .scroll
            .get()
            .clamp(0.0, self.maximum_scroll(panel, &entries));
        self.interaction.scroll.set(offset);
        let body = self.body_rect(panel);
        let mut y = body.origin.y - offset;
        entries
            .into_iter()
            .filter_map(|entry| {
                let height = entry.height(&theme, self.presentation, self.interaction.font_scale.get().max(1.0));
                let row = Rect::new(
                    body.origin.x,
                    y,
                    body.size.width,
                    (height - theme.spacing.small).max(0.0),
                );
                y += height;
                row.intersection(body).map(|_| (entry, row))
            })
            .collect()
    }

    fn control(&self, hit: Hit, label: impl Into<String>) -> Button {
        let state = self
            .interaction
            .controls
            .borrow_mut()
            .entry(hit)
            .or_default()
            .clone();
        Button::with_interaction_and_label(state, label)
            .style(ButtonStyle::Ghost)
            .size(if self.is_tablet() {
                ButtonSize::Touch
            } else {
                ButtonSize::Small
            })
    }

    fn clear_control(&self) -> Button {
        let button = self
            .control(Hit::Clear, self.language().text("Clear All", "全消去"))
            .accessibility_label(self.language().text("Clear all notifications", "通知をすべて消去"));
        if self.is_tablet() {
            button.content_padding(false).content(
                Icon::new(SymbolName::X)
                    .size(Theme::current().layout.control_icon_size)
                    .color(Color::WHITE),
            )
        } else {
            button
        }
    }

    fn row_control(&self, entry: &CenterEntry, row: Rect, apps: &[AppInfo]) -> (Hit, Rect, Button) {
        match entry {
            CenterEntry::Group {
                latest,
                bundle,
                count,
            } => {
                let expanded = self.interaction.expanded_groups.borrow().contains(bundle);
                let name = apps
                    .iter()
                    .find(|app| app.bundle_id == *bundle)
                    .map(|app| app.name.as_str())
                    .unwrap_or(bundle);
                let label = format!("{name} ({count})");
                let hit = Hit::Group(*latest);
                let button = self
                    .control(hit, label.clone())
                    .accessibility_label(label.clone())
                    .content(
                        HStack::new()
                            .gap(StackGap::Small)
                            .child(
                                Icon::new(if expanded {
                                    SymbolName::ChevronDown
                                } else {
                                    SymbolName::ChevronRight
                                })
                                .color(if self.is_tablet() { Color::WHITE } else { Theme::current().shell.secondary_text })
                                .size(Theme::current().layout.compact_icon_size),
                            )
                            .child(Text::label(label).color(if self.is_tablet() { Color::WHITE }
                                else { Theme::current().shell.primary_text }).layout().flex_grow(1.0)),
                    );
                (hit, row, button)
            }
            CenterEntry::Notification(id) => {
                let hit = Hit::Remove(*id);
                let button = self
                    .control(hit, "")
                    .accessibility_label(self.language().text("Dismiss notification", "通知を消去"))
                    .content_padding(false)
                    .content(Icon::new(SymbolName::X).size(if self.is_tablet() {
                        Theme::current().layout.compact_icon_size
                    } else {
                        ui_size::HEADER_INSET
                    }));
                (hit, self.remove_rect(row), button)
            }
        }
    }

    fn apply(&self, hit: Hit, notifications: &[UserNotification]) {
        match hit {
            Hit::Focus => {
                let enabled = self.platform.borrow().notification_settings().focus_enabled;
                let result = self.platform.borrow_mut().set_notification_focus_enabled(!enabled);
                self.interaction.failure.set(result.is_err().then_some(NotificationFailure::Focus));
                if let Err(error) = result {
                    binder_error!("Failed to change notification focus: {error:?}");
                }
            }
            Hit::Clear => {
                let result = self.platform.borrow_mut().clear_notifications();
                self.interaction.failure.set(result.is_err().then_some(NotificationFailure::Clear));
                if result.is_ok() {
                    self.interaction.scroll.set(0.0);
                    self.interaction.expanded_groups.borrow_mut().clear();
                }
            }
            Hit::Remove(id) => {
                let result = self.platform.borrow_mut().remove_notification(id);
                self.interaction.failure.set(result.is_err().then_some(NotificationFailure::Remove));
            }
            Hit::Notification(id) => self.activate(id),
            Hit::Group(id) => {
                if let Some(item) = notifications.iter().find(|item| item.id == id) {
                    let mut groups = self.interaction.expanded_groups.borrow_mut();
                    if !groups.remove(&item.bundle_id) {
                        groups.insert(item.bundle_id.clone());
                    }
                }
            }
        }
    }

    fn remove_rect(&self, row: Rect) -> Rect {
        if self.is_tablet() {
            let theme = Theme::current();
            let size = theme.controls.touch_height;
            return Rect::new(
                row.origin.x + row.size.width - size - theme.spacing.extra_small,
                row.origin.y + theme.spacing.extra_small,
                size,
                size,
            );
        }
        Rect::new(
            row.origin.x + row.size.width - UiSpacing::DEFAULT.double_extra_large,
            row.origin.y + UiSpacing::DEFAULT.small,
            UiSpacing::DEFAULT.extra_large,
            UiSpacing::DEFAULT.extra_large,
        )
    }

    fn hit(
        &self,
        bounds: Rect,
        position: Point,
        notifications: &[UserNotification],
    ) -> Option<Hit> {
        let (panel, _, _) = self.panel_presentation(bounds, Instant::now());
        if !panel.contains_rounded(
            Theme::current().surface.floating_radius.resolve(
                &Theme::current().radius,
                panel.size.width,
                panel.size.height,
            ),
            position,
        ) {
            return None;
        }
        if self.focus_rect(panel).contains(position) { return Some(Hit::Focus); }
        if self.clear_rect(panel).contains(position) && !notifications.is_empty() {
            return Some(Hit::Clear);
        }
        if !self.body_rect(panel).contains(position) {
            return None;
        }
        for (entry, row) in self.visible_entries(panel, notifications) {
            match entry {
                CenterEntry::Group { latest, .. } if row.contains(position) => {
                    return Some(Hit::Group(latest));
                }
                CenterEntry::Notification(id) if row.contains(position) => {
                    return Some(if self.remove_rect(row).contains(position) {
                        Hit::Remove(id)
                    } else {
                        Hit::Notification(id)
                    });
                }
                _ => {}
            }
        }
        None
    }

    fn app<'a>(&self, notification: &UserNotification, apps: &'a [AppInfo]) -> Option<&'a AppInfo> {
        apps.iter()
            .find(|application| application.bundle_id == notification.bundle_id)
    }


    fn paint_notification(
        &self,
        icons: &mut super::app_icon::IconBatch<'_>,
        notification: &UserNotification,
        app: Option<&AppInfo>,
        row: Rect,
        context: &mut PaintContext<'_>,
    ) {
        let theme = Theme::current();
        let hovered = matches!(
            self.hovered.get(),
            Some(Hit::Notification(id) | Hit::Remove(id)) if id == notification.id
        );
        let hit = Hit::Notification(notification.id);
        let focused = self.interaction.keyboard_row.get() == Some(hit);
        if !self.is_tablet() {
            let mut node = AccessibilityNode::new(AccessibilityRole::Button, row);
            node.identity = Some(self.interaction.controls.borrow_mut().entry(hit).or_default().identity());
            let name = app.map(|a| a.name.as_str()).unwrap_or(&notification.bundle_id);
            node.label = Some(format!("{name}、{}、{}", notification.title, notification.body));
            node.focusable = true;
            node.focused = focused;
            context.record_accessibility(node);
        }
        let card = if self.is_tablet() {
            Card::new()
                .radius(CornerRadius::ExtraLarge)
                .border(BorderStyle::None)
        } else if focused {
            Card::new().border(BorderStyle::custom(
                theme.button.focus_ring.contrasting_outline_on(theme.card.background),
                theme.button.focus_ring_width,
            ))
        } else {
            Card::new()
        };
        card.color(RectangleColor::Custom(if hovered {
            theme.shell.item_hover
        } else {
            theme.card.background
        }))
        .shadow(ShadowStyle::None)
        .paint(row, context);

        let inset = if self.is_tablet() {
            theme.spacing.medium
        } else {
            UiSpacing::DEFAULT.medium
        };
        let icon_size = if self.is_tablet() {
            theme.layout.avatar_size
        } else {
            ui_size::ARTWORK
        };
        let icon_bounds = Rect::new(
            row.origin.x + inset,
            row.origin.y + inset,
            icon_size,
            icon_size,
        );
        let text_x = if self.is_tablet() {
            icon_bounds.origin.x + icon_size + theme.spacing.small
        } else {
            row.origin.x + ui_size::CONTENT_LEFT
        };
        let metrics = RowText::new(&theme, self.interaction.font_scale.get().max(1.0));
        let header_top = if self.is_tablet() { inset } else { UiSpacing::DEFAULT.small };
        let title_top = if self.is_tablet() {
            header_top + theme.typography.caption.line_height + theme.spacing.extra_small
        } else {
            metrics.title_top
        };
        let body_top = if self.is_tablet() {
            title_top + theme.typography.label.line_height + theme.spacing.extra_small
        } else {
            metrics.body_top
        };
        let text_width = (row.origin.x + row.size.width - inset - text_x).max(0.0);
        let timestamp_right = if self.is_tablet() {
            self.remove_rect(row).origin.x
        } else {
            row.origin.x + row.size.width - ui_size::TIMESTAMP_INSET
        };
        icons.paint(app.and_then(|app| app.icon.as_ref()), icon_bounds, context);

        let app_name = app
            .map(|application| application.name.as_str())
            .unwrap_or(notification.bundle_id.as_str());
        Text::styled(app_name, TextRole::Caption)
            .single_line(!self.is_tablet())
            .weight(650)
            .color(theme.shell.secondary_text)
            .paint(
                Rect::new(
                    text_x,
                    row.origin.y + header_top,
                    (timestamp_right - if !self.is_tablet() && cfg!(target_os = "mochios") {
                        0.0
                    } else {
                        ui_size::TIMESTAMP_WIDTH + theme.spacing.small
                    } - text_x).max(0.0),
                    metrics.caption,
                ),
                context,
            );
        #[cfg(not(target_os = "mochios"))]
        let age = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
            .saturating_sub(notification.created_at);
        #[cfg(not(target_os = "mochios"))]
        let timestamp = if age < 60 {
            "Now".to_owned()
        } else if age < 3600 {
            format!("{}m", age / 60)
        } else if age < 86400 {
            format!("{}h", age / 3600)
        } else {
            format!("{}d", age / 86400)
        };
        // Native workspace timestamps are boot ticks, not Unix seconds.
        #[cfg(target_os = "mochios")]
        let timestamp = String::new();
        Text::caption(timestamp)
            .alignment(TextAlignment::End)
            .color(theme.shell.tertiary_text)
            .paint(
                Rect::new(
                    timestamp_right - ui_size::TIMESTAMP_WIDTH,
                    row.origin.y + header_top,
                    ui_size::TIMESTAMP_WIDTH,
                    metrics.caption,
                ),
                context,
            );
        if !notification.read {
            Ellipse::new().color(RectangleColor::Accent).paint(
                Rect::new(row.origin.x + UiSpacing::DEFAULT.extra_small, row.origin.y + ui_size::UNREAD_TOP, UiSpacing::DEFAULT.extra_small, UiSpacing::DEFAULT.extra_small),
                context,
            );
        }
        Text::styled(&notification.title, TextRole::Label)
            .single_line(!self.is_tablet())
            .weight(650)
            .color(theme.shell.primary_text)
            .paint(
                Rect::new(
                    text_x,
                    row.origin.y + title_top,
                    (text_width - if self.is_tablet() { theme.controls.touch_height } else { 0.0 }).max(0.0),
                    metrics.title,
                ),
                context,
            );
        Text::styled(
            &notification.body,
            if self.is_tablet() {
                TextRole::Body
            } else {
                TextRole::Caption
            },
        )
        .color(theme.shell.secondary_text)
        .paint(
            Rect::new(
                text_x,
                row.origin.y + body_top,
                text_width,
                if self.is_tablet() {
                    theme.typography.body.line_height * 2.0
                } else {
                    metrics.body
                },
            ),
            context,
        );
    }

    fn paint_banner(
        &self,
        bounds: Rect,
        notifications: &[UserNotification],
        apps: &[AppInfo],
        now: Instant,
        context: &mut PaintContext<'_>,
    ) {
        let Some(banner) = *self.interaction.banner.borrow() else {
            return;
        };
        let Some(notification) = notifications
            .iter()
            .find(|notification| notification.id == banner.id)
        else {
            return;
        };
        let layout = self.banner_layout();
        let (card, next_animation_frame) = layout.rect(bounds, banner, now);
        if let Some(next) = next_animation_frame {
            context.request_redraw_in_at(self.banner_damage(bounds), next);
        } else if banner.dismiss_started_at.is_none()
            && let Some(next) = banner
                .paused_remaining
                .is_none()
                .then_some(banner.expires_at)
        {
            context.request_redraw_in_at(self.banner_damage(bounds), next);
        }

        let theme = Theme::current();
        let metrics = layout.metrics;
        Surface::floating().radius(metrics.radius).paint(card, context);

        let icon_bounds = Rect::new(
            card.origin.x + metrics.padding,
            card.origin.y + metrics.padding,
            metrics.icon,
            metrics.icon,
        );
        let text_x = icon_bounds.origin.x + metrics.icon + theme.spacing.medium;
        let text_width = (card.origin.x + card.size.width - metrics.padding - text_x).max(0.0);
        let app = self.app(notification, apps);
        let mut icons = self.icon_cache.batch();
        icons.paint(app.and_then(|app| app.icon.as_ref()), icon_bounds, context);
        icons.submit();

        let app_name = app
            .map(|application| application.name.as_str())
            .unwrap_or(notification.bundle_id.as_str());
        Text::styled(app_name, TextRole::Caption)
            .single_line(true)
            .weight(650)
            .color(theme.shell.secondary_text)
            .paint(
                Rect::new(
                    text_x,
                    card.origin.y + ui_size::HEADER_INSET,
                    text_width,
                    layout.source,
                ),
                context,
            );
        Text::styled(&notification.title, TextRole::Label)
            .single_line(true)
            .weight(700)
            .color(theme.shell.primary_text)
            .paint(
                Rect::new(
                    text_x,
                    card.origin.y + layout.title_top,
                    text_width,
                    layout.title,
                ),
                context,
            );
        Text::styled(&notification.body, TextRole::Caption)
            .color(theme.shell.secondary_text)
            .paint(
                Rect::new(
                    text_x,
                    card.origin.y + layout.body_top,
                    text_width,
                    layout.body,
                ),
                context,
            );
    }

    fn reveal_unavailable_sender(&self, panel: Rect, items: &[UserNotification], apps: &[AppInfo]) {
        let unavailable = |id| items.iter().find(|n| n.id == id && self.app(n, apps).is_none());
        if let Some(NotificationFailure::Sender(id)) = self.interaction.failure.get()
            && unavailable(id).is_none()
        {
            self.interaction.failure.set(None);
        }
        let Some(item) = self.interaction.reveal_sender.take().and_then(unavailable) else {
            return;
        };
        self.interaction.failure.set(Some(NotificationFailure::Sender(item.id)));
        // A banner may have been queued while newer notifications arrived.
        if items.iter().find(|n| n.bundle_id == item.bundle_id).is_some_and(|n| n.id != item.id) {
            self.interaction.expanded_groups.borrow_mut().insert(item.bundle_id.clone());
        }
        let entries = self.entries(items);
        if let Some(i) = entries.iter().position(|e| e.hit() == Hit::Notification(item.id)) {
            self.reveal_row(panel, &entries, i);
        }
    }

    fn close_center(&self) {
        self.interaction.reveal_sender.set(None);
        self.open.set(false);
    }

    fn activate(&self, id: u64) {
        let notification = self
            .platform
            .borrow()
            .notifications()
            .into_iter()
            .find(|notification| notification.id == id);
        let Some(notification) = notification else {
            return;
        };
        let app = self
            .apps
            .get()
            .into_iter()
            .find(|application| application.bundle_id == notification.bundle_id);
        let Some(app) = app else {
            if !self.is_tablet() {
                self.interaction.reveal_sender.set(Some(id));
                self.open.set(true);
            }
            return;
        };
        self.activation.borrow_mut().queue(app);
        self.close_center();
    }
}

impl<C: View> View for NotificationCenterLayer<C> {
    fn measure(&self, constraints: Constraints, context: &mut MeasureContext<'_>) -> Size {
        self.content.measure(constraints, context)
    }

    fn paint(&self, bounds: Rect, context: &mut PaintContext<'_>) {
        self.content.paint(bounds, context);
        if !self.open.get() {
            self.interaction.reveal_sender.set(None);
        }
        if self.interaction.was_open.replace(self.open.get()) != self.open.get() && self.open.get()
        {
            self.interaction.keyboard_row.set(None);
            let result = self.platform.borrow_mut().mark_all_notifications_read();
            self.interaction.failure.set(result.is_err().then_some(NotificationFailure::Read));
        }
        let notifications = self.platform.borrow().notifications();
        let focus_enabled = self.platform.borrow().notification_settings().focus_enabled;
        let now = Instant::now();
        if !self.is_tablet() {
            self.interaction.font_scale.set(context.text_measurer.font_scale());
        }
        let previous_banner = self.interaction.banner.borrow().map(|banner| banner.id);
        self.synchronize_banners(&notifications, focus_enabled, now);
        self.advance_banner(&notifications, focus_enabled, now);
        let current_banner = self.interaction.banner.borrow().map(|banner| banner.id);
        if current_banner != previous_banner {
            // A polling frame may cover only one pixel. Invalidate the entire
            // banner even when dismissal skips its animation.
            context.request_redraw_in_at(self.banner_damage(bounds), now);
        }
        let (panel, amount, next_panel_frame) = self.panel_presentation(bounds, now);
        if let Some(next) = next_panel_frame {
            context.request_redraw_in_at(self.panel_damage(bounds), next);
        }
        if amount <= 0.0 && !self.open.get() {
            let apps = self.apps.get();
            self.paint_banner(bounds, &notifications, &apps, now, context);
            return;
        }
        let apps = self.apps.get();
        self.interaction
            .controls
            .borrow_mut()
            .retain(|hit, _| match hit {
                Hit::Focus | Hit::Clear => true,
                Hit::Remove(id) | Hit::Group(id) | Hit::Notification(id) => {
                    notifications.iter().any(|item| item.id == *id)
                }
            });
        self.interaction
            .expanded_groups
            .borrow_mut()
            .retain(|bundle| notifications.iter().any(|item| item.bundle_id == *bundle));
        if !self.is_tablet() {
            Surface::floating().paint(panel, context);
        }
        if self.open.get() {
            let mut scope = AccessibilityNode::new(AccessibilityRole::Group, self.frame(bounds));
            scope.label = Some(self.language().text("Notification Center", "通知センター").into());
            scope.focus_scope = true;
            context.record_accessibility(scope);
        }
        let theme = Theme::current();
        let focus = self.focus_control().accessibility_checked(focus_enabled);
        let clear = (!notifications.is_empty()).then(|| self.clear_control());
        if !self.is_tablet() {
            let title = Text::styled(self.language().text("Notifications", "通知"), TextRole::TitleSmall)
                .single_line(true)
                .color(theme.shell.primary_text);
            let mut measure = MeasureContext {
                theme: context.theme,
                typography: context.typography,
                text_measurer: context.text_measurer,
            };
            let natural = Constraints::loose(Size::new(f32::INFINITY, f32::INFINITY));
            let sizes = HeaderSizes {
                title: title.measure(natural, &mut measure),
                focus: focus.measure(natural, &mut measure),
                clear: clear.as_ref().map(|b| b.measure(natural, &mut measure)).unwrap_or_default(),
            };
            self.interaction.header.set(sizes);
            if self.open.get() {
                let previous = self.interaction.failure.get();
                self.reveal_unavailable_sender(panel, &notifications, &apps);
                if matches!(previous, Some(NotificationFailure::Sender(_)))
                    && self.interaction.failure.get().is_none()
                {
                    context.request_redraw_in_at(self.panel_damage(bounds), now);
                }
            }
            title.paint(sizes.layout(panel, &theme).title, context);
        } else if !notifications.is_empty() {
            Text::styled(self.language().text("Notifications", "通知"), TextRole::TitleSmall)
                .color(Color::WHITE)
                .paint(
                    Rect::new(
                        panel.origin.x + theme.spacing.extra_small,
                        panel.origin.y + (theme.controls.touch_height - theme.typography.title_small.line_height) * 0.5,
                        (panel.size.width - theme.controls.touch_height - theme.spacing.small)
                            .max(0.0),
                        theme.typography.title_small.line_height,
                    ),
                    context,
                );
        }
        if !self.is_tablet() && let Some(failure) = self.interaction.failure.get() {
            let body = self.body_rect(panel);
            Text::styled(failure.message(self.language()), TextRole::Caption)
                .weight(600)
                .color(theme.shell.primary_text)
                .paint(Rect::new(
                    body.origin.x,
                    body.origin.y + body.size.height + theme.spacing.small,
                    body.size.width,
                    self.feedback_height(),
                ), context);
        }
        focus.paint(self.focus_rect(panel), context);
        if let Some(clear) = clear {
            clear.paint(self.clear_rect(panel), context);
        }
        if notifications.is_empty() {
            let body = self.body_rect(panel);
            let center_y = body.origin.y + body.size.height * 0.35;
            let foreground = if self.is_tablet() {
                Color::WHITE.with_alpha(viewkit::theme::component_metrics::opacity::NOTIFICATION_LABEL)
            } else {
                theme.shell.secondary_text
            };
            Icon::new(SymbolName::Bell)
                .size(theme.layout.avatar_size)
                .color(foreground)
                .paint(
                    Rect::new(
                        panel.origin.x,
                        if self.is_tablet() {
                            center_y - theme.layout.avatar_size
                        } else {
                            panel.origin.y + panel.size.height * 0.38
                        },
                        panel.size.width,
                        theme.layout.avatar_size,
                    ),
                    context,
                );
            Text::styled(self.language().text("No Notifications", "通知はありません"), TextRole::Label)
                .alignment(TextAlignment::Center)
                .color(foreground)
                .paint(
                    Rect::new(
                        panel.origin.x,
                        if self.is_tablet() {
                            center_y + theme.spacing.medium
                        } else {
                            panel.origin.y + panel.size.height * 0.48
                        },
                        panel.size.width,
                        UiSpacing::DEFAULT.extra_large.max(theme.typography.label.line_height
                            * self.interaction.font_scale.get()),
                    ),
                    context,
                );
            return;
        }
        let body = self.body_rect(panel);
        context
            .display_list
            .push(viewkit::draw_command::DrawCommand::PushClip { rect: body });
        let mut icons = self.icon_cache.batch();
        for (entry, row) in self.visible_entries(panel, &notifications) {
            if let CenterEntry::Notification(id) = entry {
                if let Some(notification) = notifications.iter().find(|item| item.id == id) {
                    self.paint_notification(
                        &mut icons,
                        notification,
                        self.app(notification, &apps),
                        row,
                        context,
                    );
                }
            }
            let (_, control_bounds, control) = self.row_control(&entry, row, &apps);
            if self.control_visible(body, control_bounds) {
                control.paint(control_bounds, context);
            }
        }
        icons.submit();
        context
            .display_list
            .push(viewkit::draw_command::DrawCommand::PopClip);
    }

    fn handle_event(
        &self,
        bounds: Rect,
        event: &ViewEvent,
        context: &mut EventContext<'_>,
    ) -> EventResult {
        if !self.open.get() {
            let now = Instant::now();
            let banner = *self.interaction.banner.borrow();
            let banner_hit = banner.map(|banner| {
                let (rect, _) = self.banner_layout().rect(bounds, banner, now);
                (banner.id, rect)
            });
            match event {
                ViewEvent::PointerMoved { position } => {
                    let hovered = banner_hit.is_some_and(|(_, rect)| {
                        self.banner_layout().contains(rect, *position)
                    });
                    let changed = self.interaction.banner_hovered.get() != hovered;
                    self.set_banner_hovered(hovered, now);
                    if changed {
                        context.request_redraw_in(self.banner_damage(bounds));
                    }
                    if hovered {
                        return EventResult::Consumed;
                    }
                }
                ViewEvent::PointerPressed {
                    position,
                    button: PointerButton::Primary,
                } => {
                    let pressed = banner_hit
                        .filter(|(_, rect)| {
                            self.banner_layout().contains(*rect, *position)
                        })
                        .map(|(id, _)| id);
                    self.interaction.banner_pressed.set(pressed);
                    if pressed.is_some() {
                        context.request_redraw_in(self.banner_damage(bounds));
                        return EventResult::Consumed;
                    }
                }
                ViewEvent::PointerReleased {
                    position,
                    button: PointerButton::Primary,
                } => {
                    let released = banner_hit
                        .filter(|(_, rect)| {
                            self.banner_layout().contains(*rect, *position)
                        })
                        .map(|(id, _)| id);
                    let pressed = self.interaction.banner_pressed.replace(None);
                    if pressed.is_some() && pressed == released {
                        self.interaction.banner.replace(None);
                        self.interaction.banner_hovered.set(false);
                        if let Some(id) = released {
                            self.activate(id);
                        }
                        if self.open.get() {
                            context.request_redraw();
                        } else {
                            context.request_redraw_in(self.banner_damage(bounds));
                        }
                        return EventResult::Consumed;
                    }
                }
                ViewEvent::KeyPressed {
                    key: Key::Escape, ..
                } if banner.is_some() => {
                    if let Some(active) = self.interaction.banner.borrow_mut().as_mut()
                        && active.dismiss_started_at.is_none()
                    {
                        active.dismiss_started_at = Some(now);
                        active.paused_remaining = None;
                    }
                    self.interaction.banner_hovered.set(false);
                    context.request_redraw_in(self.banner_damage(bounds));
                    return EventResult::Consumed;
                }
                _ => {}
            }
            return self.content.handle_event(bounds, event, context);
        }
        let notifications = self.platform.borrow().notifications();
        let (panel, _, _) = self.panel_presentation(bounds, Instant::now());
        if !self.is_tablet() {
            let selection = &self.interaction.keyboard_row;
            match event {
                ViewEvent::KeyboardCaptureDenied | ViewEvent::FocusChanged { focused: false } => {
                    self.close_center();
                    selection.set(None);
                    context.request_redraw();
                    return EventResult::Consumed;
                }
                ViewEvent::KeyPressed { key: Key::Tab, .. } => return EventResult::Ignored,
                ViewEvent::PointerPressed { .. } => selection.set(None),
                ViewEvent::KeyboardFocusRequested { bounds: target } => {
                    selection.set(target.and_then(|rect| self.visible_entries(panel, &notifications)
                        .into_iter().find_map(|(entry, row)| (rect == row).then(|| entry.hit()))));
                    if let Some(hit) = selection.get()
                        && !self.row_in_view(panel, &notifications, hit)
                    {
                        let entries = self.entries(&notifications);
                        if let Some(index) = entries.iter().position(|e| e.hit() == hit) {
                            self.select_row(panel, &entries, index, context);
                        }
                    }
                    context.request_redraw_in(panel);
                }
                ViewEvent::KeyPressed { key, modifiers } if *modifiers == KeyModifiers::default() => {
                    let entries = self.entries(&notifications);
                    let current = entries.iter().position(|entry| Some(entry.hit()) == selection.get());
                    if !entries.is_empty() {
                        let last = entries.len() - 1;
                        let next = match key {
                            Key::Home => Some(0),
                            Key::End => Some(last),
                            Key::ArrowUp => Some(current.map_or(last, |i| i.saturating_sub(1))),
                            Key::ArrowDown => Some(current.map_or(0, |i| (i + 1).min(last))),
                            _ => None,
                        };
                        if let Some(index) = next {
                            self.select_row(panel, &entries, index, context);
                            return EventResult::Consumed;
                        }
                    }
                    if let Some(index) = current {
                        if matches!(key, Key::Delete | Key::Enter | Key::Space)
                            && !self.row_in_view(panel, &notifications, entries[index].hit())
                        {
                            self.select_row(panel, &entries, index, context);
                            return EventResult::Consumed;
                        }
                        match (key, entries[index].hit()) {
                            (Key::Enter | Key::Space, hit) => {
                                self.apply(hit, &notifications);
                                context.request_redraw();
                                return EventResult::Consumed;
                            }
                            (Key::Delete, Hit::Notification(id)) => {
                                self.apply(Hit::Remove(id), &notifications);
                                // Groups can disappear or reorder when the newest item is removed.
                                let updated = self.platform.borrow().notifications();
                                let remaining = self.entries(&updated);
                                let bundle = notifications.iter().find(|n| n.id == id).map(|n| &n.bundle_id);
                                let next = remaining.iter().enumerate().filter_map(|(i, entry)| {
                                    let CenterEntry::Notification(candidate) = entry else { return None };
                                    let item = updated.iter().find(|n| n.id == *candidate)?;
                                    (Some(&item.bundle_id) == bundle).then_some((i, item.id))
                                }).min_by_key(|(i, candidate)| (*candidate != id, i.abs_diff(index)))
                                    .map_or(index.min(remaining.len().saturating_sub(1)), |(i, _)| i);
                                self.select_row(panel, &remaining, next, context);
                                return EventResult::Consumed;
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        let bar_position = match event {
            ViewEvent::PointerMoved { position }
            | ViewEvent::PointerPressed { position, .. }
            | ViewEvent::PointerReleased { position, .. }
            | ViewEvent::PointerFocusRequested { position } => Some(*position),
            _ => None,
        };
        if !self.is_tablet()
            && bar_position.is_some_and(|point| point.y < bounds.origin.y + PANEL_TOP)
        {
            return self.content.handle_event(bounds, event, context);
        }
        let apps = self.apps.get();
        let mut controls = Vec::new();
        controls.push((Hit::Focus, self.focus_rect(panel), self.focus_control()));
        if !notifications.is_empty() {
            controls.push((Hit::Clear, self.clear_rect(panel), self.clear_control()));
        }
        let body = self.body_rect(panel);
        for (entry, row) in self.visible_entries(panel, &notifications) {
            let control = self.row_control(&entry, row, &apps);
            if self.control_visible(body, control.1) {
                controls.push(control);
            }
        }
        if let ViewEvent::PointerMoved { position } = event {
            let hit = self.hit(bounds, *position, &notifications);
            if self.hovered.replace(hit) != hit {
                context.request_redraw_in(self.panel_damage(bounds));
            }
        }
        let mut consumed = false;
        for (hit, frame, control) in controls {
            consumed |= control.handle_event(frame, event, context).is_consumed();
            if control.interaction().take_clicked() {
                self.apply(hit, &notifications);
                context.request_redraw();
                return EventResult::Consumed;
            }
        }
        if consumed {
            return EventResult::Consumed;
        }
        match event {
            ViewEvent::KeyPressed {
                key: Key::Escape, ..
            } => {
                self.close_center();
                self.hovered.set(None);
                context.request_redraw();
            }
            ViewEvent::PointerMoved { position } => {
                let hit = self.hit(bounds, *position, &notifications);
                if self.hovered.replace(hit) != hit {
                    context.request_redraw_in(panel);
                }
            }
            ViewEvent::PointerPressed {
                position,
                button: PointerButton::Primary,
            } => {
                if !panel.contains_rounded(
                    Theme::current().surface.floating_radius.resolve(
                        &Theme::current().radius,
                        panel.size.width,
                        panel.size.height,
                    ),
                    *position,
                ) {
                    self.close_center();
                }
                self.pressed
                    .set(self.hit(bounds, *position, &notifications));
                context.request_redraw();
            }
            ViewEvent::PointerReleased {
                position,
                button: PointerButton::Primary,
            } => {
                let released = self.hit(bounds, *position, &notifications);
                let pressed = self.pressed.replace(None);
                if pressed == released {
                    if let Some(hit) = released {
                        self.apply(hit, &notifications);
                    }
                }
                context.request_redraw();
            }
            ViewEvent::Scroll {
                position, delta_y, ..
            } if panel.contains_rounded(
                Theme::current().surface.floating_radius.resolve(
                    &Theme::current().radius,
                    panel.size.width,
                    panel.size.height,
                ),
                *position,
            ) =>
            {
                let maximum = self.maximum_scroll(panel, &self.entries(&notifications));
                let next = (self.interaction.scroll.get() - delta_y).clamp(0.0, maximum);
                if self.interaction.scroll.replace(next) != next {
                    if !self.is_tablet() && self.interaction.keyboard_row.take().is_some() {
                        context.clear_keyboard_focus();
                    }
                    context.request_redraw_in(panel);
                }
            }
            _ => {}
        }
        EventResult::Consumed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_header_keeps_measured_actions_clear_of_the_title() {
        let panel = Rect::new(876., 47., PANEL_WIDTH, 620.);
        for (title, focus, clear, stacked) in [
            (42., 78., 62., false),
            (160., 135., 110., true),
            (160., 135., 0., false),
        ] {
            let sizes = HeaderSizes {
                title: Size::new(title, 36.),
                focus: Size::new(focus, 42.),
                clear: Size::new(clear, 42.),
            };
            let layout = sizes.layout(panel, &Theme::LIGHT);
            assert!(layout.title.size.width >= title);
            assert!(layout.focus.size.width >= focus);
            assert!(layout.clear.size.width >= clear);
            assert!(layout.title.intersection(layout.focus).is_none());
            assert!(layout.focus.intersection(layout.clear).is_none());
            assert_eq!(layout.title.origin.y + layout.title.size.height <= layout.focus.origin.y, stacked);
            assert!(layout.focus.origin.y + layout.focus.size.height < panel.origin.y + layout.height);
        }
    }

    #[test]
    fn desktop_notification_rows_fit_source_title_and_two_body_lines() {
        for theme in [Theme::LIGHT, Theme::DARK] {
            for scale in [1.0, 1.5, 2.0] {
                let text = RowText::new(&theme, scale);
                assert!(text.title_top >= theme.spacing.small + text.caption);
                assert!(text.body_top >= text.title_top + text.title);
                assert!(text.body >= 2.0 * theme.typography.caption.line_height * scale);
                let height = CenterEntry::Notification(1).height(&theme, CenterPresentation::Panel, scale);
                assert!(height - theme.spacing.small >= text.body_top + text.body);
            }
        }
    }

    fn notice(id: u64, bundle: &str, created_at: u64) -> UserNotification {
        UserNotification {
            id,
            created_at,
            read: false,
            bundle_id: bundle.into(),
            title: format!("Notice {id}"),
            body: "Body".into(),
        }
    }

    #[test]
    fn restored_and_newly_visible_history_do_not_replay_as_banners() {
        let state = NotificationCenterInteraction::default();
        state.track_deliveries(false, &[], false);
        state.track_deliveries(true, &[notice(3, "a", 1), notice(2, "b", 1)], false);
        state.track_deliveries(true, &[notice(2, "b", 1), notice(1, "b", 1)], false);
        assert!(state.pending_banners.borrow().is_empty());
        state.track_deliveries(true, &[notice(4, "a", 1)], true);
        let mut read = notice(6, "a", 1);
        read.read = true;
        let items = [read, notice(5, "b", 1), notice(4, "a", 1)];
        state.track_deliveries(true, &items, false);
        state.track_deliveries(true, &items, false);
        assert_eq!(*state.pending_banners.borrow(), [5]);
        state.track_deliveries(true, &[], false);
        assert!(state.pending_banners.borrow().is_empty());
    }

    #[test]
    fn delivery_order_is_independent_of_preview_sender_ids() {
        let state = NotificationCenterInteraction::default();
        let items = [notice(91, "a", 3), notice(10, "b", 2), notice(90, "a", 1)];
        state.track_deliveries(true, &items[2..], false);
        state.track_deliveries(true, &items[1..], false);
        state.track_deliveries(true, &items, false);
        assert_eq!(*state.pending_banners.borrow(), [10, 91]);
    }

    #[test]
    fn first_delivery_after_an_empty_initial_snapshot_is_visible() {
        let state = NotificationCenterInteraction::default();
        state.track_deliveries(true, &[], false);
        state.track_deliveries(true, &[notice(1, "a", 1)], false);
        assert_eq!(*state.pending_banners.borrow(), [1]);
    }

    #[test]
    fn groups_sort_by_latest_delivery_and_expand_in_chronological_order() {
        let notifications = vec![notice(3, "a", 30), notice(2, "b", 20), notice(1, "a", 10)];
        assert_eq!(
            grouped_entries(&notifications, &HashSet::new()),
            [
                CenterEntry::Group {
                    latest: 3,
                    bundle: "a".into(),
                    count: 2
                },
                CenterEntry::Notification(3),
                CenterEntry::Notification(2),
            ]
        );
        assert_eq!(
            grouped_entries(&notifications, &HashSet::from(["a".into()])),
            [
                CenterEntry::Group {
                    latest: 3,
                    bundle: "a".into(),
                    count: 2
                },
                CenterEntry::Notification(3),
                CenterEntry::Notification(1),
                CenterEntry::Notification(2),
            ]
        );
    }

    #[test]
    fn equal_timestamps_preserve_service_delivery_order_instead_of_process_id_order() {
        assert_eq!(
            grouped_entries(&[notice(1, "a", 20), notice(999, "b", 20)], &HashSet::new()),
            [CenterEntry::Notification(1), CenterEntry::Notification(999)]
        );
    }

    #[test]
    fn notification_panel_fits_small_displays() {
        for bounds in [
            Rect::new(0.0, 0.0, 320.0, 240.0),
            Rect::new(15.0, 20.0, 1440.0, 1024.0),
        ] {
            let panel = NotificationCenterLayer::<Rectangle>::panel(bounds);
            assert!(panel.origin.x >= bounds.origin.x);
            assert!(panel.origin.x + panel.size.width <= bounds.origin.x + bounds.size.width);
            assert!(panel.origin.y + panel.size.height <= bounds.origin.y + bounds.size.height);
        }
    }

    use crate::platform::{PlatformError, SystemAction, SystemBarState};

    #[derive(Default)]
    struct Inbox(Vec<UserNotification>);
    impl DesktopPlatform for Inbox {
        fn system_bar_state(&self) -> Result<SystemBarState, PlatformError> {
            Ok(SystemBarState::default())
        }
        fn refresh(&mut self) -> Result<bool, PlatformError> { Ok(false) }
        fn perform_system_action(&self, _: SystemAction) -> Result<(), PlatformError> {
            panic!("unexpected system action");
        }
        fn remove_notification(&mut self, id: u64) -> Result<(), PlatformError> {
            self.0.retain(|n| n.id != id);
            Ok(())
        }
        fn notifications(&self) -> Vec<UserNotification> { self.0.clone() }
    }

    #[test]
    fn unavailable_banner_opens_history_and_reveals_the_original_group_member() {
        let inbox = Rc::new(RefCell::new(Inbox(vec![
            notice(3, "a", 3), notice(2, "b", 2), notice(1, "a", 1),
        ])));
        let layer = NotificationCenterLayer::new(Rectangle::new(), State::new(false),
            inbox.clone(), State::new(Vec::new()), Rc::default(), Rc::default());
        layer.interaction.scroll.set(500.);
        layer.activate(1);
        layer.close_center();
        assert_eq!(layer.interaction.reveal_sender.get(), None);
        layer.activate(1);
        assert!(layer.open.get());
        let panel = Rect::new(0., 0., PANEL_WIDTH, 320.);
        let items = inbox.borrow().notifications();
        layer.reveal_unavailable_sender(panel, &items, &[]);
        assert!(matches!(layer.interaction.failure.get(), Some(NotificationFailure::Sender(1))));
        assert!(layer.row_in_view(panel, &items, Hit::Notification(1)));
        assert_eq!(items.len(), 3);
        assert!(matches!(layer.activation.borrow_mut().advance(),
            super::super::app_library::PendingActivationStep::Idle));
        layer.reveal_unavailable_sender(panel, &items[..2], &[]);
        assert!(layer.interaction.failure.get().is_none());
    }

    #[test]
    fn deleting_latest_keeps_the_same_sender_when_a_group_disappears() {
        for expanded in [true, false] {
            let inbox = Rc::new(RefCell::new(Inbox(vec![
                notice(3, "a", 3), notice(2, "b", 2), notice(1, "a", 1),
            ])));
            let layer = NotificationCenterLayer::new(Rectangle::new(), State::new(true),
                inbox.clone(), State::new(Vec::new()), Rc::default(), Rc::default());
            let theme = Theme::current();
            let mut text = viewkit::typography::TextMeasurer::new();
            let mut context = EventContext::new(&theme, &theme.typography, &mut text);
            let bounds = Rect::new(0., 0., 1280., 800.);
            let mut press = |key| {
                layer.handle_event(bounds, &ViewEvent::KeyPressed {
                    key, modifiers: KeyModifiers::default(),
                }, &mut context);
            };
            press(Key::ArrowDown);
            if expanded { press(Key::Enter); }
            press(Key::ArrowDown);
            press(Key::Delete);
            assert_eq!(layer.interaction.keyboard_row.get(), Some(Hit::Notification(1)));
            press(Key::Delete);
            assert_eq!(inbox.borrow().0[0].id, 2);
            assert_eq!(inbox.borrow().0.len(), 1);
        }
    }

    #[test]
    fn banner_delivery_and_removal_repaint_the_surface_and_release_input() {

        use viewkit::{
            draw_command::{DisplayList, DrawCommand},
            typography::TextMeasurer,
            view::RedrawSchedule,
        };

        let inbox = Rc::new(RefCell::new(Inbox::default()));
        let layer = NotificationCenterLayer::new(
            Rectangle::new(),
            State::new(false),
            inbox.clone(),
            State::new(Vec::new()),
            Rc::default(),
            Rc::default(),
        );
        let bounds = Rect::new(0., 0., 1280., 800.);
        let theme = Theme::current();
        let mut text = TextMeasurer::new();
        let mut paint = || {
            let mut list = DisplayList::new();
            let mut schedule = RedrawSchedule::new();
            layer.paint(bounds, &mut PaintContext::new(
                &mut list, &theme, &theme.typography, &mut text,
            ).with_redraw_schedule(&mut schedule));
            (list, schedule)
        };
        paint();
        inbox.borrow_mut().0.push(notice(1, "example", 1));
        let (list, redraw) = paint();
        let check_redraw = |actual: RedrawSchedule| {
            let deadline = actual.deadline().expect("expected a banner redraw");
            assert!(deadline <= Instant::now());
            let mut expected = RedrawSchedule::new();
            expected.request_in_at(layer.banner_damage(bounds), deadline);
            assert_eq!(actual, expected);
        };
        check_redraw(redraw);
        let labels: Vec<_> = list.commands().iter().filter_map(|draw| match draw {
            DrawCommand::DrawText { command } => Some(command.text.as_str()),
            _ => None,
        }).collect();
        assert_eq!(labels, ["example", "Notice 1", "Body"]);
        layer.set_banner_hovered(true, Instant::now());
        layer.interaction.banner_pressed.set(Some(1));
        inbox.borrow_mut().0.clear();
        check_redraw(paint().1);
        assert!(layer.interaction.banner.borrow().is_none());
        assert!(!layer.interaction.banner_hovered.get());
        assert!(layer.interaction.banner_pressed.get().is_none());
    }

    #[test]
    fn banner_reserves_scaled_lines_and_honors_reduced_motion() {
        let now = Instant::now();
        for mut theme in [Theme::LIGHT, Theme::DARK, Theme::MATERIAL_LIGHT, Theme::MATERIAL_DARK] {
            theme.motion = theme.motion.reduced();
            for scale in [1.0, 1.5, 2.0] {
                let layout = BannerLayout::new(&theme, scale);
                assert!(layout.source >= theme.typography.caption.line_height * scale);
                assert!(layout.title_top >= ui_size::HEADER_INSET + layout.source);
                assert!(layout.title >= theme.typography.label.line_height * scale);
                assert!(layout.body_top >= layout.title_top + layout.title);
                assert!(layout.body >= 2.0 * theme.typography.caption.line_height * scale);
                let bounds = Rect::new(0., 0., 320., 480.);
                let mut banner = NotificationBanner::new(1, now, layout.enter);
                let (rect, next) = layout.rect(bounds, banner, now);
                assert_eq!(rect, layout.target(bounds));
                assert!(next.is_none());
                assert!(rect.size.height >= layout.body_top + layout.body);
                assert!(rect.origin.x >= bounds.origin.x);
                assert_eq!(banner.expires_at, now + BANNER_VISIBLE_DURATION);
                assert!(!layout.contains(rect, rect.origin));
                assert!(layout.contains(rect, Point::new(
                    rect.origin.x + rect.size.width * 0.5, rect.origin.y + layout.body_top + layout.body,
                )));
                banner.dismiss_started_at = Some(now);
                assert!(layout.rect(bounds, banner, now).0.origin.y < 0.);
            }
        }
    }

    #[test]
    fn banner_enters_from_above_and_returns_above_on_dismiss() {
        let bounds = Rect::new(0.0, 0.0, 1280.0, 800.0);
        let started_at = Instant::now();
        let mut banner = NotificationBanner::new(7, started_at, BANNER_ENTER_DURATION);

        let (hidden, _) =
            BannerLayout::new(&Theme::current(), 1.0).rect(bounds, banner, started_at);
        let (visible, _) = BannerLayout::new(&Theme::current(), 1.0).rect(
            bounds,
            banner,
            started_at + BANNER_ENTER_DURATION,
        );
        assert!(hidden.origin.y < bounds.origin.y);
        assert_eq!(visible.origin.y, bounds.origin.y + viewkit::theme::desktop_metrics::SYSTEM_HEIGHT + Theme::current().banner_metrics().margin);

        let dismiss_started_at = started_at + BANNER_ENTER_DURATION;
        banner.dismiss_started_at = Some(dismiss_started_at);
        let (dismissed, _) = BannerLayout::new(&Theme::current(), 1.0).rect(
            bounds,
            banner,
            dismiss_started_at + BANNER_EXIT_DURATION,
        );
        assert!(dismissed.origin.y < bounds.origin.y);
    }

    #[test]
    fn banner_stays_visible_for_five_seconds_after_entry() {
        let started_at = Instant::now();
        let banner = NotificationBanner::new(9, started_at, BANNER_ENTER_DURATION);
        assert_eq!(
            banner.expires_at.saturating_duration_since(started_at),
            BANNER_ENTER_DURATION + BANNER_VISIBLE_DURATION
        );
    }
}
