use viewkit::theme::component_metrics::tiles as ui_size;
use viewkit::theme::SpacingTokens as UiSpacing;
use viewkit::theme::desktop_metrics::control_center::{PANEL_WIDTH, PANEL_PADDING, TILE_LABEL_WIDTH, TILE_LABEL_GAP};
use viewkit::draw_command::DrawCommand;
use super::desktop_metrics as metrics;
use appcore::localization::Language;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use crate::control_center_preferences::{ControlCenterPreferences,Grid,Cell as Slot};
mod layout;
mod motion;
use layout::*;
use crate::platform::{AppInfo, DesktopPlatform, SystemAction, SystemBarState};
use crate::window::DesktopWindows;
use viewkit::{
    animation::VisibilityTransition,
    draw_command::PaintTransform,
    event::{EventContext, EventResult, ViewEvent},
    platform::{Key, PointerButton},
    prelude::*,
    typography::Typography,
    view::{Constraints, MeasureContext, PaintContext},
};

const PANEL_MARGIN: f32 = metrics::CHROME_RIGHT;
const PANEL_TOP: f32 = metrics::CONTROL_TOP;

#[cfg(test)]
use super::status_items::parse_app_items;
use super::status_items::{self, Item, ItemAction, read_app_items};

#[derive(Clone, Debug)]
pub(crate) struct CustomizationItem {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) source: String,
    pub(crate) symbol: SymbolName,
    pub(crate) default_placement: appcore::StatusItemPlacement,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Hit {
    Edit,
    Back,
    NetworkToggle,
    Mute,
    Item { id: String },
}

/// Grid/detail share a reversible transition; retain the outgoing detail until its last frame.
#[derive(Default)]
struct DetailNavigation {
    transition: VisibilityTransition,
    detail: Option<ControlCenterDetail>,
}

impl DetailNavigation {
    fn sample(
        &mut self,
        target: &Option<ControlCenterDetail>,
        motion: viewkit::theme::Motion,
        now: Instant,
    ) -> (f32, Option<Instant>) {
        if target.is_some() {
            self.detail = target.clone();
        }
        let result = self.transition.sample(target.is_some(), motion, now);
        if result == (0.0, None) {
            self.detail = None;
        }
        result
    }
}

fn navigation_transform(amount: f32, detail: bool, distance: f32) -> PaintTransform {
    PaintTransform {
        anchor: Point::new(0.0, 0.0),
        scale: 1.0,
        offset: Point::new(
            if detail {
                distance * (1.0 - amount)
            } else {
                -distance * amount
            },
            0.0,
        ),
        opacity: if detail { amount } else { 1.0 - amount },
    }
}

pub(crate) struct ControlCenterInteraction {
    pub(crate) status_palette: Rc<Cell<super::top_bar::ChromePalette>>,
    pub(crate) status_hovered: Rc<Cell<bool>>,
    pub(crate) status_presented_frame: Rc<Cell<Option<Rect>>>,
    pub(crate) pending_status_item: Option<String>,
    pub(crate) status_buttons: BTreeMap<String, ButtonInteractionState>,
    edit_button: ButtonInteractionState,
    transition: VisibilityTransition,
    navigation: DetailNavigation,
    navigation_presented: Option<(bool, PaintTransform)>,
    presented: Option<PaintTransform>,
    closing_detail: Option<ControlCenterDetail>,
    damage: Option<Rect>,
    touch: Option<(u64,Point,bool)>,
    hold: Option<(Point,Instant)>,
    toggles: BTreeMap<String,VisibilityTransition>,
    frames: motion::Frames,
    layout: LayoutState,
    hovered: Option<Hit>,
    pressed: Option<Hit>,
    focused: Option<Hit>,
    volume_level: State<f32>,
    volume_interaction: SliderInteractionState,
    detail: State<Option<ControlCenterDetail>>,
    network_enabled: State<bool>,
    network_interaction: SwitchInteractionState,
}
impl Default for ControlCenterInteraction {
    fn default() -> Self {
        Self {
            status_palette: Rc::new(Cell::new(Default::default())),
            status_hovered: Rc::new(Cell::new(false)),
            status_presented_frame: Rc::new(Cell::new(None)),
            pending_status_item: None,
            status_buttons: BTreeMap::new(),
            edit_button: ButtonInteractionState::new(),
            transition: VisibilityTransition::default(),
            navigation: DetailNavigation::default(),
            navigation_presented: None,
            presented: None,
            closing_detail: None,
            damage: None,
            touch: None,
            hold: None,
            toggles: BTreeMap::new(),
            frames: motion::Frames::default(),
            layout: LayoutState::default(),
            hovered: None,
            pressed: None,
            focused: None,
            volume_level: State::new(0.0),
            volume_interaction: SliderInteractionState::new(),
            detail: State::new(None),
            network_enabled: State::new(false),
            network_interaction: SwitchInteractionState::new(),
        }
    }
}

pub(crate) struct ControlCenterLayer<C> {
    external_transition: bool,
    content: C,
    open: State<bool>,
    notification_open: State<bool>,
    system_bar: State<SystemBarState>,
    preferences: Rc<RefCell<ControlCenterPreferences>>,
    interaction: Rc<RefCell<ControlCenterInteraction>>,
    platform: Rc<RefCell<dyn DesktopPlatform>>,
    windows: State<DesktopWindows>,
    apps: State<Vec<AppInfo>>,
    fast_poll_until: Rc<Cell<Option<Instant>>>,
    volume_level: State<f32>,
    volume_interaction: SliderInteractionState,
    detail: State<Option<ControlCenterDetail>>,
    network_enabled: State<bool>,
    network_interaction: SwitchInteractionState,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ControlCenterDetail {
    Network,
    Battery,
    Application {
        bundle_id: String,
        item_id: String,
        fallback_title: String,
    },
}

impl<C: View> ControlCenterLayer<C> {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        content: C,
        open: State<bool>,
        notification_open: State<bool>,
        system_bar: State<SystemBarState>,
        preferences: Rc<RefCell<ControlCenterPreferences>>,
        interaction: Rc<RefCell<ControlCenterInteraction>>,
        platform: Rc<RefCell<dyn DesktopPlatform>>,
        windows: State<DesktopWindows>,
        apps: State<Vec<AppInfo>>,
        fast_poll_until: Rc<Cell<Option<Instant>>>,
    ) -> Self {
        let saved = interaction.borrow();
        let volume_level = saved.volume_level.clone();
        let volume_interaction = saved.volume_interaction.clone();
        let detail = saved.detail.clone();
        let network_enabled = saved.network_enabled.clone();
        let network_interaction = saved.network_interaction.clone();
        drop(saved);
        Self {
            external_transition: false,
            content,
            open,
            notification_open,
            system_bar,
            preferences,
            interaction,
            platform,
            windows,
            apps,
            fast_poll_until,
            volume_level,
            volume_interaction,
            detail,
            network_enabled,
            network_interaction,
        }
    }

    fn language(&self) -> Language {
        self.system_bar.with(|state| state.interface_language).unwrap_or(Language::English)
    }

    fn items(&self) -> Vec<Item> {
        self.cached_app_items()
    }

    pub(super) fn with_external_transition(mut self) -> Self {
        self.external_transition = true;
        self
    }

    fn cached_app_items(&self) -> Vec<Item> {
        status_items::catalog(&self.apps.get())
    }

    fn ordered_items(&self) -> Vec<Item> {
        let grid=self.grid();
        let mut items=self.items();
        items.retain(|i|grid.0.contains_key(&i.id)&&!self.preferences.borrow().is_hidden(&i.id));
        items.sort_by_key(|i|{let slot=grid.0[&i.id];(slot.y,slot.x)});
        items
    }

    fn panel(&self,bounds:Rect,_visible:usize)->Rect{
        if self.detail.get().is_some(){Self::panel_for_detail(bounds,0,true)}else{self.interaction.borrow().frames.panel(self.grid_panel(bounds))}
    }

    fn panel_for_detail(bounds: Rect, visible: usize, detail: bool) -> Rect {
        if detail {
            return Rect::new(
                bounds.origin.x
                    + (bounds.size.width - PANEL_WIDTH - PANEL_MARGIN).max(PANEL_MARGIN),
                bounds.origin.y + PANEL_TOP,
                PANEL_WIDTH.min(bounds.size.width - PANEL_MARGIN * 2.0),
                ui_size::PANEL_MIN.min(bounds.size.height - PANEL_TOP - PANEL_MARGIN),
            );
        }
        panel_bounds(bounds,visible.max(2),false)
    }

    fn surface_rect(panel: Rect, detail: bool) -> Rect {
        if detail { panel } else { panel.expanded(metrics::PANEL_PADDING) }
    }
    fn contains_panel(&self, panel: Rect, position: Point) -> bool {
        Self::surface_rect(panel, self.detail.get().is_some()).contains_rounded(Theme::current().radius.card, position)
    }
    fn edit_rect(panel:Rect)->Rect{
        Rect::new(panel.origin.x+panel.size.width-ui_size::EDIT_WIDTH,panel.origin.y,ui_size::EDIT_WIDTH,ui_size::HEADER_HEIGHT)
    }
    fn editor_button(&self)->Button{
        let state=self.interaction.clone();
        let editing=state.borrow().layout.editing;
        let interaction=state.borrow().edit_button.clone();
        Button::with_interaction_and_label(interaction,if editing {self.language().text("Done","完了")}else{self.language().text("Edit","編集")})
            .style(ButtonStyle::Ghost).radius(CornerRadius::Full).shadow(ShadowStyle::None)
            .enabled(self.preferences.borrow().writable())
        .on_click(move || {let mut state=state.borrow_mut();state.layout=LayoutState::default();state.layout.editing=!editing;})
    }
    fn back_rect(panel: Rect) -> Rect {
        Rect::new(panel.origin.x + ui_size::ROW_GAP, panel.origin.y + ui_size::ROW_GAP, UiSpacing::DEFAULT.double_extra_large, ui_size::BACK_HEIGHT)
    }

    fn network_switch(&self) -> Switch {
        let available = self.system_bar.with(|state| state.network.available());
        Switch::with_interaction(self.network_enabled.binding(), self.network_interaction.clone())
            .enabled(available)
            .accessibility_label("Wi-Fi")
    }

    fn network_title_height(typography: &Typography, scale: f32) -> f32 {
        (typography.style(TextRole::TitleSmall).line_height * scale).max(ui_size::TITLE_HEIGHT)
    }

    fn network_summary_top(panel: Rect, title_height: f32) -> f32 {
        panel.origin.y + (UiSpacing::DEFAULT.medium + title_height + UiSpacing::DEFAULT.small).max(ui_size::SUMMARY_MIN_TOP)
    }

