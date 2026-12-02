import { describe, expect, it } from "vitest";
import { ending, storedUrl } from "./Home";
import { countRequest, filtersOf, MOST_SAVED, mineOf, parseQuery, shareRequest, teamOf, toSearch, tree, viewSearch, withSaved } from "./library";
import { player, previewUrl } from "./View";

describe("the library", () => {
  it("lists rights ending within the window, soonest first", () => {
    const l = ending(
      [
        { id: "later", usage_expires_on: "2027-02-01" },
        { id: "b", usage_expires_on: "2026-11-20" },
        { id: "a", usage_expires_on: "2026-11-10" },
        { id: "gone", usage_expires_on: "2026-10-01" },
        { id: "forever" },
      ],
      "2026-11-04",
    );
    expect(l.map((x) => x.id)).toEqual(["a", "b"]);
  });

  it("uses the days the workspace sets", () => {
    const l = [{ id: "a", usage_expires_on: "2026-11-10" }, { id: "b", usage_expires_on: "2026-11-24" }];
    expect(ending(l, "2026-11-04", 14).map((x) => x.id)).toEqual(["a"]);
    expect(ending(l, "2026-11-04", 30).map((x) => x.id)).toEqual(["a", "b"]);
  });
});

describe("thumbnails", () => {
  it("are read only from the platform's stored files", () => {
    expect(storedUrl("/files/0190f1a2-3b4c-7d5e-8f60-123456789abc")).toBe("/files/0190f1a2-3b4c-7d5e-8f60-123456789abc");
    expect(storedUrl("https://elsewhere.test/x.png")).toBeNull();
    expect(storedUrl("/files/../api/x")).toBeNull();
    expect(storedUrl(null)).toBeNull();
  });
});

describe("an asset seen whole", () => {
  it("is played, read or shown only for the kinds the preview route answers", () => {
    expect(player("video/mp4")).toBe("video");
    expect(player("Audio/MPEG; charset=binary")).toBe("audio");
    expect(player("application/pdf")).toBe("pdf");
    expect(player("image/webp")).toBe("image");
    for (const t of ["text/html", "image/svg+xml", "application/zip", "", null]) expect(player(t)).toBeNull();
    expect(previewUrl("a/b")).toBe("/api/app/dam/preview/a%2Fb");
  });
});

describe("the library's query", () => {
  const c = "0190f1a2-3b4c-7d5e-8f60-123456789abc";
  it("survives the URL and drops what it does not know", () => {
    const q = parseQuery(`q=logo&collection=${c}&below=1&license=Owned&kind=Nonsense&evil=1&sort=last_day`);
    expect(q).toMatchObject({ q: "logo", collection: c, below: true, license: "Owned", kind: "", sort: "last_day" });
    expect(parseQuery(toSearch(q))).toEqual(q);
    expect(parseQuery("collection=not-an-id&below=1").below).toBe(false);
  });
  it("makes filters: below is a like on the path, a tag is the table's field", () => {
    const q = parseQuery(`collection=${c}&below=1&tag=${c}&status=Approved`);
    expect(filtersOf(q)).toEqual([["collection_path", "like", `%/${c}/%`], ["tag_list.tag", "=", c], ["status", "=", "Approved"]]);
  });
  it("leaves a facet's own filter out of its counts", () => {
    const q = parseQuery("q=logo&license=Owned&status=Approved");
    expect(countRequest(q, "license", "Licensed")).toEqual({ filters: [["status", "=", "Approved"], ["license", "=", "Licensed"]], search: "logo" });
  });
  it("builds a tree from flat collections, a missing parent at the top", () => {
    const t = tree([{ id: "b", collection_name: "B", parent: "a" }, { id: "a", collection_name: "A" }, { id: "x", collection_name: "X", parent: "gone" }]);
    expect(t.map((n) => n.id)).toEqual(["a", "x"]);
    expect(t[0]!.children.map((n) => n.id)).toEqual(["b"]);
  });
  it("ignores a shared view that is not a library search", () => {
    expect(viewSearch({ filters: [] })).toBeNull();
    expect(viewSearch({ dam_library: "license=Owned&x=1" })).toBe("license=Owned");
  });
  it("shares the first with the rest", () => {
    const r = shareRequest(["a", "b", "c"], { recipient: "X" });
    expect(r.path).toBe("/api/v1/MediaAsset/a/actions/share_asset");
    expect(r.body).toEqual({ recipient: "X", with: ["b", "c"] });
  });
  it("reads my saved searches whole, and cleaned like a URL", () => {
    const prefs = { "dam:library": { value: { searches: [{ name: "Logos", query: "q=logo&evil=1&kind=Nope" }, { name: "", query: "q=x" }, { query: "q=y" }, "junk"] } } };
    expect(mineOf(prefs)).toEqual([{ name: "Logos", query: "q=logo" }]);
    expect(mineOf({})).toEqual([]);
    expect(mineOf(null)).toEqual([]);
  });
  it("keeps at most thirty, replaces a name saved again, and refuses a nameless one", () => {
    const full = Array.from({ length: MOST_SAVED }, (_, i) => ({ name: `s${String(i).padStart(2, "0")}`, query: "q=a" }));
    expect(withSaved(full, "new", "q=b")).toBeNull();
    expect(withSaved(full, "s03", "q=b")!.find((s) => s.name === "s03")!.query).toBe("q=b");
    expect(withSaved(full, "s03", "q=b")).toHaveLength(MOST_SAVED);
    expect(withSaved([], "  ", "q=b")).toBeNull();
    expect(withSaved([{ name: "b", query: "" }], " a ", "q=x")!.map((s) => s.name)).toEqual(["a", "b"]);
  });
  it("lists only the team's views that are library searches, as the page would run them", () => {
    const views = { views: [{ id: "1", name: "Owned", value: { dam_library: "license=Owned&x=1" }, can_change: true, version: 2 }, { id: "2", name: "A list", value: { filters: [] } }] };
    expect(teamOf(views)).toEqual([{ id: "1", name: "Owned", query: "license=Owned", can_change: true, version: 2 }]);
  });
});
