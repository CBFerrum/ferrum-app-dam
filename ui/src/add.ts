// What the Add page works out by itself: a CSV's rows matched to files by name, and batches of a hundred files.

export interface Entry {
  id: string;
  kind: "file" | "folder";
  name: string;
  size?: number | null;
}

export const BATCH = 100;

/** Rows of a CSV: quoted fields may hold commas, quotes ("" is one) and newlines. */
export function parseCsv(text: string): string[][] {
  const rows: string[][] = [];
  let row: string[] = [];
  let field = "";
  let quoted = false;
  for (let i = 0; i < text.length; i++) {
    const c = text[i]!;
    if (quoted) {
      if (c === '"' && text[i + 1] === '"') {
        field += '"';
        i++;
      } else if (c === '"') quoted = false;
      else field += c;
    } else if (c === '"') quoted = true;
    else if (c === ",") {
      row.push(field);
      field = "";
    } else if (c === "\n" || c === "\r") {
      if (c === "\r" && text[i + 1] === "\n") i++;
      row.push(field);
      field = "";
      if (row.some((f) => f.trim() !== "")) rows.push(row);
      row = [];
    } else field += c;
  }
  row.push(field);
  if (row.some((f) => f.trim() !== "")) rows.push(row);
  return rows;
}

const FIELDS = ["title", "license", "licensor", "usage_expires_on", "territories", "tags", "description", "allow_duplicate"] as const;

export interface FileRow {
  file: string;
  [k: string]: unknown;
}

/** The rows of a CSV (header row first, `name` naming the file) matched to `files` by name, any case; the names that matched none. */
export function matchRows(csv: string[][], files: Entry[]): { rows: FileRow[]; unmatched: string[] } {
  const [head = [], ...body] = csv;
  const cols = head.map((h) => h.trim().toLowerCase());
  const at = (n: string) => cols.indexOf(n);
  const byName = new Map(files.map((f) => [f.name.toLowerCase(), f.id]));
  const rows: FileRow[] = [];
  const unmatched: string[] = [];
  for (const r of body) {
    const name = (r[at("name")] ?? "").trim();
    const file = byName.get(name.toLowerCase());
    if (!file) {
      if (name) unmatched.push(name);
      continue;
    }
    const row: FileRow = { file };
    for (const f of FIELDS) {
      const v = (r[at(f)] ?? "").trim();
      if (v === "") continue;
      row[f] = f === "allow_duplicate" ? /^(1|true|yes)$/i.test(v) : v;
    }
    rows.push(row);
  }
  return { rows, unmatched };
}

/** `ids` in batches of a hundred. */
export function batches<T>(ids: T[], size = BATCH): T[][] {
  const out: T[][] = [];
  for (let i = 0; i < ids.length; i += size) out.push(ids.slice(i, i + size));
  return out;
}
