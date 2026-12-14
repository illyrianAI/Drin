pub mod activity;
#[cfg(all(not(target_os = "android"), feature = "agent"))]
pub mod agent;
pub mod banner;
mod brand;
pub mod breadcrumbs;
pub mod doc_toolbar;
pub(crate) mod dock_drop;
pub mod ext_details;
pub mod ext_log;
pub(crate) mod ext_view;
pub mod extensions;
pub mod file_icons;
pub mod file_tree;
pub mod find_bar;
pub mod menubar;
pub mod modal;
pub mod outline;
pub mod palette;
pub mod problems;
pub mod search_panel;
pub mod side;
#[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
pub(crate) mod source_control;
pub mod statusbar;
pub(crate) mod tab_drop;
mod tab_menu;
pub mod tabs_bar;
#[cfg(not(target_os = "android"))]
pub mod terminal;
pub mod welcome;
