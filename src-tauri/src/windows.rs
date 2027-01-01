// Copyright © 2026 - 2027 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only

use crate::note_store::{NoteSnapshot, NoteStore, StickyFormat};
use tauri::window::Color;
use tauri::{AppHandle, Emitter, Manager, State, WebviewUrl, WebviewWindowBuilder};

const DEFAULT_WIDTH: f64 = 280.0;
const DEFAULT_HEIGHT: f64 = 230.0;
/// Narrowest sticky that fits its toolbar with the color row open.
pub const STICKY_MIN_WIDTH: f64 = 280.0;
/// Shortest sticky that fits the save-before-close dialog in a 280 px width.
pub const STICKY_MIN_HEIGHT: f64 = 160.0;
const CASCADE_STEP: f64 = 28.0;
/// The sticky card's corner radius, matching `border-radius` on `.card` in
/// `StickyApp.svelte`. macOS clips the window's layer to it; a mismatch shows
/// as a sliver of card outside the clip or desktop inside it.
#[cfg(target_os = "macos")]
const STICKY_CORNER_RADIUS: f64 = 10.0;
/// Chrome background colors matching `Canvas` in `src/lib/theme/chrome.ts`
/// (white in light mode, near-black in dark). Setting one of these on a
/// window builder makes GTK's pre-paint frame already match the chrome the
/// frontend is about to draw, instead of flashing its own default white.
const CHROME_LIGHT: Color = Color(255, 255, 255, 255);
const CHROME_DARK: Color = Color(30, 30, 30, 255);
/// The pre-paint background color for a window builder, resolving the
/// `"system"` interface mode against the OS preference right now. Never
/// applied to the sticky window, whose background must stay clear.
fn chrome_background(app: &AppHandle) -> Color {
  let mode = crate::settings::app_settings(app).interface_mode;
  let prefers_dark = crate::platform::system_prefers_dark();
  if crate::platform::interface_is_dark(&mode, prefers_dark) {
    CHROME_DARK
  } else {
    CHROME_LIGHT
  }
}
/// Placement for a new document window: position is optional (absent lets the
/// OS choose), size is always known (falling back to the doc defaults).
struct WindowBounds {
  x: Option<f64>,
  y: Option<f64>,
  width: f64,
  height: f64,
}
/// How long to wait for a window's own frontend to reveal itself before forcing
/// it. Measured on Windows: the frontend does not reveal within seconds, so this
/// timer is the reveal path there rather than a rare backstop, and every new
/// window paid the full wait. Forcing early cannot bring back the white flash
/// this mechanism was built for — `chrome_background` paints the native window
/// in the resolved theme before the frontend ever runs.
const REVEAL_GRACE: std::time::Duration = std::time::Duration::from_millis(250);
/// New windows are created hidden (`.visible(false)`) and revealed by their own
/// frontend once the theme attribute is applied. This force-shows the window
/// once `REVEAL_GRACE` is up, whether the frontend was broken or merely slow.
/// show() is idempotent, so it is harmless once the frontend already revealed
/// the window.
/// LANDMINE: on macOS show() does not make the WKWebView the first responder, so
/// real keystrokes are silently dropped until the user clicks the content — even
/// though the web page's document.activeElement already points at the editor.
/// set_focus() promotes the window/webview to first responder and fixes it; keep
/// it paired with every reveal show().
/// Next inner-size request for one axis: what we last asked for, plus the
/// shortfall the frame actually produced. `None` once it is on target.
fn next_size_request(asked: f64, got: f64, want: f64) -> Option<f64> {
  let err = want - got;
  if err.abs() < 0.5 {
    None
  } else {
    Some(asked + err)
  }
}
/// Make the client area actually measure `want`, for the two windows that carry
/// a menu bar and persist their own size.
///
/// Attaching the menu bar eats into the client area: the frame was sized when
/// `GetMenu` still returned nothing, so the conversion from inner to outer size
/// never allowed for it. The frontend saves `innerSize`, so left uncorrected
/// every relaunch shrank the window by that much again — 20px a time for the
/// document window, 39px for the workspace, whose menu wraps to two rows.
/// Re-requesting is not enough on its own: `AdjustWindowRectEx` only ever
/// allows for a single menu row, so a wrapped menu is still short afterwards.
/// Measure, correct, measure again; three passes is more than either window has
/// been seen to need.
///
/// Called from both sides of the race, because either can come first: at build
/// time for a window that inherits a menu that already exists, and from
/// `install_menu` for the windows that existed before the menu did.
pub(crate) fn fix_inner_size(window: &tauri::WebviewWindow, want: (f64, f64)) {
  let Ok(scale) = window.scale_factor() else {
    return;
  };
  let mut asked = want;
  for _ in 0..3 {
    let Ok(got) = window.inner_size() else {
      return;
    };
    let got = got.to_logical::<f64>(scale);
    let w = next_size_request(asked.0, got.width, want.0);
    let h = next_size_request(asked.1, got.height, want.1);
    if w.is_none() && h.is_none() {
      return;
    }
    asked = (w.unwrap_or(asked.0), h.unwrap_or(asked.1));
    if window
      .set_size(tauri::LogicalSize::new(asked.0, asked.1))
      .is_err()
    {
      return;
    }
  }
}
/// How many rows this window's menu bar is spread over: the number of distinct
/// tops among its top-level items. `1` when the window has no menu bar, so
/// every non-Windows platform reads as "fits".
///
/// Win32 wraps a menu bar that will not fit and never scrolls one, so a
/// workspace narrower than its own menu spends a whole extra row of panel
/// height on it.
#[cfg(target_os = "windows")]
fn menu_bar_rows(window: &tauri::WebviewWindow) -> usize {
  use windows_sys::Win32::Foundation::RECT;
  use windows_sys::Win32::UI::WindowsAndMessaging::{GetMenu, GetMenuItemCount, GetMenuItemRect};
  let Ok(hwnd) = window.hwnd() else {
    return 1;
  };
  let hwnd = hwnd.0 as isize;
  let menu = unsafe { GetMenu(hwnd as _) };
  if menu.is_null() {
    return 1;
  }
  let count = unsafe { GetMenuItemCount(menu) };
  if count <= 0 {
    return 1;
  }
  let mut tops = Vec::with_capacity(count as usize);
  for index in 0..count as u32 {
    let mut rect = RECT {
      left: 0,
      top: 0,
      right: 0,
      bottom: 0,
    };
    if unsafe { GetMenuItemRect(hwnd as _, menu, index, &mut rect) } == 0 {
      return 1;
    }
    tops.push(rect.top);
  }
  distinct_rows(&tops)
}

#[cfg(not(target_os = "windows"))]
fn menu_bar_rows(_window: &tauri::WebviewWindow) -> usize {
  1
}
/// Distinct values in a list of menu item tops, i.e. how many rows they sit on.
/// An empty list is one row, not zero: nothing to wrap.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn distinct_rows(tops: &[i32]) -> usize {
  let mut rows: Vec<i32> = Vec::new();
  for top in tops {
    if !rows.contains(top) {
      rows.push(*top);
    }
  }
  rows.len().max(1)
}
/// A first guess at the client width this window's menu bar needs to stay on one
/// row, in logical pixels: the widths of its top-level items added up. It reads
/// a little short of what the bar actually asks for, so it is a starting point
/// to widen from, not an answer. `None` when the window has no menu bar.
#[cfg(target_os = "windows")]
fn menu_bar_item_span(window: &tauri::WebviewWindow) -> Option<f64> {
  use windows_sys::Win32::Foundation::RECT;
  use windows_sys::Win32::UI::WindowsAndMessaging::{GetMenu, GetMenuItemCount, GetMenuItemRect};
  let hwnd = window.hwnd().ok()?.0 as isize;
  let menu = unsafe { GetMenu(hwnd as _) };
  if menu.is_null() {
    return None;
  }
  let count = unsafe { GetMenuItemCount(menu) };
  if count <= 0 {
    return None;
  }
  let mut total = 0i32;
  for index in 0..count as u32 {
    let mut rect = RECT {
      left: 0,
      top: 0,
      right: 0,
      bottom: 0,
    };
    if unsafe { GetMenuItemRect(hwnd as _, menu, index, &mut rect) } == 0 {
      return None;
    }
    total += rect.right - rect.left;
  }
  let scale = window.scale_factor().ok()?;
  Some(f64::from(total) / scale)
}

#[cfg(not(target_os = "windows"))]
fn menu_bar_item_span(_window: &tauri::WebviewWindow) -> Option<f64> {
  None
}
/// How far each attempt widens the window when the menu bar still wraps, and how
/// many attempts before giving up and leaving it wrapped. Twelve steps covers
/// far more than the ~8px the first guess is ever short by.
const MENU_FIT_STEP: f64 = 8.0;
const MENU_FIT_MAX_STEPS: u32 = 12;
/// Size the workspace so its menu bar sits on one row, measured rather than
/// baked in: the width it needs depends on the locale (the seven items add up
/// to 422px in Spanish against 298 in Korean), on the system UI font and on the
/// user's text size, none of them known when a default is written down.
///
/// Only ever called with the untouched default width. A stored width the user
/// chose is theirs, wrapped bar or not.
fn fit_menu_bar(window: &tauri::WebviewWindow, width: f64, height: f64) {
  let mut width = menu_bar_item_span(window).map_or(width, |span| width.max(span));
  fix_inner_size(window, (width, height));
  for _ in 0..MENU_FIT_MAX_STEPS {
    if menu_bar_rows(window) <= 1 {
      return;
    }
    width += MENU_FIT_STEP;
    fix_inner_size(window, (width, height));
  }
}

