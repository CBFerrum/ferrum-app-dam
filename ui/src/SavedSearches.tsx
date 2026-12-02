// The library's saved searches: mine (kept in the person's preferences) and the team's (views of the asset list).
// A saved search is only a query string; opening one sets the page's URL, which cleans it as any URL is cleaned.

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { ApiError, api, errorMessage, isolate, t } from "@ferrum/client";
import { Button, Input, Label } from "@ferrum/kit/primitives";
import { mineOf, PREF_SCOPE, teamOf, toSearch, withSaved, type Query, type Saved } from "./library";

const VIEWS = "/api/views/MediaAsset";
type Prefs = { prefs: Record<string, { value?: { searches?: unknown }; version?: number }> };

export function SavedSearches({ q, open }: { q: Query; open: (search: string) => void }) {
  const cache = useQueryClient();
  const [name, setName] = useState("");
  const [team, setTeam] = useState(false);
  const [refused, setRefused] = useState(false);
  const prefs = useQuery({ queryKey: ["dam", "prefs"], queryFn: () => api.get<Prefs>("/api/prefs"), retry: false });
  const views = useQuery({ queryKey: ["dam", "views"], queryFn: () => api.get<unknown>(VIEWS), retry: false });
  const mine = mineOf(prefs.data?.prefs);
  const theirs = teamOf(views.data);
  const version = prefs.data?.prefs[PREF_SCOPE]?.version;
  const search = toSearch(q);

  const keep = useMutation({
    mutationFn: (list: Saved[]) => api.put(`/api/prefs/${PREF_SCOPE}`, { value: { searches: list }, version }),
    onSuccess: () => cache.invalidateQueries({ queryKey: ["dam", "prefs"] }),
  });
  const share = useMutation({
    mutationFn: () => api.post(VIEWS, { name: name.trim(), value: { dam_library: search } }),
    onSuccess: () => {
      setName("");
      return cache.invalidateQueries({ queryKey: ["dam", "views"] });
    },
    onError: (e) => {
      if (e instanceof ApiError && e.status === 403) {
        setRefused(true);
        setTeam(false);
      }
    },
  });
  const drop = useMutation({
    mutationFn: (id: string) => api.del(`${VIEWS}/${id}`),
    onSuccess: () => cache.invalidateQueries({ queryKey: ["dam", "views"] }),
  });

  const save = () => {
    if (team) return share.mutate();
    const list = withSaved(mine, name, search);
    if (list) keep.mutate(list, { onSuccess: () => setName("") });
  };
  const failed = [keep, share, drop].find((m) => m.isError)?.error;
  const full = name.trim() !== "" && !team && withSaved(mine, name, search) === null;

  return (
    <details>
      <summary>{t("Saved searches")}</summary>
      {(prefs.isError || views.isError) && <p role="alert">{t("Saved searches could not be loaded.")}</p>}
      <fieldset>
        <legend>{t("Mine")}</legend>
        {mine.length === 0 && <p>{t("None saved yet.")}</p>}
        <ul>
          {mine.map((s) => (
            <li key={s.name} className="flex gap-2">
              <Button variant="link" onClick={() => open(s.query)}>{isolate(s.name)}</Button>
              <Button variant="ghost" aria-label={t("Delete {name}", { name: s.name })} disabled={keep.isPending} onClick={() => keep.mutate(mine.filter((x) => x.name !== s.name))}>
                {t("Delete")}
              </Button>
            </li>
          ))}
        </ul>
      </fieldset>
      <fieldset>
        <legend>{t("The team's")}</legend>
        {theirs.length === 0 && <p>{t("None shared yet.")}</p>}
        <ul>
          {theirs.map((s) => (
            <li key={s.id} className="flex gap-2">
              <Button variant="link" onClick={() => open(s.query)}>{isolate(s.name)}</Button>
              {s.can_change && (
                <Button variant="ghost" aria-label={t("Stop sharing {name}", { name: s.name })} disabled={drop.isPending} onClick={() => drop.mutate(s.id)}>
                  {t("Stop sharing")}
                </Button>
              )}
            </li>
          ))}
        </ul>
      </fieldset>
      <form
        className="flex flex-col gap-2"
        onSubmit={(e) => {
          e.preventDefault();
          save();
        }}
      >
        <Label>
          {t("Save this search as")}
          <Input value={name} maxLength={80} onChange={(e) => setName(e.target.value)} />
        </Label>
        <label className="flex gap-2">
          <input type="checkbox" checked={team} disabled={refused} onChange={(e) => setTeam(e.target.checked)} />
          {t("Share with the team")}
        </label>
        {refused && <p>{t("You may not share searches with the team.")}</p>}
        {full && <p>{t("Thirty searches are saved: delete one first.")}</p>}
        {failed && <p role="alert">{errorMessage(failed)}</p>}
        <Button type="submit" variant="default" disabled={name.trim() === "" || full || keep.isPending || share.isPending}>{t("Save this search")}</Button>
      </form>
    </details>
  );
}
