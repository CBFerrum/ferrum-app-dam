// The Add page's own working out. The route table is inside mountApp and cannot be imported: the page is drawn by the real route table in the browser walk.
import { describe, expect, it } from "vitest";
import { batches, matchRows, parseCsv } from "./add";

const files = [
  { id: "f1", kind: "file" as const, name: "Logo.png" },
  { id: "f2", kind: "file" as const, name: "press, kit.png" },
];

describe("csv rows match files by name", () => {
  it("ignores case, keeps a quoted comma, lists what matched nothing, and reads ; as the tags' separator", () => {
    const csv = parseCsv('name,title,tags\nlogo.PNG,"The ""mark""",spring;brand\n"press, kit.png",Kit,\nmissing.png,X,\n');
    const { rows, unmatched } = matchRows(csv, files);
    expect(rows).toEqual([
      { file: "f1", title: 'The "mark"', tags: "spring;brand" },
      { file: "f2", title: "Kit" },
    ]);
    expect(unmatched).toEqual(["missing.png"]);
  });
});

describe("batches", () => {
  it("are of a hundred", () => {
    const all = Array.from({ length: 250 }, (_, i) => i);
    expect(batches(all).map((b) => b.length)).toEqual([100, 100, 50]);
  });
});