fn show_after_grace(window: tauri::WebviewWindow) {
  std::thread::spawn(move || {
    std::thread::sleep(REVEAL_GRACE);
    if !window.is_visible().unwrap_or(true) {
      let _ = window.show();
      let _ = window.set_focus();
      detach_menu_unless_document(&window);
      focus_launch_window_after(&window, false);
      // Menu items are only ever touched on the main thread.
      let app = window.app_handle().clone();
      let _ = app.clone().run_on_main_thread(move || {
        crate::resync_menu_focus(&app);
      });
    }
  });
}
/// Whether a window with this label is a place the drawn-in menu bar belongs:
/// a document window (`doc-*`) or the workspace. Every other window (sticky
/// notes, settings, about) is a small utility window that gets its bar
/// detached instead. Shared by `detach_menu_unless_document` (windows.rs) and
/// `install_menu` (lib.rs) so the two decisions can never drift apart.
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub(crate) fn menu_bar_belongs(label: &str) -> bool {
  label.starts_with("doc-") || label == "workspace"
}
/// Detach the inherited menu bar from a window that is not one `menu_bar_belongs`
/// to. A new window inherits the app-wide menu, which on Windows and Linux is
/// drawn inside the window itself — a full menu bar on top of a frameless
/// sticky note. No-op on macOS, where the menu bar is never part of the window,
/// and on document/workspace windows, which are the one place the bar belongs.
///
/// On Windows the bar is only hidden (`hide_menu`): the window keeps the menu
/// itself, but its accelerators do *not* fire from that alone — WebView2
/// keyboard input never reaches Tauri's `TranslateAcceleratorW` msg_hook, so a
/// menu accelerator only runs while a webview has focus via the frontend's
/// keydown listener calling `trigger_menu_accelerator` (see `lib.rs`).
///
/// On Linux the menu is removed outright (`remove_menu`), not just hidden.
/// GTK's `show()` is a `show_all()`, which recursively re-shows every hidden
/// child, including a hidden menu bar — so a merely-hidden bar reappears on
/// the next reveal. Removing it destroys the bar widget instead, so no
/// `show_all()` can bring it back. This also means Linux accelerators for the
/// removed menu are gone on these windows; `StickyApp.svelte` restores the
/// handful the sticky window needs with its own Linux-only key handler, see
/// the comment there for why.
///
/// Called after every reveal, not just at build time, since a window built
/// after a menu rebuild (`install_menu`) inherits the new menu shown.
#[cfg_attr(target_os = "macos", allow(unused_variables))]
pub(crate) fn detach_menu_unless_document(window: &tauri::WebviewWindow) {
  #[cfg(target_os = "linux")]
  {
    if !menu_bar_belongs(window.label()) {
      let _ = window.remove_menu();
    }
  }
  #[cfg(target_os = "windows")]
  {
    if !menu_bar_belongs(window.label()) {
      let _ = window.hide_menu();
    }
  }
}

#[cfg(test)]
mod menu_bar_tests {
  use super::menu_bar_belongs;

  #[test]
  fn document_and_workspace_windows_keep_the_bar() {
    assert!(menu_bar_belongs("doc-abc123"));
    assert!(menu_bar_belongs("workspace"));
  }
  /// The layer clip and the card are two separate radii that have to agree:
  /// the clip is in Rust, the card's own corners are in CSS. A change to
  /// either alone shows as a sliver of card outside the clip, or desktop
  /// inside it, and nothing else would catch it.
  #[cfg(target_os = "macos")]
  #[test]
  fn the_clip_radius_matches_the_card() {
    let css = std::fs::read_to_string(
      std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../src/StickyApp.svelte"),
    )
    .expect("StickyApp.svelte is next to the Rust crate");
    // Only the rule's own body. Searching past the closing brace happens to
    // work today -- no other rule spells the radius the same way -- but one
    // `border-radius: 10px;` added anywhere below would keep this green with
    // the card's own corner changed.
    let sticky = css
      .split(".sticky {")
      .nth(1)
      .and_then(|rest| rest.split_once('}'))
      .map(|(body, _)| body)
      .expect("the .sticky rule still exists");
    let want = format!("border-radius: {}px;", super::STICKY_CORNER_RADIUS as i32);
    assert!(
      sticky.contains(&want),
      "`.sticky` no longer says `{want}`; the clip in windows.rs must match it"
    );
  }

  #[test]
  fn utility_windows_lose_the_bar() {
    assert!(!menu_bar_belongs("note-xyz"));
    assert!(!menu_bar_belongs("settings"));
    assert!(!menu_bar_belongs("about"));
  }
}
/// Percent-encode a string so it survives as a URL query value. Encodes every
/// character outside the unreserved set; URLSearchParams decodes it back.
fn percent_encode(value: &str) -> String {
  let mut out = String::with_capacity(value.len());
  for byte in value.bytes() {
    match byte {
      b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
        out.push(byte as char);
      }
      _ => out.push_str(&format!("%{byte:02X}")),
    }
  }
  out
}
/// The actual `NSWindow.setAlphaValue:` send. Caller must be on the main
/// thread -- AppKit APIs are not thread-safe.
#[cfg(target_os = "macos")]
fn macos_set_alpha_value(window: &tauri::WebviewWindow, clamped: f64) -> Result<(), String> {
  use objc2::msg_send;
  use objc2::runtime::AnyObject;
  let ns_window = window.ns_window().map_err(|e| e.to_string())? as *mut AnyObject;
  // Contained unsafe: NSWindow.setAlphaValue: takes a CGFloat (f64 here).
  unsafe {
    let _: () = msg_send![ns_window, setAlphaValue: clamped];
  }
  Ok(())
}
/// The actual AppKit sends that give a sticky its rounded corners. Caller must
/// be on the main thread -- AppKit APIs are not thread-safe.
#[cfg(target_os = "macos")]
fn macos_clip_corners(window: &tauri::WebviewWindow) -> Result<(), String> {
  use objc2::msg_send;
  use objc2::runtime::AnyObject;
  let ns_window = window.ns_window().map_err(|e| e.to_string())? as *mut AnyObject;
  // Contained unsafe: every selector below takes exactly the types spelled
  // here (BOOL as bool, NSColor and NSView as objects, CGFloat as f64).
  unsafe {
    // Clearing the window's own fill is what lets the desktop show through the
    // corners the layer clip cuts away; the webview stays opaque.
    let _: () = msg_send![ns_window, setOpaque: false];
    let clear: *mut AnyObject = msg_send![objc2::class!(NSColor), clearColor];
    let _: () = msg_send![ns_window, setBackgroundColor: clear];
    let content: *mut AnyObject = msg_send![ns_window, contentView];
    if content.is_null() {
      return Err("the sticky window has no content view".to_string());
    }
    let _: () = msg_send![content, setWantsLayer: true];
    let layer: *mut AnyObject = msg_send![content, layer];
    if layer.is_null() {
      return Err("the sticky content view has no layer".to_string());
    }
    let _: () = msg_send![layer, setCornerRadius: STICKY_CORNER_RADIUS];
    let _: () = msg_send![layer, setMasksToBounds: true];
    // The drop shadow is cut from the window's opaque shape, which the two
    // sends above just changed; without this it keeps the old square outline.
    let _: () = msg_send![ns_window, invalidateShadow];
  }
  Ok(())
}
/// Round a sticky window's corners using public AppKit only. Tauri's
/// `transparent(true)` reaches the same look through the `macos-private-api`
/// feature (KVC on WKWebView's `drawsBackground`), which a sandboxed build
/// cannot ship; a three-window comparison showed the public clip renders
/// identically. Marshals onto the main thread the same way `apply_opacity`
/// does, because sticky creation runs on both.
#[cfg(target_os = "macos")]
fn clip_sticky_corners(window: &tauri::WebviewWindow) -> Result<(), String> {
  if objc2::MainThreadMarker::new().is_some() {
    return macos_clip_corners(window);
  }
  let dispatched = window.clone();
  window
    .run_on_main_thread(move || {
      if let Err(e) = macos_clip_corners(&dispatched) {
        log::warn!("failed to clip sticky corners on main thread: {e}");
      }
    })
    .map_err(|e| e.to_string())
}
/// Read a window's native alpha back. The webview cannot see it — the value
/// lives on the window, not in CSS — so a test that a sticky really is as
/// translucent as the setting says has no other source. Returns -1.0 where the
/// platform has no reader wired up.
#[cfg_attr(not(debug_assertions), allow(dead_code))]
pub fn window_alpha(window: &tauri::WebviewWindow) -> f64 {
  #[cfg(target_os = "macos")]
  {
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
    let Ok(ns_window) = window.ns_window() else {
      return -1.0;
    };
    // Contained unsafe: NSWindow.alphaValue returns a CGFloat (f64 here).
    unsafe { msg_send![ns_window as *mut AnyObject, alphaValue] }
  }
  #[cfg(not(target_os = "macos"))]
  {
    let _ = window;
    -1.0
  }
}
/// Set a window's alpha natively on every desktop platform. Value is clamped to
/// the sticky opacity range so we never hit a fully invisible or over-bright
/// window. Each platform uses its native whole-window alpha so the effect (and
/// the window's own drop shadow) matches what the OS draws for a translucent
/// window; a CSS `opacity` on the webview root would fade only the content, not
/// the shadow, so the native path is kept for visual parity with macOS.
pub fn apply_opacity(window: &tauri::WebviewWindow, value: f64) -> Result<(), String> {
  let clamped = value.clamp(0.3, 1.0);
  #[cfg(target_os = "macos")]
  {
    // AppKit (NSWindow.setAlphaValue:) is main-thread-only. This is called both
    // from the main thread (startup restore, and the plain `set_window_opacity`
    // command, which Tauri dispatches synchronously on the thread that received
    // the IPC call) and off it (the `(async)` `new_sticky_note` command, which
    // Tauri runs on its async worker pool), so we must detect which we are on:
    // call directly when already on main to keep that path byte-identical,
    // otherwise marshal onto the main thread.
    // `run_on_main_thread` only posts the closure to the event loop and
    // returns immediately -- it never blocks waiting for it to run -- so
    // dispatching from the main thread itself cannot deadlock.
    if objc2::MainThreadMarker::new().is_some() {
      macos_set_alpha_value(window, clamped)?;
    } else {
      let dispatched = window.clone();
      window
        .run_on_main_thread(move || {
          if let Err(e) = macos_set_alpha_value(&dispatched, clamped) {
            log::warn!("failed to apply window opacity on main thread: {e}");
          }
        })
        .map_err(|e| e.to_string())?;
    }
  }
  #[cfg(target_os = "windows")]
  {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
      GetWindowLongPtrW, SetLayeredWindowAttributes, SetWindowLongPtrW, GWL_EXSTYLE, LWA_ALPHA,
      WS_EX_LAYERED,
    };
    let hwnd = window.hwnd().map_err(|e| e.to_string())?.0 as _;
    let alpha = (clamped * 255.0).round() as u8;
    // Contained unsafe: mark the window layered, then set a uniform per-window
    // alpha. LWA_ALPHA fades the whole window (frameless sticky content) at once.
    unsafe {
      let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
      SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | WS_EX_LAYERED as isize);
      SetLayeredWindowAttributes(hwnd, 0, alpha, LWA_ALPHA);
    }
  }
  #[cfg(target_os = "linux")]
  {
    use gtk::prelude::WidgetExt;
    let gtk_window = window.gtk_window().map_err(|e| e.to_string())?;
    gtk_window.set_opacity(clamped);
  }
  Ok(())
}
/// The focused sticky window and its note id, if a sticky has focus.
fn focused_sticky(app: &AppHandle) -> Option<(String, tauri::WebviewWindow)> {
  app.webview_windows().into_iter().find_map(|(label, win)| {
    let id = label.strip_prefix("note-")?.to_string();
    win.is_focused().unwrap_or(false).then_some((id, win))
  })
}
/// Position for a new sticky: offset from the focused sticky, else a cascade
/// stepped by how many stickies already exist.
fn cascade_position(app: &AppHandle) -> (f64, f64) {
  if let Some((_, win)) = focused_sticky(app) {
    if let (Ok(pos), Ok(scale)) = (win.outer_position(), win.scale_factor()) {
      let logical = pos.to_logical::<f64>(scale);
      return (logical.x + CASCADE_STEP, logical.y + CASCADE_STEP);
    }
  }
  let count = app
    .webview_windows()
    .keys()
    .filter(|l| l.starts_with("note-"))
    .count() as f64;
  let base = 120.0 + count * CASCADE_STEP;
  (base, base)
}
/// A sticky saved under an older, narrower minimum opens at the current one.
fn sticky_open_width(stored: Option<f64>) -> f64 {
  stored.unwrap_or(DEFAULT_WIDTH).max(STICKY_MIN_WIDTH)
}
/// A sticky saved under an older, shorter minimum opens at the current one.
fn sticky_open_height(stored: Option<f64>) -> f64 {
  stored.unwrap_or(DEFAULT_HEIGHT).max(STICKY_MIN_HEIGHT)
}
/// Whether a sticky floats always-on-top. A top pin floats in both editions;
/// pin to app is full-only, so an app pin never floats while `lite`. Without
/// foreground detection (e.g. Wayland) an app pin degrades to permanent
/// on-top so the sticky stays visible.
pub(crate) fn pin_on_top(
  mode: &str,
  pin_app: Option<&str>,
  front: Option<&str>,
  detection: bool,
  lite: bool,
) -> bool {
  match mode {
    "top" => true,
    "app" if lite => false,
    "app" if !detection => true,
    "app" => pin_app.is_some() && pin_app == front,
    _ => false,
  }
}
/// Open a frameless sticky window for `note` at its saved bounds (or a cascade
/// fallback), reflecting its pinned and opacity state.
pub fn create_sticky_window(app: &AppHandle, note: &NoteSnapshot) -> Result<(), String> {
  let label = format!("note-{}", note.id);
  let url = WebviewUrl::App(format!("index.html?mode=sticky&note={}", note.id).into());
  // Float on top for a "top" pin, or an "app" pin whose target app is frontmost
  // right now; app_watch keeps the "app" case in sync afterwards.
  let on_top = pin_on_top(
    note.pin_mode.as_str(),
    note.pin_app.as_deref(),
    crate::app_watch::frontmost_id().as_deref(),
    crate::app_watch::detection_available(),
    crate::edition::is_lite(),
  );
  // Invisible in normal use (sticky windows have no decorations), but it
  // surfaces in the Windows taskbar/Alt-Tab and some Linux WM switchers, so it
  // must still be localized rather than a hardcoded English word. A dedicated
  // singular key: the Dock menu's `DockStickiesSection` is a plural section
  // header ("Sticky Notes"), which would show an identical plural label on
  // every taskbar entry.
  let locale = crate::i18n::current_locale(&crate::settings::app_settings(app).language);
  let title = crate::i18n::tr(locale, crate::i18n::Key::StickyWindowTitle);
  let mut builder = WebviewWindowBuilder::new(app, &label, url)
    .enable_clipboard_access()
    .title(title)
    .visible(false)
    .decorations(false)
    .always_on_top(on_top)
    .min_inner_size(STICKY_MIN_WIDTH, STICKY_MIN_HEIGHT)
    .inner_size(
      sticky_open_width(note.width),
      sticky_open_height(note.height),
    );
  // Tauri's own way to clear the window layer. macOS is excluded because there
  // it is gated behind the `macos-private-api` feature, whose only private act
  // is KVC-ing WKWebView's `drawsBackground` to false — not allowed in a
  // sandboxed build. `clip_sticky_corners` below gets the same look from public
  // AppKit, so this call is the other platforms' path only.
  #[cfg(not(target_os = "macos"))]
  {
    builder = builder.transparent(true);
  }
  // The card's rounded corners, and gated because both calls would do harm on
  // macOS. `transparent(true)` clears only the window layer, so the webview
  // layer's opaque default shows through the corners' antialiasing as a 1px
  // white fringe; alpha zero is the documented way to clear it. `shadow(false)`
  // stops Windows 11 drawing its own rounded border at a radius that is not the
  // card's 10px — on macOS the same call would drop the NSWindow shadow.
  #[cfg(windows)]
  {
    builder = builder.background_color(Color(0, 0, 0, 0)).shadow(false);
  }
  let (x, y) = match (note.x, note.y) {
    (Some(x), Some(y)) => (x, y),
    _ => cascade_position(app),
  };
  builder = builder.position(x, y);
  // The page hands dropped files over itself, see `file_drop`.
  #[cfg(windows)]
  let builder = builder.disable_drag_drop_handler();
  let window = builder.build().map_err(|e| e.to_string())?;
  crate::file_drop::attach(&window);
  // Never `?` here: the window is built and still hidden, so returning strands
  // it invisible with its label taken until the app restarts.
  #[cfg(target_os = "macos")]
  if let Err(e) = clip_sticky_corners(&window) {
    log::warn!("failed to clip the corners of {}: {e}", note.id);
  }
  if let Err(e) = apply_opacity(&window, note.opacity) {
    log::warn!("failed to apply opacity to {}: {e}", note.id);
  }
  detach_menu_unless_document(&window);
  show_after_grace(window);
  Ok(())
}

