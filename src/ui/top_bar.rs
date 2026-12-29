use viewkit::theme::component_metrics::status as ui_size;
use viewkit::theme::SpacingTokens as UiSpacing;
use super::{
    control_center::ControlCenterInteraction,
    desktop_metrics as metrics,
    status_items::{self, Item, ItemAction},
};
use crate::{
    control_center_preferences::{ControlCenterPreferences, StatusItemPlacement},
    platform::{AppInfo, SystemBarState},
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::OnceLock,
};
use viewkit::{
    event::{EventContext, EventResult, ViewEvent},
    prelude::*,
    view::{Constraints, MeasureContext, PaintContext},
};

fn retained_button(
    shared: &Rc<RefCell<ControlCenterInteraction>>,
    id: &str,
) -> ButtonInteractionState {
    shared
        .borrow_mut()
        .status_buttons
        .entry(id.into())
        .or_default()
        .clone()
}
#[allow(clippy::too_many_arguments)]
pub(crate) fn view(
    state: State<SystemBarState>,
    menu_open: State<bool>,
    control_open: State<bool>,
    notification_open: State<bool>,
    apps: State<Vec<AppInfo>>,
    preferences: Rc<RefCell<ControlCenterPreferences>>,
    interaction: Rc<RefCell<ControlCenterInteraction>>,
) -> SystemBar {
    let palette = interaction.borrow().status_palette.clone();
    let hovered = interaction.borrow().status_hovered.clone();
    let presented_frame = interaction.borrow().status_presented_frame.clone();
    let language = state.with(|value| value.interface_language)
        .unwrap_or(appcore::localization::Language::English);
    let catalog = status_items::catalog(&apps.get());
    interaction
        .borrow_mut()
        .status_buttons
        .retain(|id, _| id.starts_with("chrome.") || catalog.iter().any(|item| item.id == *id));
    let (menu, controls, notifications) = (
        menu_open.clone(),
        control_open.clone(),
        notification_open.clone(),
    );
    let logo = Button::with_interaction_and_label(retained_button(&interaction, "chrome.logo"), "")
        .content_padding(false)
        .content(Logo)
        .style(ButtonStyle::Ghost)
        .accessibility_label(language.text("mochiOS menu", "mochiOS メニュー"))
        .on_click(move || {
            menu.set(!menu.get());
            controls.set(false);
            notifications.set(false);
        });
    let (menu, controls, notifications) = (
        menu_open.clone(),
        control_open.clone(),
        notification_open.clone(),
    );
    let status =
        Button::with_interaction_and_label(retained_button(&interaction, "chrome.background"), "")
            .style(ButtonStyle::Ghost)
            .radius(CornerRadius::Full)
            .shadow(ShadowStyle::None)
            .accessibility_label(language.text("Control Center", "コントロールセンター"))
            .on_click(move || {
                controls.set(!controls.get());
                menu.set(false);
                notifications.set(false);
            });
    let mut entries = Vec::new();
    for item in catalog {
        let mut button =
            Button::with_interaction_and_label(retained_button(&interaction, &item.id), "")
                .content_padding(false)
                .style(ButtonStyle::Ghost)
                .shadow(ShadowStyle::None)
                .accessibility_label(item.title(language));
        if item.action == ItemAction::ToggleInput {
            button = button.content(InputLanguage(state.clone(), palette.clone()));
        } else {
            button = button.content(StatusIcon(
                item.symbol,
                if item.action == ItemAction::ShowBattery {
                    ui_size::LARGE_ICON
                } else {
                    ui_size::ICON
                },
                palette.clone(),
            ));
        }
        let (menu, controls, notifications) = (
            menu_open.clone(),
            control_open.clone(),
            notification_open.clone(),
        );
        let current = state.clone();
        let shared = interaction.clone();
        let action = item.action.clone();
        let id = item.id.clone();
        button = button.on_click(move || match action {
            ItemAction::ToggleInput => {
                if let Some(enabled) = viewkit::platform::input_method::toggle() {
                    current.update(|s| s.japanese_input = enabled);
                }
            }
            ItemAction::ShowNotifications => {
                notifications.set(!notifications.get());
                controls.set(false);
                menu.set(false);
            }
            _ => {
                shared.borrow_mut().pending_status_item = Some(id.clone());
                controls.set(true);
                notifications.set(false);
                menu.set(false);
            }
        });
        entries.push(StatusEntry { item, button });
    }
    let clock =
        Button::with_interaction_and_label(retained_button(&interaction, "chrome.clock"), "")
            .content_padding(false)
            .content(Clock(state.clone(), palette.clone()))
            .style(ButtonStyle::Ghost)
            .accessibility_label(language.text("Date and time", "日付と時刻"));
    SystemBar {
        logo,
        status,
        clock,
        label_state: state,
        clock_width: Cell::new(metrics::STATUS_DATE_MIN_WIDTH),
        input_width: Cell::new(metrics::STATUS_INPUT_MIN_WIDTH),
        entries,
        preferences,
        palette,
        hovered,
        // Keep the last displayed hit geometry until the replacement tree paints.
        presented_frame,
    }
}
struct StatusEntry {
    item: Item,
    button: Button,
}
pub(crate) struct SystemBar {
    logo: Button,
    status: Button,
    clock: Button,
    label_state: State<SystemBarState>,
    clock_width: Cell<f32>,
    input_width: Cell<f32>,
    entries: Vec<StatusEntry>,
    preferences: Rc<RefCell<ControlCenterPreferences>>,
    palette: Rc<Cell<ChromePalette>>,
    hovered: Rc<Cell<bool>>,
    presented_frame: Rc<Cell<Option<Rect>>>,
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) struct ChromePalette {
    foreground: Color,
    background: Color,
}
impl Default for ChromePalette {
    fn default() -> Self {
        Self {
            foreground: metrics::SYSTEM_FOREGROUND,
            background: viewkit::theme::desktop_metrics::SYSTEM_BACKGROUND,
        }
    }
}

