// Copyright © 2026 - 2027 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only
//! Enable or grey the predefined Cut and Paste in the macOS Edit menu.
//!
//! Tauri has no `set_enabled` for predefined items, and muda turns off
//! AppKit's auto-enabling, so the `NSMenuItem` flag set here is what shows.
/// Position of the Edit menu in the menu bar, as built in `lib.rs`.
#[cfg(target_os = "macos")]
const EDIT_MENU_POSITION: isize = 2;
/// Set the enabled state of the Cut and Paste items. Matches them by action, so
/// separators moving does not matter. Runs on the main thread, as AppKit needs.
#[cfg(target_os = "macos")]
pub fn set_cut_paste_enabled(app: &tauri::AppHandle, enabled: bool) {
  let _ = app.run_on_main_thread(move || {
    use objc2::{sel, MainThreadMarker};
    use objc2_app_kit::NSApplication;
    let Some(mtm) = MainThreadMarker::new() else {
      return;
    };
    let Some(main_menu) = NSApplication::sharedApplication(mtm).mainMenu() else {
      return;
    };
    let Some(edit_item) = main_menu.itemAtIndex(EDIT_MENU_POSITION) else {
      return;
    };
    let Some(edit_menu) = edit_item.submenu() else {
      return;
    };
    for item in edit_menu.itemArray() {
      if item.action() == Some(sel!(cut:)) || item.action() == Some(sel!(paste:)) {
        item.setEnabled(enabled);
      }
    }
  });
}

#[cfg(not(target_os = "macos"))]
pub fn set_cut_paste_enabled(_app: &tauri::AppHandle, _enabled: bool) {}
