// A shared set's grid, drawn from data (the route table is inside mountApp and cannot be imported).

import { renderToString } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { SharedGrid, sizeText } from "./Shared";

const set = {
  for: "Daily Times",
  works_until: "2026-12-01",
  downloads_left: 5,
  total: 2,
  assets: [
    { id: "a1", title: "Logo", kind: "Image", size: 600, content_type: "image/png", thumbnail: true },
    { id: "a2", title: "Brief", kind: "PDF", size: 2048, content_type: "application/pdf", thumbnail: false },
  ],
};
const draw = (s: typeof set) => renderToString(<SharedGrid set={s} base="/api/site/brand/dam/set/tok" />).replace(/<!-- -->/g, "");

describe("a shared set", () => {
  it("lists each asset with a download named by its title", () => {
    const html = draw(set);
    expect(html).toContain('href="/api/site/brand/dam/set/tok/a1"');
    expect(html).toContain("Download Logo");
    expect(html).toContain("/api/site/brand/dam/set/tok/a1/thumbnail");
    expect(html).not.toContain("/a2/thumbnail");
  });
  it("says when nothing can be used", () => {
    expect(draw({ ...set, assets: [], total: 0 })).toContain("Nothing in this link can be used right now.");
  });
  it("shows sizes", () => {
    expect(sizeText(2048)).toBe("2 KB");
  });
});
