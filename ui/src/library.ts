// The library page's own working out: its query as a URL, the filters that query makes, what each facet's count asks,
// a tree of collections, and what sharing a selection posts.

export const LICENSES = ["Owned", "Licensed", "Royalty Free", "Creative Commons", "Editorial Only"] as const;
export const KINDS = ["Image", "Video", "Audio", "Document", "PDF", "Other"] as const;
export const STATUSES = ["Draft", "In Review", "Approved", "Expired", "Archived"] as const;
export const SORTS = ["newest", "last_day"] as const;

export interface Query {
  q: string;
  collection: string;
  below: boolean;
  tag: string;
  license: string;
  kind: string;
  status: string;
  sort: (typeof SORTS)[number];
}

export const empty: Query = { q: "", collection: "", below: false, tag: "", license: "", kind: "", status: "", sort: "newest" };

const uuid = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
const among = (options: readonly string[], v: string | null) => (v && options.includes(v) ? v : "");

/** The query a URL's search part says; what it does not know is dropped, what is not an option is empty. */
export function parseQuery(search: string): Query {
  const p = new URLSearchParams(search);
  const id = (k: string) => {
    const v = p.get(k);
    return v && uuid.test(v) ? v : "";
  };
  const sort = p.get("sort");
  return {
    q: (p.get("q") ?? "").slice(0, 200),
    collection: id("collection"),
    below: p.get("below") === "1" && id("collection") !== "",
    tag: id("tag"),
    license: among(LICENSES, p.get("license")),
    kind: among(KINDS, p.get("kind")),
    status: among(STATUSES, p.get("status")),
    sort: sort === "last_day" ? "last_day" : "newest",
  };
}

/** The URL's search part for a query: only what is set. */
export function toSearch(q: Query): string {
  const p = new URLSearchParams();
  if (q.q) p.set("q", q.q);
  if (q.collection) p.set("collection", q.collection);
  if (q.collection && q.below) p.set("below", "1");
  if (q.tag) p.set("tag", q.tag);
  if (q.license) p.set("license", q.license);
  if (q.kind) p.set("kind", q.kind);
  if (q.status) p.set("status", q.status);
  if (q.sort !== "newest") p.set("sort", q.sort);
  return p.toString();
}

export type Facet = "license" | "kind" | "status";

/** The filters a query makes (the search words travel separately). */
export function filtersOf(q: Query, leave?: Facet): unknown[] {
  const f: unknown[] = [];
  if (q.collection) f.push(q.below ? ["collection_path", "like", `%/${q.collection}/%`] : ["collection", "=", q.collection]);
  if (q.tag) f.push(["tag_list.tag", "=", q.tag]);
  for (const k of ["license", "kind", "status"] as const) if (q[k] && k !== leave) f.push([k, "=", q[k]]);
  return f;
}

/** The request that counts one option of a facet: the query with that facet's own filter replaced by the option. */
export function countRequest(q: Query, facet: Facet, option: string): { filters: unknown[]; search: string } {
  return { filters: [...filtersOf(q, facet), [facet, "=", option]], search: q.q };
}

export interface Folder {
  id: string;
  collection_name: string;
  parent?: string | null;
}
export interface Node extends Folder {
  children: Node[];
}

/** A tree from flat collections: parents before children, and one whose parent is missing shown at the top. */
export function tree(all: Folder[]): Node[] {
  const nodes = new Map(all.map((c) => [c.id, { ...c, children: [] as Node[] }]));
  const top: Node[] = [];
  for (const n of nodes.values()) {
    const parent = n.parent ? nodes.get(n.parent) : undefined;
    (parent && parent !== n ? parent.children : top).push(n);
  }
  const order = (l: Node[]) => {
    l.sort((a, b) => a.collection_name.localeCompare(b.collection_name));
    l.forEach((n) => order(n.children));
  };
  order(top);
  return top;
}

/** A shared view's value is a library search only when it says so; anything else is ignored. */
export function viewSearch(value: unknown): string | null {
  const v = (value as { dam_library?: unknown } | null)?.dam_library;
  return typeof v === "string" ? toSearch(parseQuery(v)) : null;
}

export const MOST_SHARED = 200;

/** Sharing a selection: the first asset's action, the rest as `with`. */
export function shareRequest(ids: string[], terms: Record<string, unknown>): { path: string; body: Record<string, unknown> } {
  const [first, ...rest] = ids;
  return { path: `/api/v1/MediaAsset/${first}/actions/share_asset`, body: { ...terms, with: rest } };
}

export const MOST_SAVED = 30;
export const PREF_SCOPE = "dam:library";

export interface Saved {
  name: string;
  query: string;
}
export interface Team extends Saved {
  id: string;
  can_change: boolean;
  version: number;
}

const named = (n: unknown): n is string => typeof n === "string" && n.trim() !== "" && n.length <= 80;

/** My saved searches in the preferences document: whole entries only, each query cleaned the way a URL's is. */
export function mineOf(prefs: unknown): Saved[] {
  const list = (prefs as Record<string, { value?: { searches?: unknown } }> | null)?.[PREF_SCOPE]?.value?.searches;
  if (!Array.isArray(list)) return [];
  const out: Saved[] = [];
  for (const s of list as { name?: unknown; query?: unknown }[]) {
    if (named(s?.name) && typeof s.query === "string" && out.length < MOST_SAVED) out.push({ name: s.name.trim(), query: toSearch(parseQuery(s.query)) });
  }
  return out;
}

/** The list with one saved under a name (the same name is replaced); null when the list is full. */
export function withSaved(list: Saved[], name: string, search: string): Saved[] | null {
  const n = name.trim();
  if (!named(n)) return null;
  const rest = list.filter((s) => s.name !== n);
  if (rest.length >= MOST_SAVED) return null;
  return [...rest, { name: n, query: search }].sort((a, b) => a.name.localeCompare(b.name));
}

/** The team's searches: only the shared views that are library searches. */
export function teamOf(views: unknown): Team[] {
  const out: Team[] = [];
  for (const v of ((views as { views?: unknown[] } | null)?.views ?? []) as { id?: string; name?: string; value?: unknown; can_change?: boolean; version?: number }[]) {
    const query = viewSearch(v.value);
    if (query !== null && typeof v.id === "string" && named(v.name)) out.push({ id: v.id, name: v.name, query, can_change: v.can_change === true, version: v.version ?? 1 });
  }
  return out;
}
