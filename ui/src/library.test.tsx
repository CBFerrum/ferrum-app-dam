// The library page drawn once, on the server's side of React, from data the page would have fetched. The route
// table is inside mountApp (main.tsx) and cannot be imported, so the page is drawn here under a router of its own.

import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { renderToString } from "react-dom/server";
import { StaticRouter } from "react-router";
import { describe, expect, it } from "vitest";
import { Library } from "./LibraryPage";
import { KINDS, LICENSES, parseQuery, STATUSES, toSearch } from "./library";

const rows = [
  { id: "a1", title: "Logo", kind: "Image", license: "Owned", status: "Approved" },
  { id: "a2", title: "Brief", kind: "PDF", license: "Owned", status: "Draft" },
];

function draw(location: string, seed: (qc: QueryClient, key: string) => void) {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false, staleTime: Infinity } } });
  seed(qc, toSearch(parseQuery(location.split("?")[1] ?? "")));
  return renderToString(
    <QueryClientProvider client={qc}>
      <StaticRouter location={location}>
        <Library />
      </StaticRouter>
    </QueryClientProvider>,
  ).replace(/<!-- -->/g, "");
}

/** What the page keeps under the keys it asks with: results, one count per option, and what the person may run. */
const seed =
  (found: typeof rows, mayShare: boolean, extra: (qc: QueryClient) => void = () => {}) =>
  (qc: QueryClient, key: string) => {
    qc.setQueryData(["dam", "library", key, undefined, 60], { rows: found, total: found.length });
    qc.setQueryData(["dam", "collections"], { rows: [{ id: "c1", collection_name: "Campaigns" }] });
    qc.setQueryData(["dam", "tags"], { rows: [] });
    qc.setQueryData(["dam", "meta"], { actions: [{ name: "share_asset", may_run: mayShare }] });
    const q = parseQuery(key);
    for (const [facet, options] of [["license", LICENSES], ["kind", KINDS], ["status", STATUSES]] as const)
      for (const o of options) qc.setQueryData(["dam", "count", facet, o, toSearch({ ...q, [facet]: "" })], o === "Licensed" ? 41 : 0);
    extra(qc);
  };

describe("the library page", () => {
  it("shows the grid, the counts beside the options and the chosen option ticked", () => {
    const html = draw("/library?license=Owned", seed(rows, false));
    for (const word of ["Logo", "Brief", "2 assets", "Campaigns", "Licensed", "41"]) expect(html, word).toContain(word);
    expect(html).toMatch(/<input type="checkbox" checked=""[^>]*\/>Owned/);
    expect(html).not.toMatch(/<input type="checkbox" checked=""[^>]*\/>Licensed/);
    expect(html).toContain('href="/view/a1"');
  });
  it("says when nothing matches and offers to clear the filters", () => {
    const html = draw("/library?license=Owned", seed([], false));
    expect(html).toContain("Nothing matches.");
    expect(html).toContain("Clear the filters");
  });
  it("says when the library is empty", () => {
    const html = draw("/library", seed([], false));
    expect(html).toContain("No assets yet");
    expect(html).not.toContain("Clear the filters");
  });
  it("offers selection ticks only to someone who may share", () => {
    expect(draw("/library", seed(rows, false))).not.toContain("Select Logo");
    const html = draw("/library", seed(rows, true));
    expect(html).toContain('aria-label="Select Logo"');
    expect(html).toContain("Select all shown");
  });
  it("lists my saved searches and the team's, ignoring a shared view that is not a library search", () => {
    const html = draw(
      "/library",
      seed(rows, false, (qc) => {
        qc.setQueryData(["dam", "prefs"], { prefs: { "dam:library": { value: { searches: [{ name: "My logos", query: "q=logo" }] }, version: 3 } } });
        qc.setQueryData(["dam", "views"], {
          views: [
            { id: "v1", name: "Owned by us", value: { dam_library: "license=Owned" }, can_change: true },
            { id: "v2", name: "An asset list", value: { filters: [] }, can_change: true },
          ],
        });
      }),
    );
    for (const word of ["Saved searches", "My logos", "Owned by us", "Save this search as", "Share with the team", "Stop sharing Owned by us"]) expect(html, word).toContain(word);
    expect(html).not.toContain("An asset list");
  });
});