    fn network_switch_rect(panel: Rect, title_height: f32) -> Rect {
        Rect::new(
            panel.origin.x + panel.size.width - ui_size::TOGGLE_INSET,
            Self::network_summary_top(panel, title_height) + ui_size::TOGGLE_TOP,
            ui_size::TOGGLE_WIDTH,
            ui_size::ICON_ZONE,
        )
    }

    #[cfg(test)]
    fn volume_slider_rect(panel:Rect)->Rect{
        Rect::new(panel.origin.x+metrics::CONTROL_PITCH,panel.origin.y+HEADER,metrics::CONTROL_SIZE,metrics::CONTROL_SLIDER_HEIGHT)
    }
    fn volume_slider(&self, frame:Rect) -> Slider {
        let slider=
        Slider::with_interaction(self.volume_level.binding(), self.volume_interaction.clone())
            .style(SliderStyle::VerticalLevel)
            .label(self.language().text("Volume", "音量"))
            .range(0.0..=100.0)
            .step(1.0)
            .enabled(self.system_bar.get().volume.available);
        if frame.size.width>frame.size.height{slider.horizontal_level()}else{slider}
    }
    fn hit(&self, bounds: Rect, position: Point) -> Option<Hit> {
        let visible = self.ordered_items();
        let panel = self.panel(bounds, visible.len());
        if !self.contains_panel(panel, position) {
            return None;
        }
        if self.detail.get().is_some() {
            return Self::back_rect(panel)
                .contains(position)
                .then_some(Hit::Back);
        }
        let grid=self.grid();
        let body=body(panel);
        if !body.contains(position){return None;}
        for item in visible {
            let r=self.shown_slot(panel,&item.id,grid.0[&item.id]);
            if r.contains(position){
                if matches!(item.action,ItemAction::ShowNetwork) && position.x<r.origin.x+ui_size::ICON_ZONE.min(r.size.width*ui_size::ICON_FRACTION) {
                    return Some(Hit::NetworkToggle);
                }
                return Some(Hit::Item{id:item.id});
            }
        }
        None
    }

    fn open_customizer(&self) {
        if self.preferences.borrow().writable(){self.interaction.borrow_mut().layout.editing=true;}
    }

    fn activate(&self, item: &Item) {
        match &item.action {
            ItemAction::ToggleInput => {
                let enabled = viewkit::platform::input_method::toggle()
                    .unwrap_or(!self.system_bar.get().japanese_input);
                self.system_bar
                    .update_if_changed(|state| state.japanese_input = enabled);
            }
            ItemAction::ToggleFocus => {
                let enabled = !self.system_bar.get().notifications.focus_enabled;
                match self
                    .platform
                    .borrow_mut()
                    .set_notification_focus_enabled(enabled)
                {
                    Ok(settings) => {
                        self.system_bar.update_if_changed(|state| {
                            state.notifications.focus_enabled = settings.focus_enabled;
                        });
                    }
                    Err(error) => binder_error!("failed to change Focus mode: {error:?}"),
                }
            }
            ItemAction::ShowBattery => self.detail.set(Some(ControlCenterDetail::Battery)),
            ItemAction::ShowNotifications => {
                self.notification_open.set(true);
                self.open.set(false);
            }
            ItemAction::ShowNetwork => {
                self.network_enabled
                    .set_if_changed(self.system_bar.get().network.enabled());
                self.detail.set(Some(ControlCenterDetail::Network));
            }
            ItemAction::ShowApplicationCard { bundle_id, item_id } => {
                let registered = self
                    .platform
                    .borrow()
                    .control_center_cards()
                    .into_iter()
                    .any(|card| card.bundle_id == *bundle_id && card.item_id == *item_id);
                let background = self.apps.get().into_iter().find(|app|
                    app.bundle_id == *bundle_id && status_items::background_card(app,item_id));
                if let Some(app)=background {
                    if let Err(error) = self.platform.borrow_mut().refresh_card(&app,item_id) {
                        binder_error!("Control Center refresh failed: {error:?}");
                    } else {
                        self.fast_poll_until.set(Some(Instant::now()+Duration::from_secs(5)));
                    }
                } else if !registered {
                    self.open_application(bundle_id);
                }
                self.detail.set(Some(ControlCenterDetail::Application {
                    bundle_id: bundle_id.clone(),
                    item_id: item_id.clone(),
                    fallback_title: item.title.clone(),
                }));
            }
            ItemAction::OpenSettings => self.open_application("org.mochios.settings"),
            ItemAction::Lock => {
                if let Err(error) = self
                    .platform
                    .borrow()
                    .perform_system_action(SystemAction::LockScreen)
                {
                    binder_error!("failed to lock session: {error:?}");
                }
            }
            ItemAction::OpenApplication(bundle_id) => self.open_application(bundle_id),
        }
    }

    fn activate_grid_item(&self, item: &Item) {
        self.activate(item);
    }

    fn set_volume(&self, level: f32) {
        let level = level.round().clamp(0.0, 100.0) as u8;
        match self.platform.borrow_mut().set_output_volume(level) {
            Ok(volume) => {
                self.volume_level.set_if_changed(f32::from(volume.level));
                self.system_bar
                    .update_if_changed(|state| state.volume = volume);
            }
            Err(error) => binder_error!("failed to set output volume: {error:?}"),
        }
    }

    fn toggle_mute(&self) {
        let muted = !self.system_bar.get().volume.muted;
        match self.platform.borrow_mut().set_output_muted(muted) {
            Ok(volume) => {
                self.volume_level.set_if_changed(f32::from(volume.level));
                self.system_bar
                    .update_if_changed(|state| state.volume = volume);
            }
            Err(error) => binder_error!("failed to set output mute: {error:?}"),
        }
    }

    fn set_network_enabled(&self, enabled: bool) {
        match self.platform.borrow_mut().set_network_enabled(enabled) {
            Ok(network) => {
                self.network_enabled.set_if_changed(network.enabled());
                self.system_bar
                    .update_if_changed(|state| state.network = network);
            }
            Err(error) => {
                self.network_enabled
                    .set_if_changed(self.system_bar.get().network.enabled());
                binder_error!("failed to change network state: {error:?}");
            }
        }
    }

