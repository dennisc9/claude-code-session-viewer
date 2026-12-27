import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  checkProjectAliases,
  copyResumeCommand,
  getFavoriteProjects,
  getFavorites,
  listSessions,
  openInFinder,
  openInVscode,
  renameSession,
  setFavorite,
  setFavoriteProject,
} from "./api";
import type { Session, SortKey, SortDir } from "./types";
import {
  favoriteProjectKeys,
  filterSortSessions,
  groupProjects,
  projectFavoriteChange,
  sortProjects,
} from "./filter";
import { clampSidebarWidth, loadSidebarWidth, saveSidebarWidth } from "./layout";
import iconUrl from "./assets/icon.png";
import { Sidebar, type Filter } from "./components/Sidebar";
import { SessionCard } from "./components/SessionCard";
import { Search, ArrowUp, ArrowDown, RefreshCw, GripVertical } from "lucide-react";
import "./App.css";

export default function App() {
  const [sessions, setSessions] = useState<Session[]>([]);
  const [favorites, setFavorites] = useState<Set<string>>(new Set());
  const [storedProjectFavorites, setStoredProjectFavorites] = useState<
    Set<string>
  >(new Set());
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [aliasError, setAliasError] = useState<string | null>(null);
  const [toast, setToast] = useState<string | null>(null);

  const [search, setSearch] = useState("");
  const [filter, setFilter] = useState<Filter>({ type: "all" });
  const [sortKey, setSortKey] = useState<SortKey>("lastActive");
  const [sortDir, setSortDir] = useState<SortDir>("desc");
  const [sidebarWidth, setSidebarWidth] = useState(loadSidebarWidth);
  const sidebarWidthRef = useRef(sidebarWidth);
  sidebarWidthRef.current = sidebarWidth;

  const load = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      const [s, favs, projFavs, aliasProblem] = await Promise.all([
        listSessions(),
        getFavorites(),
        getFavoriteProjects(),
        checkProjectAliases().then(() => null, String),
      ]);
      setSessions(s);
      // An edited alias file can merge the selected project into another one.
      setFilter((f) =>
        f.type === "project" && !s.some((x) => x.projectKey === f.dir)
          ? { type: "all" }
          : f,
      );
      setFavorites(new Set(favs));
      setStoredProjectFavorites(new Set(projFavs));
      setAliasError(aliasProblem);
    } catch (e) {
      setError(String(e));
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    load();
  }, [load]);

  const showToast = useCallback((msg: string) => {
    setToast(msg);
    window.setTimeout(() => setToast(null), 2200);
  }, []);

  // Drag the divider to resize the sidebar; persist the final width.
  const onResizeStart = useCallback((e: React.MouseEvent) => {
    e.preventDefault();
    const startX = e.clientX;
    const startWidth = sidebarWidthRef.current;
    let latest = startWidth;

    const onMove = (ev: MouseEvent) => {
      latest = clampSidebarWidth(startWidth + ev.clientX - startX);
      setSidebarWidth(latest);
    };
    const onUp = () => {
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", onUp);
      document.body.style.cursor = "";
      document.body.style.userSelect = "";
      saveSidebarWidth(latest);
    };

    document.body.style.cursor = "col-resize";
    document.body.style.userSelect = "none";
    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", onUp);
  }, []);

  // Project groups for the sidebar, favorited projects pinned to the top.
  const favoriteProjects = useMemo(
    () => favoriteProjectKeys(sessions, storedProjectFavorites),
    [sessions, storedProjectFavorites],
  );
  const projects = useMemo(
    () => sortProjects(groupProjects(sessions), favoriteProjects),
    [sessions, favoriteProjects],
  );

  const visible = useMemo(
    () => filterSortSessions(sessions, { search, filter, favorites, sortKey, sortDir }),
    [sessions, favorites, filter, search, sortKey, sortDir],
  );

  const onToggleFavorite = useCallback(
    async (s: Session) => {
      const willFavorite = !favorites.has(s.id);
      try {
        const updated = await setFavorite(s.id, willFavorite);
        setFavorites(new Set(updated));
      } catch (e) {
        showToast(`Failed to update favorite: ${e}`);
      }
    },
    [favorites, showToast],
  );

  const onToggleFavoriteProject = useCallback(
    async (key: string) => {
      const { add, remove } = projectFavoriteChange(sessions, key, favoriteProjects);
      try {
        // Add first, so a failure in between never loses another project's star.
        if (add.length > 0) {
          setStoredProjectFavorites(new Set(await setFavoriteProject(add, true)));
        }
        if (remove.length > 0) {
          setStoredProjectFavorites(new Set(await setFavoriteProject(remove, false)));
        }
      } catch (e) {
        showToast(`Failed to update project favorite: ${e}`);
      }
    },
    [sessions, favoriteProjects, showToast],
  );

  const onRename = useCallback(
    async (s: Session, title: string) => {
      try {
        await renameSession(s.filePath, s.id, title);
        setSessions((prev) =>
          prev.map((x) => (x.id === s.id ? { ...x, name: title } : x)),
        );
        showToast("Session renamed");
      } catch (e) {
        showToast(`Rename failed: ${e}`);
      }
    },
    [showToast],
  );

  const onResume = useCallback(
    async (s: Session) => {
      try {
        await copyResumeCommand(s.id);
        showToast("Resume command copied");
      } catch (e) {
        showToast(`Copy failed: ${e}`);
      }
    },
    [showToast],
  );

  const onFinder = useCallback(
    async (s: Session) => {
      if (!s.cwd) return;
      try {
        await openInFinder(s.cwd);
      } catch (e) {
        showToast(`Could not open Finder: ${e}`);
      }
    },
    [showToast],
  );

  const onVscode = useCallback(
    async (s: Session) => {
      if (!s.cwd) return;
      try {
        await openInVscode(s.cwd);
      } catch (e) {
        showToast(`Could not open VS Code: ${e}`);
      }
    },
    [showToast],
  );

  return (
    <div className="app">
      <header className="topbar">
        <div className="brand">
          <img className="brand-icon" src={iconUrl} alt="" />
          Claude Session Viewer
        </div>
        <div className="search-wrap">
          <Search className="search-icon" size={15} aria-hidden />
          <input
            className="search"
            type="text"
            placeholder="Search name, first or last message…"
            value={search}
            onChange={(e) => setSearch(e.target.value)}
          />
        </div>
        <label className="sort">
          Sort:
          <select
            value={sortKey}
            onChange={(e) => setSortKey(e.target.value as SortKey)}
          >
            <option value="lastActive">Last active</option>
            <option value="created">Created</option>
          </select>
          <button
            type="button"
            className="sort-dir"
            onClick={() => setSortDir((d) => (d === "desc" ? "asc" : "desc"))}
            title={sortDir === "desc" ? "Newest first" : "Oldest first"}
            aria-label={
              sortDir === "desc"
                ? "Sorting newest first; click to sort oldest first"
                : "Sorting oldest first; click to sort newest first"
            }
          >
            {sortDir === "desc" ? (
              <ArrowDown size={13} aria-hidden />
            ) : (
              <ArrowUp size={13} aria-hidden />
            )}
          </button>
        </label>
        <button
          className="refresh"
          onClick={load}
          title="Reload sessions"
          aria-label="Reload sessions"
        >
          <RefreshCw size={15} aria-hidden />
        </button>
      </header>

      <div className="body">
        <Sidebar
          projects={projects}
          totalCount={sessions.length}
          favoritesCount={favorites.size}
          filter={filter}
          onSelect={setFilter}
          favoriteProjects={favoriteProjects}
          onToggleFavoriteProject={onToggleFavoriteProject}
          width={sidebarWidth}
        />

        <div
          className="resizer"
          role="separator"
          aria-orientation="vertical"
          aria-label="Resize sidebar"
          onMouseDown={onResizeStart}
        >
          <GripVertical className="resizer-grip" size={14} aria-hidden />
        </div>

        <main className="content">
          {loading && <div className="state">Loading sessions…</div>}
          {error && <div className="state error">{error}</div>}
          {aliasError && (
            <div className="state error" role="alert">
              {aliasError}
            </div>
          )}
          {!loading && !error && visible.length === 0 && (
            <div className="state">No sessions match.</div>
          )}
          {!loading &&
            !error &&
            visible.map((s) => (
              <SessionCard
                key={s.id}
                session={s}
                isFavorite={favorites.has(s.id)}
                onToggleFavorite={onToggleFavorite}
                onRename={onRename}
                onResume={onResume}
                onFinder={onFinder}
                onVscode={onVscode}
              />
            ))}
        </main>
      </div>

      {toast && <div className="toast">{toast}</div>}
    </div>
  );
}
