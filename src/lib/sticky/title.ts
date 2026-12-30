// Copyright © 2026 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only
// The line a note is listed by. The core's `sticky_label` has the same rule.

import { parseMarker } from './marker';
/** The first line, in the full version without its bullet or checkbox marker.
 *  A line that is only a marker is blank. */
export function stickyPreview(content: string, lite: boolean): string {
  const first = content.split('\n')[0] ?? '';
  const marker = lite ? null : parseMarker(first);
  return marker === null || marker.kind === 'number'
    ? first.trim()
    : first.slice(marker.length).trim();
}