struct StatusIcon(SymbolName, f32, Rc<Cell<ChromePalette>>);
impl View for StatusIcon {
    fn paint(&self, bounds: Rect, context: &mut PaintContext<'_>) {
        Icon::new(self.0)
            .size(self.1)
            .color(self.2.get().foreground)
            .paint(bounds, context);
    }
}
struct StatusLayout {
    pill: Rect,
    date: Rect,
    entries: Vec<(usize, Rect)>,
}
fn logo_frame(bounds: Rect) -> Rect {
    Rect::new(
        bounds.origin.x + metrics::LOGO_INSET - ui_size::LOGO_SLOP,
        bounds.origin.y + metrics::LOGO_INSET - ui_size::LOGO_SLOP,
        ui_size::LOGO_TARGET,
        ui_size::LOGO_TARGET,
    )
}
fn entry_width(item: &Item, input_width: f32) -> f32 {
    match item.action {
        ItemAction::ToggleInput => input_width,
        ItemAction::ShowBattery => ui_size::BATTERY_WIDTH,
        _ => ui_size::ITEM_WIDTH,
    }
}
fn hit_frame(item: &Item, frame: Rect) -> Rect {
    if item.action == ItemAction::ToggleInput {
        Rect::new(
            frame.origin.x - metrics::STATUS_INPUT_HIT_PADDING,
            frame.origin.y,
            frame.size.width + metrics::STATUS_INPUT_HIT_PADDING * 2.0,
            frame.size.height,
        )
    } else {
        frame
    }
}
impl SystemBar {
    pub(crate) fn on_clock_click(mut self, callback: impl FnMut() + 'static) -> Self {
        self.clock = self.clock.on_click(callback);
        self
    }
    pub(crate) fn language(&self) -> appcore::localization::Language {
        self.label_state.with(|state| state.interface_language)
            .unwrap_or(appcore::localization::Language::English)
    }

    pub(crate) fn pill(&self, bounds: Rect) -> Rect {
        self.resolved_frames(bounds).pill
    }
    pub(crate) fn logo_click_region(&self, bounds: Rect) -> Rect {
        logo_frame(bounds)
    }

