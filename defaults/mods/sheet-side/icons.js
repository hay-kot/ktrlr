import { shell } from "ktrlr";

// The sidebar icon spec (Hayden, t-hz8h3ox3): one size for header actions, one
// for everything on a row, one fold chevron. Icons are dim at rest and
// foreground with the hover fill. The sizes are src/ui/sidebar_icons.rs's, read
// from shell(), so there is no second copy to keep in step; the test
// sidebar_icons_follow_one_spec checks that the sidebar code takes them from here.
const icon = shell().icon;
export const HEADER_BUTTON = icon.headerButton;
export const HEADER_ICON = icon.header;
export const CHEVRON = icon.chevron;
export const ROW_BUTTON = icon.rowButton;
export const ROW_ICON = icon.row;
// The top bar's and the footer's controls: window chrome, not a section, so a size larger.
export const CHROME_BUTTON = 26;
export const CHROME_ICON = 15;
