// Copyright © 2026 - 2027 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only

/** Rust `fs_ops::stage` refuses to write over a file the user may not write to
 *  with this exact error string, reaching every save path (ordinary save,
 *  `windowed_save`, `splice_file`) (protocol value, matches the Rust
 *  `fs_ops::READ_ONLY_DESTINATION` constant).
 *
 *  Its own module rather than `documentWindow.svelte.ts`, where it used to
 *  live: the sticky window needs it too, and that module ends in a
 *  `new DocumentWindowState()` the sticky bundle would then carry for the sake
 *  of one string. */
export const READ_ONLY_DESTINATION = 'read-only-destination';

/** `read_file_auto`, `read_file_as` and `read_range` answer with exactly this
 *  when the path does not exist; any other read error keeps its message
 *  (protocol value, matches the Rust `fs_ops::FILE_NOT_FOUND` constant). */
export const FILE_NOT_FOUND = 'file-not-found';

/** Why the core could not load one file in a data folder. Matches the Rust
 *  `fs_ops::SkipReason`; the wording for each case lives in the locales. */
export type SkipReason =
  | 'notJson'
  | 'unreadable'
  | 'unparsable'
  | 'invalid'
  | 'foreignId'
  | 'duplicateId';

/** One file a loader passed over, as the core reports it. The file name is all
 *  that crosses: every action offered on it goes back through a command that
 *  resolves the folder itself (Rust `data_files`). */
export interface SkippedFile {
  name: string;
  reason: SkipReason;
}

/** What a list command returns: what loaded, and what did not. */
export interface Loaded<T> {
  items: T[];
  skipped: SkippedFile[];
}

/** Which data folder a `SkippedFile` came from, for `delete_data_file` and
 *  `reveal_data_file`. Matches the Rust `data_files::DataKind`. */
export type DataKind = 'snapshots' | 'themes' | 'locales';

/** What every refusal a removed feature gives in lite ends with (Rust
 *  `edition::LITE_REFUSAL`, which a test ties to this value). It tells a
 *  refusal the edition caused from one about the file. */
export const LITE_REFUSAL = 'is not available in the Lite edition';

/** Whether `error` (a command's rejection) is the Lite edition's refusal. */
export function isLiteRefusal(error: unknown): boolean {
  return String(error).includes(LITE_REFUSAL);
}
