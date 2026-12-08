/**
 * What the tree keeps in the browser between visits: the last source it showed, each source's folded folders and
 * whether Recent and Files are folded. The desktop keeps these in its own state; the browser has localStorage only.
 */
import type { Source } from "./model";

const SOURCE = "ktrlr-cloud.tree.source";
const SECTIONS = "ktrlr-cloud.tree.sections";
const foldsKey = (s: Source) => `ktrlr-cloud.tree.folds.${JSON.stringify([s.machine, s.project])}`;

function storage(): Storage | undefined {
  try {
    return window.localStorage;
  } catch {
    // Blocked storage throws on access; the tree then forgets between visits.
    return undefined;
  }
}

function read<T>(key: string, valid: (value: unknown) => value is T): T | undefined {
  try {
    const value: unknown = JSON.parse(storage()?.getItem(key) ?? "null");
    return valid(value) ? value : undefined;
  } catch {
    return undefined;
  }
}

const write = (key: string, value: unknown) => storage()?.setItem(key, JSON.stringify(value));

const isSource = (v: unknown): v is Source =>
  typeof v === "object" &&
  v !== null &&
  typeof (v as Source).machine === "string" &&
  typeof (v as Source).project === "string";
const isStrings = (v: unknown): v is string[] =>
  Array.isArray(v) && v.every((s) => typeof s === "string");

export const keptSource = () => read(SOURCE, isSource);
export const keepSource = (s: Source) => write(SOURCE, { machine: s.machine, project: s.project });

export const keptFolds = (s: Source) => new Set(read(foldsKey(s), isStrings) ?? []);
export const keepFolds = (s: Source, folded: ReadonlySet<string>) =>
  write(foldsKey(s), [...folded].toSorted());

export type Section = "recent" | "files";
export const keptSections = () => new Set(read(SECTIONS, isStrings) ?? []);
export const keepSections = (folded: ReadonlySet<string>) =>
  write(SECTIONS, [...folded].toSorted());
