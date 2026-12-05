// Copyright © 2026 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only
// An optional name variant: a package may carry `variant/name-variant.json`
// beside its resources to show another app name in the texts that name the app.
// Without the file every output is the base text.
use crate::i18n::{self, Key, Locale};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use tauri::{AppHandle, Manager};

/// The name the app has without a variant. Equals `productName` in `tauri.conf.json`.
pub const BASE_NAME: &str = "Note&Pad";

/// The native texts a variant may replace, by the name used in the file.
pub const NAMED_KEYS: [(&str, Key); 4] = [
  ("About", Key::About),
  ("Quit", Key::Quit),
  ("Documentation", Key::Documentation),
  ("WebView2MissingBody", Key::WebView2MissingBody),
];

/// Locale ids in `i18n.rs` table order.
pub const LOCALE_IDS: [(&str, Locale); 15] = [
  ("zh-TW", Locale::ZhTw),
  ("zh-CN", Locale::ZhCn),
  ("ja", Locale::Ja),
  ("en", Locale::En),
  ("ru", Locale::Ru),
  ("es", Locale::Es),
  ("pt-BR", Locale::PtBr),
  ("de", Locale::De),
  ("fr", Locale::Fr),
  ("ko", Locale::Ko),
  ("pl", Locale::Pl),
  ("tr", Locale::Tr),
  ("it", Locale::It),
  ("th", Locale::Th),
  ("vi", Locale::Vi),
];

type TextMap = HashMap<String, HashMap<String, String>>;

#[derive(Debug, Deserialize)]
pub struct NameVariant {
  name: String,
  #[serde(default)]
  rust: TextMap,
  #[serde(default)]
  ui: TextMap,
}

/// What the frontend needs: the name, the variant's UI texts, and the seed
/// value of each of those keys (the "unedited" test for a stored locale).
#[derive(Debug, Serialize)]
pub struct NameVariantUi {
  name: String,
  ui: TextMap,
  base: TextMap,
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

fn locale_id(locale: Locale) -> &'static str {
  LOCALE_IDS
    .iter()
    .find(|(_, l)| *l == locale)
    .map_or("en", |(id, _)| id)
}

/// The variant's text for `key` in `locale`, else the base text.
pub fn lookup(v: Option<&NameVariant>, locale: Locale, key: Key) -> &str {
  v.and_then(|v| {
    let (name, _) = NAMED_KEYS.iter().find(|(_, k)| *k == key)?;
    v.rust.get(locale_id(locale))?.get(*name)
  })
  .map_or_else(|| i18n::base_text(locale, key), String::as_str)
}

/// Where the privacy documents are read from: the variant's own when it ships
/// an English one, else the bundled ones.
pub fn privacy_dir(v: Option<&NameVariant>, resource_dir: &Path) -> PathBuf {
  let own = resource_dir.join("variant").join("privacy");
  if v.is_some() && own.join("en.md").is_file() {
    own
  } else {
    resource_dir.join("privacy")
  }
}

/// For each seed file `<id>.json` in `locales_dir`, its value of each key in
/// `ui_keys` that it holds.
pub fn seed_base(locales_dir: &Path, ui_keys: &[String]) -> TextMap {
  let mut out = TextMap::new();
  let Ok(entries) = std::fs::read_dir(locales_dir) else {
    return out;
  };
  for entry in entries.flatten() {
    let path = entry.path();
    if path.extension().and_then(|e| e.to_str()) != Some("json") {
      continue;
    }
    let Some(id) = path.file_stem().and_then(|s| s.to_str()) else {
      continue;
    };
    let Ok(text) = std::fs::read_to_string(&path) else {
      continue;
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
      continue;
    };
    let strings = value.get("strings");
    let held = ui_keys
      .iter()
      .filter_map(|key| {
        let text = strings?.get(key)?.as_str()?;
        Some((key.clone(), text.to_string()))
      })
      .collect();
    out.insert(id.to_string(), held);
  }
  out
}

