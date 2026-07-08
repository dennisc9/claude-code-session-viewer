import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import {
  copyResumeCommand,
  getFavoriteProjects,
  getFavorites,
  hooksInstalled,
  installStatusHooks,
  listSessions,
  openInFinder,
  openInVscode,
  readSessionStatuses,
  renameSession,
  setFavorite,
  setFavoriteProject,
  uninstallStatusHooks,
} from "./api";
import type { Session, SessionStatus, SortKey, SortDir } from "./types";
import { filterSortSessions, sortProjects } from "./filter";
import { clampSidebarWidth, loadSidebarWidth, saveSidebarWidth } from "./layout";
import iconUrl from "./assets/icon.png";
import { Sidebar, type Filter, type ProjectGroup } from "./components/Sidebar";
import { SessionCard } from "./components/SessionCard";
import { Search, ArrowUp, ArrowDown, RefreshCw, GripVertical } from "lucide-react";
import "./App.css";

export default function App() {
  const [sessions, setSessions] = useState<Session[]>([]);
  const [favorites, setFavorites] = useState<Set<string>>(new Set());
  const [favoriteProjects, setFavoriteProjects] = useState<Set<string>>(
    new Set(),
  );
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [toast, setToast] = useState<string | null>(null);

  const [search, setSearch] = useState("");
  const [filter, setFilter] = useState<Filter>({ type: "all" });
  const [sortKey, setSortKey] = useState<SortKey>("lastActive");
  const [sortDir, setSortDir] = useState<SortDir>("desc");
  const [sidebarWidth, setSidebarWidth] = useState(loadSidebarWidth);
  const sidebarWidthRef = useRef(sidebarWidth);
  sidebarWidthRef.current = sidebarWidth;

  const [statuses, setStatuses] = useState<Map<string, SessionStatus["status"]>>(
    new Map(),
  );
  const [hooksEnabled, setHooksEnabled] = useState<boolean | null>(null);
  const [hooksBusy, setHooksBusy] = useState(false);

  const load = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      const [s, favs, projFavs] = await Promise.all([
        listSessions(),
        getFavorites(),
        getFavoriteProjects(),
      ]);
      setSessions(s);
      setFavorites(new Set(favs));
      setFavoriteProjects(new Set(projFavs));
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

  const refreshStatuses = useCallback(async () => {
    try {
      const list = await readSessionStatuses();
      setStatuses(new Map(list.map((s) => [s.sessionId, s.status])));
    } catch {
      // Live tracking is best-effort; a transient read failure just skips a tick.
    }
  }, []);

  useEffect(() => {
    hooksInstalled()
      .then(setHooksEnabled)
      .catch(() => setHooksEnabled(false));
  }, []);

  useEffect(() => {
    if (!hooksEnabled) return;
    let disposed = false;
    let unlisten: (() => void) | undefined;

    refreshStatuses();
    listen("session-status-changed", () => {
      refreshStatuses();
    })
      .then((fn) => {
        if (disposed) {
          fn();
        } else {
          unlisten = fn;
        }
      })
      .catch(() => {
        // Best-effort: if event registration fails, statuses just won't
        // live-refresh until the next mount/toggle.
      });

    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [hooksEnabled, refreshStatuses]);

  const onEnableTracking = useCallback(async () => {
    setHooksBusy(true);
    try {
      await installStatusHooks();
      setHooksEnabled(true);
      showToast("Live session tracking enabled");
    } catch (e) {
      showToast(`Could not enable live tracking: ${e}`);
    } finally {
      setHooksBusy(false);
    }
  }, [showToast]);

  const onDisableTracking = useCallback(async () => {
    setHooksBusy(true);
    try {
      await uninstallStatusHooks();
      setHooksEnabled(false);
      setStatuses(new Map());
      showToast("Live session tracking disabled");
    } catch (e) {
      showToast(`Could not disable live tracking: ${e}`);
    } finally {
      setHooksBusy(false);
    }
  }, [showToast]);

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
  const projects = useMemo<ProjectGroup[]>(() => {
    const map = new Map<string, ProjectGroup>();
    for (const s of sessions) {
      const existing = map.get(s.projectDir);
      if (existing) {
        existing.count += 1;
      } else {
        map.set(s.projectDir, {
          dir: s.projectDir,
          label: s.projectLabel,
          count: 1,
        });
      }
    }
    return sortProjects([...map.values()], favoriteProjects);
  }, [sessions, favoriteProjects]);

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
    async (dir: string) => {
      const willFavorite = !favoriteProjects.has(dir);
      try {
        const updated = await setFavoriteProject(dir, willFavorite);
        setFavoriteProjects(new Set(updated));
      } catch (e) {
        showToast(`Failed to update project favorite: ${e}`);
      }
    },
    [favoriteProjects, showToast],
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

      {hooksEnabled === false && (
        <div className="tracking-banner">
          <span>
            Enable live session tracking to see running/waiting sessions in the
            menu bar. This adds Claude Code hooks to{" "}
            <code>~/.claude/settings.json</code> (additive, reversible).
          </span>
          <button onClick={onEnableTracking} disabled={hooksBusy}>
            Enable live session tracking
          </button>
        </div>
      )}
      {hooksEnabled === true && (
        <div className="tracking-banner tracking-banner-enabled">
          <span>Live session tracking is on.</span>
          <button onClick={onDisableTracking} disabled={hooksBusy}>
            Disable
          </button>
        </div>
      )}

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
                status={statuses.get(s.id)}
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
