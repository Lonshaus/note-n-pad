// Copyright © 2026 - 2027 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only
// Pure label/reference rules shared by the macOS Dock menu (`dock.rs`) and the
// Windows Jump List (`jumplist.rs`). Split out of `dock.rs` so the Windows-only
// module can reuse them without depending on a macOS-only module, and so the
// two menus never drift into different label rules.

/// Max characters kept from a sticky's first line in its menu label. Longer
/// lines are cut here and marked with a trailing ellipsis to bound menu width.
/// Both consumers are platform-gated, so on any other target this really is
/// unused; the exemption is conditional rather than blanket so a future item
/// that is dead everywhere still gets reported.
#[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
const STICKY_LABEL_MAX: usize = 40;

/// A line without its bullet or checkbox marker, trimmed. The page's
/// `stickyPreview` has the same rule.
#[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
fn without_marker(line: &str) -> &str {
  let indented = line.trim_start_matches([' ', '\t']);
  ["- [ ] ", "- [x] ", "- [X] ", "- "]
    .iter()
    .find_map(|marker| indented.strip_prefix(marker))
    .unwrap_or(line)
    .trim()
}

/// Derive a sticky's menu label from its content: the first non-blank line,
/// trimmed and cut to `STICKY_LABEL_MAX` characters (counted by char, never
/// splitting a multi-byte character). A wholly blank sticky uses `blank`. The
/// full edition leaves bullet and checkbox markers out, so a line that is only
/// a marker is blank.
#[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
pub fn sticky_label(content: &str, blank: &str, lite: bool) -> String {
  let first = if lite {
    content.trim_start().lines().next().unwrap_or("").trim()
  } else {
    content
      .lines()
      .map(without_marker)
      .find(|line| !line.is_empty())
      .unwrap_or("")
  };
  if first.is_empty() {
    return blank.to_string();
  }
  if first.chars().count() > STICKY_LABEL_MAX {
    let cut: String = first.chars().take(STICKY_LABEL_MAX).collect();
    format!("{cut}…")
  } else {
    first.to_string()
  }
}

/// Encode a document tab reference (group + tab index) for a Dock menu item's
/// represented object. The group is a UUID, so a tab separator is unambiguous.
// Used by dock.rs on macOS only; the Windows Jump List passes group and tab
// index as separate argv tokens instead, so this is unused elsewhere.
#[allow(dead_code)]
pub fn doc_ref(group: &str, tab_index: i64) -> String {
  format!("{group}\t{tab_index}")
}

/// Parse a `doc_ref` string back into its group and tab index.
#[allow(dead_code)]
pub fn parse_doc_ref(s: &str) -> Option<(String, i64)> {
  let (group, idx) = s.split_once('\t')?;
  Some((group.to_string(), idx.parse().ok()?))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn label_uses_first_nonblank_line_trimmed() {
    assert_eq!(
      sticky_label("  hello world  \nsecond", "BLANK", false),
      "hello world"
    );
  }

  #[test]
  fn label_skips_leading_blank_lines() {
    assert_eq!(sticky_label("\n\n  title\nbody", "BLANK", false), "title");
  }

  #[test]
  fn label_blank_content_uses_fallback() {
    assert_eq!(sticky_label("   \n\t\n", "BLANK", false), "BLANK");
    assert_eq!(sticky_label("", "BLANK", false), "BLANK");
  }

  #[test]
  fn label_truncates_long_first_line_with_ellipsis() {
    let line = "x".repeat(50);
    let out = sticky_label(&line, "BLANK", false);
    assert_eq!(out.chars().count(), STICKY_LABEL_MAX + 1);
    assert!(out.ends_with('…'));
  }

  #[test]
  fn label_counts_chars_not_bytes() {
    // Multi-byte characters must be cut on a char boundary, counted by char.
    let line = "あ".repeat(50);
    let out = sticky_label(&line, "BLANK", false);
    assert_eq!(out.chars().count(), STICKY_LABEL_MAX + 1);
    assert!(out.ends_with('…'));
  }

  #[test]
  fn label_drops_a_bullet_or_checkbox_marker_in_the_full_edition_only() {
    for (content, full, free) in [
      ("- milk", "milk", "- milk"),
      ("  - milk", "milk", "- milk"),
      ("- [ ] eggs", "eggs", "- [ ] eggs"),
      ("- [x] eggs", "eggs", "- [x] eggs"),
      ("\t- [X] eggs", "eggs", "- [X] eggs"),
      ("1. bread", "1. bread", "1. bread"),
      ("2) bread", "2) bread", "2) bread"),
      ("-5 degrees", "-5 degrees", "-5 degrees"),
      ("- [ ]", "[ ]", "- [ ]"),
      ("- \nsecond", "second", "-"),
      ("- [ ] \n\nsecond", "second", "- [ ]"),
      ("- [x] ", "BLANK", "- [x]"),
      ("\n  plain  \nmore", "plain", "plain"),
    ] {
      assert_eq!(sticky_label(content, "BLANK", false), full, "{content:?}");
      assert_eq!(sticky_label(content, "BLANK", true), free, "{content:?}");
    }
  }

  #[test]
  fn both_menus_tell_the_label_the_edition() {
    for source in [include_str!("dock.rs"), include_str!("jumplist.rs")] {
      let squeezed: String = source.split_whitespace().collect();
      let call = squeezed.split("sticky_label(&note.content,blank,").nth(1);
      assert!(call.is_some_and(|rest| rest.starts_with("crate::edition::is_lite()")));
    }
  }

  #[test]
  fn doc_ref_roundtrips() {
    assert_eq!(
      parse_doc_ref(&doc_ref("group-uuid", 7)),
      Some(("group-uuid".to_string(), 7))
    );
    assert_eq!(parse_doc_ref("no-separator"), None);
  }
}