const DOC_DEFAULT_WIDTH: f64 = 800.0;
const DOC_DEFAULT_HEIGHT: f64 = 600.0;
/// Narrowest document window that keeps the status bar on one line.
const DOC_MIN_WIDTH: f64 = 480.0;
/// Shortest document window that fits the tab bar, the status bar, the search
/// panel and a few lines of text.
const DOC_MIN_HEIGHT: f64 = 300.0;
/// A document window saved under an older, smaller minimum opens at the current one.
fn document_open_size(width: f64, height: f64) -> (f64, f64) {
  (width.max(DOC_MIN_WIDTH), height.max(DOC_MIN_HEIGHT))
}
/// Size for a new document window: the size the user last gave one, else the
/// fixed default.
fn new_document_size(s: &crate::settings::AppSettings) -> (f64, f64) {
  match (s.document_width, s.document_height) {
    (Some(w), Some(h)) => (w, h),
    _ => (DOC_DEFAULT_WIDTH, DOC_DEFAULT_HEIGHT),
  }
}
/// The URL a document window loads, carrying the window group (and, for a fresh
/// open, an initial file path and project root) so the frontend can load every
/// tab in the group and restore it.
fn document_window_query(
  group: &str,
  initial_path: Option<&str>,
  project: Option<&str>,
  tab: Option<i64>,
  blank: bool,
  receive: bool,
) -> String {
  let mut query = format!("index.html?mode=document&group={}", percent_encode(group));
  if let Some(path) = initial_path {
    query.push_str(&format!("&path={}", percent_encode(path)));
  }
  if let Some(project) = project {
    query.push_str(&format!("&project={}", percent_encode(project)));
  }
  // Which stored tab the restored window should activate. Carried in the URL
  // rather than emitted after the window exists: an event sent to a window whose
  // frontend has not attached its listeners yet is dropped, and there is no
  // ready signal to wait on.
  if let Some(tab) = tab {
    query.push_str(&format!("&tab={tab}"));
  }
  // A new window with nothing stored asks the frontend for one blank tab.
  if blank {
    query.push_str("&blank=1");
  }
  // A window made for a tab dropped outside every window: it reveals itself
  // only once the tab is in it.
  if receive {
    query.push_str("&receive=1");
  }
  query
}
/// What a window made for a torn-off tab is built with.
#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
pub struct TearBuild {
  /// Whether the interface is dark, resolved: the page paints it before any
  /// setting is read.
  pub dark: bool,
  /// The editor theme id, which the page stamps on its root before it mounts.
  pub theme: String,
  /// Where the builder puts the window, in logical pixels, where the window
  /// system takes a position at build time and the window is shown at once.
  pub position: Option<(f64, f64)>,
}
/// `query` for a torn-off window.
fn tearoff_query(mut query: String, tear: &TearBuild) -> String {
  query.push_str(&format!(
    "&tearoff=1&tearoffMode={}&tearoffTheme={}",
    if tear.dark { "dark" } else { "light" },
    percent_encode(&tear.theme)
  ));
  query
}
/// The content size a document window restores to: the size the user last gave
/// one, never smaller than the minimum.
#[cfg(target_os = "macos")]
pub(crate) fn remembered_content_size(app: &AppHandle) -> (f64, f64) {
  let (width, height) = new_document_size(&crate::settings::app_settings(app));
  document_open_size(width, height)
}
/// Build a normal-chrome document window labeled `doc-{group}`. A `receive`
/// window is made for a tab on its way: it is not forced into view after a
/// grace, and it never joins the window tabs of macOS.
#[allow(clippy::too_many_arguments)]
fn build_document_window(
  app: &AppHandle,
  group: &str,
  initial_path: Option<&str>,
  project: Option<&str>,
  tab: Option<i64>,
  blank: bool,
  receive: bool,
  bounds: WindowBounds,
  tearoff: Option<&TearBuild>,
) -> Result<(), String> {
  let WindowBounds {
    x,
    y,
    width,
    height,
  } = bounds;
  let size = document_open_size(width, height);
  let label = format!("doc-{group}");
  let mut query = document_window_query(group, initial_path, project, tab, blank, receive);
  if let Some(tear) = tearoff {
    query = tearoff_query(query, tear);
  }
  let url = WebviewUrl::App(query.into());
  // Set a real title at birth so macOS never shows its own empty-title
  // placeholder (e.g. "無題" on Japanese systems) before the frontend loads and
  // sets the tab's name. Untitled windows use our own translated fallback.
  let locale = crate::i18n::current_locale(&crate::settings::app_settings(app).language);
  let title = initial_path
    .and_then(|p| std::path::Path::new(p).file_name().and_then(|n| n.to_str()))
    .filter(|n| !n.is_empty())
    .map(str::to_string)
    .unwrap_or_else(|| crate::i18n::tr(locale, crate::i18n::Key::UntitledDocument).to_string());
  let mut builder = WebviewWindowBuilder::new(app, &label, url)
    .enable_clipboard_access()
    .title(title)
    .visible(false)
    .background_color(chrome_background(app))
    .min_inner_size(DOC_MIN_WIDTH, DOC_MIN_HEIGHT)
    .inner_size(size.0, size.1);
  if tearoff.is_some() {
    // Never focused: the window is shown under the pointer while the drag goes
    // on in the sender. Windows shows it at once without activating it; macOS
    // orders it front once it is placed.
    builder = builder.focused(false);
    #[cfg(windows)]
    {
      builder = builder.visible(true);
    }
  }
  if let (Some(x), Some(y)) = (x, y) {
    builder = builder.position(x, y);
  }
  // The page hands dropped files over itself, see `file_drop`.
  #[cfg(windows)]
  let builder = builder.disable_drag_drop_handler();
  let window = builder.build().map_err(|e| e.to_string())?;
  // A torn-off window is made untabbed in the block that places it.
  #[cfg(target_os = "macos")]
  if receive && tearoff.is_none() {
    disallow_tabbing(&window);
  }
  crate::file_drop::attach(&window);
  fix_inner_size(&window, size);
  if !receive {
    show_after_grace(window);
  }
  Ok(())
}
/// A window of a tab on its way is its own window, never a native tab of
/// another. AppKit's calls belong to the main thread.
#[cfg(target_os = "macos")]
fn disallow_tabbing(window: &tauri::WebviewWindow) {
  let Ok(ns_window) = window.ns_window() else {
    return;
  };
  let ptr = ns_window as usize;
  let _ = window.run_on_main_thread(move || {
    use objc2_app_kit::{NSWindow, NSWindowTabbingMode};
    // Safety: the pointer is the window's own NSWindow, which outlives this
    // call on the main thread that runs it.
    let ns_window = unsafe { &*(ptr as *const NSWindow) };
    ns_window.setTabbingMode(NSWindowTabbingMode::Disallowed);
  });
}
/// Open a fresh document window for a file on disk, minting a new window group.
/// The frontend creates the first tab's store entry once the file is read (and
/// records the path in the recent-files menu via `add_recent_file`). A `project`
/// root, when given, tags every tab opened in the fresh window.
pub fn open_document(app: &AppHandle, path: &str, project: Option<&str>) -> Result<(), String> {
  open_document_labeled(app, path, project).map(|_| ())
}
/// `open_document`, returning the new window's label.
pub fn open_document_labeled(
  app: &AppHandle,
  path: &str,
  project: Option<&str>,
) -> Result<String, String> {
  let group = uuid::Uuid::new_v4().to_string();
  let new_size = new_document_size(&crate::settings::app_settings(app));
  build_document_window(
    app,
    &group,
    Some(path),
    project,
    None,
    false,
    false,
    WindowBounds {
      x: None,
      y: None,
      width: new_size.0,
      height: new_size.1,
    },
    None,
  )?;
  Ok(format!("doc-{group}"))
}
/// Open a fresh document window holding one blank tab, minting a new window
/// group. The tab is created by the frontend, which stores it on first edit.
pub fn new_blank_document(app: &AppHandle) -> Result<(), String> {
  let group = uuid::Uuid::new_v4().to_string();
  let new_size = new_document_size(&crate::settings::app_settings(app));
  build_document_window(
    app,
    &group,
    None,
    None,
    None,
    true,
    false,
    WindowBounds {
      x: None,
      y: None,
      width: new_size.0,
      height: new_size.1,
    },
    None,
  )
}
/// Open a fresh document window with no tab at all, minting a new window group; its
/// label. For a window that is about to be handed a converted document, which is
/// its first tab (`convert_handoff`).
pub fn open_empty_document(app: &AppHandle) -> Result<String, String> {
  let group = uuid::Uuid::new_v4().to_string();
  let new_size = new_document_size(&crate::settings::app_settings(app));
  build_document_window(
    app,
    &group,
    None,
    None,
    None,
    false,
    false,
    WindowBounds {
      x: None,
      y: None,
      width: new_size.0,
      height: new_size.1,
    },
    None,
  )?;
  Ok(format!("doc-{group}"))
}
/// Open the window that receives a tab dropped outside every window, labeled
/// `doc-{group}`: `size` is its inner size and `at` its top left where the
/// window system takes a position at build time (macOS). It is built hidden and
/// not forced into view; it reveals itself once the tab is in it.
pub fn open_receiving_document(
  app: &AppHandle,
  group: &str,
  project: Option<&str>,
  size: (f64, f64),
  at: Option<(f64, f64)>,
) -> Result<(), String> {
  build_document_window(
    app,
    group,
    None,
    project,
    None,
    false,
    true,
    WindowBounds {
      x: at.map(|(x, _)| x),
      y: at.map(|(_, y)| y),
      width: size.0,
      height: size.1,
    },
    None,
  )
}
/// Open the window of a tab torn off its bar, labeled `doc-{group}`, with the
/// inner `size`. Like a receiving window it shows nothing of the app until the
/// tab is in it, but it is on screen under the pointer from the start.
#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
pub fn open_tearoff_document(
  app: &AppHandle,
  group: &str,
  project: Option<&str>,
  size: (f64, f64),
  tear: &TearBuild,
) -> Result<(), String> {
  build_document_window(
    app,
    group,
    None,
    project,
    None,
    false,
    true,
    WindowBounds {
      x: tear.position.map(|(x, _)| x),
      y: tear.position.map(|(_, y)| y),
      width: size.0,
      height: size.1,
    },
    Some(tear),
  )
}
/// Recreate a stored document window (one per group) at the saved bounds of its
/// lowest-tab_index tab on startup restore.
pub fn create_document_window(
  app: &AppHandle,
  plan: &crate::note_store::DocWindowPlan,
  tab: Option<i64>,
) -> Result<(), String> {
  let new_size = new_document_size(&crate::settings::app_settings(app));
  // Restored windows adopt their project from the group's stored notes, so no
  // project rides in the URL here.
  build_document_window(
    app,
    &plan.group,
    None,
    None,
    tab,
    false,
    false,
    WindowBounds {
      x: plan.x,
      y: plan.y,
      width: plan.width.unwrap_or(new_size.0),
      height: plan.height.unwrap_or(new_size.1),
    },
    None,
  )
}
/// Size and paper for a new sticky: the focused sticky's, else the last-resized
/// size and last-picked paper.
fn sticky_template(
  focused: Option<(f64, f64, String)>,
  defaults: &crate::settings::AppSettings,
) -> (f64, f64, String) {
  focused.unwrap_or_else(|| {
    (
      defaults.default_sticky_width,
      defaults.default_sticky_height,
      defaults.default_sticky_paper.clone(),
    )
  })
}

