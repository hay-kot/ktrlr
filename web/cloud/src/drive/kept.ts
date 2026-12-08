/** The folder views' sort, kept per browser: the desktop keeps it in its own state, the browser has localStorage. */
import { COLUMNS, type Column, DEFAULT_SORT, type Sort } from "./model";

const SORT = "ktrlr-cloud.drive.sort";

export function keptSort(): Sort {
  try {
    const value = JSON.parse(window.localStorage.getItem(SORT) ?? "null") as Partial<Sort> | null;
    if (value && COLUMNS.includes(value.column as Column) && typeof value.desc === "boolean")
      return { column: value.column as Column, desc: value.desc };
  } catch {
    // Blocked storage or a bad value: the default sort.
  }
  return DEFAULT_SORT;
}

export function keepSort(sort: Sort) {
  try {
    window.localStorage.setItem(SORT, JSON.stringify(sort));
  } catch {
    // Blocked storage: the sort lasts for this page only.
  }
}
