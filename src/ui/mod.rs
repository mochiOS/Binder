pub(crate) mod about;
mod app_icon;
pub(crate) use app_icon::AppIcons;
pub(crate) mod app_library;
pub(crate) mod app_switcher;
pub(crate) mod context_menu;
pub(crate) mod control_center;
pub(crate) mod control_center_editor;
pub(crate) mod cursor;
pub(crate) mod desktop;
pub(crate) mod tablet;
pub(crate) mod desktop_metrics;
pub(crate) mod dock;
mod dock_material;
pub(crate) mod launch_failure;
mod session_end;
pub(crate) mod menu;
pub(crate) mod notification_center;
pub(crate) mod popup_menu;
pub(crate) mod spotlight;
pub(crate) mod test;
pub(crate) mod top_bar;
pub(crate) mod status_items;
pub(crate) mod wallpaper;
pub(crate) mod window;
pub(crate) mod window_decoration;
pub(crate) mod window_layer;

#[cfg(target_os = "linux")]
pub(crate) mod host_surface;

pub(crate) mod status_area;