fn blank_sticky(id: String, width: f64, height: f64, paper: String) -> NoteSnapshot {
  NoteSnapshot {
    id,
    content: String::new(),
    file_path: None,
    language: None,
    explicit: false,
    x: None,
    y: None,
    width: Some(width),
    height: Some(height),
    pin_mode: "none".to_string(),
    pin_app: None,
    opacity: 1.0,
    paper,
    kind: "sticky".to_string(),
    dirty: false,
    window_group: None,
    tab_index: 0,
    tab_order: None,
    line_ending: "LF".to_string(),
    had_bom: false,
    encoding: "UTF-8".to_string(),
    project: None,
    large: None,
    range_source: None,
    range_start: None,
    range_end: None,
    range_fp_size: None,
    range_fp_mtime: None,
    range_start_line: None,
    range_end_line: None,
    range_trailing_break: None,
    windowed_index: None,
    windowed_fp_size: None,
    windowed_fp_mtime: None,
    windowed_digest: None,
    windowed_top_line: None,
    windowed_encoding: None,
    windowed_bom: false,
    sticky_format: None,
  }
}
/// What a new sticky starts with of the font and size settings: nothing in the
/// free edition, or when they are the defaults.
fn new_sticky_format(settings: &crate::settings::AppSettings, lite: bool) -> Option<StickyFormat> {
  let defaults = settings.sticky_font_family.is_empty()
    && settings.sticky_font_size == crate::settings::default_sticky_font_size();
  (!lite && !defaults).then(|| StickyFormat {
    font: settings.sticky_font_family.clone(),
    size: settings.sticky_font_size,
    bold: false,
    italic: false,
    runs: Vec::new(),
  })
}
/// Create a blank note in the store and open its sticky window.
pub fn new_sticky(app: &AppHandle, store: &NoteStore) -> Result<NoteSnapshot, String> {
  let focused = focused_sticky(app).and_then(|(id, win)| {
    let size = win
      .inner_size()
      .ok()?
      .to_logical::<f64>(win.scale_factor().ok()?);
    Some((size.width, size.height, store.get(&id)?.paper))
  });
  let settings = crate::settings::app_settings(app);
  let (width, height, paper) = sticky_template(focused, &settings);
  let mut note = blank_sticky(uuid::Uuid::new_v4().to_string(), width, height, paper);
  note.sticky_format = new_sticky_format(&settings, crate::edition::is_lite());
  store.upsert(note.clone())?;
  create_sticky_window(app, &note)?;
  crate::note_store::emit_store_changed(app, Some(&note.id));
  Ok(note)
}
/// Commands that build a window must be `(async)`: a blocking one runs on the
/// Windows UI thread and `build()` deadlocks against the event loop it occupies.
/// More broadly, any command whose work scales with file size (scan, save,
/// splice, range read/copy) must also be `(async)`, or it blocks repaint on
/// every window while it runs — see `heavy_io_command_threading_tests` in
/// `windowed.rs` and `range_edit.rs` for that half of the rule.
/// `window_command_threading_tests` guards the window-builder half.
#[tauri::command(async)]
pub fn new_sticky_note(app: AppHandle, store: State<NoteStore>) -> Result<NoteSnapshot, String> {
  new_sticky(&app, &store)
}

