// Copyright © 2026 - 2027 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only

use crate::i18n::{self, Key, Locale};
use std::sync::Mutex;
use tauri::menu::{ContextMenu, Menu, MenuItem, PredefinedMenuItem};
use tauri::{AppHandle, Emitter, Manager};

/// The row payload from the last `popup_row_menu` call, stashed so the global
/// menu-event handler can echo it back with the chosen action. Only one context
/// menu can be open at a time, so a single slot is enough.
#[derive(Default)]
pub struct CtxPending(pub Mutex<Option<serde_json::Value>>);

/// Add a namespaced item to a menu builder's item list, localized to `locale`.
/// Ids are prefixed with `ctx:` so they can never collide with the app-menu or
/// tray ids.
fn item(
  app: &AppHandle,
  id: &str,
  key: Key,
  locale: Locale,
  accel: Option<&str>,
) -> Result<MenuItem<tauri::Wry>, String> {
  MenuItem::with_id(
    app,
    format!("ctx:{id}"),
    crate::escape_menu_label(i18n::tr(locale, key)),
    true,
    accel,
  )
  .map_err(|e| e.to_string())
}

/// One line of a tree context menu: an action id with its label key and
/// accelerator, or a separator.
#[derive(Debug, PartialEq, Eq)]
enum Entry {
  Item(&'static str, Key, Option<&'static str>),
  Sep,
}

/// The entries of a tree row menu, in order. `root` marks a project root
/// folder, `open_selected` swaps "Open" for "Open Selected Files" on a file,
/// and `can_paste` offers Paste. Groups that end up empty leave no separator.
fn tree_items(kind: &str, root: bool, open_selected: bool, can_paste: bool) -> Vec<Entry> {
  let paste = can_paste.then_some(Entry::Item("paste", Key::Paste, Some("CmdOrCtrl+V")));
  let copy_path = Entry::Item("copy-path", Key::CtxCopyPath, None);
  let show = Entry::Item("show-in-finder", Key::CtxShowInFinder, None);
  let new_file = Entry::Item("new-file", Key::CtxNewFile, None);
  let new_folder = Entry::Item("new-folder", Key::CtxNewFolder, None);
  let rename = Entry::Item("rename", Key::CtxRename, None);
  let delete = Entry::Item("delete", Key::CtxDelete, None);
  let cut_copy = [
    Entry::Item("cut", Key::Cut, Some("CmdOrCtrl+X")),
    Entry::Item("copy", Key::Copy, Some("CmdOrCtrl+C")),
  ];
  let groups: Vec<Vec<Entry>> = if kind == "tree-file" {
    let open = if open_selected {
      Entry::Item("open-selected", Key::CtxOpenSelected, None)
    } else {
      Entry::Item("open", Key::CtxOpen, None)
    };
    vec![
      vec![open],
      vec![new_file, rename],
      cut_copy
        .into_iter()
        .chain(paste)
        .chain([copy_path])
        .collect(),
      vec![delete, show],
    ]
  } else if root {
    // Roots represent the folder on disk: renaming would break the stored
    // project root, closing uses the existing × instead, and a root cannot
    // be dragged, so it cannot be cut or copied either.
    vec![
      vec![new_file, new_folder],
      paste.into_iter().chain([copy_path]).collect(),
      vec![show],
    ]
  } else {
    vec![
      vec![new_file, new_folder, rename],
      cut_copy
        .into_iter()
        .chain(paste)
        .chain([copy_path])
        .collect(),
      vec![delete, show],
    ]
  };
  let mut entries = Vec::new();
  for group in groups.into_iter().filter(|g| !g.is_empty()) {
    if !entries.is_empty() {
      entries.push(Entry::Sep);
    }
    entries.extend(group);
  }
  entries
}

/// Read a boolean payload flag, false when absent.
fn flag(payload: &serde_json::Value, name: &str) -> bool {
  payload.get(name).and_then(|v| v.as_bool()).unwrap_or(false)
}

/// Build the context menu for a workspace row `kind` in `locale`. `payload`
/// carries the row identity and the flags that shape the menu (`root` for tree
/// folders, an empty `file_path` for untitled documents).
fn build_menu(
  app: &AppHandle,
  locale: Locale,
  kind: &str,
  payload: &serde_json::Value,
) -> Result<Menu<tauri::Wry>, String> {
  match kind {
    "tree-folder" | "tree-file" => {
      // "Open Selected Files" applies when at least two files are selected
      // and this row is one of them; the frontend owns the path set and opens
      // them on the echoed action.
      let selection_count = payload
        .get("selectionCount")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
      let entries = tree_items(
        kind,
        flag(payload, "root"),
        selection_count >= 2 && flag(payload, "targetSelected"),
        flag(payload, "canPaste"),
      );
      let menu = Menu::new(app).map_err(|e| e.to_string())?;
      for entry in entries {
        match entry {
          Entry::Item(id, key, accel) => menu.append(&item(app, id, key, locale, accel)?),
          Entry::Sep => {
            menu.append(&PredefinedMenuItem::separator(app).map_err(|e| e.to_string())?)
          }
        }
        .map_err(|e| e.to_string())?;
      }
      Ok(menu)
    }
    "sticky" => {
      let save = item(app, "save-doc", Key::CtxSaveAsDoc, locale, None)?;
      let close = item(app, "close", Key::Close, locale, None)?;
      Menu::with_items(app, &[&save, &close]).map_err(|e| e.to_string())
    }
    "doc" => {
      let close = item(app, "close-tab", Key::CtxCloseTab, locale, None)?;
      let has_path = payload
        .get("file_path")
        .and_then(|v| v.as_str())
        .map(|s| !s.is_empty())
        .unwrap_or(false);
      if has_path {
        let show = item(app, "show-in-finder", Key::CtxShowInFinder, locale, None)?;
        Menu::with_items(app, &[&close, &show])
      } else {
        Menu::with_items(app, &[&close])
      }
      .map_err(|e| e.to_string())
    }
    other => Err(format!("unknown context-menu kind: {other}")),
  }
}

