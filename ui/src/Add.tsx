// Add assets from a Drive folder: choose the folder and its files, say what they get (by hand or with a CSV), add
// them a hundred at a time, and see what was made and what was refused and why.

import { useMutation, useQuery } from "@tanstack/react-query";
import { useState, type ChangeEvent } from "react";
import { Link } from "react-router";
import { api, docPath, t, isolate } from "@ferrum/client";
import { EmptyState, LoadFailed, PageHead, PageStack, useShellTitle } from "@ferrum/kit";
import { Button, Input, Label } from "@ferrum/kit/primitives";
import { BATCH, batches, matchRows, parseCsv, type Entry, type FileRow } from "./add";

interface Listed {
  folder: Entry;
  breadcrumbs: { id: string; name: string }[];
  items: Entry[];
}
interface Outcome {
  made: { file: string; asset: string; title: string }[];
  refused: { file: string; why: string }[];
}

/** The files shown of one folder at most. */
const MOST = 1000;

export function Add() {
  useShellTitle(t("Add from Drive"));
  const [folder, setFolder] = useState<string | undefined>(undefined);
  const [ticked, setTicked] = useState<Set<string> | null>(null);
  const [collection, setCollection] = useState("");
  const [defaults, setDefaults] = useState({ license: "Owned", licensor: "", usage_expires_on: "", territories: "", tags: "" });
  const [csv, setCsv] = useState<{ rows: FileRow[]; unmatched: string[] } | null>(null);
  const [outcome, setOutcome] = useState<Outcome>({ made: [], refused: [] });
  const [progress, setProgress] = useState<{ done: number; n: number } | null>(null);

  const listing = useQuery({
    queryKey: ["dam", "add", folder ?? "top"],
    queryFn: ({ signal }) => api.get<Listed>("/api/app/drive/list_folder", folder ? { folder, limit: 200 } : { limit: 200 }, signal),
    retry: false,
  });
  const collections = useQuery({
    queryKey: ["dam", "collections"],
    queryFn: () => api.get<{ rows: { id: string; collection_name: string }[] }>(docPath("AssetCollection"), { limit: 500 }).then((r) => r.rows),
  });

  const files = (listing.data?.items ?? []).filter((e) => e.kind === "file").slice(0, MOST);
  const chosen = ticked ?? new Set(files.map((f) => f.id));
  const ids = files.filter((f) => chosen.has(f.id)).map((f) => f.id);

  const run = useMutation({
    mutationFn: async (rest: string[]) => {
      setProgress({ done: 0, n: rest.length });
      let done = 0;
      for (const part of batches(rest)) {
        const rows = (csv?.rows ?? []).filter((r) => part.includes(r.file));
        const body = {
          files: part,
          rows,
          license: defaults.license || undefined,
          licensor: defaults.licensor || undefined,
          usage_expires_on: defaults.usage_expires_on || undefined,
          territories: defaults.territories || undefined,
          tags: defaults.tags.split(";").map((w) => w.trim()).filter(Boolean),
        };
        const r = await api.post<Outcome>(`/api/v1/AssetCollection/${collection}/actions/add_assets`, body);
        setOutcome((o) => ({ made: [...o.made, ...r.made], refused: [...o.refused, ...r.refused] }));
        done += part.length;
        setProgress({ done, n: rest.length });
      }
    },
  });
  const left = ids.filter((f) => !outcome.made.some((m) => m.file === f) && !outcome.refused.some((m) => m.file === f));

  const upload = async (e: ChangeEvent<HTMLInputElement>) => {
    const text = await e.target.files?.[0]?.text();
    if (text !== undefined) setCsv(matchRows(parseCsv(text), files));
  };
  const toggle = (id: string) => setTicked(() => {
    const next = new Set(chosen);
    if (next.has(id)) next.delete(id);
    else next.add(id);
    return next;
  });

  return (
    <PageStack>
      <PageHead title={t("Add from Drive")} />
      {listing.isPending && <p role="status">{t("Loading")}</p>}
      {listing.isError && <LoadFailed error={listing.error} onRetry={() => void listing.refetch()} />}
      {listing.data && (
        <section aria-label={t("Folder")} className="flex flex-col gap-2">
          <nav aria-label={t("Breadcrumb")} className="flex gap-2 text-sm">
            <Button variant="link" onClick={() => { setFolder(undefined); setTicked(null); }}>{t("My files")}</Button>
            {listing.data.breadcrumbs.map((b) => (
              <Button key={b.id} variant="link" onClick={() => { setFolder(b.id); setTicked(null); }}>{isolate(b.name)}</Button>
            ))}
          </nav>
          <ul>
            {listing.data.items.filter((e) => e.kind === "folder").map((f) => (
              <li key={f.id}>
                <Button variant="ghost" onClick={() => { setFolder(f.id); setTicked(null); }}>{t("Open {name}", { name: f.name })}</Button>
              </li>
            ))}
          </ul>
          {files.length === 0 ? (
            <EmptyState title={t("You have no files in Drive yet.")} />
          ) : (
            <table className="w-full text-sm">
              <thead>
                <tr>
                  <th scope="col">
                    <input type="checkbox" aria-label={t("Select all")} checked={ids.length === files.length} onChange={(e) => setTicked(e.target.checked ? new Set(files.map((f) => f.id)) : new Set())} />
                  </th>
                  <th scope="col" className="text-start">{t("Name")}</th>
                </tr>
              </thead>
              <tbody>
                {files.map((f) => (
                  <tr key={f.id}>
                    <td><input type="checkbox" aria-label={f.name} checked={chosen.has(f.id)} onChange={() => toggle(f.id)} /></td>
                    <td>{isolate(f.name)}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
          {(listing.data.items.filter((e) => e.kind === "file").length > MOST) && <p>{t("Only the first 1,000 files are shown; add the rest from a second folder.")}</p>}
        </section>
      )}
      <section aria-label={t("What they get")} className="grid gap-3 md:grid-cols-2">
        <Label>
          {t("Collection")}
          <select className="block w-full" value={collection} onChange={(e) => setCollection(e.target.value)}>
            <option value="">{t("Choose a collection")}</option>
            {(collections.data ?? []).map((c) => <option key={c.id} value={c.id}>{c.collection_name}</option>)}
          </select>
        </Label>
        <Label>
          {t("Licence")}
          <select className="block w-full" value={defaults.license} onChange={(e) => setDefaults({ ...defaults, license: e.target.value })}>
            {["Owned", "Licensed", "Royalty Free", "Creative Commons", "Editorial Only"].map((l) => <option key={l}>{l}</option>)}
          </select>
        </Label>
        {(["licensor", "territories", "tags"] as const).map((k) => (
          <Label key={k}>
            {k === "licensor" ? t("Licensor") : k === "territories" ? t("Territories") : t("Tags (separated by semicolons)")}
            <Input value={defaults[k]} onChange={(e) => setDefaults({ ...defaults, [k]: e.target.value })} />
          </Label>
        ))}
        <Label>
          {t("Last day")}
          <Input type="date" value={defaults.usage_expires_on} onChange={(e) => setDefaults({ ...defaults, usage_expires_on: e.target.value })} />
        </Label>
        <Label>
          {t("A CSV of what each file gets")}
          <Input type="file" accept=".csv,text/csv" onChange={(e) => void upload(e)} />
        </Label>
        {csv && (
          <p role="status">
            {t("{n} rows matched", { n: csv.rows.length })}
            {csv.unmatched.length > 0 && ` · ${t("No file named")}: ${csv.unmatched.map(isolate).join(", ")}`}
          </p>
        )}
      </section>
      <div className="flex items-center gap-3">
        <Button variant="primary" disabled={!collection || ids.length === 0 || run.isPending} onClick={() => run.mutate(left.length ? left : ids)}>
          {t("Add {n} assets", { n: left.length ? left.length : ids.length })}
        </Button>
        {progress && <span role="status">{t("{done} of {n}", progress)}</span>}
        {run.isError && <Button variant="outline" onClick={() => run.mutate(left)}>{t("Retry")}</Button>}
      </div>
      {run.isError && <p role="alert">{run.error instanceof Error ? run.error.message : t("It failed")}</p>}
      {(outcome.made.length > 0 || outcome.refused.length > 0) && (
        <section aria-label={t("Result")}>
          <h2>{t("Made")} ({outcome.made.length})</h2>
          <ul>{outcome.made.map((m) => <li key={m.asset}><Link to={`/view/${m.asset}`}>{isolate(m.title)}</Link></li>)}</ul>
          <h2>{t("Refused")} ({outcome.refused.length})</h2>
          <ul>{outcome.refused.map((r) => <li key={r.file}>{files.find((f) => f.id === r.file)?.name ?? r.file}: {isolate(r.why)}</li>)}</ul>
          {collection && <Link to={`/e/AssetCollection/${collection}`}>{t("Open the collection")}</Link>}
        </section>
      )}
      <span hidden>{BATCH}</span>
    </PageStack>
  );
}