#[tauri::command(async)]
pub fn open_document_window(app: AppHandle, path: String) -> Result<(), String> {
  open_document(&app, &path, None)
}
/// A document window is about to destroy itself without ever showing a document.
/// When it was opened for a launch's file and nothing else is on screen, the
/// app would be left windowless, so the fallback sticky opens instead.
#[tauri::command(async)]
pub fn launch_window_collapsing(app: AppHandle, store: State<NoteStore>, label: String) {
  let recorded = crate::launch_windows::take(&label);
  let others = app
    .webview_windows()
    .keys()
    .filter(|l| **l != label)
    .count();
  if crate::launch_windows::collapse_needs_fallback(recorded, others) {
    if let Err(e) = new_sticky(&app, &store) {
      log::warn!("failed to open the fallback sticky after a launch window collapsed: {e}");
    }
  }
}
/// Open a document window for a group that already exists in the store, exactly
/// as a startup restore would. Used by the sticky-to-document conversion (the
/// note is upserted as a document first, then this opens its real `doc-` window
/// so the sticky window can be destroyed instead of navigated in place) and by
/// the workspace, which lists every stored document — including groups whose
/// window the user closed, whose rows would otherwise do nothing when clicked.
/// `tab` activates one stored `tab_index` instead of the group's first tab.
#[tauri::command(async)]
pub fn open_document_group(
  app: AppHandle,
  store: State<NoteStore>,
  group: String,
  tab: Option<i64>,
) -> Result<(), String> {
  let notes = store.list();
  let plan = crate::note_store::plan_document_windows(&notes)
    .into_iter()
    .find(|p| p.group == group)
    .ok_or_else(|| format!("no stored document group: {group}"))?;
  create_document_window(&app, &plan, tab)
}
#[tauri::command]
pub fn set_window_opacity(window: tauri::WebviewWindow, value: f64) -> Result<(), String> {
  apply_opacity(&window, value)
}
/// Frontend reveal path: shown once the theme is applied (see `show_after_grace`
/// for the white-flash mechanism). set_focus() is mandatory here, not cosmetic —
/// on macOS a bare show() leaves the WKWebView off the responder chain, so real
/// keystrokes are dropped until a mouse click even though the page already
/// focused its editor. Called by `revealWhenThemed` in place of a raw show().
#[tauri::command]
pub fn reveal_self(window: tauri::WebviewWindow) -> Result<(), String> {
  crate::tab_follow::restore(window.app_handle(), window.label());
  window.show().map_err(|e| e.to_string())?;
  window.set_focus().map_err(|e| e.to_string())?;
  detach_menu_unless_document(&window);
  focus_launch_window_after(&window, true);
  crate::resync_menu_focus(window.app_handle());
  Ok(())
}
/// After the startup workspace is revealed, give focus back to the window of a
/// file the app was launched with.
fn focus_launch_window_after(window: &tauri::WebviewWindow, consume: bool) {
  if window.label() != "workspace" {
    return;
  }
  let Some(label) = crate::launch_windows::focus_target(consume) else {
    return;
  };
  if let Some(target) = window.app_handle().get_webview_window(&label) {
    if target.is_visible().unwrap_or(false) {
      let _ = target.set_focus();
    }
  }
}

const WORKSPACE_MIN_WIDTH: f64 = 260.0;
const WORKSPACE_MIN_HEIGHT: f64 = 320.0;
/// Raise the existing helper, or reveal a focused window.
pub(crate) fn reveal(win: &tauri::WebviewWindow) {
  crate::tab_follow::restore(win.app_handle(), win.label());
  let _ = win.unminimize();
  let _ = win.show();
  let _ = win.set_focus();
  detach_menu_unless_document(win);
}
/// Open (or focus, if already open) the singleton workspace window at its
/// remembered bounds.
pub fn show_workspace(app: &AppHandle) -> Result<(), String> {
  crate::edition::require_full("the workspace")?;
  if let Some(win) = app.get_webview_window("workspace") {
    reveal(&win);
    return Ok(());
  }
  let s = crate::settings::app_settings(app);
  let locale = crate::i18n::current_locale(&s.language);
  let url = WebviewUrl::App("index.html?mode=workspace".into());
  // The workspace is a singleton summoned by shortcut/menu/tray: closing it
  // only hides it (the frontend intercepts close), so state survives and a
  // re-summon is instant. System chrome with only the close button active;
  // Cmd+Q quit is unaffected — the workspace is never flush-armed.
  let mut builder = WebviewWindowBuilder::new(app, "workspace", url)
    .title(crate::i18n::tr(locale, crate::i18n::Key::Workspace))
    .visible(false)
    .background_color(chrome_background(app))
    .minimizable(false)
    .maximizable(false)
    .min_inner_size(WORKSPACE_MIN_WIDTH, WORKSPACE_MIN_HEIGHT)
    .inner_size(s.workspace_width, s.workspace_height);
  if let (Some(x), Some(y)) = (s.workspace_x, s.workspace_y) {
    builder = builder.position(x, y);
  }
  // The page hands dropped files over itself, see `file_drop`.
  #[cfg(windows)]
  let builder = builder.disable_drag_drop_handler();
  let window = builder.build().map_err(|e| e.to_string())?;
  crate::file_drop::attach(&window);
  // Never let the *default* width be one the menu bar wraps in. Only the
  // untouched default is widened: any other stored width is one the user chose,
  // and narrowing the panel until the bar wraps is their call to make.
  if s.workspace_width == crate::settings::default_workspace_width() {
    fit_menu_bar(&window, s.workspace_width, s.workspace_height);
  } else {
    fix_inner_size(&window, (s.workspace_width, s.workspace_height));
  }
  detach_menu_unless_document(&window);
  show_after_grace(window);
  Ok(())
}

#[tauri::command(async)]
pub fn show_workspace_window(app: AppHandle) -> Result<(), String> {
  show_workspace(&app)
}
/// Open (or focus) the singleton settings window: system chrome, fixed size,
/// not resizable.
pub fn show_settings(app: &AppHandle) -> Result<(), String> {
  if let Some(win) = app.get_webview_window("settings") {
    reveal(&win);
    return Ok(());
  }
  let locale = crate::i18n::current_locale(&crate::settings::app_settings(app).language);
  let url = WebviewUrl::App("index.html?mode=settings".into());
  let window = WebviewWindowBuilder::new(app, "settings", url)
    .title(crate::i18n::tr(locale, crate::i18n::Key::SettingsTitle))
    .visible(false)
    .background_color(chrome_background(app))
    .resizable(false)
    .maximizable(false)
    // Sized for the widest pane: the locale editor's list + key/reference +
    // input columns, which need the extra width to avoid horizontal scrolling.
    .inner_size(1080.0, 700.0)
    .build()
    .map_err(|e| e.to_string())?;
  detach_menu_unless_document(&window);
  show_after_grace(window);
  Ok(())
}

#[tauri::command(async)]
pub fn show_settings_window(app: AppHandle) -> Result<(), String> {
  show_settings(&app)
}
/// Open (or focus) the singleton about window: system chrome, small fixed size,
/// not resizable.
pub fn show_about(app: &AppHandle) -> Result<(), String> {
  if let Some(win) = app.get_webview_window("about") {
    reveal(&win);
    return Ok(());
  }
  let locale = crate::i18n::current_locale(&crate::settings::app_settings(app).language);
  let url = WebviewUrl::App("index.html?mode=about".into());
  let window = WebviewWindowBuilder::new(app, "about", url)
    .title(crate::i18n::tr(locale, crate::i18n::Key::About))
    .visible(false)
    .background_color(chrome_background(app))
    .resizable(false)
    .minimizable(false)
    .maximizable(false)
    .inner_size(360.0, 260.0)
    .build()
    .map_err(|e| e.to_string())?;
  detach_menu_unless_document(&window);
  show_after_grace(window);
  Ok(())
}
/// Open (or focus) the singleton window listing what the core could not load.
/// Its own window rather than a panel inside another one: the report is a list
/// of file names beside their actions, and the windows that exist at launch are
/// a 280x230 sticky and whatever size the user last left the workspace, neither
/// of which can show that without cutting the names.
pub fn show_load_problems(app: &AppHandle) -> Result<(), String> {
  if let Some(win) = app.get_webview_window("load-problems") {
    reveal(&win);
    return Ok(());
  }
  let url = WebviewUrl::App("index.html?mode=loadProblems".into());
  // No title: a system alert carries its heading in its body, not in the bar.
  let window = WebviewWindowBuilder::new(app, "load-problems", url)
    .title("")
    .visible(false)
    .background_color(chrome_background(app))
    .minimizable(false)
    .maximizable(false)
    .inner_size(520.0, 420.0)
    .min_inner_size(360.0, 240.0)
    .build()
    .map_err(|e| e.to_string())?;
  detach_menu_unless_document(&window);
  show_after_grace(window);
  Ok(())
}

#[tauri::command(async)]
pub fn show_load_problems_window(app: AppHandle) -> Result<(), String> {
  show_load_problems(&app)
}

#[tauri::command(async)]
pub fn show_about_window(app: AppHandle) -> Result<(), String> {
  show_about(&app)
}
/// Open (or focus) the singleton Acknowledgements window: system chrome,
/// resizable and wide since licence text runs long.
pub fn show_acknowledgements(app: &AppHandle) -> Result<(), String> {
  if let Some(win) = app.get_webview_window("acknowledgements") {
    reveal(&win);
    return Ok(());
  }
  let locale = crate::i18n::current_locale(&crate::settings::app_settings(app).language);
  let url = WebviewUrl::App("index.html?mode=acknowledgements".into());
  let window = WebviewWindowBuilder::new(app, "acknowledgements", url)
    .title(crate::i18n::tr(locale, crate::i18n::Key::Acknowledgements))
    .visible(false)
    .background_color(chrome_background(app))
    .inner_size(680.0, 600.0)
    .build()
    .map_err(|e| e.to_string())?;
  detach_menu_unless_document(&window);
  show_after_grace(window);
  Ok(())
}

