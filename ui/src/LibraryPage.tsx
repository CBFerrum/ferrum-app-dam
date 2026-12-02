// The library: search and browse every asset with facets that show their counts, a tree of collections, tags,
// a selection that is shared by one link, and each asset's look-alikes. The page's state is its URL.

import { useQueries, useQuery, useMutation } from "@tanstack/react-query";
import { useEffect, useRef, useState } from "react";
import { Link, useNavigate, useSearchParams } from "react-router";
import { api, docPath, t, isolate } from "@ferrum/client";
import { ButtonLink, EmptyState, LoadFailed, PageHead, PageStack, useShellTitle } from "@ferrum/kit";
import { Button, Input, Label, Skeleton } from "@ferrum/kit/primitives";
import { countRequest, filtersOf, KINDS, LICENSES, MOST_SHARED, parseQuery, shareRequest, STATUSES, toSearch, tree, empty, type Facet, type Folder, type Node, type Query } from "./library";
import { Thumbnail, type Row } from "./Home";
import { SavedSearches } from "./SavedSearches";

const FIELDS = "id,title,kind,license,status,usage_expires_on,thumbnail,has_location";
const PAGE = 60;
const FACETS: { facet: Facet; label: () => string; options: readonly string[] }[] = [
  { facet: "license", label: () => t("Licence"), options: LICENSES },
  { facet: "kind", label: () => t("Kind"), options: KINDS },
  { facet: "status", label: () => t("Status"), options: STATUSES },
];

interface Listed {
  rows: Row[];
  total?: number;
}
const list = (params: Record<string, string | number | boolean>) => api.get<Listed>(docPath("MediaAsset"), params);

function Branch({ n, q, set, depth }: { n: Node; q: Query; set: (p: Partial<Query>) => void; depth: number }) {
  return (
    <li>
      <Button variant={q.collection === n.id ? "secondary" : "ghost"} style={{ marginInlineStart: depth * 12 }} aria-pressed={q.collection === n.id} onClick={() => set({ collection: q.collection === n.id ? "" : n.id })}>
        {isolate(n.collection_name)}
      </Button>
      {n.children.length > 0 && (
        <ul>
          {n.children.map((c) => (
            <Branch key={c.id} n={c} q={q} set={set} depth={depth + 1} />
          ))}
        </ul>
      )}
    </li>
  );
}

