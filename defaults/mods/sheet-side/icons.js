// The sidebar icon spec, the same numbers as src/ui/sidebar_icons.rs (Hayden, t-hz8h3ox3):
// one size for header actions, one for everything on a row, one fold chevron.
// Icons are dim at rest and foreground with the hover fill. The test
// sidebar_icons_follow_one_spec checks that both copies agree and that the
// sidebar code takes its sizes from here.
export const HEADER_BUTTON = 22;
export const HEADER_ICON = 14;
export const CHEVRON = 12;
export const ROW_BUTTON = 20;
export const ROW_ICON = 14;
// The top bar's and the footer's controls: window chrome, not a section, so a size larger.
export const CHROME_BUTTON = 26;
export const CHROME_ICON = 15;