    fn paint_volume(&self, panel: Rect, context: &mut PaintContext<'_>) {
        let volume = self.system_bar.get().volume;
        if !self.volume_interaction.is_dragging() {
            self.volume_level.set_if_changed(f32::from(volume.level));
        }
        self.volume_slider(panel)
            .paint(panel, context);
        let frame = panel;
        let symbol = if volume.muted || volume.level == 0 {
            SymbolName::VolumeMute
        } else {
            SymbolName::VolumeHigh
        };
        let icon = Rect::new(frame.origin.x + ui_size::LEVEL_INSET, frame.origin.y + frame.size.height - ui_size::LEVEL_BOTTOM, ui_size::LEVEL_ICON, ui_size::LEVEL_ICON);
        let paint = |color, context: &mut PaintContext<'_>| {
            Icon::new(symbol)
                .size(context.theme.layout.control_icon_size)
                .color(color)
                .accessibility_label(self.language().text("Volume", "音量"))
                .paint(icon, context);
        };
        paint(context.theme.shell.secondary_text, context);
        // The white level can cut through the symbol at intermediate values.
        let fraction = (self.volume_level.get() / 100.).clamp(0., 1.);
        if fraction > 0. {
            let Rect { origin, size } = frame;
            let rect = if size.width > size.height {
                Rect::new(origin.x, origin.y, size.width * fraction, size.height)
            } else {
                Rect::new(origin.x, origin.y + size.height * (1. - fraction), size.width, size.height * fraction)
            };
            context.display_list.push(DrawCommand::PushClip { rect });
            paint(Color::BLACK, context);
            context.display_list.push(DrawCommand::PopClip);
        }
    }

    // Registered app rows and built-in details share the same native layout.
    // Center the measured line, rather than painting text into the full row.
    fn paint_detail_value(bounds: Rect, label: &str, value: &str, context: &mut PaintContext<'_>) {
        Rectangle::new()
            .color(RectangleColor::Custom(context.theme.card.background))
            .radius(CornerRadius::Medium)
            .paint(bounds, context);
        let line = HStack::new()
            .alignment(StackAlignment::FirstBaseline)
            .gap(StackGap::Small)
            .child(
                Text::caption(label)
                    .weight(650)
                    .single_line(true)
                    .color(context.theme.shell.secondary_text),
            )
            .child(
                Text::label(value)
                    .single_line(true)
                    .alignment(TextAlignment::End)
                    .color(context.theme.shell.primary_text)
                    .layout()
                    .flex_grow(1.),
            );
        Padding::symmetric(context.theme.spacing.medium, 0.)
            .content(
                VStack::new()
                    .gap(StackGap::None)
                    .alignment(StackAlignment::Stretch)
                    .distribution(StackDistribution::Center)
                    .child(line),
            )
            .paint(bounds, context);
    }

    fn paint_focus_ring(bounds: Rect, radius: CornerRadius, context: &mut PaintContext<'_>) {
        let width = context.theme.button.focus_ring_width;
        if width <= 0.0 {
            return;
        }
        let color = context.theme.button.focus_ring
            .contrasting_outline_on(context.theme.surface.floating_background);
        let radius = radius.resolve(&context.theme.radius, bounds.size.width, bounds.size.height);
        Rectangle::new()
            .color(RectangleColor::Custom(Color::TRANSPARENT))
            .radius(CornerRadius::Custom(radius + width))
            .shadow(ShadowStyle::None)
            .border(BorderStyle::custom(color, width))
            .paint(bounds.expanded(width), context);
    }

    fn paint_back(&self, panel: Rect, context: &mut PaintContext<'_>) {
        let back = Self::back_rect(panel);
        let interaction = self.interaction.borrow();
        let focused = interaction.focused == Some(Hit::Back);
        let mut back_node = viewkit::accessibility::AccessibilityNode::new(
            viewkit::accessibility::AccessibilityRole::Button,
            back,
        );
        back_node.label = Some(self.language().text("Back", "戻る").into());
        back_node.focusable = true;
        back_node.focused = focused;
        context.record_accessibility(back_node);
        if focused || interaction.hovered == Some(Hit::Back) {
            Rectangle::new()
                .color(RectangleColor::Custom(context.theme.shell.item_hover))
                .radius(CornerRadius::Full)
                .paint(back, context);
        }
        if focused {
            Self::paint_focus_ring(back, CornerRadius::Full, context);
        }
        Icon::new(SymbolName::ArrowLeft)
            .size(context.theme.layout.compact_icon_size)
            .color(context.theme.shell.primary_text)
            .paint(back, context);
    }

    fn paint_network_detail(&self, panel: Rect, context: &mut PaintContext<'_>) {
        let state = self.system_bar.get().network;
        let language = self.language();
        let network = language.text("Network", "ネットワーク");
        let switch = self.network_switch();
        if !switch.interaction().is_pressed() {
            self.network_enabled.set_if_changed(state.enabled());
        }

        let typography = context.typography;
        let scale = context.text_measurer.font_scale();
        let title_height = Self::network_title_height(typography, scale);
        self.paint_back(panel, context);
        Text::styled(network, TextRole::TitleSmall).center_visible_ink(true)
            .single_line(true)
            .weight(700)
            .alignment(TextAlignment::Center)
            .color(context.theme.shell.primary_text)
            .paint(
                Rect::new(
                    panel.origin.x + ui_size::TITLE_INSET,
                    panel.origin.y + UiSpacing::DEFAULT.medium,
                    panel.size.width - ui_size::HEADING_RESERVED,
                    title_height,
                ),
                context,
            );

        let (status, details) = state.details(language);
        let spacing = context.theme.spacing;
        let summary_top = Self::network_summary_top(panel, title_height);
        let toggle = Self::network_switch_rect(panel, title_height);
        let status_left = panel.origin.x + PANEL_PADDING + ui_size::STATUS_INSET;
        let status_width = (toggle.origin.x - status_left - spacing.small).max(0.0);
        let status = Text::styled(status, TextRole::Label)
            .weight(650)
            .color(context.theme.shell.primary_text);
        let status_size = status.measure(
            Constraints::loose(Size::new(status_width, f32::INFINITY)),
            &mut MeasureContext {
                theme: context.theme,
                typography,
                text_measurer: &mut *context.text_measurer,
            },
        );
        let summary = Rect::new(
            panel.origin.x + PANEL_PADDING,
            summary_top,
            (panel.size.width - PANEL_PADDING * 2.0).max(0.0),
            (status_size.height + spacing.small * 2.0).max(ui_size::SUMMARY_MIN_HEIGHT),
        );
        Rectangle::new()
            .color(RectangleColor::Custom(context.theme.card.background))
            .radius(CornerRadius::Large)
            .paint(summary, context);
        let icon = Rect::new(
            summary.origin.x + ui_size::ROW_GAP,
            summary.origin.y + (summary.size.height - ui_size::ICON_ZONE) * 0.5,
            ui_size::ICON_ZONE,
            ui_size::ICON_ZONE,
        );
        Rectangle::new()
            .color(RectangleColor::Custom(if state.enabled() {
                context.theme.colors.accent
            } else {
                context.theme.shell.control_hover
            }))
            .radius(CornerRadius::Full)
            .paint(icon, context);
        Icon::new(SymbolName::Network)
            .size(context.theme.layout.control_icon_size)
            .color(if state.enabled() {
                context.theme.colors.accent.readable_foreground()
            } else {
                context.theme.shell.primary_text
            })
            .paint(icon, context);
        status.paint(
            Rect::new(
                status_left,
                summary.origin.y + (summary.size.height - status_size.height) * 0.5,
                status_width,
                status_size.height,
            ),
            context,
        );
        switch.paint(toggle, context);

        for (index, (label, value)) in details.into_iter().enumerate() {
            let row = Rect::new(
                summary.origin.x,
                summary.origin.y + summary.size.height + ui_size::ROW_GAP + index as f32 * ui_size::ROW_PITCH,
                summary.size.width,
                ui_size::ROW_HEIGHT,
            );
            Self::paint_detail_value(row, label, value, context);
        }
    }

    fn paint_battery_detail(&self, panel: Rect, context: &mut PaintContext<'_>) {
        self.paint_back(panel, context);
        let language = self.language();
        Text::styled(language.text("Battery", "バッテリー"), TextRole::TitleSmall).center_visible_ink(true)
            .alignment(TextAlignment::Center)
            .paint(
                Rect::new(
                    panel.origin.x + ui_size::TITLE_INSET,
                    panel.origin.y + UiSpacing::DEFAULT.medium,
                    panel.size.width - ui_size::HEADING_RESERVED,
                    ui_size::TITLE_HEIGHT,
                ),
                context,
            );
        let battery = self.system_bar.get().battery;
        let (value, power) = battery.details(language);
        Text::styled(value, TextRole::TitleSmall).center_visible_ink(true).paint(
            Rect::new(
                panel.origin.x + PANEL_PADDING,
                panel.origin.y + ui_size::DETAIL_TOP,
                panel.size.width - PANEL_PADDING * 2.0,
                ui_size::LEVEL_HEIGHT,
            ),
            context,
        );
        if let Some(power) = power {
            Text::caption(power).center_visible_ink(true)
            .paint(
                Rect::new(
                    panel.origin.x + PANEL_PADDING,
                    panel.origin.y + ui_size::DETAIL_FOOTER,
                    panel.size.width - PANEL_PADDING * 2.0,
                    UiSpacing::DEFAULT.extra_large,
                ),
                context,
            );
        }
    }

    fn dispatch_status_request(&self, context: &mut EventContext<'_>) {
        let request = self.interaction.borrow_mut().pending_status_item.take();
        if let Some(id) = request {
            if let Some(item) = self
                .items()
                .into_iter()
                .find(|item| item.id == id && !self.preferences.borrow().is_hidden(&id))
            {
                self.open.set(true);
                self.activate_grid_item(&item);
            }
            context.request_redraw();
        }
    }

    fn paint_application_detail(
        &self,
        panel: Rect,
        bundle_id: &str,
        item_id: &str,
        fallback_title: &str,
        context: &mut PaintContext<'_>,
    ) {
        context.request_redraw_in_at(panel, Instant::now() + Duration::from_millis(100));
        let card = self
            .platform
            .borrow()
            .control_center_cards()
            .into_iter()
            .find(|card| card.bundle_id == bundle_id && card.item_id == item_id);
        let title = card
            .as_ref()
            .map(|card| card.title.as_str())
            .unwrap_or(fallback_title);
        self.paint_back(panel, context);
        Text::styled(title, TextRole::TitleSmall).center_visible_ink(true)
            .weight(700)
            .alignment(TextAlignment::Center)
            .color(context.theme.shell.primary_text)
            .paint(
                Rect::new(
                    panel.origin.x + ui_size::TITLE_INSET,
                    panel.origin.y + UiSpacing::DEFAULT.medium,
                    panel.size.width - ui_size::HEADING_RESERVED,
                    ui_size::TITLE_HEIGHT,
                ),
                context,
            );

        let Some(card) = card else {
            Rectangle::new()
                .color(RectangleColor::Custom(context.theme.card.background))
                .radius(CornerRadius::Large)
                .paint(
                    Rect::new(
                        panel.origin.x + PANEL_PADDING,
                        panel.origin.y + ui_size::CONTENT_TOP,
                        panel.size.width - PANEL_PADDING * 2.0,
                        ui_size::SUMMARY_HEIGHT,
                    ),
                    context,
                );
            Text::styled(self.language().text("Loading card…", "カードを読み込み中…"), TextRole::Label)
                .weight(650)
                .center_visible_ink(true)
                .alignment(TextAlignment::Center)
                .color(context.theme.shell.primary_text)
                .paint(
                    Rect::new(
                        panel.origin.x + PANEL_PADDING + UiSpacing::DEFAULT.medium,
                        panel.origin.y + ui_size::SUMMARY_TITLE_TOP,
                        panel.size.width - PANEL_PADDING * 2.0 - UiSpacing::DEFAULT.extra_large,
                        UiSpacing::DEFAULT.extra_large,
                    ),
                    context,
                );
            Text::styled(self.language().text("Waiting for the application provider", "アプリからの応答を待っています"), TextRole::Caption)
                .center_visible_ink(true)
                .alignment(TextAlignment::Center)
                .color(context.theme.shell.secondary_text)
                .paint(
                    Rect::new(
                        panel.origin.x + PANEL_PADDING + UiSpacing::DEFAULT.medium,
                        panel.origin.y + ui_size::SUMMARY_TEXT_TOP,
                        panel.size.width - PANEL_PADDING * 2.0 - UiSpacing::DEFAULT.extra_large,
                        ui_size::SUMMARY_TEXT_HEIGHT,
                    ),
                    context,
                );
            return;
        };

        for (index, row) in card.rows.iter().take(4).enumerate() {
            let bounds = Rect::new(
                panel.origin.x + PANEL_PADDING,
                panel.origin.y + ui_size::CONTENT_TOP + index as f32 * ui_size::DETAIL_PITCH,
                panel.size.width - PANEL_PADDING * 2.0,
                ui_size::DETAIL_HEIGHT,
            );
            Self::paint_detail_value(bounds, &row.label, &row.value, context);
        }
    }

    fn open_application(&self, bundle_id: &str) {
        if let Some(process) = self.platform.borrow().process_id_for_bundle(bundle_id) {
            if let Err(error) = self.platform.borrow().activate_application(process) {
                binder_error!("failed to activate {bundle_id}: {error:?}");
            }
            self.windows
                .update(|windows| windows.activate_process(process));
            return;
        }
        let Some(app) = self
            .apps
            .get()
            .into_iter()
            .find(|app| app.bundle_id == bundle_id)
        else {
            binder_error!("Control Center application is not installed: {bundle_id}");
            return;
        };
        match self.platform.borrow_mut().launch_app(&app) {
            Ok(_) => self
                .fast_poll_until
                .set(Some(Instant::now() + Duration::from_secs(5))),
            Err(error) => binder_error!("failed to launch {bundle_id}: {error:?}"),
        }
    }

    fn paint_tile(&self, item: &Item, bounds: Rect, context: &mut PaintContext<'_>) {
        let hit = Hit::Item {
            id: item.id.clone(),
        };
        let split = matches!(item.action,ItemAction::ShowNetwork);
        let matches_hit = |candidate:&Option<Hit>| candidate.as_ref()==Some(&hit) ||
            (split && *candidate==Some(Hit::NetworkToggle));
        let hovered = matches_hit(&self.interaction.borrow().hovered);
        let title = item.title(self.language());
        let mut detail_bounds=bounds;
        if split {
            let width=ui_size::ICON_ZONE.min(bounds.size.width*ui_size::ICON_FRACTION);
            detail_bounds.origin.x+=width;
            detail_bounds.size.width-=width;
            let mut toggle=viewkit::accessibility::AccessibilityNode::new(
                viewkit::accessibility::AccessibilityRole::Button,
                Rect::new(bounds.origin.x,bounds.origin.y,width,bounds.size.height));
            toggle.label=Some(self.language().text("Toggle Wi-Fi","Wi-Fiを切り替える").into());
            toggle.focusable=true;
            toggle.focused=self.interaction.borrow().focused==Some(Hit::NetworkToggle);
            context.record_accessibility(toggle);
        }
        let mut node = viewkit::accessibility::AccessibilityNode::new(
            viewkit::accessibility::AccessibilityRole::Button,
            detail_bounds,
        );
        node.label = Some(title.into());
        node.focusable = true;
        node.focused = self.interaction.borrow().focused.as_ref() == Some(&hit);
        context.record_accessibility(node);
        let focused = matches_hit(&self.interaction.borrow().focused);
        let pressed = matches_hit(&self.interaction.borrow().pressed);
        let color = if pressed {
            context.theme.shell.control_hover
        } else if hovered || focused {
            context.theme.colors.surface
        } else {
            context.theme.slider.level_track
        };
        let active=match item.action{
            ItemAction::ShowNetwork=>Some(self.system_bar.get().network.enabled()),
            ItemAction::ToggleInput=>Some(self.system_bar.get().japanese_input),
            _=>None,
        };
        let mut tint=context.theme.colors.text_primary;
        if let Some(enabled)=active{
            let mut state=self.interaction.borrow_mut();
            let transition=state.toggles.entry(item.id.clone()).or_default();
            let (amount,next)=transition.sample(enabled,context.theme.motion.toggle,Instant::now());
            tint=viewkit::animation::interpolate(tint,context.theme.colors.accent,amount);
            if let Some(deadline)=next{context.request_redraw_in_at(bounds,deadline);}
        }
        let wide=bounds.size.width>ui_size::WIDE_WIDTH;
        let icon=if wide{Rect::new(bounds.origin.x,bounds.origin.y,ui_size::ICON_ZONE,bounds.size.height)}else{bounds};
        Rectangle::new().color(RectangleColor::Custom(color)).radius(CornerRadius::Full).paint(bounds,context);
        Icon::new(item.symbol).size(context.theme.layout.control_icon_size)
            .color(tint)
            .accessibility_label(title).paint(icon,context);
        if focused{Self::paint_focus_ring(bounds,CornerRadius::Full,context);}
        if wide{
            let x=bounds.origin.x+ui_size::ICON_ZONE;
            let y=bounds.origin.y+bounds.size.height*0.5;
            Text::caption(title).center_visible_ink(true).paint(Rect::new(x,y-if active.is_some(){ui_size::LINE_HEIGHT}else{ui_size::HALF_LINE},bounds.size.width-ui_size::LABEL_RESERVED,ui_size::LINE_HEIGHT),context);
            if let Some(enabled)=active{
                let state=if enabled{self.language().text("On","オン")}else{self.language().text("Off","オフ")};
                Text::caption(state).center_visible_ink(true).color(context.theme.shell.secondary_text).paint(Rect::new(x,y,bounds.size.width-ui_size::LABEL_RESERVED,ui_size::LINE_HEIGHT),context);
            }
        }else{
            if active==Some(true){
                Rectangle::new().color(RectangleColor::Custom(context.theme.colors.text_primary)).radius(CornerRadius::Full)
                    .paint(Rect::new(bounds.origin.x+bounds.size.width*0.5-ui_size::MARKER_HALF_WIDTH,bounds.origin.y+bounds.size.height-ui_size::ROW_GAP,ui_size::MARKER_WIDTH,ui_size::MARKER_HEIGHT),context);
            }
            if hovered||focused{
                Text::caption(title).center_visible_ink(true).color(context.theme.shell.primary_text).alignment(TextAlignment::End)
                    .paint(Rect::new(bounds.origin.x-TILE_LABEL_WIDTH-TILE_LABEL_GAP,bounds.origin.y+ui_size::TILE_TEXT_TOP,TILE_LABEL_WIDTH,UiSpacing::DEFAULT.extra_large),context);
            }
        }
    }
    fn paint_panel(
        &self,
        panel: Rect,
        visible: &[Item],
        detail: Option<ControlCenterDetail>,
        context: &mut PaintContext<'_>,
    ) {
        let theme = context.theme;
        let material = super::dock_material::DockMaterial::for_theme(theme);
        Rectangle::new()
            .color(RectangleColor::Custom(material.background.with_alpha(material.background.alpha.min(204))))
            .radius(theme.surface.floating_radius)
            .shadow(theme.surface.floating_shadow)
            .border(BorderStyle::custom(material.border, theme.surface.floating_stroke_width))
            .paint(Self::surface_rect(panel, detail.is_some()), context);
        if let Some(detail) = detail {
            match detail {
                ControlCenterDetail::Network => self.paint_network_detail(panel, context),
                ControlCenterDetail::Battery => self.paint_battery_detail(panel, context),
                ControlCenterDetail::Application {
                    bundle_id,
                    item_id,
                    fallback_title,
                } => self.paint_application_detail(
                    panel,
                    &bundle_id,
                    &item_id,
                    &fallback_title,
                    context,
                ),
            }
            return;
        }
        self.paint_layout(panel,visible,context);
        self.editor_button().paint(Self::edit_rect(panel), context);
    }
}

