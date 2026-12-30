import type { RepositoryRef } from "./api-types";
import { listRepositoryRefs } from "./commits";

/** A full commit ID: 64 hexadecimal digits, as `CommitId` spells it. */
const COMMIT_HASH_PATTERN = /^[0-9a-fA-F]{64}$/;
/** An abbreviated commit ID: Git's 4-63 hexadecimal digits (ADR-0054). */
const SHORT_COMMIT_PATTERN = /^[0-9a-fA-F]{4,63}$/;
const REF_NAME_PATTERN = /^[A-Za-z0-9._/-]+$/;
const REF_NAME_MAX_BYTES = 255;
const MAX_ANCESTOR_STEPS = 4_294_967_295;

type RevisionNameIssue = "empty" | "too-long" | "invalid" | "traversal";
type RevisionRefIssue = "leading-dash" | "reserved";

export type RevisionParseError = RevisionNameIssue | RevisionRefIssue;

export type ParsedRevision =
  | { kind: "commit"; raw: string; hash: string; ancestor: number }
  | {
      kind: "short-commit";
      raw: string;
      prefix: string;
      ancestor: number;
    }
  | { kind: "ref"; raw: string; name: string; ancestor: number }
  | { kind: "invalid"; raw: string; reason: RevisionParseError };

export type RevisionRefKind = "commit" | "branch" | "tag" | "ref";

export interface ResolvedRevision {
  /** The revision as it appeared in the URL. */
  raw: string;
  /** Normalized 64-digit lowercase commit hash of the target. */
  commit: string;
  /** The ref that named the commit, or null for a commit hash. */
  ref: RepositoryRef | null;
  kind: RevisionRefKind;
  /** First-parent steps from the base commit; 0 when absent. */
  ancestor: number;
}

export type RevisionResolution =
  | { status: "resolved"; revision: ResolvedRevision }
  | { status: "invalid"; reason: RevisionParseError }
  | { status: "unknown"; raw: string }
  | { status: "ambiguous"; raw: string; refs: RepositoryRef[] }
  | { status: "prefix"; raw: string; prefix: string };

/**
 * Parse the revision segment shared by `/commits/<revision>` and
 * `/tree/<revision>/<path...>`. A full commit ID always wins, matching the
 * CLI: ref names spelled like a commit ID are refused when they are created,
 * so there is no branch/tag collision to resolve. A 4-63 hex spelling is an
 * abbreviated commit ID unless a ref shadows it at resolution time.
 */
export function parseRevision(raw: string): ParsedRevision {
  const tilde = raw.indexOf("~");
  const base = tilde === -1 ? raw : raw.slice(0, tilde);
  const ancestor = parseAncestor(tilde === -1 ? null : raw.slice(tilde + 1));
  if (ancestor === null) {
    return { kind: "invalid", raw, reason: "invalid" };
  }
  if (COMMIT_HASH_PATTERN.test(base)) {
    return { kind: "commit", raw, hash: base.toLowerCase(), ancestor };
  }
  if (SHORT_COMMIT_PATTERN.test(base)) {
    return { kind: "short-commit", raw, prefix: base, ancestor };
  }
  const reason = refNameIssue(base);
  if (reason) {
    return { kind: "invalid", raw, reason };
  }
  return { kind: "ref", raw, name: base, ancestor };
}

function parseAncestor(digits: string | null): number | null {
  if (digits === null) {
    return 0;
  }
  if (digits === "") {
    return 1;
  }
  if (!/^\d+$/.test(digits)) {
    return null;
  }
  const steps = Number(digits);
  return Number.isSafeInteger(steps) && steps <= MAX_ANCESTOR_STEPS
    ? steps
    : null;
}

/**
 * Resolve a revision against a repository's advertised refs. This is the
 * pure half of the normalization path, so a tree page can reuse the refs it
 * already loaded while the commits page fetches them itself. A short commit
 * ID shadowed by a ref resolves to that ref; otherwise it returns `prefix`
 * for the caller to resolve against the commit history.
 */
