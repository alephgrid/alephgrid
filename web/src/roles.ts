// U.04a / U.T05: commands a space role does not allow are disabled where they are offered, with
// the reason, while the server still refuses them (docs/DESIGN.md, screen states).

import type { SpaceRole } from "./protocol";
import type { MenuItem } from "./ui";

/** Why a viewer cannot use a command that changes the workbook. */
export const VIEW_ONLY = "View only";

/** Roles that change nothing: viewers, commenters (who only add comments) and auditors (who also export evidence). */
export function readOnly(role: SpaceRole | null | undefined): boolean {
  return role === "viewer" || role === "auditor" || role === "commenter";
}

/** What someone who cannot change the workbook can do in it, as the badge and the menus say it. */
export function readerWords(role: SpaceRole | null | undefined, version: boolean): { badge: string; about: string; reason: string } {
  return version ? { badge: "Saved version", about: "A saved version cannot be changed", reason: "Saved version" }
    : role === "commenter" ? { badge: "Can comment", about: "You can view this workbook and comment on it, not change it", reason: "You can only comment" }
    : { badge: "View only", about: "You can view this workbook, not change it", reason: VIEW_ONLY };
}

/** Roles that may write comments. */
export function canComment(role: SpaceRole | null | undefined): boolean {
  return !role || role === "commenter" || role === "editor" || role === "owner";
}

/** Roles that may export evidence packs: owners and auditors. */
export function canAudit(role: SpaceRole | null | undefined): boolean {
  return role === "owner" || role === "auditor";
}

/** Menus whose every command changes the workbook. */
const CHANGING_MENUS = new Set(["Insert", "Format", "Sheet"]);
/** Commands of the other menus that change the workbook (viewing and exporting stay). */
const CHANGING = new Set(["New sheet", "Get data…", "Rename workbook…", "Paste special…",
  "Find and replace…", "Data tools…", "Save as template…", "Save a version…"]);
/** Items of the changing menus that say themselves who may use them. */
const OWN_RULE = new Set(["Comment…"]);

/** `items` of menu-bar menu `menu` as someone sees them who cannot change the workbook; `why` is
 *  said beside what they cannot use. */
export function forViewer(menu: string, items: MenuItem[], why = VIEW_ONLY): MenuItem[] {
  return items.map((item) => {
    if (item === "sep") return item;
    if (item.disabled) return item.disabled === VIEW_ONLY ? { ...item, disabled: why } : item;
    if (item.items && !CHANGING_MENUS.has(menu)) return { ...item, items: forViewer(menu, item.items, why) };
    const changes = (CHANGING_MENUS.has(menu) && !OWN_RULE.has(item.label)) || CHANGING.has(item.label) || /^((un)?freeze |(undo|redo)\b)/i.test(item.label);
    return changes ? { ...item, disabled: why } : item;
  });
}
