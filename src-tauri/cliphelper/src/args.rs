// Copyright © 2026 - 2027 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only
//! What the helper was asked to do, read from its raw arguments.
use std::ffi::OsString;
use std::path::Path;

pub enum Route<'a> {
  Release,
  Serve(&'a Path),
  Bad,
}
/// The clip path is kept byte for byte: the helper opens that file.
pub fn route(args: &[OsString]) -> Route<'_> {
  match args {
    [one] if one == "release" => Route::Release,
    [one] => Route::Serve(Path::new(one)),
    _ => Route::Bad,
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn args(items: &[&str]) -> Vec<OsString> {
    items.iter().map(OsString::from).collect()
  }

  #[test]
  fn release_is_recognised() {
    assert!(matches!(route(&args(&["release"])), Route::Release));
  }

  #[test]
  fn one_path_is_served() {
    let list = args(&["clip.txt"]);
    match route(&list) {
      Route::Serve(p) => assert_eq!(p, Path::new("clip.txt")),
      _ => panic!("expected Serve"),
    }
  }

  #[test]
  fn any_other_count_is_bad() {
    assert!(matches!(route(&args(&[])), Route::Bad));
    assert!(matches!(route(&args(&["a", "b"])), Route::Bad));
  }

  #[test]
  #[cfg(any(unix, windows))]
  fn an_invalid_path_is_kept_exactly() {
    #[cfg(unix)]
    let bad = {
      use std::os::unix::ffi::OsStrExt;
      std::ffi::OsStr::from_bytes(b"a\xffb").to_os_string()
    };
    #[cfg(windows)]
    let bad = {
      use std::os::windows::ffi::OsStringExt;
      OsString::from_wide(&[0x61, 0xD800, 0x62])
    };
    let list = vec![bad.clone()];
    match route(&list) {
      Route::Serve(p) => assert_eq!(p.as_os_str(), bad.as_os_str()),
      _ => panic!("expected Serve"),
    }
  }

  #[test]
  fn the_windows_entry_point_reads_raw_arguments() {
    let source = include_str!("win.rs");
    let at = source.find("pub fn run()").unwrap();
    let body = &source[at..];
    let body = &body[..body.find("\n}\n").unwrap()];
    assert!(body.contains("std::env::args_os()"));
    assert!(body.contains("route(&args)"));
    assert!(!source.contains(concat!("std::env::", "args()")));
  }
}
