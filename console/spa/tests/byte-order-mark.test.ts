import { expect, test } from "bun:test";
import { bytes, shown } from "../src/console/machines/file-words";
import { decode } from "../src/api/fake/tree";

// A path the console shows keeps every character its bytes say, a byte-order mark (EF BB BF) among them wherever it
// stands: what `shown` says, `bytes` reads back as the bytes it was shown from, so the console acts on that path.
const mark = [0xef, 0xbb, 0xbf];
const utf8 = (text: string) => [...new TextEncoder().encode(text)];

test("a path with a mark in it, at its start, within and at its end, is shown with it and read back as its bytes", () => {
  for (const path of [
    [...mark, ...utf8("sheet.csv")],
    [...utf8("/data/"), ...mark, ...utf8("a.txt")],
    [...utf8("/data/a.txt"), ...mark],
  ]) {
    const said = shown(new Uint8Array(path));
    expect(said).toContain("﻿");
    expect([...bytes(said)]).toEqual(path);
  }
});

test("two names that differ by a mark are shown as two", () => {
  expect(shown(new Uint8Array([...mark, ...utf8("a.txt")]))).not.toBe(shown(new Uint8Array(utf8("a.txt"))));
});

test("the console's fake keeps a mark where it decodes a path", () => {
  expect(decode(new Uint8Array([...mark, ...utf8("/a.txt")]))).toBe("﻿/a.txt");
});