#[tauri::command(async)]
pub fn show_acknowledgements_window(app: AppHandle) -> Result<(), String> {
  show_acknowledgements(&app)
}
/// Open (or focus) the singleton Privacy Policy window: system chrome,
/// resizable and the same size as the Acknowledgements window since the
/// bundled policy text runs long too.
pub fn show_privacy(app: &AppHandle) -> Result<(), String> {
  if let Some(win) = app.get_webview_window("privacy") {
    reveal(&win);
    return Ok(());
  }
  let locale = crate::i18n::current_locale(&crate::settings::app_settings(app).language);
  let url = WebviewUrl::App("index.html?mode=privacy".into());
  let window = WebviewWindowBuilder::new(app, "privacy", url)
    .title(crate::i18n::tr(locale, crate::i18n::Key::PrivacyPolicy))
    .visible(false)
    .background_color(chrome_background(app))
    .inner_size(680.0, 600.0)
    .build()
    .map_err(|e| e.to_string())?;
  detach_menu_unless_document(&window);
  show_after_grace(window);
  Ok(())
}

#[tauri::command(async)]
pub fn show_privacy_window(app: AppHandle) -> Result<(), String> {
  show_privacy(&app)
}
/// Open (or focus) the singleton "Full Version Features" window, the table of
/// what the full version adds and the edition this one is. Only a build with
/// editions has it.
pub fn show_edition(app: &AppHandle) -> Result<(), String> {
  crate::edition::require_editions("the full version features window")?;
  if let Some(win) = app.get_webview_window("edition") {
    reveal(&win);
    return Ok(());
  }
  let locale = crate::i18n::current_locale(&crate::settings::app_settings(app).language);
  let url = WebviewUrl::App("index.html?mode=edition".into());
  let window = WebviewWindowBuilder::new(app, "edition", url)
    .title(crate::i18n::tr(locale, crate::i18n::Key::FullFeatures))
    .visible(false)
    .background_color(chrome_background(app))
    .inner_size(620.0, 560.0)
    .build()
    .map_err(|e| e.to_string())?;
  detach_menu_unless_document(&window);
  show_after_grace(window);
  Ok(())
}

#[tauri::command(async)]
pub fn show_edition_window(app: AppHandle) -> Result<(), String> {
  show_edition(&app)
}
/// The fixed-title singleton windows and the i18n key each one's title comes
/// from. Doc windows (title is the file name) and stickies (no title bar) are
/// intentionally not part of this table. Extracted from `retitle_fixed_windows`
/// so the label-to-key mapping is unit-testable without an `AppHandle`.
fn fixed_window_titles() -> [(&'static str, crate::i18n::Key); 6] {
  [
    ("workspace", crate::i18n::Key::Workspace),
    ("settings", crate::i18n::Key::SettingsTitle),
    ("about", crate::i18n::Key::About),
    ("acknowledgements", crate::i18n::Key::Acknowledgements),
    ("privacy", crate::i18n::Key::PrivacyPolicy),
    ("edition", crate::i18n::Key::FullFeatures),
  ]
}
/// Retitle the fixed-title singleton windows after a language change. Missing
/// windows are simply skipped.
pub fn retitle_fixed_windows(app: &AppHandle, locale: crate::i18n::Locale) {
  for (label, key) in fixed_window_titles() {
    if let Some(win) = app.get_webview_window(label) {
      let _ = win.set_title(crate::i18n::tr(locale, key));
    }
  }
}
/// Whether `label` names an open sticky window (`note-{uuid}`), as opposed to a
/// fixed singleton or a document window. Extracted so the retitle sweep's
/// selection logic is unit-testable without an `AppHandle`, the same way
/// `fixed_window_titles()` is — mirrors the prefix check `cascade_position`
/// already uses to count open stickies.
fn is_sticky_window_label(label: &str) -> bool {
  label.starts_with("note-")
}
/// Repaint every open non-sticky window's native background in the current
/// interface mode; macOS draws the title bar from it, not from the app theme.
#[cfg(target_os = "macos")]
pub fn refresh_chrome_background(app: &AppHandle) {
  let color = chrome_background(app);
  for (label, win) in app.webview_windows() {
    if !is_sticky_window_label(&label) {
      let _ = win.set_background_color(Some(color));
    }
  }
}
/// Retitle every open sticky window after a language change. Unlike the fixed
/// singleton windows above, a sticky's label is dynamic (`note-{uuid}`), so it
/// can't sit in `fixed_window_titles`'s static table — sweep the live window
/// list instead and match by prefix. Document windows are deliberately not
/// swept here: their title follows the active tab's file name and is owned by
/// the frontend, not this Rust-side title.
pub fn retitle_sticky_windows(app: &AppHandle, locale: crate::i18n::Locale) {
  let title = crate::i18n::tr(locale, crate::i18n::Key::StickyWindowTitle);
  for (label, window) in app.webview_windows() {
    if is_sticky_window_label(&label) {
      let _ = window.set_title(title);
    }
  }
}
/// A sticky whose text lives in a document tab (`convert_handoff`) has no window of
/// its own: the window of the tab is raised and told to switch to it, with the
/// event `convert-focus-tab { tab_id }`. False when the sticky is not handed off.
fn focus_handed_off(app: &AppHandle, store: &NoteStore, id: &str) -> bool {
  let Some(loc) = store.handed_off(id) else {
    return false;
  };
  if let Some(win) = app.get_webview_window(&loc.window) {
    reveal(&win);
    let _ = app.emit_to(
      loc.window.as_str(),
      "convert-focus-tab",
      serde_json::json!({ "tab_id": loc.tab_id }),
    );
  }
  true
}
/// Focus a sticky's window from the workspace list, recreating it from the store
/// when it is not currently open.
#[tauri::command(async)]
pub fn focus_note_window(
  app: AppHandle,
  store: State<NoteStore>,
  id: String,
) -> Result<(), String> {
  if focus_handed_off(&app, &store, &id) {
    return Ok(());
  }
  if let Some(win) = app.get_webview_window(&format!("note-{id}")) {
    reveal(&win);
    return Ok(());
  }
  if let Some(note) = store.get(&id) {
    create_sticky_window(&app, &note)?;
  }
  Ok(())
}
/// Validate a workspace sticky-row action. Only "save" and "close" cross into a
/// sticky window; any other payload is rejected before the emit.
fn validate_sticky_action(action: &str) -> Result<&str, String> {
  match action {
    "save" | "close" => Ok(action),
    _ => Err(format!("unknown sticky action: {action}")),
  }
}
/// Trigger a sticky's own save/close flow from the workspace list without
/// reimplementing either. Ensures the sticky window exists (recreating it from
/// the store when closed) and reveals it so any save dialog or confirm modal is
/// visible, then emits the action for StickyApp to run.
#[tauri::command(async)]
pub fn sticky_row_action(
  app: AppHandle,
  store: State<NoteStore>,
  id: String,
  action: String,
) -> Result<(), String> {
  let action = validate_sticky_action(&action)?;
  if focus_handed_off(&app, &store, &id) {
    return Ok(());
  }
  let label = format!("note-{id}");
  let win = match app.get_webview_window(&label) {
    Some(win) => win,
    None => {
      let note = store
        .get(&id)
        .ok_or_else(|| format!("no such note: {id}"))?;
      create_sticky_window(&app, &note)?;
      app
        .get_webview_window(&label)
        .ok_or_else(|| "sticky window creation failed".to_string())?
    }
  };
  reveal(&win);
  app
    .emit_to(label, "workspace-sticky-action", action)
    .map_err(|e| e.to_string())?;
  Ok(())
}
/// One open tab as reported by a document window. `tab_index` and `name` drive
/// the Dock menu; the rest (whether the tab has a saved path, its line ending,
/// encoding label, and syntax language) drive the Format/File menu checks and
/// enablement for the active tab. The extra fields default so any partial report
/// still deserializes.
#[derive(Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocTabInfo {
  pub tab_index: i64,
  // Read only by the macOS Dock menu and the Windows Jump List, both of which
  // are platform-gated; it still has to be deserialized everywhere so the
  // report's shape stays one thing across platforms.
  #[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
  pub name: String,
  #[serde(default)]
  pub has_path: bool,
  #[serde(default)]
  pub line_ending: String,
  #[serde(default)]
  pub encoding: String,
  #[serde(default)]
  pub language: Option<String>,
  #[serde(default)]
  pub read_only_table: bool,
}
/// The open tabs of a document window, plus which one is active.
#[derive(Default)]
pub struct DocWindowTabs {
  pub active: Option<i64>,
  pub tabs: Vec<DocTabInfo>,
}

