import type { Entry, Path } from "@/api/types/files";

const hex = (byte: number): string => `\\x${byte.toString(16).padStart(2, "0")}`;

function sequence(bytes: Uint8Array, at: number): number {
  const first = bytes[at];
  if (first < 0x80) return 1;
  const within = (index: number, low = 0x80, high = 0xbf): boolean => index < bytes.length && bytes[index] >= low && bytes[index] <= high;
  if (first >= 0xc2 && first <= 0xdf) return within(at + 1) ? 2 : 0;
  if (first === 0xe0) return within(at + 1, 0xa0) && within(at + 2) ? 3 : 0;
  if (first === 0xed) return within(at + 1, 0x80, 0x9f) && within(at + 2) ? 3 : 0;
  if (first >= 0xe1 && first <= 0xef) return within(at + 1) && within(at + 2) ? 3 : 0;
  if (first === 0xf0) return within(at + 1, 0x90) && within(at + 2) && within(at + 3) ? 4 : 0;
  if (first >= 0xf1 && first <= 0xf3) return within(at + 1) && within(at + 2) && within(at + 3) ? 4 : 0;
  if (first === 0xf4) return within(at + 1, 0x80, 0x8f) && within(at + 2) && within(at + 3) ? 4 : 0;
  return 0;
}

// Each character as its bytes say it, a byte-order mark among them wherever it stands.
const decoder = new TextDecoder("utf-8", { ignoreBOM: true });
const encoder = new TextEncoder();

const backslash = 0x5c;
const isHex = (byte: number | undefined) =>
  byte !== undefined && ((byte >= 0x30 && byte <= 0x39) || (byte >= 0x41 && byte <= 0x46) || (byte >= 0x61 && byte <= 0x66));

// A path as text: a byte that is not valid UTF-8 as \xNN, and a byte-order mark the same way, as \xef\xbb\xbf, since it
// could not be seen otherwise. A backslash the name has before an x and two hexadecimal digits is written \x5c, so that
// `bytes` never takes the name's own four characters for one byte: each name is read back as itself.
export function shown(path: Path | Uint8Array): string {
  let out = "";
  let at = 0;
  while (at < path.length) {
    const length = sequence(path, at);
    if (length === 0) {
      out += hex(path[at]);
      at += 1;
    } else if (path[at] === backslash && path[at + 1] === 0x78 && isHex(path[at + 2]) && isHex(path[at + 3])) {
      out += hex(backslash);
      at += 1;
    } else {
      const character = decoder.decode(path.subarray(at, at + length));
      out += character === "\ufeff" ? hex(0xef) + hex(0xbb) + hex(0xbf) : character;
      at += length;
    }
  }
  return out;
}

// The name a download is saved under on the person's own disk: the entry's name as text, as a person would write it, with
// a byte that is not valid UTF-8 as U+FFFD and a byte-order mark left out; never \xNN, which nothing there reads back.
const lenient = new TextDecoder("utf-8", { ignoreBOM: true });

export function savedName(name: Uint8Array): string {
  // A name made of marks alone would be no name, and the browser would pick its own: it is saved as it is shown.
  return lenient.decode(name).replaceAll("\ufeff", "") || shown(name);
}

export function bytes(path: string): Path {
  const out: number[] = [];
  const escaped = /\\x([0-9a-fA-F]{2})/g;
  let from = 0;
  for (const match of path.matchAll(escaped)) {
    out.push(...encoder.encode(path.slice(from, match.index)));
    out.push(parseInt(match[1], 16));
    from = match.index + match[0].length;
  }
  out.push(...encoder.encode(path.slice(from)));
  return new Uint8Array(out);
}

export function joined(directory: string, name: string): string {
  const head = directory.replace(/\/+$/, "");
  const tail = name.replace(/^\/+/, "");
  return `${head}/${tail}`;
}

export function permissions(mode: number): string {
  const letters = ["r", "w", "x"];
  let nine = "";
  for (let bit = 8; bit >= 0; bit--) nine += mode & (1 << bit) ? letters[(8 - bit) % 3] : "-";
  return `${nine} ${(mode & 0o7777).toString(8).padStart(4, "0")}`;
}

export function kind(entry: Entry): string {
  if (entry.type === "directory") return "Directory";
  if (entry.type === "file") return "File";
  if (entry.type === "symlink") return entry.target === undefined ? "Symlink that leads nowhere" : `Symlink to a ${entry.target}`;
  return "Something else, such as a device or a socket";
}

export function tidied(path: string): string {
  const parts: string[] = [];
  for (const part of path.split("/")) {
    if (part === "" || part === ".") continue;
    if (part === "..") parts.pop();
    else parts.push(part);
  }
  return path.startsWith("/") ? `/${parts.join("/")}` : parts.join("/") || ".";
}

export function above(path: string): string {
  const tidy = tidied(path);
  const at = tidy.lastIndexOf("/");
  return at <= 0 ? "/" : tidy.slice(0, at);
}

export function readable<T>(answer: T): T {
  if (typeof answer !== "object" || answer === null || !("failure" in answer)) return answer;
  return Object.fromEntries(Object.entries(answer).map(([name, value]) => [name, value instanceof Uint8Array ? shown(value) : value])) as T;
}
