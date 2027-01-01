// Copyright © 2026 - 2027 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only
// An optional name variant: a package may carry `variant/name-variant.json`
// beside its resources to show another app name wherever a text holds `{app}`.
// Without the file the name is the base name.
use serde::Deserialize;
use std::path::Path;
use std::sync::OnceLock;
use tauri::{AppHandle, Manager};

/// The name the app has without a variant. Equals `productName` in `tauri.conf.json`.
pub const BASE_NAME: &str = "Note&Pad";

/// What a text holds where the app's name belongs.
pub const PLACEHOLDER: &str = "{app}";

#[derive(Debug, Deserialize)]
pub struct NameVariant {
  name: String,
}

static VARIANT: OnceLock<Option<NameVariant>> = OnceLock::new();

pub fn global() -> Option<&'static NameVariant> {
  VARIANT.get().and_then(Option::as_ref)
}

/// Read the variant once. Call before any text that names the app is built.
pub fn init_variant(app: &AppHandle) {
  let variant = app
    .path()
    .resource_dir()
    .ok()
    .and_then(|dir| load_variant(&dir));
  let _ = VARIANT.set(variant);
}

/// The variant in `<resource_dir>/variant/name-variant.json`. A missing file is
/// the normal case; an unreadable or invalid one is reported once.
pub fn load_variant(resource_dir: &Path) -> Option<NameVariant> {
  let path = resource_dir.join("variant").join("name-variant.json");
  let text = match std::fs::read_to_string(&path) {
    Ok(text) => text,
    Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
    Err(e) => {
      log::warn!("name variant: could not read {}: {e}", path.display());
      return None;
    }
  };
  match serde_json::from_str::<NameVariant>(&text) {
    Ok(variant) if !variant.name.trim().is_empty() => Some(variant),
    Ok(_) => {
      log::warn!("name variant: {} has an empty name", path.display());
      None
    }
    Err(e) => {
      log::warn!("name variant: {} is not valid: {e}", path.display());
      None
    }
  }
}

pub fn display_name(v: Option<&NameVariant>) -> &str {
  v.map_or(BASE_NAME, |v| v.name.as_str())
}

/// `name` as shown where the app explains itself: followed by the base name
/// when it is another one.
pub fn full_name(name: &str) -> String {
  if name == BASE_NAME {
    name.to_string()
  } else {
    format!("{name} ({BASE_NAME})")
  }
}

/// Stand in for `init_variant` in a test process that runs nothing else.
#[cfg(test)]
pub fn set_for_test(name: &str) {
  let _ = VARIANT.set(Some(NameVariant {
    name: name.to_string(),
  }));
}

#[tauri::command]
pub fn name_variant_ui() -> String {
  display_name(global()).to_string()
}

#[cfg(test)]
mod tests {
  use super::*;

  fn variant_json(name: &str) -> String {
    format!(r#"{{"name":"{name}"}}"#)
  }

  fn write_variant(dir: &Path, text: &str) {
    std::fs::create_dir_all(dir.join("variant")).unwrap();
    std::fs::write(dir.join("variant").join("name-variant.json"), text).unwrap();
  }

  #[test]
  fn a_present_file_loads() {
    let dir = tempfile::tempdir().unwrap();
    write_variant(dir.path(), &variant_json("Other"));
    let v = load_variant(dir.path()).unwrap();
    assert_eq!(v.name, "Other");
    assert_eq!(display_name(Some(&v)), "Other");
  }

  #[test]
  fn a_file_that_also_holds_texts_still_loads() {
    let dir = tempfile::tempdir().unwrap();
    write_variant(
      dir.path(),
      r#"{"name":"Other","rust":{"en":{"About":"About Other"}},"ui":{"en":{"k":"v"}}}"#,
    );
    assert_eq!(load_variant(dir.path()).unwrap().name, "Other");
  }

  #[test]
  fn a_missing_file_is_none() {
    let dir = tempfile::tempdir().unwrap();
    assert!(load_variant(dir.path()).is_none());
    std::fs::create_dir_all(dir.path().join("variant")).unwrap();
    assert!(load_variant(dir.path()).is_none());
  }

  #[test]
  fn a_malformed_file_is_none() {
    let dir = tempfile::tempdir().unwrap();
    write_variant(dir.path(), "{ not json");
    assert!(load_variant(dir.path()).is_none());
    write_variant(dir.path(), r#"{"rust":{}}"#);
    assert!(load_variant(dir.path()).is_none());
  }

  #[test]
  fn an_empty_name_is_none() {
    let dir = tempfile::tempdir().unwrap();
    write_variant(dir.path(), &variant_json(""));
    assert!(load_variant(dir.path()).is_none());
    write_variant(dir.path(), &variant_json("  "));
    assert!(load_variant(dir.path()).is_none());
  }

  #[test]
  fn the_full_name_adds_the_base_name_to_another_one_only() {
    assert_eq!(display_name(None), BASE_NAME);
    assert_eq!(full_name(BASE_NAME), "Note&Pad");
    assert_eq!(full_name("Memo&Pin"), "Memo&Pin (Note&Pad)");
  }

  #[test]
  fn the_base_name_is_the_product_name() {
    let conf =
      std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("tauri.conf.json"))
        .unwrap();
    let conf: serde_json::Value = serde_json::from_str(&conf).unwrap();
    assert_eq!(conf["productName"], BASE_NAME);
  }
}