    pub(crate) fn menu_click_region(&self, bounds: Rect) -> Rect {
        let pill = self.pill(bounds);
        Rect::new(
            pill.origin.x,
            bounds.origin.y,
            bounds.origin.x + bounds.size.width - pill.origin.x,
            pill.origin.y + pill.size.height - bounds.origin.y,
        )
    }
    pub(crate) fn set_presented_frame(&self, frame: Option<Rect>) {
        self.presented_frame.set(frame);
    }
    pub(crate) fn sync_pointer(&self, position: Option<Point>) -> Option<Rect> {
        let frame = self.presented_frame.get();
        let hovered = frame.is_some_and(|frame| {
            position.is_some_and(|point| frame.contains_rounded(frame.size.height * 0.5, point))
        });
        (self.hovered.replace(hovered) != hovered)
            .then_some(frame.unwrap_or(Rect::new(0.0, 0.0, 0.0, 0.0)))
    }
    pub(crate) fn is_hovered(&self) -> bool {
        self.hovered.get()
    }
    pub(crate) fn regions(&self, bounds: Rect) -> [Rect; 2] {
        let left = ui_size::TITLE_LEFT.min(bounds.size.width);
        let x = (self.resolved_frames(bounds).pill.origin.x - UiSpacing::DEFAULT.small).max(bounds.origin.x + left);
        [
            Rect::new(bounds.origin.x, bounds.origin.y, left, bounds.size.height),
            Rect::new(
                x,
                bounds.origin.y,
                (bounds.origin.x + bounds.size.width - x).max(0.0),
                bounds.size.height,
            ),
        ]
    }
    pub(crate) fn set_backdrop(&self, background: Color, theme: &Theme) -> bool {
        // Always choose from the current backdrop. Both colors can meet
        // minimum contrast on midtones, so keeping the old one is ambiguous.
        let foreground = background.readable_foreground();
        let palette = ChromePalette {
            foreground,
            background: theme.design_system.theme(foreground == Color::WHITE).shell.bar_background,
        };
        let changed = self.palette.get() != palette;
        self.palette.set(palette);
        changed
    }
    pub(crate) fn is_blank(&self, bounds: Rect, position: Point) -> bool {
        let layout = self.resolved_frames(bounds);
        bounds.contains(position)
            && !logo_frame(bounds).contains(position)
            && !layout.date.contains(position)
            && !layout.entries.iter().any(|(index, frame)| {
                hit_frame(&self.entries[*index].item, *frame).contains(position)
            })
    }
    pub(crate) fn measure_labels(&self, context: &mut PaintContext<'_>) {
        let foreground = self.palette.get().foreground;
        let weight = context.typography.label.weight.0;
        let mut measure = MeasureContext {
            theme: context.theme,
            typography: context.typography,
            text_measurer: context.text_measurer,
        };
        let natural = Constraints::loose(Size::new(f32::INFINITY, f32::INFINITY));
        let clock = status_label(self.label_state.with(SystemBarState::clock_label), TextAlignment::Start, foreground, weight)
            .measure(natural, &mut measure);
        let input = status_label(input_label(&self.label_state), TextAlignment::Center, foreground, weight)
            .measure(natural, &mut measure);
        self.clock_width
            .set((clock.width.ceil() + metrics::PANEL_PADDING).max(metrics::STATUS_DATE_MIN_WIDTH));
        self.input_width.set(input_indicator_width(input.width));
    }
    fn resolved_frames(&self, bounds: Rect) -> StatusLayout {
        let preferences = self.preferences.borrow();
        let ordered =
            preferences.ordered_ids(self.entries.iter().map(|entry| entry.item.id.as_str()));
        let maximum = (bounds.size.width - metrics::CHROME_RIGHT - ui_size::TITLE_RESERVE).max(0.0);
        let date_width = self
            .clock_width
            .get()
            .min((maximum - metrics::STATUS_MENU_SPACE * 2.0).max(0.0));
        let content_start = metrics::STATUS_MENU_SPACE + date_width;
        let mut cursor = content_start;
        let mut entries = Vec::new();
        for id in ordered {
            let Some((index, entry)) = self
                .entries
                .iter()
                .enumerate()
                .find(|(_, entry)| entry.item.id == id)
            else {
                continue;
            };
            if preferences.placement(&id, entry.item.default_placement)
                != StatusItemPlacement::Pinned
            {
                continue;
            }
            let width = entry_width(&entry.item, self.input_width.get());
            // Overflow retains its menu entry and saved pin preference.
            if cursor + width + metrics::STATUS_MENU_SPACE > maximum {
                continue;
            }
            entries.push((index, Rect::new(cursor, 0.0, width, metrics::STATUS_HEIGHT)));
            cursor += width + UiSpacing::DEFAULT.small;
        }
        let width = if entries.is_empty() {
            (content_start + metrics::STATUS_MENU_SPACE).min(maximum)
        } else {
            cursor - UiSpacing::DEFAULT.small + metrics::STATUS_MENU_SPACE
        };
        let pill = Rect::new(
            bounds.origin.x + bounds.size.width - metrics::CHROME_RIGHT - width,
            bounds.origin.y + metrics::STATUS_GROUP_TOP,
            width,
            metrics::STATUS_HEIGHT,
        );
        for (_, frame) in &mut entries {
            frame.origin.x += pill.origin.x;
            frame.origin.y = pill.origin.y;
        }
        let date = Rect::new(
            pill.origin.x + metrics::STATUS_MENU_SPACE.min(width),
            pill.origin.y,
            date_width,
            pill.size.height,
        );
        StatusLayout {
            pill,
            date,
            entries,
        }
    }
}
impl SystemBar {
    pub(crate) fn paint_focus_feedback(&self, bounds: Rect, context: &mut PaintContext<'_>) {
        let Some(label) = self.label_state.with(focus_feedback_label) else {
            return;
        };
        let theme = context.theme;
        let [left, right] = self.regions(bounds);
        let left = left.origin.x + left.size.width + theme.spacing.medium;
        let right = right.origin.x - theme.spacing.medium;
        let available = (right - left).max(0.0).min(theme.layout.content_max_width);
        if available < theme.layout.large_control_height * 2.0 {
            return;
        }

        let text = Text::label(label)
            .single_line(true)
            .alignment(TextAlignment::Center)
            .accessibility_hidden(true)
            .color(theme.colors.text_primary);
        let inset = theme.spacing.medium;
        let height = (context.typography.style(TextRole::Label).line_height
            * context.text_measurer.font_scale())
            .min(bounds.size.height);
        let width = {
            let mut measure = MeasureContext {
                theme,
                typography: context.typography,
                text_measurer: &mut *context.text_measurer,
            };
            (text.measure(
                Constraints::loose(Size::new(available - inset * 2.0, height)),
                &mut measure,
            ).width + inset * 2.0).min(available)
        };
        let chrome_height = (height + theme.spacing.small).min(bounds.size.height);
        let x = (left + right - width) * 0.5;
        let y = bounds.origin.y + (bounds.size.height - chrome_height) * 0.5;
        Rectangle::new()
            .color(RectangleColor::Custom(theme.colors.elevated_surface))
            .radius(theme.button.radius)
            .paint(Rect::new(x, y, width, chrome_height), context);
        text.paint(
            Rect::new(
                x + inset,
                y + (chrome_height - height) * 0.5,
                (width - inset * 2.0).max(0.0),
                height,
            ),
            context,
        );
    }

