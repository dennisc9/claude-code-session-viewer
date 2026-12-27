/** Pure filter/sort/search logic for the session list, extracted from App.tsx
 *  so it can be unit-tested without rendering the component. */
import type { Session, SortKey, SortDir } from "./types";
import type { Filter, ProjectGroup } from "./components/Sidebar";

/** One sidebar entry per project, in first-seen order. */
export function groupProjects(sessions: Session[]): ProjectGroup[] {
  const map = new Map<string, ProjectGroup>();
  for (const s of sessions) {
    const existing = map.get(s.projectKey);
    if (existing) {
      existing.count += 1;
    } else {
      map.set(s.projectKey, {
        dir: s.projectKey,
        label: s.projectLabel,
        count: 1,
      });
    }
  }
  return [...map.values()];
}

/** Every id a project's favorite may be stored under: its key, plus the session
 *  folders in it. Favorites saved before grouping are folder names, and a key
 *  changes when an alias is added, so either one counts. */
export function projectFavoriteIds(sessions: Session[], key: string): string[] {
  const dirs = sessions
    .filter((s) => s.projectKey === key)
    .map((s) => s.projectDir);
  return [...new Set([key, ...dirs])];
}

/** The keys of the projects that the stored favorites point at. */
export function favoriteProjectKeys(
  sessions: Session[],
  stored: Set<string>,
): Set<string> {
  return new Set(
    sessions
      .filter((s) => stored.has(s.projectKey) || stored.has(s.projectDir))
      .map((s) => s.projectKey),
  );
}

/** Order the sidebar projects: favorited ones first (each group keeping its
 *  alphabetical order), so favorites are pinned to the top of the list.
 *  Returns a new array; the input is never mutated. */
export function sortProjects(
  projects: ProjectGroup[],
  favoriteProjects: Set<string>,
): ProjectGroup[] {
  return [...projects].sort((a, b) => {
    const af = favoriteProjects.has(a.dir);
    const bf = favoriteProjects.has(b.dir);
    if (af !== bf) return af ? -1 : 1;
    return a.label.localeCompare(b.label);
  });
}

export interface FilterOptions {
  /** Free-text query matched against name + first + last message. */
  search: string;
  /** Active sidebar filter (all / favorites / a project). */
  filter: Filter;
  /** Set of favorited session ids. */
  favorites: Set<string>;
  /** Which timestamp to sort by. */
  sortKey: SortKey;
  /** Sort direction: "desc" = newest first (default), "asc" = oldest first. */
  sortDir: SortDir;
}

/** Apply the favorites/project filter, the search query, and the sort.
 *  Returns a new array; the input is never mutated. */
export function filterSortSessions(
  sessions: Session[],
  { search, filter, favorites, sortKey, sortDir }: FilterOptions,
): Session[] {
  const q = search.trim().toLowerCase();
  let list = sessions;

  if (filter.type === "favorites") {
    list = list.filter((s) => favorites.has(s.id));
  } else if (filter.type === "project") {
    list = list.filter((s) => s.projectKey === filter.dir);
  }

  if (q) {
    list = list.filter((s) => {
      const haystack = [s.name, s.firstMessage, s.lastMessage]
        .filter(Boolean)
        .join(" ")
        .toLowerCase();
      return haystack.includes(q);
    });
  }

  return [...list].sort((a, b) => {
    const av = (sortKey === "created" ? a.created : a.lastActive) ?? "";
    const bv = (sortKey === "created" ? b.created : b.lastActive) ?? "";
    const cmp = bv.localeCompare(av); // newest first
    return sortDir === "asc" ? -cmp : cmp;
  });
}