impl<C: View> View for ControlCenterLayer<C> {
    fn measure(&self, constraints: Constraints, context: &mut MeasureContext<'_>) -> Size {
        self.content.measure(constraints, context)
    }

    fn paint(&self, bounds: Rect, context: &mut PaintContext<'_>) {
        self.content.paint(bounds, context);
        let open = self.open.get();
        if !open && self.interaction.borrow().damage.is_none() {
            return;
        }
        let hold=self.interaction.borrow().hold;
        if let Some((_,deadline))=hold{
            if !open || self.detail.get().is_some() || !self.preferences.borrow().writable(){
                self.interaction.borrow_mut().hold=None;
            }else if Instant::now()>=deadline && self.preferences.borrow().writable(){
                let mut state=self.interaction.borrow_mut();
                state.hold=None;
                state.pressed=None;
                state.layout.editing=true;
            }else{context.request_redraw_in_at(bounds,deadline);}
        }
        self.sample_layout(bounds,context);
        let visible = self.ordered_items();
        let detail = if open {
            self.detail.get()
        } else {
            self.interaction.borrow().closing_detail.clone()
        };
        let panel = if detail.is_some(){Self::panel_for_detail(bounds,0,true)}else{self.interaction.borrow().frames.panel(self.grid_panel(bounds))};
        let margin = context.theme.surface.shadow_outset(&context.theme.shadows)
            .max(TILE_LABEL_WIDTH + TILE_LABEL_GAP) + 2.0;
        let grid_panel = self.interaction.borrow().frames.panel(self.grid_panel(bounds));
        let detail_panel = Self::panel_for_detail(bounds, visible.len(), true);
        let scope_bounds = Self::surface_rect(grid_panel, false).union(Self::surface_rect(detail_panel, true));
        let current_damage = scope_bounds.expanded(margin);
        let now = Instant::now();
        let (navigation_amount, navigation_next, outgoing_detail) = {
            let mut interaction = self.interaction.borrow_mut();
            let (amount, next) =
                interaction
                    .navigation
                    .sample(&detail, context.theme.motion.standard, now);
            interaction.navigation_presented = Some((
                detail.is_some(),
                navigation_transform(amount, detail.is_some(), context.theme.spacing.extra_large),
            ));
            (amount, next, interaction.navigation.detail.clone())
        };
        let (amount, next, transform, damage) = {
            let mut interaction = self.interaction.borrow_mut();
            if open {
                interaction.closing_detail = detail.clone();
            }
            let (amount, next) = if self.external_transition {
                (if open { 1.0 } else { 0.0 }, None)
            } else {
                interaction.transition.sample(
                    open,
                    if open { context.theme.motion.menu } else { context.theme.motion.menu_dismiss },
                    now,
                )
            };
            let transform = PaintTransform {
                anchor: Point::new(panel.origin.x + panel.size.width, panel.origin.y),
                scale: context.theme.motion.menu_closed_scale
                    + (1.0 - context.theme.motion.menu_closed_scale) * amount,
                offset: Point::new(0.0, -ui_size::SLIDE * (1.0-amount)),
                opacity: amount,
            };
            interaction.presented = Some(transform);
            let damage = interaction
                .damage
                .map_or(current_damage, |previous| previous.union(current_damage));
            interaction.damage = (amount > 0.0 || next.is_some()).then_some(current_damage);
            if !open && next.is_none() {
                interaction.frames = motion::Frames::default();
                interaction.closing_detail = None;
                interaction.navigation = DetailNavigation::default();
                interaction.navigation_presented = None;
            }
            (amount, next, transform, damage)
        };
        if let Some(deadline) = next {
            context.request_redraw_in_at(damage, deadline);
        }
        if amount <= 0.0 {
            return;
        }
        if let Some(deadline) = navigation_next {
            context.request_redraw_in_at(damage, deadline);
        }
        context.with_presentation(transform, open, |context| {
            let mut scope = viewkit::accessibility::AccessibilityNode::new(
                viewkit::accessibility::AccessibilityRole::Group,
                scope_bounds,
            );
            scope.label = Some(self.language().text("Control Center", "コントロールセンター").into());
            scope.focus_scope = true;
            context.record_accessibility(scope);
            let page = |is_detail: bool, context: &mut PaintContext<'_>| {
                let page_transform = navigation_transform(
                    navigation_amount,
                    is_detail,
                    context.theme.spacing.extra_large,
                );
                if page_transform.opacity <= 0.0 {
                    return;
                }
                context.with_presentation(
                    page_transform,
                    open && is_detail == detail.is_some(),
                    |context| {
                        if is_detail {
                            if let Some(detail) = outgoing_detail.clone() {
                                self.paint_panel(detail_panel, &visible, Some(detail), context);
                            }
                        } else {
                            self.paint_panel(grid_panel, &visible, None, context);
                        }
                    },
                );
            };
            // Paint the incoming page last; the outgoing page never participates in focus or input.
            page(detail.is_none(), context);
            page(detail.is_some(), context);
        });
    }

    fn handle_event(
        &self,
        bounds: Rect,
        event: &ViewEvent,
        context: &mut EventContext<'_>,
    ) -> EventResult {
        let was_open = self.open.get();
        let result = if let ViewEvent::Touch{id,phase,position}=*event
            && was_open && (position.y>=bounds.origin.y+PANEL_TOP || self.interaction.borrow().touch.is_some()){
            self.touch_input(bounds,id,phase,position,context)
        }else{self.handle_input(bounds,event,context)};
        let is_open = self.open.get();
        if was_open && !is_open{
            let mut state=self.interaction.borrow_mut();
            state.touch=None;
            state.hold=None;
            state.pressed=None;
            state.layout=LayoutState::default();
        }
        if !self.external_transition && was_open != is_open {
            context.set_keyboard_capture(is_open);
        }
        result
    }
}