#[tauri::command]
pub fn name_variant_ui(app: AppHandle) -> NameVariantUi {
  let Some(v) = global() else {
    return NameVariantUi {
      name: BASE_NAME.to_string(),
      ui: TextMap::new(),
      base: TextMap::new(),
    };
  };
  let keys: BTreeSet<&String> = v.ui.values().flat_map(HashMap::keys).collect();
  let keys: Vec<String> = keys.into_iter().cloned().collect();
  let base = crate::locale_store::resource_locales_dir(&app)
    .map(|dir| seed_base(&dir, &keys))
    .unwrap_or_default();
  NameVariantUi {
    name: v.name.clone(),
    ui: v.ui.clone(),
    base,
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::collections::HashSet;

  fn variant_json(name: &str) -> String {
    format!(
      r#"{{"name":"{name}","rust":{{"en":{{"About":"About {name}"}},"ja":{{"Quit":"Quit {name} ja"}}}},"ui":{{"en":{{"skipped.windowHint":"hint {name}"}}}}}}"#
    )
  }

  fn write_variant(dir: &Path, text: &str) {
    std::fs::create_dir_all(dir.join("variant")).unwrap();
    std::fs::write(dir.join("variant").join("name-variant.json"), text).unwrap();
  }

  fn sample() -> NameVariant {
    serde_json::from_str(&variant_json("Other")).unwrap()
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
  fn lookup_gives_the_variant_text_for_held_keys_only() {
    let v = sample();
    assert_eq!(lookup(Some(&v), Locale::En, Key::About), "About Other");
    assert_eq!(lookup(Some(&v), Locale::Ja, Key::Quit), "Quit Other ja");
    // Held for another locale, or not held at all: the base text.
    assert_eq!(
      lookup(Some(&v), Locale::En, Key::Quit),
      i18n::base_text(Locale::En, Key::Quit)
    );
    assert_eq!(
      lookup(Some(&v), Locale::De, Key::About),
      i18n::base_text(Locale::De, Key::About)
    );
    assert_eq!(
      lookup(Some(&v), Locale::En, Key::Settings),
      i18n::base_text(Locale::En, Key::Settings)
    );
  }

  #[test]
  fn without_a_variant_every_named_key_is_the_base_text() {
    assert_eq!(display_name(None), BASE_NAME);
    for (_, locale) in LOCALE_IDS {
      for (_, key) in NAMED_KEYS {
        assert_eq!(lookup(None, locale, key), i18n::base_text(locale, key));
      }
    }
  }

  #[test]
  fn locale_ids_match_resolve_locale_and_cover_every_locale() {
    let mut seen = HashSet::new();
    for (id, locale) in LOCALE_IDS {
      assert_eq!(i18n::resolve_locale(id, None), locale, "{id}");
      assert_eq!(locale_id(locale), id);
      assert!(seen.insert(id), "{id} is listed twice");
    }
  }

  #[test]
  fn named_keys_use_the_enum_variant_names() {
    for (name, key) in NAMED_KEYS {
      assert_eq!(format!("{key:?}"), name);
    }
  }

  #[test]
  fn the_privacy_dir_follows_the_variant_only_when_it_ships_english() {
    let dir = tempfile::tempdir().unwrap();
    let v = sample();
    let base = dir.path().join("privacy");
    let own = dir.path().join("variant").join("privacy");
    assert_eq!(privacy_dir(Some(&v), dir.path()), base);
    std::fs::create_dir_all(&own).unwrap();
    std::fs::write(own.join("ja.md"), "x").unwrap();
    assert_eq!(privacy_dir(Some(&v), dir.path()), base);
    std::fs::write(own.join("en.md"), "x").unwrap();
    assert_eq!(privacy_dir(Some(&v), dir.path()), own);
    // Documents without a variant file are not a variant.
    assert_eq!(privacy_dir(None, dir.path()), base);
  }

  #[test]
  fn seed_base_returns_every_seed_value_of_the_asked_keys() {
    let locales = Path::new(env!("CARGO_MANIFEST_DIR"))
      .join("resources")
      .join("locales");
    let keys: Vec<String> = [
      "skipped.windowHint",
      "settings.general.snapshotMoveBody",
      "acknowledgements.intro",
    ]
    .map(String::from)
    .to_vec();
    let got = seed_base(&locales, &keys);
    let mut ids = 0;
    for entry in std::fs::read_dir(&locales).unwrap().flatten() {
      let path = entry.path();
      if path.extension().and_then(|e| e.to_str()) != Some("json") {
        continue;
      }
      let id = path.file_stem().unwrap().to_str().unwrap().to_string();
      let file: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
      let held = got.get(&id).unwrap_or_else(|| panic!("{id} is missing"));
      for key in &keys {
        let expected = file["strings"][key.as_str()].as_str().unwrap();
        let actual = held.get(key).map(String::as_str);
        assert!(actual == Some(expected), "{id}: {key} differs");
      }
      ids += 1;
    }
    assert_eq!(ids, 12);
    assert_eq!(got.len(), 12);
  }

  #[test]
  fn seed_base_skips_keys_a_seed_does_not_hold() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
      dir.path().join("xx.json"),
      r#"{"id":"xx","strings":{"a":"1"}}"#,
    )
    .unwrap();
    std::fs::write(dir.path().join("yy.txt"), r#"{"strings":{"a":"2"}}"#).unwrap();
    let got = seed_base(dir.path(), &["a".to_string(), "b".to_string()]);
    assert_eq!(got.len(), 1);
    assert_eq!(got["xx"].len(), 1);
    assert_eq!(got["xx"]["a"], "1");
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