    pub(crate) fn paint_part(&self, part: usize, bounds: Rect, context: &mut PaintContext<'_>) {
        if part == 0 {
            self.logo.paint(logo_frame(bounds), context);
            return;
        }
        let layout = self.resolved_frames(bounds);
        if self.hovered.get() {
            Rectangle::new()
                .color(RectangleColor::Custom(self.palette.get().background))
                .radius(CornerRadius::Full)
                .paint(layout.pill, context);
        }
        for (index, frame) in layout.entries {
            self.entries[index]
                .button
                .paint(hit_frame(&self.entries[index].item, frame), context);
        }
        self.clock.paint(layout.date, context);
        // Register the background after individual controls, preserving pointer focus priority.
        self.status.paint(layout.pill, context);
    }
    pub(crate) fn handle_part(
        &self,
        part: usize,
        bounds: Rect,
        event: &ViewEvent,
        context: &mut EventContext<'_>,
    ) -> EventResult {
        if part == 0 {
            return self.logo.handle_event(logo_frame(bounds), event, context);
        }
        let layout = self.resolved_frames(bounds);
        let hovered = match event {
            ViewEvent::PointerMoved { position }
            | ViewEvent::PointerPressed { position, .. }
            | ViewEvent::PointerReleased { position, .. } => Some(
                layout
                    .pill
                    .contains_rounded(layout.pill.size.height * 0.5, *position),
            ),
            ViewEvent::PointerLeft | ViewEvent::FocusChanged { focused: false } => Some(false),
            _ => None,
        };
        if let Some(hovered) = hovered
            && self.hovered.replace(hovered) != hovered
        {
            context.request_redraw_in(layout.pill);
        }
        let reserved = event.position().is_some_and(|p| {
            layout.date.contains(p)
                || layout
                    .entries
                    .iter()
                    .any(|(i, f)| hit_frame(&self.entries[*i].item, *f).contains(p))
        });
        let mut background_event = event.clone();
        let click = matches!(
            event,
            ViewEvent::PointerPressed {
                button: viewkit::platform::PointerButton::Primary,
                ..
            } | ViewEvent::PointerReleased {
                button: viewkit::platform::PointerButton::Primary,
                ..
            }
        );
        let inside_click_region = event
            .position()
            .is_some_and(|p| self.menu_click_region(bounds).contains(p));
        let outside_surface = event.position().is_some_and(|p| {
            if click {
                !inside_click_region
            } else {
                !layout
                    .pill
                    .contains_rounded(layout.pill.size.height * 0.5, p)
            }
        });
        if reserved || outside_surface {
            let outside = Point::new(bounds.origin.x - 100.0, bounds.origin.y - 100.0);
            match &mut background_event {
                ViewEvent::PointerMoved { position }
                | ViewEvent::PointerPressed { position, .. }
                | ViewEvent::PointerReleased { position, .. } => *position = outside,
                _ => {}
            }
        }
        if click && inside_click_region && !reserved {
            // Preserve the original button's focus/paint bounds. Only the
            // background receives this projection; individual icons keep priority.
            let center = Point::new(
                layout.pill.origin.x + layout.pill.size.width * 0.5,
                layout.pill.origin.y + layout.pill.size.height * 0.5,
            );
            match &mut background_event {
                ViewEvent::PointerPressed { position, .. } => {
                    *position = center;
                    context.request_keyboard_focus(layout.pill);
                }
                ViewEvent::PointerReleased { position, .. } => *position = center,
                _ => {}
            }
        }
        let mut result = self
            .status
            .handle_event(layout.pill, &background_event, context);
        for (index, frame) in layout.entries {
            result = result.merge(self.entries[index].button.handle_event(
                hit_frame(&self.entries[index].item, frame),
                event,
                context,
            ));
        }
        self.clock
            .handle_event(layout.date, event, context)
            .merge(result)
    }
}
impl View for SystemBar {
    fn measure(&self, c: Constraints, _: &mut MeasureContext<'_>) -> Size {
        c.constrain(Size::new(c.maximum.width, metrics::SYSTEM_HEIGHT))
    }
    fn paint(&self, bounds: Rect, context: &mut PaintContext<'_>) {
        self.measure_labels(context);
        self.paint_part(0, bounds, context);
        self.paint_part(1, bounds, context);
        self.paint_focus_feedback(bounds, context);
    }
    fn handle_event(
        &self,
        bounds: Rect,
        event: &ViewEvent,
        context: &mut EventContext<'_>,
    ) -> EventResult {
        self.handle_part(0, bounds, event, context)
            .merge(self.handle_part(1, bounds, event, context))
    }
}

struct Logo;
impl View for Logo {
    fn measure(&self, constraints: Constraints, _: &mut MeasureContext<'_>) -> Size {
        constraints.constrain(Size::new(metrics::LOGO_SIZE, metrics::LOGO_SIZE))
    }
    fn paint(&self, bounds: Rect, context: &mut PaintContext<'_>) {
        static LOGO: OnceLock<SvgData> = OnceLock::new();
        let logo = LOGO.get_or_init(|| {
            SvgData::decode(include_bytes!("../../resources/mochios.svg")).expect("mochiOS logo")
        });
        Svg::new(logo.clone()).paint(
            Rect::new(
                bounds.origin.x + (bounds.size.width - metrics::LOGO_SIZE) * 0.5,
                bounds.origin.y + (bounds.size.height - metrics::LOGO_SIZE) * 0.5,
                metrics::LOGO_SIZE,
                metrics::LOGO_SIZE,
            ),
            context,
        );
    }
}
fn status_label(
    value: impl Into<String>,
    alignment: TextAlignment,
    foreground: Color,
    weight: u16,
) -> Text {
    Text::styled(value, TextRole::Label)
        .font_size(metrics::STATUS_FONT_SIZE)
        .line_height(metrics::STATUS_LINE_HEIGHT)
        .weight(weight)
        .alignment(alignment)
        .color(foreground)
        .single_line(true)
        .center_visible_ink(true)
}
fn input_label(state: &State<SystemBarState>) -> &'static str {
    if state.with(|state| state.japanese_input) { "あ" } else { "A" }
}

fn input_indicator_width(glyph_width: f32) -> f32 {
    (glyph_width.ceil() - metrics::STATUS_INPUT_HIT_PADDING * 2.0).max(metrics::STATUS_INPUT_MIN_WIDTH)
}