/// Build and pop up the native context menu for a workspace row at the cursor,
/// stashing `payload` so the chosen item routes back to the frontend.
#[tauri::command]
pub fn popup_row_menu(
  app: AppHandle,
  window: tauri::Window,
  kind: String,
  payload: serde_json::Value,
) -> Result<(), String> {
  // Read the current locale at popup time so the menu always matches the
  // active language, no rebuild bookkeeping needed.
  let locale = i18n::current_locale(&crate::settings::app_settings(&app).language);
  let menu = build_menu(&app, locale, &kind, &payload)?;
  *app.state::<CtxPending>().0.lock().unwrap() = Some(payload);
  // `popup` (no position) opens at the current cursor, which is exactly where
  // the frontend contextmenu event fired.
  menu.popup(window).map_err(|e| e.to_string())
}

/// Route a `ctx:*` menu selection: pair the action with the stashed row payload
/// and emit `ctx-action` to the workspace window, which owns every row handler.
pub fn route_ctx_event(app: &AppHandle, id: &str) {
  let Some(action) = id.strip_prefix("ctx:") else {
    return;
  };
  let payload = app.state::<CtxPending>().0.lock().unwrap().take();
  let _ = app.emit_to(
    "workspace",
    "ctx-action",
    serde_json::json!({ "action": action, "payload": payload }),
  );
}

#[cfg(test)]
mod tests {
  use super::*;

  fn ids(entries: &[Entry]) -> Vec<&'static str> {
    entries
      .iter()
      .map(|e| match e {
        Entry::Item(id, _, _) => *id,
        Entry::Sep => "-",
      })
      .collect()
  }

  #[test]
  fn file_menu_order() {
    assert_eq!(
      ids(&tree_items("tree-file", false, false, false)),
      [
        "open",
        "-",
        "new-file",
        "rename",
        "-",
        "cut",
        "copy",
        "copy-path",
        "-",
        "delete",
        "show-in-finder"
      ]
    );
    assert_eq!(
      ids(&tree_items("tree-file", false, true, true)),
      [
        "open-selected",
        "-",
        "new-file",
        "rename",
        "-",
        "cut",
        "copy",
        "paste",
        "copy-path",
        "-",
        "delete",
        "show-in-finder"
      ]
    );
  }

  #[test]
  fn folder_menu_order() {
    assert_eq!(
      ids(&tree_items("tree-folder", false, false, false)),
      [
        "new-file",
        "new-folder",
        "rename",
        "-",
        "cut",
        "copy",
        "copy-path",
        "-",
        "delete",
        "show-in-finder"
      ]
    );
    assert_eq!(
      ids(&tree_items("tree-folder", false, false, true)),
      [
        "new-file",
        "new-folder",
        "rename",
        "-",
        "cut",
        "copy",
        "paste",
        "copy-path",
        "-",
        "delete",
        "show-in-finder"
      ]
    );
  }

  #[test]
  fn root_menu_has_no_cut_copy_rename_or_delete() {
    assert_eq!(
      ids(&tree_items("tree-folder", true, false, false)),
      [
        "new-file",
        "new-folder",
        "-",
        "copy-path",
        "-",
        "show-in-finder"
      ]
    );
    assert_eq!(
      ids(&tree_items("tree-folder", true, false, true)),
      [
        "new-file",
        "new-folder",
        "-",
        "paste",
        "copy-path",
        "-",
        "show-in-finder"
      ]
    );
  }

  #[test]
  fn only_cut_copy_and_paste_carry_a_key() {
    for kind in ["tree-file", "tree-folder"] {
      for root in [false, true] {
        for open_selected in [false, true] {
          for can_paste in [false, true] {
            for entry in tree_items(kind, root, open_selected, can_paste) {
              if let Entry::Item(id, _, accel) = entry {
                let want = match id {
                  "cut" => Some("CmdOrCtrl+X"),
                  "copy" => Some("CmdOrCtrl+C"),
                  "paste" => Some("CmdOrCtrl+V"),
                  _ => None,
                };
                assert_eq!(accel, want, "{kind} {id}");
              }
            }
          }
        }
      }
    }
  }

  #[test]
  fn paste_only_with_can_paste_and_separators_are_clean() {
    for kind in ["tree-file", "tree-folder"] {
      for root in [false, true] {
        for open_selected in [false, true] {
          for can_paste in [false, true] {
            let got = ids(&tree_items(kind, root, open_selected, can_paste));
            assert_eq!(got.contains(&"paste"), can_paste);
            assert_ne!(got.first(), Some(&"-"));
            assert_ne!(got.last(), Some(&"-"));
            assert!(!got.windows(2).any(|w| w == ["-", "-"]));
          }
        }
      }
    }
  }
}
