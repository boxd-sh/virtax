import { expect, test } from "bun:test";
import { bytes, savedName, shown } from "../src/console/machines/file-words";
import { decode } from "../src/api/fake/tree";

// A path the console shows keeps every character its bytes say, a byte-order mark (EF BB BF) among them wherever it
// stands, written as \xef\xbb\xbf so that it can be seen: what `shown` says, `bytes` reads back as the bytes it was
// shown from, so the console acts on that path.
const mark = [0xef, 0xbb, 0xbf];
const utf8 = (text: string) => [...new TextEncoder().encode(text)];

test("a path with a mark in it, at its start, within and at its end, is shown with it and read back as its bytes", () => {
  for (const path of [
    [...mark, ...utf8("sheet.csv")],
    [...utf8("/data/"), ...mark, ...utf8("a.txt")],
    [...utf8("/data/a.txt"), ...mark],
  ]) {
    const said = shown(new Uint8Array(path));
    expect(said).toContain("\\xef\\xbb\\xbf");
    expect(said).not.toContain("\uFEFF");
    expect([...bytes(said)]).toEqual(path);
  }
});

test("two names that differ by a mark are shown as two, the mark where it can be seen", () => {
  expect(shown(new Uint8Array([...mark, ...utf8("a.txt")]))).toBe("\\xef\\xbb\\xbfa.txt");
  expect(shown(new Uint8Array(utf8("a.txt")))).toBe("a.txt");
});

test("a name that holds a backslash, an x and two hexadecimal digits is read back as itself, never as one byte", () => {
  for (const name of ["a\\x41b", "a\\x5cb", "\\xef\\xbb\\xbfa.txt", "\\xFF", "end\\x4"]) {
    const said = shown(new Uint8Array(utf8(name)));
    expect([...bytes(said)]).toEqual(utf8(name));
  }
  // A backslash that no x and two digits follow is shown as it is.
  expect(shown(new Uint8Array(utf8("back\\slash")))).toBe("back\\slash");
  expect(shown(new Uint8Array(utf8("a\\x41b")))).toBe("a\\x5cx41b");
});

test("the console's fake keeps a mark where it decodes a path", () => {
  expect(decode(new Uint8Array([...mark, ...utf8("/a.txt")]))).toBe("\uFEFF/a.txt");
});

test("the console's fake reads a given certificate as control does: a mark before -----BEGIN begins no block", async () => {
  const { fakeApi } = await import("../src/api/fake");
  const fake = fakeApi(() => "rows");
  const pem = "-----BEGIN CERTIFICATE-----\nMIIBszCCAVmgAwIBAgIUQ3Z0bW9yZXRo\n-----END CERTIFICATE-----\n";
  const store = await fake.secret.createStore({ secrets: { plain: new Uint8Array(utf8(pem)), marked: new Uint8Array([...mark, ...utf8(pem)]), k: new Uint8Array(utf8("key")) } });
  if (!("id" in store)) throw new Error("a store");
  const given = (name: string) => fake.certificate.given({ certificate: { store: store.id, name }, key: { store: store.id, name: "k" } });
  expect(await given("plain")).not.toHaveProperty("failure");
  expect(await given("marked")).toMatchObject({ failure: "invalid" });
});

test("a download is saved under the name as a person would write it, never its \\xNN", () => {
  expect(savedName(new Uint8Array([...mark, ...utf8("a.txt")]))).toBe("a.txt");
  expect(savedName(new Uint8Array(utf8("a.txt")))).toBe("a.txt");
  expect(savedName(new Uint8Array([...utf8("a"), ...mark, ...utf8("b.txt")]))).toBe("ab.txt");
  expect(savedName(new Uint8Array(utf8("a\\x41b")))).toBe("a\\x41b");
  expect(savedName(new Uint8Array([0x61, 0xff, 0x62]))).toBe("a\uFFFDb");
  // Made of marks alone, it would be no name: saved as it is shown.
  expect(savedName(new Uint8Array(mark))).toBe("\\xef\\xbb\\xbf");
  expect(savedName(new Uint8Array([...mark, ...mark]))).toBe("\\xef\\xbb\\xbf\\xef\\xbb\\xbf");
});
