/** A single Claude Code session, mirrors the Rust `Session` struct. */
export interface Session {
  id: string;
  filePath: string;
  projectDir: string;
  /** Identifies the project the session is grouped under. */
  projectKey: string;
  projectLabel: string;
  /** Name of the Claude worktree the session ran in, if any. */
  worktree: string | null;
  /** The title, else the name the session was started with. */
  name: string | null;
  cwd: string | null;
  created: string | null;
  lastActive: string | null;
  messageCount: number | null;
  totalTokens: number;
  model: string | null;
  firstMessage: string | null;
  lastMessage: string | null;
}

export type SortKey = "lastActive" | "created";
export type SortDir = "desc" | "asc";
