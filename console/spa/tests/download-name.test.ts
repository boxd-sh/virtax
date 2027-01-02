import { expect, mock, test } from "bun:test";
import { fakeApi } from "../src/api/fake";

// A download is saved on the person's own disk under the name as a person would write it: a byte-order mark left out,
// never the \xNN the console shows it with, which nothing there reads back.
const fake = fakeApi(() => "rows");
mock.module("../src/console/console", () => ({ api: fake }));
const { download } = await import("../src/console/machines/file-actions");

const mark = [0xef, 0xbb, 0xbf];
const utf8 = (text: string) => [...new TextEncoder().encode(text)];

test("the two downloads, of a name with a mark and of one with \\x41 in it, are saved under their names as text", async () => {
  const listed = await fake.machine.list({});
  if (!("machines" in listed)) throw new Error("machines");
  const machine = listed.machines.find((one) => one.name === "web-1");
  if (!machine) throw new Error("web-1");
  const saved: string[] = [];
  const click = HTMLAnchorElement.prototype.click;
  HTMLAnchorElement.prototype.click = function (this: HTMLAnchorElement) {
    saved.push(this.download);
  };
  if (!URL.createObjectURL) URL.createObjectURL = () => "blob:test";
  if (!URL.revokeObjectURL) URL.revokeObjectURL = () => {};
  try {
    for (const name of [[...mark, ...utf8("a.txt")], utf8("a\\x41b")]) {
      const path = new Uint8Array([...utf8("/tmp/"), ...name]);
      const data = new Uint8Array(utf8("held"));
      const written = await fake.fs.write({ machine: machine.id, path, mode: 0o644, size: data.length, bytes: (async function* () { yield { bytes: data }; })() });
      if ("failure" in written) throw new Error(JSON.stringify(written));
      expect(await download(machine, written)).toEqual({ saved: 4 });
    }
  } finally {
    HTMLAnchorElement.prototype.click = click;
  }
  expect(saved).toEqual(["a.txt", "a\\x41b"]);
});