export function Library() {
  useShellTitle(t("Library"));
  const [params, setParams] = useSearchParams();
  const q = parseQuery(params.toString());
  const set = (p: Partial<Query>) => setParams(toSearch({ ...q, ...p }), { replace: true });
  const [limit, setLimit] = useState(PAGE);
  const [picked, setPicked] = useState<Set<string>>(new Set());
  const [similar, setSimilar] = useState<{ title: string; ids: string[] } | null>(null);
  const [sharing, setSharing] = useState(false);
  const [link, setLink] = useState<string | null>(null);
  const search = useRef<HTMLInputElement>(null);
  const navigate = useNavigate();

  useEffect(() => {
    const key = (e: KeyboardEvent) => {
      if (e.key === "/" && !(e.target instanceof HTMLInputElement || e.target instanceof HTMLTextAreaElement || e.target instanceof HTMLSelectElement)) {
        e.preventDefault();
        search.current?.focus();
      }
    };
    window.addEventListener("keydown", key);
    return () => window.removeEventListener("keydown", key);
  }, []);

  const filters = similar ? [["id", "in", similar.ids]] : filtersOf(q);
  const sort = q.sort === "last_day" ? "usage_expires_on asc" : "created_at desc";
  const results = useQuery({
    queryKey: ["dam", "library", toSearch(q), similar?.ids.join(","), limit],
    queryFn: () => list({ filters: JSON.stringify(filters), search: similar ? "" : q.q, sort, limit, count: true, fields: FIELDS }),
    retry: false,
  });
  const folders = useQuery({
    queryKey: ["dam", "collections"],
    queryFn: () => api.get<{ rows: Folder[] }>(docPath("AssetCollection"), { limit: 500, fields: "id,collection_name,parent" }),
  });
  const tags = useQuery({
    queryKey: ["dam", "tags"],
    queryFn: () => api.get<{ rows: { id: string; tag_name: string }[] }>(docPath("AssetTag"), { limit: 200 }),
  });
  const counts = useQueries({
    queries: FACETS.flatMap(({ facet, options }) =>
      options.map((o) => ({
        queryKey: ["dam", "count", facet, o, toSearch({ ...q, [facet]: "" })],
        queryFn: () => {
          const r = countRequest(q, facet, o);
          return list({ filters: JSON.stringify(r.filters), search: r.search, limit: 1, count: true, fields: "id" }).then((x) => x.total ?? x.rows.length);
        },
        retry: false,
      })),
    ),
  });
  const countOf = (facet: Facet, option: string) => {
    let i = 0;
    for (const f of FACETS) for (const o of f.options) { if (f.facet === facet && o === option) return counts[i]?.data; i++; }
    return undefined;
  };
  const meta = useQuery({
    queryKey: ["dam", "meta"],
    queryFn: () => api.get<{ actions?: { name: string; may_run?: boolean }[] }>("/api/meta/MediaAsset"),
    retry: false,
  });
  const mayShare = meta.data?.actions?.find((a) => a.name === "share_asset")?.may_run === true;

  const lookAlikes = useMutation({
    mutationFn: ({ id, title }: { id: string; title: string }) =>
      api.post<{ assets: { id: string }[] }>(`/api/v1/MediaAsset/${id}/actions/find_similar`, {}).then((r) => ({ title, ids: r.assets.map((a) => a.id) })),
    onSuccess: (s) => setSimilar(s.ids.length ? s : { title: s.title, ids: ["00000000-0000-0000-0000-000000000000"] }),
  });
  const share = useMutation({
    mutationFn: (terms: Record<string, unknown>) => {
      const r = shareRequest([...picked], terms);
      return api.post<{ link: string }>(r.path, r.body);
    },
    onSuccess: (r) => setLink(r.link),
  });

  const rows = results.data?.rows ?? [];
  const total = results.data?.total ?? rows.length;
  const roots = tree(folders.data?.rows ?? []);
  const filtered = !!(q.q || q.collection || q.tag || q.license || q.kind || q.status);
  const toggle = (id: string) => setPicked((p) => { const n = new Set(p); if (n.has(id)) n.delete(id); else n.add(id); return n; });
  const close = () => { setSharing(false); setLink(null); };

  return (
    <PageStack>
      <PageHead
        title={t("Library")}
        actions={
          <>
            <ButtonLink to="/add" variant="default">{t("Add from Drive")}</ButtonLink>
            <ButtonLink to="/e/MediaAsset/new" variant="primary">{t("New asset")}</ButtonLink>
          </>
        }
      />
      <div className="flex flex-col gap-4 md:flex-row">
        <details className="md:w-64 md:shrink-0" open>
          <summary className="md:hidden">{t("Filters")}</summary>
          <form role="search" onSubmit={(e) => e.preventDefault()} className="flex flex-col gap-3">
            <Label>
              {t("Search")}
              <Input ref={search} type="search" value={q.q} onChange={(e) => set({ q: e.target.value })} onKeyDown={(e) => { if (e.key === "Escape") set({ q: "" }); }} />
            </Label>
            {FACETS.map(({ facet, label, options }) => (
              <fieldset key={facet}>
                <legend>{label()}</legend>
                {options.map((o) => {
                  const n = countOf(facet, o);
                  return (
                    <label key={o} className={`flex gap-2 ${n === 0 ? "text-muted-foreground" : ""}`}>
                      <input type="checkbox" checked={q[facet] === o} onChange={() => set({ [facet]: q[facet] === o ? "" : o })} />
                      {isolate(o)} {n !== undefined && <span>{n}</span>}
                    </label>
                  );
                })}
              </fieldset>
            ))}
            <fieldset>
              <legend>{t("Collections")}</legend>
              <ul>{roots.map((n) => <Branch key={n.id} n={n} q={q} set={set} depth={0} />)}</ul>
              {(folders.data?.rows.length ?? 0) >= 500 && <p>{t("The first 500 collections are shown.")}</p>}
              <label className="flex gap-2">
                <input type="checkbox" checked={q.below} disabled={!q.collection} onChange={(e) => set({ below: e.target.checked })} />
                {t("and what is inside")}
              </label>
            </fieldset>
            <Label>
              {t("Tag")}
              <select className="block w-full" value={q.tag} onChange={(e) => set({ tag: e.target.value })}>
                <option value="">{t("Any tag")}</option>
                {(tags.data?.rows ?? []).map((g) => <option key={g.id} value={g.id}>{g.tag_name}</option>)}
              </select>
            </Label>
            <Label>
              {t("Sort")}
              <select className="block w-full" value={q.sort} onChange={(e) => set({ sort: e.target.value as Query["sort"] })}>
                <option value="newest">{t("Newest")}</option>
                <option value="last_day">{t("Last day")}</option>
              </select>
            </Label>
          </form>
          <SavedSearches q={q} open={(s) => { setSimilar(null); setParams(s, { replace: true }); }} />
        </details>
        <section className="flex-1" aria-label={t("Results")}>
          {similar && (
            <p role="status">
              {t("Assets that look like {title}", { title: similar.title })} <Button variant="link" onClick={() => setSimilar(null)}>{t("Clear")}</Button>
            </p>
          )}
          <p role="status" aria-live="polite">{results.data ? t("{n} assets", { n: total }) : ""}</p>
          {mayShare && picked.size > 0 && (
            <div className="flex items-center gap-3">
              <span>{t("{n} selected", { n: picked.size })}</span>
              <Button variant="default" disabled={picked.size > MOST_SHARED + 1} title={picked.size > MOST_SHARED + 1 ? t("A link holds 201 assets at most") : undefined} onClick={() => setSharing(true)}>
                {t("Share selection…")}
              </Button>
              <Button variant="ghost" onClick={() => setPicked(new Set())}>{t("Clear selection")}</Button>
            </div>
          )}
          {mayShare && rows.length > 0 && <Button variant="ghost" onClick={() => setPicked(new Set(rows.map((r) => r.id)))}>{t("Select all shown")}</Button>}
          {results.isPending && <Skeleton className="h-64" aria-label={t("Loading")} />}
          {results.isError && <LoadFailed error={results.error} onRetry={() => void results.refetch()} />}
          {results.data && rows.length === 0 && (
            filtered || similar ? (
              <EmptyState title={t("Nothing matches.")}>
                <Button variant="outline" onClick={() => { setSimilar(null); navigate({ search: toSearch(empty) }, { replace: true }); }}>{t("Clear the filters")}</Button>
              </EmptyState>
            ) : (
              <EmptyState title={t("No assets yet")}>
                <ButtonLink to="/e/MediaAsset/new" variant="primary">{t("New asset")}</ButtonLink>
                <ButtonLink to="/add" variant="default">{t("Add from Drive")}</ButtonLink>
              </EmptyState>
            )
          )}
          <ul role="list" className="grid grid-cols-2 gap-3 md:grid-cols-3">
            {rows.map((a) => (
              <li key={a.id} className="flex flex-col gap-1 rounded-md border border-border p-2">
                <div className="flex items-start gap-2">
                  {mayShare && <input type="checkbox" aria-label={t("Select {title}", { title: String(a.title) })} checked={picked.has(a.id)} onChange={() => toggle(a.id)} />}
                  <Thumbnail asset={a} />
                  <Link to={`/view/${a.id}`} className="font-medium">{isolate(String(a.title))}</Link>
                </div>
                <span className="text-sm text-muted-foreground">{[a.kind, a.license, a.status].filter(Boolean).map(String).join(" · ")}</span>
                <span className="flex gap-2 text-sm">
                  <Link to={`/e/MediaAsset/${a.id}`}>{t("Open the record")}</Link>
                  <Button variant="link" disabled={lookAlikes.isPending} onClick={() => lookAlikes.mutate({ id: a.id, title: String(a.title) })}>{t("Find look-alikes")}</Button>
                </span>
              </li>
            ))}
          </ul>
          {lookAlikes.isError && <p role="alert">{lookAlikes.error instanceof Error ? lookAlikes.error.message : t("It failed")}</p>}
          {rows.length >= limit && (
            limit >= 600 ? <p>{t("Narrow the search to see more.")}</p> : <Button variant="outline" onClick={() => setLimit(limit + PAGE)}>{t("Load more")}</Button>
          )}
        </section>
      </div>
      {sharing && (
        <section aria-label={t("Share selection")} role="dialog" className="rounded-md border border-border p-4">
          {link ? (
            <>
              <p>{t("Shown once: copy it now")}</p>
              <Input readOnly value={link} aria-label={t("The link")} />
              <Button variant="default" onClick={() => void navigator.clipboard?.writeText(link)}>{t("Copy")}</Button>
              <Button variant="ghost" onClick={close}>{t("Close")}</Button>
            </>
          ) : (
            <form
              onSubmit={(e) => {
                e.preventDefault();
                const f = new FormData(e.currentTarget);
                share.mutate({ recipient: f.get("recipient"), channel: f.get("channel"), expires_on: f.get("expires_on"), max_downloads: f.get("max_downloads") ? Number(f.get("max_downloads")) : undefined, watermark: f.get("watermark") || undefined });
              }}
              className="flex flex-col gap-2"
            >
              <Label>{t("For")}<Input name="recipient" required /></Label>
              <Label>{t("Used for")}<select name="channel" className="block w-full">{["Web", "Social", "Print", "Advertising", "Email", "Internal"].map((c) => <option key={c}>{c}</option>)}</select></Label>
              <Label>{t("Works until")}<Input name="expires_on" type="date" required /></Label>
              <Label>{t("Downloads allowed")}<Input name="max_downloads" type="number" min={1} max={5000} /></Label>
              <Label>{t("Watermark")}<Input name="watermark" maxLength={60} /></Label>
              {share.isError && <p role="alert">{share.error instanceof Error ? share.error.message : t("It failed")}</p>}
              <div className="flex gap-2">
                <Button type="submit" variant="default" disabled={share.isPending}>{t("Share")}</Button>
                <Button type="button" variant="ghost" onClick={close}>{t("Cancel")}</Button>
              </div>
            </form>
          )}
        </section>
      )}
    </PageStack>
  );
}
