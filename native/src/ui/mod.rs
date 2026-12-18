//! Modular UI panels and modals for Zalo Lite Native (`egui`).
//! Each submodule owns only its narrow UI state and emits typed action enums
//! back to `ZaloLiteApp`, avoiding borrow-checker friction and blocking I/O in frames.
pub mod anim_gif;
pub mod app_modals;
pub mod auth_screen;
pub mod chat_composer;
pub mod chat_feed;
pub mod chat_header;
pub mod color_emoji;
pub mod composer_popups;
pub mod contacts_view;
pub mod group_modals;
pub mod icons;
pub mod info_drawer;
pub mod lightbox;
pub mod nav_rail;
pub mod profile_modal;
pub mod screenshot_overlay;
pub mod settings_modal;
pub mod sidebar;
pub mod theme;
pub mod todo_view;
pub mod video_player;