impl<C: View> ControlCenterLayer<C> {
    fn touch_input(&self,bounds:Rect,id:u64,phase:viewkit::platform::TouchPhase,position:Point,c:&mut EventContext<'_>)->EventResult{
        use viewkit::platform::TouchPhase;
        let current=self.interaction.borrow().touch;
        let pointer=match (phase,current){
            (TouchPhase::Started,None)=>{
                self.interaction.borrow_mut().touch=Some((id,position,false));
                ViewEvent::PointerPressed{position,button:PointerButton::Primary}
            }
            (TouchPhase::Moved,Some((active,previous,scrolling))) if active==id=>{
                let dy=position.y-previous.y;
                if (scrolling||dy.abs()>ui_size::SCROLL_THRESHOLD)&&!self.interaction.borrow().layout.editing&&!self.volume_interaction.is_dragging()&&self.detail.get().is_none(){
                    let mut state=self.interaction.borrow_mut();
                    state.hold=None;
                    state.pressed=None;
                    state.touch=Some((id,position,true));
                    ViewEvent::Scroll{position,delta_x:0.,delta_y:dy}
                }else{ViewEvent::PointerMoved{position}}
            }
            (TouchPhase::Ended,Some((active,_,scrolling))) if active==id=>{
                self.interaction.borrow_mut().touch=None;
                if scrolling{return EventResult::Consumed;}
                ViewEvent::PointerReleased{position,button:PointerButton::Primary}
            }
            (TouchPhase::Cancelled,Some((active,_,_))) if active==id=>{
                let mut state=self.interaction.borrow_mut();
                state.touch=None;
                state.hold=None;
                state.pressed=None;
                state.layout.drag=None;
                self.volume_interaction.reset();
                ViewEvent::PointerLeft
            }
            _=>return EventResult::Consumed,
        };
        self.handle_input(bounds,&pointer,c);
        EventResult::Consumed
    }

    fn handle_input(
        &self,
        bounds: Rect,
        event: &ViewEvent,
        context: &mut EventContext<'_>,
    ) -> EventResult {
        if !self.open.get() {
            self.interaction.borrow_mut().layout=LayoutState::default();
            self.volume_interaction.reset();
            self.detail.set_if_changed(None);
            let result = self.content.handle_event(bounds, event, context);
            self.dispatch_status_request(context);
            return result;
        }
        if event
            .position()
            .is_some_and(|p| p.y < bounds.origin.y + metrics::SYSTEM_HEIGHT)
        {
            let result = self.content.handle_event(bounds, event, context);
            self.dispatch_status_request(context);
            return result;
        }
        if matches!(
            event,
            ViewEvent::FocusChanged { focused: false } | ViewEvent::KeyboardCaptureDenied
        ) {
            self.open.set(false);
            self.volume_interaction.reset();
            self.detail.set(None);
            context.request_redraw();
            return EventResult::Consumed;
        }
        let presented = self.interaction.borrow().presented;
        let logical_event =
            presented.map(|transform| super::popup_menu::logical_event(event, transform));
        let event = logical_event.as_ref().unwrap_or(event);
        let navigation_presented = self.interaction.borrow().navigation_presented;
        let page_event = navigation_presented
            .filter(|(detail, _)| *detail == self.detail.get().is_some())
            .map(|(_, transform)| super::popup_menu::logical_event(event, transform));
        let event = page_event.as_ref().unwrap_or(event);
        let visible = self.ordered_items();
        let panel = self.panel(bounds, visible.len());
        if let Some(detail) = self.detail.get() {
            if detail == ControlCenterDetail::Network {
                let before = self.network_enabled.get();
                let measurement = context.measure_context();
                let title_height = Self::network_title_height(
                    measurement.typography,
                    measurement.text_measurer.font_scale(),
                );
                let switch_result = self.network_switch().handle_event(
                    Self::network_switch_rect(panel, title_height),
                    event,
                    context,
                );
                let after = self.network_enabled.get();
                if before != after {
                    self.set_network_enabled(after);
                }
                if switch_result == EventResult::Consumed {
                    return EventResult::Consumed;
                }
            }
            match event {
                ViewEvent::KeyboardFocusRequested { bounds: target } => {
                    self.interaction.borrow_mut().focused =
                        (*target == Some(Self::back_rect(panel))).then_some(Hit::Back);
                }
                ViewEvent::KeyPressed {
                    key: Key::Enter | Key::Space,
                    ..
                } if self.interaction.borrow().focused == Some(Hit::Back) => {
                    self.detail.set(None);
                    context.request_redraw();
                }
                ViewEvent::KeyPressed {
                    key: Key::Escape, ..
                } => {
                    self.open.set(false);
                    self.detail.set(None);
                    self.interaction.borrow_mut().hovered = None;
                    context.request_redraw();
                }
                ViewEvent::PointerMoved { position } => {
                    let hit = self.hit(bounds, *position);
                    if self.interaction.borrow().hovered != hit {
                        self.interaction.borrow_mut().hovered = hit;
                        context.request_redraw_in(panel);
                    }
                }
                ViewEvent::PointerPressed {
                    position,
                    button: PointerButton::Primary,
                } => {
                    let hit = self.hit(bounds, *position);
                    if !self.contains_panel(panel, *position) {
                        self.detail.set(None);
                        self.open.set(false);
                    }
                    self.interaction.borrow_mut().pressed = hit;
                    context.request_redraw();
                }
                ViewEvent::PointerReleased {
                    position,
                    button: PointerButton::Primary,
                } => {
                    let released = self.hit(bounds, *position);
                    let pressed = self.interaction.borrow_mut().pressed.take();
                    if pressed == Some(Hit::Back) && released == Some(Hit::Back) {
                        self.detail.set(None);
                    }
                    context.request_redraw_in(panel);
                }
                _ => {}
            }
            return EventResult::Consumed;
        }
        if matches!(event, ViewEvent::PointerPressed { position, button: PointerButton::Secondary } if self.contains_panel(panel,*position))
        {
            self.open_customizer();
            context.request_redraw();
            return EventResult::Consumed;
        }
        let edit_result = self
            .editor_button()
            .handle_event(Self::edit_rect(panel), event, context);
        if edit_result.is_consumed() {
            return edit_result;
        }
        match event{
            ViewEvent::PointerPressed{position,button:PointerButton::Primary}
                if body(panel).contains(*position) && !self.interaction.borrow().layout.editing &&
                !self.volume_rect(panel).is_some_and(|r|r.contains(*position))=>{
                    self.interaction.borrow_mut().hold=Some((*position,Instant::now()+Duration::from_millis(500)));
                    context.request_redraw();
                }
            ViewEvent::PointerMoved{position}=>{
                let mut state=self.interaction.borrow_mut();
                if state.hold.is_some_and(|(p,_)|(p.x-position.x).abs()+(p.y-position.y).abs()>UiSpacing::DEFAULT.small){state.hold=None;}
            }
            ViewEvent::PointerReleased{..}|ViewEvent::PointerLeft|ViewEvent::Scroll{..}=>self.interaction.borrow_mut().hold=None,
            _=>{}
        }
        if self.layout_event(panel,event,context){return EventResult::Consumed;}
        let before_volume = self.volume_level.get();
        let slider_result = if let Some(frame)=self.volume_rect(panel){
            self.volume_slider(frame)
                .handle_event(frame,event,context)}else{EventResult::Ignored};
        let after_volume = self.volume_level.get();
        if (before_volume - after_volume).abs() >= 0.5 {
            self.set_volume(after_volume);
        }
        if slider_result == EventResult::Consumed {
            return EventResult::Consumed;
        }
        match event {
            ViewEvent::KeyboardFocusRequested { bounds: target } => {
                let focused = target.and_then(|rect| {
                    self.hit(
                        bounds,
                        Point::new(
                            rect.origin.x + rect.size.width * 0.5,
                            rect.origin.y + rect.size.height * 0.5,
                        ),
                    )
                });
                self.interaction.borrow_mut().focused = focused;
            }
            ViewEvent::KeyPressed {
                key: Key::Enter | Key::Space,
                ..
            } => {
                let focused = self.interaction.borrow().focused.clone();
                if focused==Some(Hit::NetworkToggle) {
                    let net=self.system_bar.get().network;
                    if net.available(){self.set_network_enabled(!net.enabled());}
                } else if let Some(Hit::Item { id }) = focused {
                    if let Some(item) = visible.iter().find(|item| item.id == id) {
                        self.activate_grid_item(item);
                    }
                }
                context.request_redraw();
            }
            ViewEvent::KeyPressed {
                key: Key::Escape, ..
            } => {
                self.open.set(false);
                self.detail.set(None);
                self.interaction.borrow_mut().hovered = None;
                context.request_redraw();
            }
            ViewEvent::PointerMoved { position } => {
                let hit = self.hit(bounds, *position);
                if self.interaction.borrow().hovered != hit {
                    self.interaction.borrow_mut().hovered = hit;
                    context.request_redraw();
                }
            }
            ViewEvent::PointerPressed {
                position,
                button: PointerButton::Primary,
            } => {
                let hit = self.hit(bounds, *position);
                if !self.contains_panel(panel, *position) {
                    self.open.set(false);
                    self.detail.set(None);
                }
                self.interaction.borrow_mut().pressed = hit;
                context.request_redraw();
            }
            ViewEvent::PointerReleased {
                position,
                button: PointerButton::Primary,
            } => {
                let released = self.hit(bounds, *position);
                let pressed = self.interaction.borrow_mut().pressed.take();
                match (pressed, released) {
                    (Some(Hit::Edit), Some(Hit::Edit)) => self.open_customizer(),
                    (Some(Hit::NetworkToggle),Some(Hit::NetworkToggle))=>{
                        let net=self.system_bar.get().network;
                        if net.available(){self.set_network_enabled(!net.enabled());}
                    }
                    (Some(Hit::Mute), Some(Hit::Mute)) => self.toggle_mute(),
                    (Some(Hit::Item { id }), Some(Hit::Item { id: released }))
                        if id == released =>
                    {
                        if let Some(item) = self.items().into_iter().find(|item| item.id == id) {
                            self.activate_grid_item(&item);
                        }
                    }
                    _ => {}
                }
                context.request_redraw();
            }
            _ => {}
        }
        EventResult::Consumed
    }
}

pub(crate) fn declares_item(app: &AppInfo, item_id: &str) -> bool {
    read_app_items(app)
        .iter()
        .any(|item| item.id == format!("app.{}:{item_id}", app.bundle_id))
}