struct InputLanguage(State<SystemBarState>, Rc<Cell<ChromePalette>>);
impl View for InputLanguage {
    fn paint(&self, bounds: Rect, context: &mut PaintContext<'_>) {
        status_label(
            input_label(&self.0),
            TextAlignment::Center,
            self.1.get().foreground,
            context.typography.label.weight.0,
        ).paint(bounds, context);
    }
}
struct Clock(State<SystemBarState>, Rc<Cell<ChromePalette>>);
impl View for Clock {
    fn paint(&self, bounds: Rect, context: &mut PaintContext<'_>) {
        status_label(
            self.0.with(SystemBarState::clock_label),
            TextAlignment::Start,
            self.1.get().foreground,
            context.typography.label.weight.0,
        ).paint(bounds, context);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use viewkit::{platform::PointerButton, typography::TextMeasurer};
    fn bar(count: Rc<Cell<usize>>) -> SystemBar {
        let entries = status_items::catalog(&[])
            .into_iter()
            .map(|item| StatusEntry {
                item,
                button: Button::new(""),
            })
            .collect();
        SystemBar {
            logo: Button::new(""),
            clock: Button::new(""),
            label_state: State::new(SystemBarState::default()),
            clock_width: Cell::new(metrics::STATUS_DATE_MIN_WIDTH),
            input_width: Cell::new(metrics::STATUS_INPUT_MIN_WIDTH),
            entries,
            preferences: Rc::new(RefCell::new(ControlCenterPreferences::default())),
            palette: Rc::new(Cell::new(ChromePalette::default())),
            hovered: Rc::new(Cell::new(false)),
            presented_frame: Rc::new(Cell::new(None)),
            status: Button::new("")
                .radius(CornerRadius::Full)
                .on_click(move || count.set(count.get() + 1)),
        }
    }
    fn click(bar: &impl View, bounds: Rect, position: Point, context: &mut EventContext<'_>) {
        bar.handle_event(
            bounds,
            &ViewEvent::PointerPressed {
                position,
                button: PointerButton::Primary,
            },
            context,
        );
        bar.handle_event(
            bounds,
            &ViewEvent::PointerReleased {
                position,
                button: PointerButton::Primary,
            },
            context,
        );
    }
    #[test]
    fn status_surface_is_absent_at_rest_and_only_drawn_during_hover() {
        use viewkit::draw_command::{DisplayList, DrawCommand};
        let bar = bar(Rc::new(Cell::new(0)));
        let bounds = Rect::new(0.0, 0.0, 1440.0, 54.0);
        let theme = Theme::current();
        let mut measurer = TextMeasurer::new();
        let mut list = DisplayList::new();
        let has_plate = |list: &DisplayList| {
            list.commands().iter().any(|command| matches!(command,
            DrawCommand::FillRoundedRect { rect, color, .. } if rect.size.width == metrics::STATUS_GROUP_WIDTH
                && *color == Color::rgba(255, 255, 255, 64)))
        };
        bar.paint(
            bounds,
            &mut PaintContext::new(&mut list, &theme, &theme.typography, &mut measurer),
        );
        assert!(!has_plate(&list));
        {
            let mut context = EventContext::new(&theme, &theme.typography, &mut measurer);
            bar.handle_event(
                bounds,
                &ViewEvent::PointerMoved {
                    position: Point::new(1400.0, 27.0),
                },
                &mut context,
            );
        }
        list.clear();
        bar.paint(
            bounds,
            &mut PaintContext::new(&mut list, &theme, &theme.typography, &mut measurer),
        );
        assert!(has_plate(&list));
        {
            let mut context = EventContext::new(&theme, &theme.typography, &mut measurer);
            bar.handle_event(bounds, &ViewEvent::PointerLeft, &mut context);
        }
        list.clear();
        bar.paint(
            bounds,
            &mut PaintContext::new(&mut list, &theme, &theme.typography, &mut measurer),
        );
        assert!(!has_plate(&list));
    }

    #[test]
    fn backdrop_changes_native_text_symbols_and_translucent_surface_together() {
        use viewkit::draw_command::{DisplayList, DrawCommand};
        let bar = view(
            State::new(SystemBarState::default()),
            State::new(false),
            State::new(false),
            State::new(false),
            State::new(Vec::new()),
            Rc::new(RefCell::new(ControlCenterPreferences::default())),
            Rc::new(RefCell::new(ControlCenterInteraction::default())),
        );
        let bounds = Rect::new(0.0, 0.0, 1440.0, 54.0);
        let mut measurer = TextMeasurer::new();
        let mut list = DisplayList::new();
        for (theme, background, foreground) in [
            (Theme::MATERIAL_LIGHT, Color::WHITE, Color::BLACK),
            (Theme::MATERIAL_DARK, Color::BLACK, Color::WHITE),
            (Theme::LIGHT, Color::WHITE, Color::BLACK),
            // Both colors meet 4.5:1. The result must not depend on the
            // previous window or on the order wallpaper and shell appear.
            (Theme::DARK, Color::rgb(117, 117, 117), Color::WHITE),
            (Theme::LIGHT, Color::rgb(118, 118, 118), Color::BLACK),
            (Theme::DARK, Color::BLACK, Color::WHITE),
        ] {
            let surface = theme.shell.bar_background;
            assert!(surface.alpha < 255);
            assert!(foreground.contrast_ratio(surface.over(background)) >= 4.5);
            bar.set_backdrop(background, &theme);
            bar.hovered.set(true);
            list.clear();
            bar.paint(
                bounds,
                &mut PaintContext::new(&mut list, &theme, &theme.typography, &mut measurer),
            );
            assert!(list.commands().iter().any(|command| matches!(command, DrawCommand::DrawText { command } if command.color == foreground)));
            assert!(list.commands().iter().any(|command| matches!(command, DrawCommand::DrawSvg { command } if command.tint == Some(foreground))));
            assert!(list.commands().iter().any(|command| matches!(command, DrawCommand::FillRoundedRect { rect, color, .. } if rect.size.width == metrics::STATUS_GROUP_WIDTH && *color == surface)));
        }
    }

    #[test]
    fn default_registration_preserves_positions_and_exact_vertical_center() {
        let bar = bar(Rc::new(Cell::new(0)));
        for bounds in [
            Rect::new(0.0, 0.0, 1440.0, 54.0),
            Rect::new(80.0, 53.5, 1280.0, 90.0),
        ] {
            let layout = bar.resolved_frames(bounds);
            assert_eq!(layout.pill.size.width, metrics::STATUS_GROUP_WIDTH);
            assert_eq!(
                layout
                    .entries
                    .iter()
                    .map(|(_, r)| r.origin.x - layout.pill.origin.x)
                    .collect::<Vec<_>>(),
                [136.0, 160.0, 192.0, 232.0]
            );
            for (_, frame) in layout.entries {
                assert_eq!(
                    frame.origin.y + frame.size.height * 0.5,
                    layout.pill.origin.y + 17.0
                );
            }
        }
    }
    #[test]
    fn long_clock_text_gets_one_line_without_moving_the_pinned_controls() {
        use viewkit::draw_command::{DisplayList, DrawCommand};
        let mut bar = bar(Rc::new(Cell::new(0)));
        let bounds = Rect::new(0.0, 0.0, 1280.0, metrics::SYSTEM_HEIGHT);
        let theme = Theme::MATERIAL_LIGHT;
        let default_layout = bar.resolved_frames(bounds);
        let mut measurer = TextMeasurer::new();
        let mut list = DisplayList::new();
        let date = "Wednesday 27 September";
        let time = "23:59";
        bar.label_state.update(|state| {
            state.clock.date = date.into();
            state.clock.time = time.into();
        });
        bar.clock = Button::new("")
            .content_padding(false)
            .content(Clock(bar.label_state.clone(), bar.palette.clone()));
        bar.paint(bounds, &mut PaintContext::new(&mut list, &theme, &theme.typography, &mut measurer));
        let layout = bar.resolved_frames(bounds);
        assert!(layout.date.size.width > default_layout.date.size.width);
        assert_eq!(layout.entries, default_layout.entries);
        let expected = format!("{date}, {time}");
        assert_eq!(list.commands().iter().filter(|draw| matches!(draw,
            DrawCommand::DrawText { command } if command.text == expected
        )).count(), 1);
        let narrow = bar.resolved_frames(Rect::new(0.0, 0.0, 190.0, metrics::SYSTEM_HEIGHT));
        assert!(narrow.pill.origin.x >= 0.0);
        assert!(narrow.date.size.width < layout.date.size.width);
    }

    #[test]
    fn clock_follows_the_interface_language_independently_of_input_and_keeps_pinned_controls_aligned() {
        use appcore::localization::Language;
        use viewkit::draw_command::{DisplayList, DrawCommand};

        let mut bar = bar(Rc::new(Cell::new(0)));
        bar.clock = Button::new("")
            .content_padding(false)
            .content(Clock(bar.label_state.clone(), bar.palette.clone()));
        let bounds = Rect::new(0.0, 0.0, 1280.0, metrics::SYSTEM_HEIGHT);
        let pinned = bar.resolved_frames(bounds).entries;
        let mut measurer = TextMeasurer::new();
        let theme = Theme::MATERIAL_LIGHT;
        for (language, expected) in [
            (Language::English, "5 Dec, 13:49"),
            (Language::Japanese, "12月5日 13:49"),
        ] {
            bar.label_state.update(|state| {
                state.clock.date = "12/05 Sat".into();
                state.clock.time = "13:49".into();
                state.interface_language = Some(language);
            });
            let mut display = DisplayList::new();
            bar.paint(bounds, &mut PaintContext::new(&mut display, &theme, &theme.typography, &mut measurer));
            assert!(display.commands().iter().any(|draw| matches!(draw,
                DrawCommand::DrawText { command } if command.text == expected
            )));
            assert!(!bar.label_state.with(|state| state.japanese_input));
            assert_eq!(bar.resolved_frames(bounds).entries, pinned);
        }
    }

    #[test]
    fn enlarged_input_glyph_fits_without_moving_the_other_controls() {
        let bar = bar(Rc::new(Cell::new(0)));
        let theme = Theme::MATERIAL_LIGHT;
        let mut measurer = TextMeasurer::new();
        let glyph = status_label("あ", TextAlignment::Center, Color::BLACK, theme.typography.label.weight.0)
            .font_size(28.0).measure_unbounded(&mut measurer);
        let bounds = Rect::new(0.0, 0.0, 1280.0, metrics::SYSTEM_HEIGHT);
        let regular = bar.resolved_frames(bounds);
        bar.input_width.set(input_indicator_width(glyph.width));
        let enlarged = bar.resolved_frames(bounds);
        let (index, frame) = enlarged.entries[0];
        assert_eq!(bar.entries[index].item.action, ItemAction::ToggleInput);
        assert!(glyph.width > hit_frame(&bar.entries[index].item, regular.entries[0].1).size.width);
        assert!(glyph.width <= hit_frame(&bar.entries[index].item, frame).size.width);
        assert_eq!(enlarged.entries[1..], regular.entries[1..]);
    }

    #[test]
    fn background_gaps_open_menu_and_reserved_controls_cancel_a_background_press() {
        let count = Rc::new(Cell::new(0));
        let bar = bar(count.clone());
        let bounds = Rect::new(0.0, 0.0, 1440.0, 54.0);
        let layout = bar.resolved_frames(bounds);
        let theme = Theme::current();
        let mut measurer = TextMeasurer::new();
        let mut context = EventContext::new(&theme, &theme.typography, &mut measurer);
        let gap = Point::new(layout.pill.origin.x + 158.0, layout.pill.origin.y + 17.0);
        let ime = Point::new(layout.pill.origin.x + 144.0, layout.pill.origin.y + 17.0);
        bar.handle_event(
            bounds,
            &ViewEvent::PointerPressed {
                position: gap,
                button: PointerButton::Primary,
            },
            &mut context,
        );
        bar.handle_event(
            bounds,
            &ViewEvent::PointerReleased {
                position: ime,
                button: PointerButton::Primary,
            },
            &mut context,
        );
        assert_eq!(count.get(), 0);
        click(&bar, bounds, gap, &mut context);
        assert_eq!(count.get(), 1);
        let menu_space = Point::new(
            layout.pill.origin.x + layout.pill.size.width - metrics::STATUS_MENU_SPACE * 0.5,
            layout.pill.origin.y + 17.0,
        );
        click(&bar, bounds, menu_space, &mut context);
        let left_space = Point::new(
            layout.pill.origin.x + metrics::STATUS_MENU_SPACE * 0.5,
            layout.pill.origin.y + 17.0,
        );
        click(&bar, bounds, left_space, &mut context);
        assert_eq!(count.get(), 3);
        click(
            &bar,
            bounds,
            Point::new(layout.date.origin.x + 30.0, layout.date.origin.y + 17.0),
            &mut context,
        );
        assert_eq!(count.get(), 3);
        click(&bar, bounds, layout.pill.origin, &mut context);
        assert_eq!(count.get(), 4);
    }
    #[test]
    fn menu_clicks_reach_top_and_right_display_edges_without_expanding_hover() {
        let count = Rc::new(Cell::new(0));
        let bar = bar(count.clone());
        let bounds = Rect::new(20.0, 30.0, 1440.0, 54.0);
        let pill = bar.pill(bounds);
        let theme = Theme::current();
        let mut measurer = TextMeasurer::new();
        let mut context = EventContext::new(&theme, &theme.typography, &mut measurer);
        for point in [
            Point::new(1459.0, 30.0),
            Point::new(1459.0, 57.0),
            Point::new(pill.origin.x + 100.0, 30.0),
        ] {
            bar.handle_event(
                bounds,
                &ViewEvent::PointerMoved { position: point },
                &mut context,
            );
            assert!(!bar.is_hovered());
            click(&bar, bounds, point, &mut context);
        }
        assert_eq!(count.get(), 3);
        for point in [
            Point::new(pill.origin.x - 1.0, 30.0),
            Point::new(1459.0, pill.origin.y + pill.size.height + 1.0),
        ] {
            click(&bar, bounds, point, &mut context);
        }
        assert_eq!(count.get(), 3);
    }
    #[test]
    fn menu_and_hidden_placement_remove_icons_and_narrow_windows_keep_overflow_in_registry() {
        let bar = bar(Rc::new(Cell::new(0)));
        let bounds = Rect::new(0.0, 0.0, 1440.0, 54.0);
        bar.preferences
            .borrow_mut()
            .set_placement("builtin.network", StatusItemPlacement::Menu);
        bar.preferences
            .borrow_mut()
            .set_placement("builtin.battery", StatusItemPlacement::Hidden);
        assert_eq!(bar.resolved_frames(bounds).entries.len(), 2);
        let layout = bar.resolved_frames(Rect::new(0.0, 0.0, 240.0, 54.0));
        assert!(layout.pill.origin.x >= 70.0);
        assert_eq!(status_items::catalog(&[]).len(), 4);
    }
    #[test]
    fn application_registration_can_be_pinned_and_removed_without_changing_its_action() {
        let app = AppInfo {
            root: "/test/Example.app".into(),
            name: "Example".into(),
            bundle_id: "org.mochios.example".into(),
            version: "1".into(),
            developer: "mochiOS".into(),
            entry: "entry.elf".into(),
            description: String::new(),
            icon: None,
            resources: Vec::new(),
        };
        let item = status_items::parse_app_items(
            "format = 1\n[[application.control_center_items]]\nid = \"status\"\ntitle = \"Example\"\nsymbol = \"wifi\"\naction = \"show-card\"\n",
            &app,
        ).unwrap().remove(0);
        let id = item.id.clone();
        assert!(matches!(
            item.action,
            ItemAction::ShowApplicationCard { .. }
        ));
        let mut bar = bar(Rc::new(Cell::new(0)));
        bar.entries.push(StatusEntry {
            item,
            button: Button::new(""),
        });
        let bounds = Rect::new(0.0, 0.0, 1440.0, 54.0);
        assert_eq!(bar.resolved_frames(bounds).entries.len(), 4);
        bar.preferences
            .borrow_mut()
            .set_placement(&id, StatusItemPlacement::Pinned);
        let frames = bar.resolved_frames(bounds);
        assert_eq!(frames.entries.len(), 5);
        assert_eq!(bar.entries[frames.entries[4].0].item.id, id);
        bar.preferences
            .borrow_mut()
            .set_placement(&id, StatusItemPlacement::Hidden);
        assert_eq!(bar.resolved_frames(bounds).entries.len(), 4);
    }
    #[test]
    fn clicking_the_clock_uses_its_registered_action_only() {
        let count = Rc::new(Cell::new(0));
        let clicked = count.clone();
        let bar = bar(Rc::new(Cell::new(0))).on_clock_click(move || clicked.set(clicked.get() + 1));
        let bounds = Rect::new(0.0, 0.0, 1440.0, 54.0);
        let frame = bar.resolved_frames(bounds).date;
        let theme = Theme::current();
        let mut measurer = TextMeasurer::new();
        let mut context = EventContext::new(&theme, &theme.typography, &mut measurer);
        click(
            &bar,
            bounds,
            Point::new(frame.origin.x + 20.0, frame.origin.y + 12.0),
            &mut context,
        );
        assert_eq!(count.get(), 1);
    }

    #[test]
    fn registered_icon_dispatch_does_not_toggle_the_background_or_calendar() {
        let controls = State::new(false);
        let notifications = State::new(false);
        let shared = Rc::new(RefCell::new(ControlCenterInteraction::default()));
        let bar = view(
            State::new(SystemBarState::default()),
            State::new(false),
            controls.clone(),
            notifications.clone(),
            State::new(Vec::new()),
            Rc::new(RefCell::new(ControlCenterPreferences::default())),
            shared.clone(),
        );
        let bounds = Rect::new(0.0, 0.0, 1440.0, 54.0);
        let x = 1440.0 - metrics::CHROME_RIGHT - metrics::STATUS_GROUP_WIDTH;
        let theme = Theme::current();
        let mut measurer = TextMeasurer::new();
        let mut context = EventContext::new(&theme, &theme.typography, &mut measurer);
        click(&bar, bounds, Point::new(x + 50.0, 27.0), &mut context);
        assert!(!controls.get());
        click(&bar, bounds, Point::new(x + 172.0, 27.0), &mut context);
        assert!(notifications.get());
        assert!(!controls.get());
        click(&bar, bounds, Point::new(x + 244.0, 27.0), &mut context);
        assert!(!notifications.get());
        assert!(controls.get());
        assert_eq!(
            shared.borrow().pending_status_item.as_deref(),
            Some("builtin.network")
        );
    }
}


fn focus_feedback_label(state: &SystemBarState) -> Option<String> {
    use appcore::localization::Language;
    use mochios_viewkit_gpu_protocol::accessibility_focus as focus;

    let feedback = state.focus_feedback.as_ref()?;
    let language = state.interface_language.unwrap_or(Language::English);
    let role = match feedback.role {
        focus::Role::Control => language.text("Control", "操作部品"),
        focus::Role::Button => language.text("Button", "ボタン"),
        focus::Role::Checkbox => language.text("Checkbox", "チェックボックス"),
        focus::Role::ComboBox => language.text("Combo box", "コンボボックス"),
        focus::Role::MenuItem => language.text("Menu item", "メニュー項目"),
        focus::Role::ListItem | focus::Role::TreeItem => language.text("Item", "項目"),
        focus::Role::RadioButton => language.text("Radio button", "ラジオボタン"),
        focus::Role::Slider => language.text("Slider", "スライダー"),
        focus::Role::Separator => language.text("Divider", "分割バー"),
        focus::Role::Switch => language.text("Switch", "スイッチ"),
        focus::Role::Tab => language.text("Tab", "タブ"),
        focus::Role::TextField => language.text("Text field", "テキスト入力欄"),
        focus::Role::SpinButton => language.text("Number field", "数値入力欄"),
    };
    let mut description = if feedback.label.is_empty() { role.to_owned() } else {
        format!("{} · {role}", feedback.label)
    };
    if let Some(range) = feedback.range {
        let unit = if feedback.role == focus::Role::Separator { " px" } else { "" };
        description.push_str(&format!(" · {}{unit}", range.value()));
    }
    if feedback.flags & focus::CHECKABLE != 0 {
        let state = if feedback.flags & focus::CHECKED != 0 {
            language.text("On", "オン")
        } else {
            language.text("Off", "オフ")
        };
        description.push_str(" · ");
        description.push_str(state);
    }
    if feedback.flags & focus::SELECTED != 0 {
        description.push_str(language.text(" · Selected", " · 選択中"));
    }
    if feedback.flags & focus::EXPANDABLE != 0 {
        description.push_str(if feedback.flags & focus::EXPANDED != 0 {
            language.text(" · Expanded", " · 展開済み")
        } else {
            language.text(" · Collapsed", " · 折りたたみ")
        });
    }
    if feedback.flags & focus::INVALID != 0 {
        description.push_str(language.text(" · Invalid", " · 入力にエラー"));
    }
    Some(description)
}

#[cfg(test)]
#[test]
fn focus_feedback_describes_a_control_and_its_state_in_the_current_language() {
    use appcore::localization::Language;
    use mochios_viewkit_gpu_protocol::accessibility_focus as focus;

    assert!(focus_feedback_label(&SystemBarState::default()).is_none());
    let mut state = SystemBarState {
        focus_feedback: Some(crate::platform::FocusFeedback {
            role: focus::Role::Switch, flags: focus::ENABLED | focus::CHECKABLE | focus::CHECKED,
            label: "Wi-Fi".into(), range: None,
        }),
        ..SystemBarState::default()
    };
    assert_eq!(focus_feedback_label(&state).as_deref(), Some("Wi-Fi · Switch · On"));
    state.interface_language = Some(Language::Japanese);
    assert_eq!(focus_feedback_label(&state).as_deref(), Some("Wi-Fi · スイッチ · オン"));

    state.focus_feedback = Some(crate::platform::FocusFeedback {
        role: focus::Role::Separator,
        flags: focus::ENABLED,
        label: "サイドバー".into(),
        range: focus::NumericRange::new(160.0, 380.0, 273.5),
    });
    assert_eq!(focus_feedback_label(&state).as_deref(), Some("サイドバー · 分割バー · 273.5 px"));
    state.interface_language = Some(Language::English);
    state.focus_feedback = Some(crate::platform::FocusFeedback {
        role: focus::Role::Slider,
        flags: focus::ENABLED,
        label: "Text size".into(),
        range: focus::NumericRange::new(11.0, 24.0, 22.0),
    });
    assert_eq!(focus_feedback_label(&state).as_deref(), Some("Text size · Slider · 22"));
}
