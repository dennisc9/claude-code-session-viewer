import { describe, it, expect, vi, beforeEach } from "vitest";
import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { makeSession } from "./test/factory";

const invoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...a: unknown[]) => invoke(...a) }));
vi.mock("@tauri-apps/plugin-clipboard-manager", () => ({ writeText: vi.fn() }));

import App from "./App";

const shop = { projectKey: "/Users/me/shop", projectLabel: "shop" };
const sessions = [
  makeSession({ ...shop, id: "a", name: "In repo", projectDir: "-Users-me-shop-app" }),
  makeSession({
    ...shop,
    id: "b",
    name: "In worktree",
    projectDir: "-Users-me-shop-app--claude-worktrees-qa",
    worktree: "qa",
  }),
  makeSession({ id: "c", name: "Elsewhere", projectKey: "/Users/me/blog", projectLabel: "blog" }),
];

/** Fake backend that stores project favorites the way the Rust side does. */
function backend(storedFavorites: string[], aliasError?: string) {
  const stored = new Set(storedFavorites);
  invoke.mockImplementation(async (cmd: string, args?: Record<string, unknown>) => {
    switch (cmd) {
      case "list_sessions":
        return sessions;
      case "check_project_aliases":
        if (aliasError) throw aliasError;
        return null;
      case "get_favorite_projects":
        return [...stored];
      case "set_favorite_project":
        for (const id of args!.projectIds as string[]) {
          if (args!.favorite) stored.add(id);
          else stored.delete(id);
        }
        return [...stored];
      default:
        return [];
    }
  });
  return stored;
}

describe("App project grouping", () => {
  beforeEach(() => invoke.mockReset());

  it("filters to every session of the project, wherever it ran", async () => {
    backend([]);
    render(<App />);
    await userEvent.click(await screen.findByRole("button", { name: /^shop\s*2$/ }));
    expect(screen.getByText("In repo")).toBeInTheDocument();
    expect(screen.getByText("In worktree")).toBeInTheDocument();
    expect(screen.queryByText("Elsewhere")).not.toBeInTheDocument();
  });

  it("shows a favorite saved before grouping, and can remove and re-add it", async () => {
    const stored = backend(["-Users-me-shop-app--claude-worktrees-qa", "-Users-me-other"]);
    render(<App />);
    const star = await screen.findByRole("button", { name: "Unfavorite project" });
    const row = star.closest<HTMLElement>(".project-row")!;
    expect(row).toHaveTextContent("shop");

    await userEvent.click(star);
    expect([...stored]).toEqual(["-Users-me-other"]);
    expect(screen.queryByRole("button", { name: "Unfavorite project" })).toBeNull();

    const shopRow = screen
      .getByRole("button", { name: /^shop\s*2$/ })
      .closest<HTMLElement>(".project-row")!;
    await userEvent.click(within(shopRow).getByRole("button", { name: "Favorite project" }));
    expect(within(shopRow).getByRole("button", { name: "Unfavorite project" })).toBeVisible();
  });

  it("says so when the alias file is broken, and still lists sessions", async () => {
    backend([], "Project aliases ignored: project_aliases.json is broken");
    render(<App />);
    expect(await screen.findByRole("alert")).toHaveTextContent("Project aliases ignored");
    expect(screen.getByText("In repo")).toBeInTheDocument();
  });
});