pub(crate) fn customization_items(apps: &[AppInfo]) -> Vec<CustomizationItem> {
    status_items::catalog(apps)
        .into_iter()
        .map(|item| CustomizationItem {
            id: item.id,
            title: item.title,
            source: item.source,
            symbol: item.symbol,
            default_placement: item.default_placement,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn app() -> AppInfo {
        AppInfo {
            root: PathBuf::from("/test/Edit.app"),
            name: String::from("Edit"),
            bundle_id: String::from("org.mochios.edit"),
            version: String::from("1"),
            developer: String::from("mochiOS"),
            entry: String::from("entry.elf"),
            description: String::new(),
            icon: None,
            resources: Vec::new(),
        }
    }


    #[test]
    fn grid_and_detail_use_one_floating_material_and_shared_visible_hit_shape() {
        use viewkit::{draw_command::{DisplayList,DrawCommand},typography::TextMeasurer};
        let layer=layer(); let bounds=Rect::new(0.,0.,1280.,800.);
        for theme in [Theme::LIGHT,Theme::DARK] {
            for detail in [None, Some(ControlCenterDetail::Battery)] {
                layer.detail.set(detail.clone());
                let panel=ControlCenterLayer::<Rectangle>::panel_for_detail(bounds,0,detail.is_some());
                let surface=ControlCenterLayer::<Rectangle>::surface_rect(panel,detail.is_some());
                assert!(!layer.contains_panel(panel,surface.origin));
                assert!(layer.contains_panel(panel,Point::new(surface.origin.x+surface.size.width*0.5,surface.origin.y+surface.size.height*0.5)));
                assert!(surface.origin.x + surface.size.width <= bounds.size.width - metrics::CHROME_RIGHT);
                let mut list=DisplayList::new();let mut text=TextMeasurer::new();
                layer.paint_panel(panel,&[],detail,&mut PaintContext::new(&mut list,&theme,&theme.typography,&mut text));
                assert!(list.commands().iter().any(|cmd| matches!(cmd,DrawCommand::FillRoundedRect {rect,color,radius} if *rect==surface && *color==theme.shell.bar_background.with_alpha(theme.shell.bar_background.alpha.min(204)) && *radius==theme.radius.card)));
            }
        }
    }
    #[test]
    fn parses_safe_application_registration() {
        let items = parse_app_items(
            "format = 1\n[[application.control_center_items]]\nid = \"new-document\"\ntitle = \"New document\"\nsymbol = \"pencil\"\naction = \"open-application\"\n",
            &app(),
        ).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].id, "app.org.mochios.edit:new-document");
        assert_eq!(
            items[0].action,
            ItemAction::OpenApplication(String::from("org.mochios.edit"))
        );
    }

    #[test]
    fn rejects_arbitrary_actions_and_symbols() {
        assert!(
            parse_app_items(
                "format=1\n[[application.control_center_items]]\nid=\"x\"\ntitle=\"X\"\nsymbol=\"missing\"\naction=\"shell\"",
                &app()
            )
            .is_err()
        );
        assert!(
            parse_app_items(
                "format=2\n[[application.control_center_items]]\nid=\"x\"\ntitle=\"X\"\nsymbol=\"pencil\"\naction=\"open-application\"",
                &app()
            )
            .is_err()
        );
    }

    #[test]
    fn parses_application_card_registration() {
        let items = parse_app_items(
            "format=1\n[[application.control_center_items]]\nid=\"status\"\ntitle=\"Status\"\nsymbol=\"info\"\naction=\"show-card\"",
            &app(),
        )
        .unwrap();
        assert_eq!(
            items[0].action,
            ItemAction::ShowApplicationCard {
                bundle_id: String::from("org.mochios.edit"),
                item_id: String::from("status"),
            }
        );
    }
    struct TestPlatform;
    impl DesktopPlatform for TestPlatform {
        fn system_bar_state(&self) -> Result<SystemBarState, crate::platform::PlatformError> {
            Ok(SystemBarState::default())
        }
        fn open_system_settings(&self) -> Result<(), crate::platform::PlatformError> {
            Ok(())
        }
        fn perform_system_action(
            &self,
            _: SystemAction,
        ) -> Result<(), crate::platform::PlatformError> {
            Ok(())
        }
        fn refresh(&mut self) -> Result<bool, crate::platform::PlatformError> {
            Ok(false)
        }
        fn set_output_volume(
            &mut self,
            level: u8,
        ) -> Result<crate::platform::VolumeState, crate::platform::PlatformError> {
            Ok(crate::platform::VolumeState {
                level,
                ..Default::default()
            })
        }
    }

    fn layer() -> ControlCenterLayer<Rectangle> {
        ControlCenterLayer::new(
            Rectangle::new(),
            State::new(true),
            State::new(false),
            State::new(SystemBarState::default()),
            Rc::new(RefCell::new(ControlCenterPreferences::default())),
            Rc::new(RefCell::new(ControlCenterInteraction::default())),
            Rc::new(RefCell::new(TestPlatform)),
            State::new(DesktopWindows::default()),
            State::new(Vec::new()),
            Rc::new(Cell::new(None)),
        )
    }

    #[test]
    fn keyboard_focus_outline_and_name_do_not_require_pointer_hover() {
        use viewkit::{draw_command::{DisplayList, DrawCommand}, typography::TextMeasurer};

        let layer = layer();
        let item = layer.items().into_iter().find(|item| item.id == "builtin.input").unwrap();
        let bounds = Rect::new(560., 104., 60., 60.);
        for theme in [Theme::LIGHT, Theme::DARK] {
            for (language, label) in [(Language::English, "Input Method"), (Language::Japanese, "入力方式")] {
                layer.system_bar.update(|state| state.interface_language = Some(language));
                let mut list = DisplayList::new();
                let mut nodes = Vec::new();
                let mut measurer = TextMeasurer::new();
                let width = theme.button.focus_ring_width;
                let color = theme.button.focus_ring.contrasting_outline_on(theme.surface.floating_background);
                for focused in [false, true] {
                    layer.interaction.borrow_mut().focused = focused.then(|| Hit::Item { id: item.id.clone() });
                    assert!(layer.interaction.borrow().hovered.is_none());
                    list.clear();
                    nodes.clear();
                    layer.paint_tile(
                        &item,
                        bounds,
                        &mut PaintContext::new(&mut list, &theme, &theme.typography, &mut measurer)
                            .with_accessibility_nodes(&mut nodes),
                    );
                    let outline = list.commands().iter().any(|draw|
                        matches!(draw, DrawCommand::StrokeInsideRoundedRect { rect, color: stroke, width: stroke_width, .. }
                                 if *rect == bounds.expanded(width) && *stroke == color && *stroke_width == width));
                    let title = list.commands().iter().any(|draw|
                        matches!(draw, DrawCommand::DrawText { command } if command.text == label));
                    assert_eq!((outline, title), (focused, focused));
                    assert!(nodes.iter().any(|node| node.focusable && node.focused == focused
                        && node.label.as_deref() == Some(label)));
                }
            }
        }
    }

    #[test]
    fn an_unavailable_network_has_a_named_disabled_switch() {
        use viewkit::{accessibility::AccessibilityRole, draw_command::DisplayList, typography::TextMeasurer};

        let layer = layer();
        let theme = Theme::current();
        let panel = Rect::new(500., 62., 300., 330.);
        let title_height = ControlCenterLayer::<Rectangle>::network_title_height(&theme.typography, 1.0);
        let bounds = ControlCenterLayer::<Rectangle>::network_switch_rect(panel, title_height);
        let mut list = DisplayList::new();
        let mut nodes = Vec::new();
        let mut measurer = TextMeasurer::new();
        layer.paint_network_detail(
            panel,
            &mut PaintContext::new(&mut list, &theme, &theme.typography, &mut measurer)
                .with_accessibility_nodes(&mut nodes),
        );
        assert!(nodes.iter().any(|node| node.role == AccessibilityRole::Switch && !node.enabled
            && node.label.as_deref() == Some("Wi-Fi")));
        let mut context = EventContext::new(&theme, &theme.typography, &mut measurer);
        let position = Point::new(bounds.origin.x + 24., bounds.origin.y + 18.);
        layer.network_switch().handle_event(bounds, &ViewEvent::PointerPressed {
            position, button: PointerButton::Primary,
        }, &mut context);
        layer.network_switch().handle_event(bounds, &ViewEvent::PointerReleased {
            position, button: PointerButton::Primary,
        }, &mut context);
        assert!(!layer.network_enabled.get());
    }

    #[test]
    fn network_detail_localizes_text_and_control_names() {
        use viewkit::{draw_command::{DisplayList, DrawCommand}, typography::TextMeasurer};

        let layer = layer();
        let panel = Rect::new(500., 62., 300., 330.);
        for (language, labels) in [
            (Language::English, ["Network", "Unavailable", "IP address", "Back"]),
            (Language::Japanese, ["ネットワーク", "利用できません", "IP アドレス", "戻る"]),
        ] {
            layer.system_bar.update(|state| state.interface_language = Some(language));
            for theme in [Theme::LIGHT, Theme::DARK] {
                let mut list = DisplayList::new();
                let mut nodes = Vec::new();
                let mut measurer = TextMeasurer::new();
                layer.paint_network_detail(
                    panel,
                    &mut PaintContext::new(&mut list, &theme, &theme.typography, &mut measurer)
                        .with_accessibility_nodes(&mut nodes),
                );
                for text in &labels[..3] {
                    assert!(list.commands().iter().any(|command| {
                        matches!(command, DrawCommand::DrawText { command } if command.text == *text
                            && command.bounds.origin.x >= panel.origin.x
                            && command.bounds.origin.x + command.bounds.size.width <= panel.origin.x + panel.size.width)
                    }), "missing or clipped {text}");
                }
                assert!(nodes.iter().any(|node| node.label.as_deref() == Some(labels[3])));
            }
        }
    }

    #[test]
    fn network_status_and_title_fit_enlarged_text_in_both_languages() {
        use viewkit::{
            accessibility::AccessibilityRole,
            draw_command::{DisplayList, DrawCommand},
            typography::TextMeasurer,
        };

        let layer = layer();
        let panel = Rect::new(965.0, 62.0, 300.0, 330.0);
        for (language, title, unavailable, ip) in [
            (Language::English, "Network", "Unavailable", "IP address"),
            (Language::Japanese, "ネットワーク", "利用できません", "IP アドレス"),
        ] {
            layer.system_bar.update(|state| state.interface_language = Some(language));
            for mut theme in [Theme::MATERIAL_LIGHT, Theme::MATERIAL_DARK] {
                // Match the maximum system font setting using its effect on
                // font metrics, without modifying process-global preferences.
                let scale = 24.0 / 13.0;
                for style in [
                    &mut theme.typography.title_small,
                    &mut theme.typography.label,
                    &mut theme.typography.caption,
                ] {
                    style.size *= scale;
                    style.line_height *= scale;
                }

                let mut display = DisplayList::new();
                let mut nodes = Vec::new();
                let mut measurer = TextMeasurer::new();
                layer.paint_network_detail(
                    panel,
                    &mut PaintContext::new(&mut display, &theme, &theme.typography, &mut measurer)
                        .with_accessibility_nodes(&mut nodes),
                );
                let find = |value| {
                    display.commands().iter().find_map(|op| match op {
                        DrawCommand::DrawText { command } if command.text == value => Some(command),
                        _ => None,
                    }).expect("expected network detail text")
                };
                let heading = find(title);
                let status = find(unavailable);
                let label = find(ip);
                let bottom = |rect: Rect| rect.origin.y + rect.size.height;
                assert!(heading.bounds.size.height >= heading.line_height, "{title} clipped");
                assert!(status.bounds.size.height >= status.line_height, "{unavailable} clipped");
                assert!(bottom(heading.bounds) <= status.bounds.origin.y);
                assert!(bottom(status.bounds) < label.bounds.origin.y);
                assert!(bottom(label.bounds) <= bottom(panel));
                let toggle = nodes.iter().find(|node| node.role == AccessibilityRole::Switch)
                    .expect("network switch");
                assert!(status.bounds.origin.x + status.bounds.size.width <= toggle.bounds.origin.x);
                assert!(!toggle.enabled);
            }
        }
    }

    #[test]
    fn denied_keyboard_capture_dismisses_control_center() {
        use viewkit::typography::TextMeasurer;

        let layer = layer();
        layer.detail.set(Some(ControlCenterDetail::Network));
        let theme = Theme::MATERIAL_LIGHT;
        let mut text = TextMeasurer::new();
        let mut events = EventContext::new(&theme, &theme.typography, &mut text);
        assert!(layer.handle_event(
            Rect::new(0.0, 0.0, 1280.0, 800.0),
            &ViewEvent::KeyboardCaptureDenied,
            &mut events,
        ).is_consumed());
        assert!(!layer.open.get());
        assert!(layer.detail.get().is_none());
    }

    #[test]
    fn detail_remains_visible_during_close_without_retaining_focus() {
        use viewkit::{draw_command::DisplayList, typography::TextMeasurer, view::RedrawSchedule};
        let layer = layer();
        let mut theme = Theme::current();
        layer.detail.set(Some(ControlCenterDetail::Network));
        let now = Instant::now();
        layer.interaction.borrow_mut().navigation.sample(
            &Some(ControlCenterDetail::Network),
            theme.motion.standard,
            now - theme.motion.standard.duration * 2,
        );
        layer.interaction.borrow_mut().transition.sample(
            true,
            theme.motion.menu,
            now - theme.motion.menu.duration * 2,
        );
        let bounds = Rect::new(0.0, 0.0, 800.0, 600.0);
        let mut list = DisplayList::new();
        let mut nodes = Vec::new();
        let mut schedule = RedrawSchedule::new();
        let mut measurer = TextMeasurer::new();
        layer.paint(
            bounds,
            &mut PaintContext::new(&mut list, &theme, &theme.typography, &mut measurer)
                .with_accessibility_nodes(&mut nodes)
                .with_redraw_schedule(&mut schedule),
        );
        let before = list.commands().to_vec();
        assert!(nodes.iter().any(|node| node.focus_scope));
        layer.open.set(false);
        layer.detail.set(None); // Outside-click/Escape paths clear the live detail state immediately.
        list.clear();
        nodes.clear();
        layer.paint(
            bounds,
            &mut PaintContext::new(&mut list, &theme, &theme.typography, &mut measurer)
                .with_accessibility_nodes(&mut nodes)
                .with_redraw_schedule(&mut schedule),
        );
        assert_eq!(list.commands(), before);
        assert!(nodes.is_empty());
        assert!(schedule.deadline().is_some());
        // Reduced motion must finish even when a close is already in progress.
        theme.motion = theme.motion.reduced();
        list.clear();
        nodes.clear();
        schedule = RedrawSchedule::new();
        layer.paint(
            bounds,
            &mut PaintContext::new(&mut list, &theme, &theme.typography, &mut measurer)
                .with_accessibility_nodes(&mut nodes)
                .with_redraw_schedule(&mut schedule),
        );
        assert_eq!(list.commands().len(), 1);
        assert!(schedule.deadline().is_none());
        assert!(layer.interaction.borrow().closing_detail.is_none());
        assert!(layer.interaction.borrow().damage.is_none());
    }

    #[test]
    fn touch_detail_and_cancel_leave_grid_open() {
        use viewkit::{platform::TouchPhase, typography::TextMeasurer};
        let layer = layer();
        let bounds = Rect::new(0.,0.,800.,600.);
        let panel = layer.grid_panel(bounds);
        let frame = layer.slot_rect(panel,layer.grid().0["builtin.network"]);
        let position = Point::new(frame.origin.x+65.,frame.origin.y+30.);
        let theme = Theme::current();
        let mut measurer = TextMeasurer::new();
        let mut context = EventContext::new(&theme,&theme.typography,&mut measurer);
        for phase in [TouchPhase::Started,TouchPhase::Cancelled,TouchPhase::Ended] {
            layer.handle_event(bounds,&ViewEvent::Touch{id:1,phase,position},&mut context);
        }
        assert!(layer.detail.get().is_none());
        for phase in [TouchPhase::Started,TouchPhase::Ended] {
            layer.handle_event(bounds,&ViewEvent::Touch{id:2,phase,position},&mut context);
        }
        assert_eq!(layer.detail.get(),Some(ControlCenterDetail::Network));
        assert!(layer.open.get());
    }

    #[test]
    fn editor_moves_and_restores_without_creating_a_window(){
        use viewkit::typography::TextMeasurer;
        let layer=layer();
        let dir=std::env::temp_dir().join(format!("binder-grid-{}",std::process::id()));
        let file=dir.join("preferences");
        *layer.preferences.borrow_mut()=ControlCenterPreferences::with_test_storage(file.clone());
        let bounds=Rect::new(0.,0.,800.,600.);
        let theme=Theme::current();
        let mut measurer=TextMeasurer::new();
        let mut context=EventContext::new(&theme,&theme.typography,&mut measurer);
        let initial=layer.grid_panel(bounds);
        layer.handle_event(bounds,&ViewEvent::PointerPressed{button:PointerButton::Secondary,position:Point::new(initial.origin.x+20.,initial.origin.y+50.)},&mut context);
        let p=layer.grid_panel(bounds);
        assert!(p.size.width>initial.size.width && layer.open.get());
        let start=layer.slot_rect(p,layer.grid().0["builtin.input"]);
        let point=Point::new(start.origin.x+30.,start.origin.y+30.);
        let mut drag=|position,end|{
            layer.handle_event(bounds,&ViewEvent::PointerPressed{button:PointerButton::Primary,position},&mut context);
            layer.handle_event(bounds,&ViewEvent::PointerReleased{button:PointerButton::Primary,position:end},&mut context);
        };
        drag(point,Point::new(point.x,point.y+140.));
        assert_eq!(layer.grid().0["builtin.input"].y,2);
        assert_eq!(Grid::parse(&std::fs::read_to_string(&file).unwrap()),Some(layer.grid()));
        let reset=Point::new(p.origin.x+30.,p.origin.y+15.);
        drag(reset,reset);
        assert_eq!(layer.grid().0["builtin.input"].y,0);
        assert!(layer.preferences.borrow().grid.is_none());
        std::fs::remove_file(file).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn keyboard_editor_crosses_missing_spans_and_adds_removed_item() {
        use viewkit::{platform::KeyModifiers,typography::TextMeasurer};
        let layer=layer();
        let file=std::env::temp_dir().join(format!("binder-keyboard-{}.conf",std::process::id()));
        let mut prefs=ControlCenterPreferences::with_test_storage(file.clone());
        prefs.grid=Grid::parse("grid=1\ncell=builtin.input 0 0 1 1");
        *layer.preferences.borrow_mut()=prefs;
        layer.open_customizer();
        let theme=Theme::current();
        let mut measurer=TextMeasurer::new();
        let mut context=EventContext::new(&theme,&theme.typography,&mut measurer);
        let mut press=|key,shift|{
            layer.handle_event(Rect::new(0.,0.,800.,600.),&ViewEvent::KeyPressed{
                key,modifiers:KeyModifiers::from_bits(if shift{KeyModifiers::SHIFT}else{0})
            },&mut context);
        };
        press(Key::Tab,false);
        press(Key::ArrowRight,true);
        press(Key::ArrowRight,true);
        assert_eq!(layer.grid().0["builtin.input"].w,4);
        press(Key::ArrowDown,false);
        assert_eq!(layer.grid().0["builtin.input"].y,1);
        press(Key::Delete,false);
        assert!(layer.grid().0.is_empty());
        press(Key::Enter,false);
        assert!(layer.grid().0.contains_key("builtin.input"));
        std::fs::remove_file(file).unwrap();
    }

    #[test]
    fn full_grid_frame_and_pointer_cost(){
        use viewkit::{draw_command::DisplayList,typography::TextMeasurer};
        let layer=layer();
        let mut grid=Grid::default();
        for i in 0..256u16 {
            let id=if i==0{"builtin.input".to_owned()}else{format!("app.org.example:slot-{i}")};
            assert!(grid.place(&id,Slot{x:(i%4) as u8,y:(i/4) as u8,w:1,h:1}));
        }
        layer.preferences.borrow_mut().grid=Some(grid);
        layer.open_customizer();
        let bounds=Rect::new(0.,0.,1366.,768.);
        let theme=Theme::LIGHT;
        let mut list=DisplayList::new();
        let mut text=TextMeasurer::new();
        let mut frames=Vec::new();
        let mut hits=Vec::new();
        let origin=body(layer.grid_panel(bounds)).origin;
        for _ in 0..64 {
            list.clear();
            let start=Instant::now();
            layer.paint(bounds,&mut PaintContext::new(&mut list,&theme,&theme.typography,&mut text));
            frames.push(start.elapsed());
            let start=Instant::now();
            assert!(matches!(layer.hit(bounds,Point::new(origin.x+25.,origin.y+25.)),Some(Hit::Item{..})));
            hits.push(start.elapsed());
        }
        frames.sort();hits.sort();
        binder_error!("256 saved positions, debug p95: display list {:?}, hit test {:?}",frames[60],hits[60]);
    }

    #[test]
    fn grid_keeps_holes_and_matches_hit_testing_after_scroll(){
        let layer=layer();
        let bounds=Rect::new(0.,0.,800.,340.);
        let mut grid=Grid::default();
        assert!(grid.place("builtin.network",Slot{x:2,y:8,w:2,h:1}));
        layer.preferences.borrow_mut().grid=Some(grid);
        let panel=layer.grid_panel(bounds);
        assert!(panel.origin.y+panel.size.height<bounds.size.height);
        assert_eq!(layer.ordered_items().len(),1);
        layer.interaction.borrow_mut().layout.scroll=8.*metrics::CONTROL_PITCH;
        let origin=body(panel).origin;
        assert_eq!(layer.hit(bounds,Point::new(origin.x+20.,origin.y+20.)),None);
        assert_eq!(layer.hit(bounds,Point::new(origin.x+160.,origin.y+20.)),Some(Hit::NetworkToggle));
        assert_eq!(layer.hit(bounds,Point::new(origin.x+210.,origin.y+20.)),Some(Hit::Item{id:"builtin.network".into()}));
        layer.preferences.borrow_mut().grid=Some(Grid::default());
        assert!(layer.ordered_items().is_empty());
        assert!(layer.volume_rect(panel).is_none());
    }

    #[test]
    fn scaled_volume_slider_accepts_pointer_at_its_visible_edge() {
        use viewkit::typography::TextMeasurer;
        let layer = layer();
        let bounds = Rect::new(0.0, 0.0, 800.0, 600.0);
        let panel = layer.panel(bounds, 0);
        let slider = ControlCenterLayer::<Rectangle>::volume_slider_rect(panel);
        let transform = PaintTransform {
            anchor: Point::new(panel.origin.x + panel.size.width, panel.origin.y),
            scale: 0.96,
            offset: Point::new(0.0, 0.0),
            opacity: 0.5,
        };
        layer.interaction.borrow_mut().presented = Some(transform);
        let position = transform.point(Point::new(
            slider.origin.x + slider.size.width - 0.1,
            slider.origin.y + 30.0,
        ));
        assert!(!slider.contains(position));
        let theme = Theme::current();
        let mut measurer = TextMeasurer::new();
        let mut context = EventContext::new(&theme, &theme.typography, &mut measurer);
        layer.handle_event(
            bounds,
            &ViewEvent::PointerPressed {
                position,
                button: PointerButton::Primary,
            },
            &mut context,
        );
        assert!(layer.volume_interaction.is_dragging());
        layer.handle_event(
            bounds,
            &ViewEvent::PointerReleased {
                position,
                button: PointerButton::Primary,
            },
            &mut context,
        );
        assert!(!layer.volume_interaction.is_dragging());
    }
    #[test]
    fn back_transition_paints_old_detail_but_only_grid_remains_interactive() {
        use viewkit::{
            draw_command::{DisplayList, DrawCommand},
            typography::TextMeasurer,
            view::RedrawSchedule,
        };
        let layer = layer();
        let mut theme = Theme::current();
        // Keep both pages visible independent of font-layout speed on the test host.
        theme.motion.standard.duration = Duration::from_secs(60);
        let mut measurer = TextMeasurer::new();
        let now = Instant::now();
        {
            let mut interaction = layer.interaction.borrow_mut();
            interaction
                .transition
                .sample(true, theme.motion.menu, now - Duration::from_secs(2));
            interaction.navigation.sample(
                &Some(ControlCenterDetail::Network),
                theme.motion.standard,
                now - Duration::from_secs(120),
            );
            interaction.navigation.sample(
                &None,
                theme.motion.standard,
                now - Duration::from_secs(30),
            );
        }
        let bounds = Rect::new(0.0, 0.0, 800.0, 600.0);
        let mut list = DisplayList::new();
        let mut nodes = Vec::new();
        let mut schedule = RedrawSchedule::new();
        layer.paint(
            bounds,
            &mut PaintContext::new(&mut list, &theme, &theme.typography, &mut measurer)
                .with_accessibility_nodes(&mut nodes)
                .with_redraw_schedule(&mut schedule),
        );
        assert!(list.commands().iter().any(|command| matches!(command, DrawCommand::DrawText { command } if command.text == "Network")));
        assert!(
            !nodes
                .iter()
                .any(|node| node.focusable && node.label.as_deref() == Some("Back"))
        );
        assert!(
            nodes
                .iter()
                .any(|node| node.focusable && node.label.as_deref() == Some("Volume"))
        );
        let scope = nodes.iter().find(|node| node.focus_scope).unwrap().bounds;
        assert!(schedule.deadline().is_some());
        theme.motion = theme.motion.reduced();
        list.clear();
        nodes.clear();
        schedule = RedrawSchedule::new();
        layer.paint(
            bounds,
            &mut PaintContext::new(&mut list, &theme, &theme.typography, &mut measurer)
                .with_accessibility_nodes(&mut nodes)
                .with_redraw_schedule(&mut schedule),
        );
        assert!(!list.commands().iter().any(|command| matches!(command, DrawCommand::DrawText { command } if command.text == "Network")));
        assert_eq!(
            nodes.iter().find(|node| node.focus_scope).unwrap().bounds,
            scope
        );
        assert!(layer.interaction.borrow().navigation.detail.is_none());
        assert!(schedule.deadline().is_none());
    }

    #[test]
    fn back_button_hit_test_composes_page_translation_and_panel_scale() {
        use viewkit::typography::TextMeasurer;
        let layer = layer();
        layer.detail.set(Some(ControlCenterDetail::Network));
        let bounds = Rect::new(0.0, 0.0, 800.0, 600.0);
        let panel = layer.panel(bounds, 0);
        let back = ControlCenterLayer::<Rectangle>::back_rect(panel);
        let theme = Theme::current();
        let outer = PaintTransform {
            anchor: Point::new(panel.origin.x + panel.size.width, panel.origin.y),
            scale: 0.96,
            offset: Point::new(0.0, 0.0),
            opacity: 0.8,
        };
        let inner = navigation_transform(0.5, true, theme.spacing.extra_large);
        {
            let mut interaction = layer.interaction.borrow_mut();
            interaction.presented = Some(outer);
            interaction.navigation_presented = Some((true, inner));
        }
        let position = outer.point(inner.point(Point::new(
            back.origin.x + back.size.width - 0.1,
            back.origin.y + back.size.height * 0.5,
        )));
        assert!(!back.contains(position));
        let mut measurer = TextMeasurer::new();
        let mut context = EventContext::new(&theme, &theme.typography, &mut measurer);
        layer.handle_event(
            bounds,
            &ViewEvent::PointerPressed {
                position,
                button: PointerButton::Primary,
            },
            &mut context,
        );
        layer.handle_event(
            bounds,
            &ViewEvent::PointerReleased {
                position,
                button: PointerButton::Primary,
            },
            &mut context,
        );
        assert!(layer.detail.get().is_none());
    }
    #[test]
    fn pinned_system_icons_open_their_registered_details_and_keep_date_independent() {
        use viewkit::typography::TextMeasurer;
        let state = State::new(SystemBarState::default());
        let open = State::new(false);
        let notifications = State::new(false);
        let preferences = Rc::new(RefCell::new(ControlCenterPreferences::default()));
        let shared = Rc::new(RefCell::new(ControlCenterInteraction::default()));
        let apps = State::new(Vec::new());
        let bar = super::super::top_bar::view(
            state.clone(),
            State::new(false),
            open.clone(),
            notifications.clone(),
            apps.clone(),
            preferences.clone(),
            shared.clone(),
        );
        let layer = ControlCenterLayer::new(
            bar,
            open.clone(),
            notifications.clone(),
            state,
            preferences.clone(),
            shared,
            Rc::new(RefCell::new(TestPlatform)),
            State::new(DesktopWindows::default()),
            apps,
            Rc::new(Cell::new(None)),
        );
        let bounds = Rect::new(0.0, 0.0, 1440.0, 900.0);
        let theme = Theme::current();
        let mut measurer = TextMeasurer::new();
        let mut context = EventContext::new(&theme, &theme.typography, &mut measurer);
        let left = 1440.0 - metrics::CHROME_RIGHT - metrics::STATUS_GROUP_WIDTH;
        for (offset, detail) in [
            (244.0, ControlCenterDetail::Network),
            (208.0, ControlCenterDetail::Battery),
        ] {
            let position = Point::new(left + offset, 27.0);
            layer.handle_event(
                bounds,
                &ViewEvent::PointerPressed {
                    position,
                    button: PointerButton::Primary,
                },
                &mut context,
            );
            layer.handle_event(
                bounds,
                &ViewEvent::PointerReleased {
                    position,
                    button: PointerButton::Primary,
                },
                &mut context,
            );
            assert!(open.get());
            assert_eq!(layer.detail.get(), Some(detail));
        }
        preferences
            .borrow_mut()
            .set_placement("builtin.network", appcore::StatusItemPlacement::Menu);
        assert!(
            layer
                .ordered_items()
                .iter()
                .any(|item| item.id == "builtin.network")
        );
        preferences
            .borrow_mut()
            .set_placement("builtin.network", appcore::StatusItemPlacement::Hidden);
        assert!(
            !layer
                .ordered_items()
                .iter()
                .any(|item| item.id == "builtin.network")
        );
    }
}

#[cfg(test)]
mod detail_value_layout_tests {
    use super::*;
    use viewkit::{
        draw_command::{DisplayList, DrawCommand},
        typography::TextMeasurer,
    };
    #[test]
    fn detail_rows_center_the_measured_line_and_align_label_value_baselines() {
        for theme in [Theme::LIGHT, Theme::DARK] {
            for height in [42., 58.] {
                let bounds = Rect::new(20., 40., 268., height);
                let mut list = DisplayList::new();
                let mut text = TextMeasurer::new();
                ControlCenterLayer::<Rectangle>::paint_detail_value(
                    bounds,
                    "Network",
                    "Unavailable",
                    &mut PaintContext::new(&mut list, &theme, &theme.typography, &mut text),
                );
                let commands: Vec<_> = list
                    .commands()
                    .iter()
                    .filter_map(|c| match c {
                        DrawCommand::DrawText { command } => Some(command),
                        _ => None,
                    })
                    .collect();
                assert_eq!(commands.len(), 2);
                for command in &commands {
                    assert!(command.bounds.origin.y > bounds.origin.y + 8.);
                    assert!(
                        command.bounds.origin.y + command.bounds.size.height
                            < bounds.origin.y + bounds.size.height - 8.
                    );
                    assert!(command.bounds.origin.x >= bounds.origin.x + theme.spacing.medium);
                    assert!(
                        command.bounds.origin.x + command.bounds.size.width
                            <= bounds.origin.x + bounds.size.width - theme.spacing.medium + 0.01
                    );
                }
                let mut context = MeasureContext {
                    theme: &theme,
                    typography: &theme.typography,
                    text_measurer: &mut text,
                };
                let label = commands[0].bounds.origin.y
                    + Text::caption("Network")
                        .weight(650)
                        .first_baseline(commands[0].bounds.size, &mut context)
                        .unwrap();
                let value = commands[1].bounds.origin.y
                    + Text::label("Unavailable")
                        .first_baseline(commands[1].bounds.size, &mut context)
                        .unwrap();
                assert!((label - value).abs() < 0.01);
            }
        }
    }
}