impl DocWindowTabs {
  /// The active tab's info, if the reported active index matches a known tab.
  pub fn active_tab(&self) -> Option<&DocTabInfo> {
    let active = self.active?;
    self.tabs.iter().find(|t| t.tab_index == active)
  }
}
/// Open document tabs keyed by window group, reported live by each window. The
/// Dock menu lists these rather than the store so untitled tabs (never persisted)
/// still appear. A stale entry for a closed window is harmless: the Dock lists
/// only groups whose `doc-{group}` window is currently open.
#[derive(Default)]
pub struct OpenDocTabs(pub std::sync::Mutex<std::collections::HashMap<String, DocWindowTabs>>);
/// A document window reports its open tabs and active tab so the Dock menu can
/// list and mark them, and the app menu's Format/File items can track the active
/// tab. Re-applies the menu when the reporting window is the focused one, so a
/// line-ending / encoding / syntax / save change updates the checks immediately.
#[tauri::command]
pub fn report_doc_tabs(app: AppHandle, group: String, active: Option<i64>, tabs: Vec<DocTabInfo>) {
  app
    .state::<OpenDocTabs>()
    .0
    .lock()
    .unwrap()
    .insert(group.clone(), DocWindowTabs { active, tabs });
  crate::reapply_focus_menu_for_group(&app, &group);
  // The Windows Jump List lists open document tabs from this same live
  // report, same as the Dock menu; keep it current with every push.
  #[cfg(target_os = "windows")]
  crate::jumplist::rebuild(&app);
}
/// Focus a document window and ask it to switch to the tab at `tab_index`.
#[tauri::command]
pub fn focus_doc_tab(app: AppHandle, group: String, tab_index: i64) -> Result<(), String> {
  let label = format!("doc-{group}");
  if let Some(win) = app.get_webview_window(&label) {
    reveal(&win);
    let _ = app.emit_to(label, "workspace-switch-tab", tab_index);
  }
  Ok(())
}
/// From `groups`, return those whose document window (`doc-{group}`) is currently
/// open. The frontend open router uses this to tell a live window (focus it)
/// apart from an orphaned snapshot whose window is gone (adopt it).
#[tauri::command]
pub fn live_doc_groups(app: AppHandle, groups: Vec<String>) -> Vec<String> {
  let labels: Vec<String> = app.webview_windows().into_keys().collect();
  filter_live_groups(&labels, &groups)
}
/// Pure core of `live_doc_groups`: keep each group whose `doc-{group}` label is
/// present among the open window labels, preserving the input order.
fn filter_live_groups(labels: &[String], groups: &[String]) -> Vec<String> {
  groups
    .iter()
    .filter(|g| labels.iter().any(|l| *l == format!("doc-{g}")))
    .cloned()
    .collect()
}
/// Ask a document window to close the tab at `tab_index` from the workspace. The
/// window runs its own `requestCloseTab` flow, so a dirty tab still prompts.
#[tauri::command]
pub fn close_doc_tab(app: AppHandle, group: String, tab_index: i64) -> Result<(), String> {
  let label = format!("doc-{group}");
  if let Some(win) = app.get_webview_window(&label) {
    reveal(&win);
    let _ = app.emit_to(label, "workspace-close-tab", tab_index);
  }
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::validate_sticky_action;
  use super::{
    filter_live_groups, fixed_window_titles, is_sticky_window_label, DocTabInfo, DocWindowTabs,
  };

  #[test]
  fn a_handed_off_sticky_gets_no_window_of_its_own_from_either_entry_point() {
    let source = include_str!("windows.rs");
    for name in ["pub fn focus_note_window(", "pub fn sticky_row_action("] {
      let at = source.find(name).unwrap();
      let body = &source[at..];
      let body = &body[..body.find("\n}\n").unwrap()];
      let handed_off = body.find("focus_handed_off(").unwrap();
      let create = body.find("create_sticky_window(").unwrap();
      assert!(handed_off < create, "{name} looks before it creates");
    }
    // The decision itself is the store's.
    let at = source.find("fn focus_handed_off(").unwrap();
    assert!(source[at..].contains("store.handed_off(id)"));
  }

  #[test]
  fn a_sticky_opens_no_narrower_than_the_minimum() {
    assert_eq!(super::sticky_open_width(None), 280.0);
    assert_eq!(super::sticky_open_width(Some(200.0)), 280.0);
    assert_eq!(super::sticky_open_width(Some(300.0)), 300.0);
  }

  #[test]
  fn a_sticky_opens_no_shorter_than_the_minimum() {
    assert_eq!(super::sticky_open_height(None), 230.0);
    assert_eq!(
      super::sticky_open_height(Some(super::STICKY_MIN_HEIGHT - 1.0)),
      super::STICKY_MIN_HEIGHT
    );
    assert_eq!(super::sticky_open_height(Some(400.0)), 400.0);
  }

  #[test]
  fn a_document_window_opens_no_smaller_than_the_minimum() {
    let (w, h) = (super::DOC_MIN_WIDTH, super::DOC_MIN_HEIGHT);
    assert_eq!(super::document_open_size(w - 1.0, h - 1.0), (w, h));
    assert_eq!(super::document_open_size(w, h), (w, h));
    assert_eq!(
      super::document_open_size(w + 1.0, h + 1.0),
      (w + 1.0, h + 1.0)
    );
    assert_eq!(super::document_open_size(w - 1.0, h + 1.0), (w, h + 1.0));
  }

  #[test]
  fn the_document_window_is_built_at_a_size_no_smaller_than_the_minimum() {
    let source = include_str!("windows.rs");
    let at = source.find("fn build_document_window(").unwrap();
    let body = &source[at..];
    let body = &body[..body.find("\n}\n").unwrap()];
    assert!(body.contains(".min_inner_size(DOC_MIN_WIDTH, DOC_MIN_HEIGHT)"));
    assert!(body.contains("let size = document_open_size(width, height);"));
    assert!(body.contains(".inner_size(size.0, size.1)"));
    assert!(body.contains("fix_inner_size(&window, size);"));
  }

  #[test]
  fn the_sticky_window_is_built_at_a_size_no_smaller_than_the_minimum() {
    let source = include_str!("windows.rs");
    let at = source.find("pub fn create_sticky_window(").unwrap();
    let body = &source[at..];
    let body = &body[..body.find("\n}\n").unwrap()];
    assert!(body.contains(".min_inner_size(STICKY_MIN_WIDTH, STICKY_MIN_HEIGHT)"));
    assert!(body.contains("sticky_open_height(note.height)"));
  }

  #[test]
  fn a_new_document_window_uses_the_remembered_size_only_when_complete() {
    let mut s = crate::settings::AppSettings::default();
    assert_eq!(super::new_document_size(&s), (800.0, 600.0));
    s.document_width = Some(1000.0);
    assert_eq!(super::new_document_size(&s), (800.0, 600.0));
    s.document_width = None;
    s.document_height = Some(700.0);
    assert_eq!(super::new_document_size(&s), (800.0, 600.0));
    s.document_width = Some(1000.0);
    assert_eq!(super::new_document_size(&s), (1000.0, 700.0));
  }

  #[test]
  fn a_new_sticky_copies_the_focused_sticky_else_the_remembered_defaults() {
    let defaults = crate::settings::AppSettings {
      default_sticky_paper: "pink".into(),
      default_sticky_width: 300.0,
      default_sticky_height: 200.0,
      ..Default::default()
    };
    assert_eq!(
      super::sticky_template(Some((190.0, 150.0, "blue".into())), &defaults),
      (190.0, 150.0, "blue".to_string())
    );
    assert_eq!(
      super::sticky_template(None, &defaults),
      (300.0, 200.0, "pink".to_string())
    );
    let note = super::blank_sticky("n1".into(), 190.0, 150.0, "blue".into());
    assert_eq!(note.paper, "blue");
    assert_eq!(note.width, Some(190.0));
    assert_eq!(note.height, Some(150.0));
    assert_eq!(note.kind, "sticky");
  }

  #[test]
  fn a_new_sticky_takes_the_font_settings_in_the_full_edition_only() {
    let defaults = crate::settings::AppSettings::default();
    assert_eq!(super::new_sticky_format(&defaults, false), None);
    assert_eq!(super::new_sticky_format(&defaults, true), None);
    for (font, size) in [("Menlo", 13.0), ("", 18.0), ("Menlo", 18.0)] {
      let settings = crate::settings::AppSettings {
        sticky_font_family: font.into(),
        sticky_font_size: size,
        ..Default::default()
      };
      assert_eq!(super::new_sticky_format(&settings, true), None);
      let format = super::new_sticky_format(&settings, false).unwrap();
      assert_eq!(
        (format.font.as_str(), format.size, format.runs.len()),
        (font, size, 0)
      );
      assert!(!format.bold && !format.italic);
    }
    let source = include_str!("windows.rs");
    let body = &source[source.find("pub fn new_sticky(").unwrap()..];
    let body = &body[..body.find("\n}\n").unwrap()];
    assert!(body.contains("new_sticky_format(&settings, crate::edition::is_lite())"));
  }

  #[test]
  fn menu_item_tops_count_the_rows_they_sit_on() {
    // Seven items, one row.
    assert_eq!(super::distinct_rows(&[2, 2, 2, 2, 2, 2, 2]), 1);
    // The Spanish bar at the default width: five items, then two wrapped.
    assert_eq!(super::distinct_rows(&[2, 2, 2, 2, 2, 21, 21]), 2);
    // No menu bar at all still counts as fitting.
    assert_eq!(super::distinct_rows(&[]), 1);
  }

  #[test]
  fn a_short_client_area_is_asked_for_again_with_the_shortfall_added() {
    // The document window: asked for 639, the menu bar ate 20 of it.
    assert_eq!(super::next_size_request(639.0, 619.0, 639.0), Some(659.0));
    // The workspace wants 560 and its menu wraps to two rows, so it converges
    // in three: the whole 39px shortfall, then the single row the re-request
    // won back, then on target.
    assert_eq!(super::next_size_request(560.0, 521.0, 560.0), Some(599.0));
    assert_eq!(super::next_size_request(599.0, 579.5, 560.0), Some(579.5));
    assert_eq!(super::next_size_request(579.5, 560.0, 560.0), None);
  }

  #[test]
  fn a_client_area_already_on_target_is_left_alone() {
    assert_eq!(super::next_size_request(560.0, 560.0, 560.0), None);
    assert_eq!(super::next_size_request(560.0, 560.4, 560.0), None);
  }

  #[test]
  fn acknowledgements_label_maps_to_its_own_title_key() {
    let entry = fixed_window_titles()
      .into_iter()
      .find(|(label, _)| *label == "acknowledgements");
    assert_eq!(
      entry.map(|(_, key)| key),
      Some(crate::i18n::Key::Acknowledgements)
    );
  }

  #[test]
  fn the_edition_window_is_retitled_with_the_language() {
    let entry = fixed_window_titles()
      .into_iter()
      .find(|(label, _)| *label == "edition");
    assert_eq!(
      entry.map(|(_, key)| key),
      Some(crate::i18n::Key::FullFeatures)
    );
  }

  #[test]
  fn every_fixed_window_label_is_distinct() {
    let labels: Vec<&str> = fixed_window_titles().iter().map(|(l, _)| *l).collect();
    let mut sorted = labels.clone();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(labels.len(), sorted.len());
  }

  #[test]
  fn is_sticky_window_label_matches_only_the_note_prefix() {
    assert!(is_sticky_window_label("note-abc-123"));
    assert!(!is_sticky_window_label("doc-abc-123"));
    assert!(!is_sticky_window_label("workspace"));
    assert!(!is_sticky_window_label("settings"));
  }

  #[test]
  fn doc_tab_info_deserializes_full_report() {
    let json = r#"{"tabIndex":3,"name":"a.rs","hasPath":true,"lineEnding":"CRLF","encoding":"Big5","language":"Rust"}"#;
    let info: DocTabInfo = serde_json::from_str(json).unwrap();
    assert_eq!(info.tab_index, 3);
    assert_eq!(info.name, "a.rs");
    assert!(info.has_path);
    assert_eq!(info.line_ending, "CRLF");
    assert_eq!(info.encoding, "Big5");
    assert_eq!(info.language.as_deref(), Some("Rust"));
  }

  #[test]
  fn doc_tab_info_defaults_missing_menu_fields() {
    // An older/partial report (only the Dock fields) still deserializes, with the
    // menu fields defaulting: no path, empty line ending/encoding, no language.
    let info: DocTabInfo = serde_json::from_str(r#"{"tabIndex":0,"name":"x"}"#).unwrap();
    assert!(!info.has_path);
    assert_eq!(info.line_ending, "");
    assert_eq!(info.encoding, "");
    assert_eq!(info.language, None);
  }

  #[test]
  fn doc_tab_info_reads_the_read_only_table_flag() {
    let off: DocTabInfo = serde_json::from_str(r#"{"tabIndex":0,"name":"x"}"#).unwrap();
    assert!(!off.read_only_table);
    let on: DocTabInfo =
      serde_json::from_str(r#"{"tabIndex":0,"name":"x","readOnlyTable":true}"#).unwrap();
    assert!(on.read_only_table);
  }

  #[test]
  fn active_tab_matches_by_index_or_none() {
    let tabs = DocWindowTabs {
      active: Some(2),
      tabs: vec![
        DocTabInfo {
          tab_index: 1,
          name: "one".into(),
          has_path: false,
          line_ending: "LF".into(),
          encoding: "UTF-8".into(),
          language: None,
          read_only_table: false,
        },
        DocTabInfo {
          tab_index: 2,
          name: "two".into(),
          has_path: true,
          line_ending: "CRLF".into(),
          encoding: "Big5".into(),
          language: Some("Rust".into()),
          read_only_table: false,
        },
      ],
    };
    assert_eq!(tabs.active_tab().unwrap().name, "two");
    // No active index, or an index with no matching tab, yields None.
    let none = DocWindowTabs {
      active: None,
      tabs: tabs.tabs.clone(),
    };
    assert!(none.active_tab().is_none());
    let stale = DocWindowTabs {
      active: Some(99),
      tabs: tabs.tabs,
    };
    assert!(stale.active_tab().is_none());
  }

  #[test]
  fn accepts_known_actions() {
    assert_eq!(validate_sticky_action("save"), Ok("save"));
    assert_eq!(validate_sticky_action("close"), Ok("close"));
  }

  #[test]
  fn rejects_unknown_actions() {
    assert!(validate_sticky_action("delete").is_err());
    assert!(validate_sticky_action("").is_err());
  }

  #[test]
  fn live_groups_keeps_only_open_windows_in_order() {
    let labels = vec![
      "doc-g1".to_string(),
      "workspace".to_string(),
      "doc-g3".to_string(),
      "note-x".to_string(),
    ];
    let groups = vec!["g1".to_string(), "g2".to_string(), "g3".to_string()];
    // g2 has no doc window; g1 and g3 do, and input order is preserved.
    assert_eq!(filter_live_groups(&labels, &groups), vec!["g1", "g3"]);
  }

  #[test]
  fn live_groups_empty_when_no_doc_windows_match() {
    let labels = vec!["workspace".to_string(), "settings".to_string()];
    let groups = vec!["g1".to_string()];
    assert!(filter_live_groups(&labels, &groups).is_empty());
  }
}

#[cfg(test)]
mod window_command_threading_tests {
  // Reads the source because the failure is a deadlock, with nothing to assert
  // at runtime. Catches a dropped `(async)`, not a new command missing from the
  // list below — add one here when you add one there.
  const SOURCE: &str = include_str!("windows.rs");
  const MUST_RUN_OFF_THE_MAIN_THREAD: &[&str] = &[
    "new_sticky_note",
    "open_document_window",
    "launch_window_collapsing",
    "open_document_group",
    "show_workspace_window",
    "show_settings_window",
    "show_about_window",
    "show_acknowledgements_window",
    "show_privacy_window",
    "show_edition_window",
    "focus_note_window",
    "sticky_row_action",
  ];

  #[test]
  fn pin_on_top_decides_every_mode() {
    use super::pin_on_top;
    for detection in [true, false] {
      assert!(pin_on_top("top", None, None, detection, true));
      assert!(pin_on_top("top", None, None, detection, false));
      for mode in ["none", "bogus"] {
        assert!(!pin_on_top(mode, Some("a"), Some("a"), detection, true));
        assert!(!pin_on_top(mode, Some("a"), Some("a"), detection, false));
      }
      // An app pin never floats while lite, whatever the frontmost app is.
      assert!(!pin_on_top("app", Some("a"), Some("a"), detection, true));
      assert!(!pin_on_top("app", Some("a"), Some("b"), detection, true));
    }
    // Full edition with detection: float only for the bound app.
    assert!(pin_on_top("app", Some("a"), Some("a"), true, false));
    assert!(!pin_on_top("app", Some("a"), Some("b"), true, false));
    assert!(!pin_on_top("app", Some("a"), None, true, false));
    assert!(!pin_on_top("app", None, None, true, false));
    // Full edition without detection: permanent on-top.
    assert!(pin_on_top("app", Some("a"), Some("b"), false, false));
    assert!(pin_on_top("app", None, None, false, false));
  }

  #[test]
  fn building_a_sticky_never_propagates_an_opacity_failure() {
    // Guards the call site in `create_sticky_window` only; `set_window_opacity`
    // should propagate, the user asked for that change.
    let at = SOURCE
      .find("fn create_sticky_window")
      .expect("create_sticky_window no longer exists in windows.rs");
    let body = &SOURCE[at..];
    let call = body
      .find("apply_opacity(")
      .expect("create_sticky_window no longer applies opacity");
    let line_end = body[call..]
      .find('\n')
      .map(|i| call + i)
      .unwrap_or(body.len());
    let line = &body[call..line_end];
    assert!(
      !line.contains(")?"),
      "create_sticky_window must not propagate an opacity failure: the window \
       is already built and hidden, so returning strands it with its label \
       taken. Found: {line}"
    );
  }

  #[test]
  fn every_window_creating_command_is_async() {
    for name in MUST_RUN_OFF_THE_MAIN_THREAD {
      let needle = format!("pub fn {name}");
      let at = SOURCE
        .find(&needle)
        .unwrap_or_else(|| panic!("{name} is listed here but no longer exists in windows.rs"));
      let attribute = SOURCE[..at].trim_end();
      assert!(
        attribute.ends_with("#[tauri::command(async)]"),
        "{name} must be #[tauri::command(async)]: a blocking command that builds \
         a window deadlocks the Windows UI thread"
      );
    }
  }

  #[test]
  fn document_and_sticky_windows_may_read_the_clipboard() {
    // A paste of text from another app reads it in the page, which WebView2 only
    // allows without a prompt when the window is built with this.
    // Split so this test does not find itself.
    let builders: Vec<_> = SOURCE
      .match_indices(concat!("WebviewWindowBuilder", "::new(app, &label, url)"))
      .collect();
    assert_eq!(builders.len(), 2, "the sticky and the document window");
    for (at, _) in builders {
      let chain = &SOURCE[at..];
      let chain = &chain[..chain.find(';').unwrap()];
      assert!(
        chain.contains(".enable_clipboard_access()"),
        "a window built from a label must enable clipboard access: {chain}"
      );
    }
  }

  #[test]
  fn the_guard_would_notice_a_dropped_async() {
    // Proves the assertion above can fail, against a command not in the list.
    let at = SOURCE
      .find("pub fn set_window_opacity")
      .expect("set_window_opacity");
    let attribute = SOURCE[..at].trim_end();
    assert!(attribute.ends_with("#[tauri::command]"));
    assert!(!attribute.ends_with("#[tauri::command(async)]"));
  }
}

#[cfg(test)]
mod document_window_query_tests {
  use super::document_window_query;

  #[test]
  fn a_blank_window_asks_for_one_blank_tab() {
    let query = document_window_query("g1", None, None, None, true, false);
    assert_eq!(query, "index.html?mode=document&group=g1&blank=1");
  }

  #[test]
  fn restored_and_file_windows_never_ask_for_a_blank_tab() {
    assert!(!document_window_query("g1", None, None, Some(2), false, false).contains("blank"));
    assert!(
      !document_window_query("g1", Some("/a b.txt"), None, None, false, false).contains("blank")
    );
  }

  #[test]
  fn only_a_window_made_for_a_dropped_tab_asks_to_be_revealed_late() {
    let receiving = document_window_query("g1", None, Some("/proj"), None, false, true);
    assert_eq!(
      receiving,
      "index.html?mode=document&group=g1&project=%2Fproj&receive=1"
    );
    assert!(!document_window_query("g1", None, None, None, true, false).contains("receive"));
  }

  #[test]
  fn a_receiving_window_is_built_without_the_forced_reveal_and_with_no_window_tabs() {
    let source = include_str!("windows.rs");
    let at = source.find("fn build_document_window(").unwrap();
    let body = &source[at..];
    let body = &body[..body.find("\n}\n").unwrap()];
    assert!(body.contains("if !receive {\n    show_after_grace(window);"));
    assert!(body.contains("disallow_tabbing(&window)"));
    let at = source.find("fn disallow_tabbing(").unwrap();
    let body = &source[at..];
    let body = &body[..body.find("\n}\n").unwrap()];
    assert!(body.contains("NSWindowTabbingMode::Disallowed"));
    assert!(body.contains("run_on_main_thread"));
  }

  #[test]
  fn the_receiving_window_is_built_by_the_one_document_builder() {
    let source = include_str!("windows.rs");
    let at = source.find("pub fn open_receiving_document(").unwrap();
    let body = &source[at..];
    let body = &body[..body.find("\n}\n").unwrap()];
    assert!(body.contains("build_document_window("));
    assert!(!body.contains("WebviewWindowBuilder"));
  }
}
