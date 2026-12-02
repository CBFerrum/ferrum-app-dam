// A set of assets shared by one link (a collection or a selection): what people outside the workspace open, without
// signing in. The grid, a download for each asset, and the days and downloads the link has left.

import { useInfiniteQuery } from "@tanstack/react-query";
import { Download, File } from "lucide-react";
import { useParams } from "react-router";
import { ApiError, t, isolate } from "@ferrum/client";
import { Button, Skeleton } from "@ferrum/kit/primitives";

export interface SharedAsset {
  id: string;
  title: string;
  kind?: string | null;
  size?: number | null;
  content_type?: string | null;
  thumbnail: boolean;
}
export interface SharedSet {
  for?: string | null;
  works_until: string;
  downloads_left: number;
  total: number;
  assets: SharedAsset[];
}

/** One request brings this many assets (the server's page). */
const PAGE = 100;

/** JSON from a public endpoint. Plain fetch: any failure is an unknown link. */
async function call(url: string): Promise<SharedSet> {
  const r = await fetch(url);
  if (!r.ok) throw new ApiError(r.status, "error", r.status === 429 ? t("Too many requests: try again in a minute.") : t("This link does not work."));
  return r.json() as Promise<SharedSet>;
}

export const sizeText = (n?: number | null) => (n == null ? "" : n < 1024 ? `${n} B` : n < 1048576 ? `${Math.round(n / 1024)} KB` : `${(n / 1048576).toFixed(1)} MB`);

/** The grid for data already read: separate from the query so it can be drawn from the cache. */
export function SharedGrid({ set, base, more }: { set: SharedSet; base: string; more?: React.ReactNode }) {
  if (set.assets.length === 0) return <p role="status">{t("Nothing in this link can be used right now.")}</p>;
  return (
    <>
      <ul className="grid grid-cols-2 gap-4 md:grid-cols-4" aria-label={t("Shared assets")}>
        {set.assets.map((a) => (
          <li key={a.id} className="flex flex-col gap-2 rounded-md border border-border p-2">
            {a.thumbnail ? (
              <img src={`${base}/${a.id}/thumbnail`} alt="" className="aspect-square w-full rounded-sm bg-surface-2 object-cover" />
            ) : (
              <span aria-hidden="true" className="flex aspect-square w-full items-center justify-center rounded-sm bg-surface-2 text-muted-foreground">
                <File className="size-8" />
              </span>
            )}
            <span className="truncate font-medium">{isolate(a.title)}</span>
            <span className="text-sm text-muted-foreground">{[a.kind, sizeText(a.size)].filter(Boolean).join(" · ")}</span>
            <Button asChild variant="outline" size="sm">
              <a href={`${base}/${a.id}`} download aria-label={t("Download {title}", { title: a.title })}>
                <Download className="size-4" aria-hidden="true" /> {t("Download")}
              </a>
            </Button>
          </li>
        ))}
      </ul>
      {more}
    </>
  );
}

export function SharedPage() {
  const { tenant = "", token = "" } = useParams();
  const base = `/api/site/${encodeURIComponent(tenant)}/dam/set/${encodeURIComponent(token)}`;
  const q = useInfiniteQuery({
    queryKey: ["dam-shared", tenant, token],
    initialPageParam: 0,
    queryFn: ({ pageParam }) => call(`${base}?offset=${pageParam}`),
    getNextPageParam: (last, pages) => {
      const seen = pages.reduce((n, p) => n + p.assets.length, 0);
      return seen < last.total ? seen : undefined;
    },
    retry: false,
  });
  if (q.isPending) return <Skeleton className="m-4 h-64" aria-label={t("Loading")} />;
  if (q.isError) return <p role="alert" className="m-4">{q.error instanceof Error ? q.error.message : t("This link does not work.")}</p>;
  const first = q.data.pages[0]!;
  const set: SharedSet = { ...first, assets: q.data.pages.flatMap((p) => p.assets) };
  return (
    <main className="mx-auto flex max-w-5xl flex-col gap-4 p-4">
      <header>
        <h1 className="text-xl font-semibold">{first.for ? t("Shared for {name}", { name: first.for }) : t("Shared assets")}</h1>
        <p className="text-sm text-muted-foreground">{t("Works until {day}; {n} downloads left", { day: first.works_until, n: first.downloads_left })}</p>
      </header>
      <SharedGrid
        set={set}
        base={base}
        more={
          q.hasNextPage ? (
            <Button variant="outline" onClick={() => void q.fetchNextPage()} disabled={q.isFetchingNextPage}>
              {t("Load more")}
            </Button>
          ) : null
        }
      />
    </main>
  );
}
void PAGE;