export function resolveRevisionAgainstRefs(
  parsed: ParsedRevision,
  refs: RepositoryRef[],
): RevisionResolution {
  if (parsed.kind === "invalid") {
    return { status: "invalid", reason: parsed.reason };
  }
  if (parsed.kind === "commit") {
    return {
      status: "resolved",
      revision: {
        raw: parsed.raw,
        commit: parsed.hash,
        ref: null,
        kind: "commit",
        ancestor: parsed.ancestor,
      },
    };
  }

  const name = parsed.kind === "short-commit" ? parsed.prefix : parsed.name;
  const candidates = new Set(refCandidates(name));
  const matched = refs.filter((ref) => candidates.has(ref.name));
  if (matched.length === 0) {
    if (parsed.kind === "short-commit") {
      return { status: "prefix", raw: parsed.raw, prefix: parsed.prefix };
    }
    return { status: "unknown", raw: parsed.raw };
  }
  if (matched.length > 1) {
    return { status: "ambiguous", raw: parsed.raw, refs: matched };
  }
  const ref = matched[0];
  return {
    status: "resolved",
    revision: {
      raw: parsed.raw,
      commit: ref.commit.toLowerCase(),
      ref,
      kind: refKind(ref.name),
      ancestor: parsed.ancestor,
    },
  };
}

/** Parse and resolve one revision for one repository. */
export async function resolveRepositoryRevision(
  organization: string,
  name: string,
  raw: string,
): Promise<RevisionResolution> {
  const parsed = parseRevision(raw);
  if (parsed.kind !== "ref" && parsed.kind !== "short-commit") {
    return resolveRevisionAgainstRefs(parsed, []);
  }
  const refs = await listRepositoryRefs(organization, name);
  return resolveRevisionAgainstRefs(parsed, refs);
}

/**
 * The full ref names a short or qualified name may mean, sorted to match
 * `ref_candidates` in `crates/remote-worker/src/routes/history.rs`. More than
 * one match is an ambiguity error rather than a silent branch-or-tag choice.
 */
export function refCandidates(name: string): string[] {
  const candidates = new Set<string>();
  if (/^refs\/(?:heads|tags|remotes)\//.test(name)) {
    candidates.add(name);
  }
  if (/^(?:heads|tags|remotes)\//.test(name)) {
    candidates.add(`refs/${name}`);
  }
  candidates.add(`refs/tags/${name}`);
  candidates.add(`refs/heads/${name}`);
  candidates.add(`refs/remotes/${name}`);
  return [...candidates].sort();
}

export function refKind(name: string): Exclude<RevisionRefKind, "commit"> {
  if (name.startsWith("refs/heads/")) {
    return "branch";
  }
  if (name.startsWith("refs/tags/")) {
    return "tag";
  }
  return "ref";
}

/** The short name shown in the UI (`refs/tags/v1` becomes `v1`). */
export function refDisplayName(name: string): string {
  return name.replace(/^refs\/(?:heads|tags)\//, "");
}

export function shortCommit(hash: string): string {
  return hash.length > 12 ? hash.slice(0, 12) : hash;
}

function refNameIssue(value: string): RevisionParseError | null {
  if (value.length === 0) {
    return "empty";
  }
  if (value.length > REF_NAME_MAX_BYTES) {
    return "too-long";
  }
  if (!REF_NAME_PATTERN.test(value)) {
    return "invalid";
  }
  if (value.split("/").some((component) => component.length === 0)) {
    return "traversal";
  }
  if (value.includes("..")) {
    return "traversal";
  }
  if (value.endsWith(".")) {
    return "invalid";
  }
  if (value.startsWith("-")) {
    return "leading-dash";
  }
  if (value === "HEAD") {
    return "reserved";
  }
  return null;
}
