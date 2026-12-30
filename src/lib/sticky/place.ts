// Copyright © 2026 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only
// Where the floating toolbar goes: above the caret line if it fits, else below,
// else on the roomier side moved inside the area. And where an open list goes,
// beside the row.

export const LIST_MAX_HEIGHT = 220;
/** Between the row and an open list. */
export const LIST_GAP = 2;
const GAP = 4;
export interface CaretRect {
  left: number;
  top: number;
  bottom: number;
}
export interface Placement {
  left: number;
  top: number;
}

export function placeTool(
  caret: CaretRect,
  size: { width: number; height: number },
  area: { width: number; height: number },
): Placement {
  const { height } = size;
  const clamp = (value: number, room: number): number =>
    Math.max(0, Math.min(value, room));
  const above = caret.top - GAP - height;
  let top = above;
  // With no room above, below fits only when it is the roomier side.
  if (above < 0 || above + height > area.height) {
    const roomier =
      caret.top >= area.height - caret.bottom ? above : caret.bottom + GAP;
    top = clamp(roomier, area.height - height);
  }
  return {
    left: clamp(caret.left - size.width / 2, area.width - size.width),
    top,
  };
}
/** `placeTool` in `box`, a part of the area, such as the text beside a panel.
 *  The caret, the box and the result are all in the area's coordinates. */
export function placeToolIn(
  caret: CaretRect,
  size: { width: number; height: number },
  box: { left: number; top: number; width: number; height: number },
): Placement {
  const at = placeTool(
    {
      left: caret.left - box.left,
      top: caret.top - box.top,
      bottom: caret.bottom - box.top,
    },
    size,
    box,
  );
  return { left: at.left + box.left, top: at.top + box.top };
}
export interface ListPlacement {
  left: number;
  side: 'below' | 'above';
  maxHeight: number;
}
/** A list beside the row: below if it has its full height there, else above if
 *  it has it there, else the roomier side. It never covers the row. No size of
 *  the drawn list goes in, so it cannot move itself. */
export function placeList(
  row: { top: number; height: number },
  buttonLeft: number,
  listWidth: number,
  area: { width: number; height: number },
): ListPlacement {
  const below = area.height - row.top - row.height - LIST_GAP;
  const above = row.top - LIST_GAP;
  const side =
    below >= LIST_MAX_HEIGHT || (above < LIST_MAX_HEIGHT && below >= above)
      ? 'below'
      : 'above';
  return {
    left: Math.max(0, Math.min(buttonLeft, area.width - listWidth)),
    side,
    maxHeight: Math.min(LIST_MAX_HEIGHT, side === 'below' ? below : above),
  };
}
