import { afterEach, expect, test } from "bun:test";
import { connect, GiB, VirtaxError, type Client } from "virtax";
import { control, fake, Failed, type Control, type Fake } from "virtax/testing";

// Text the SDK gives for a file's contents, a path or a name has every character its bytes say, a byte-order mark
// (EF BB BF, U+FEFF) among them wherever it stands: text written back is the bytes read, and two names that differ in
// their bytes are never the same text.

const mark = [0xef, 0xbb, 0xbf];
const utf8 = (text: string) => new TextEncoder().encode(text);
const open: (Fake | Control | Client)[] = [];

afterEach(async () => {
  for (const one of open.splice(0).reverse()) await one.close();
});

async function reached(handlers: Parameters<typeof fake>[0]): Promise<Client> {
  open.push(await fake(handlers));
  const client = await connect({ endpoint: "api.virtax.example", apiKey: "key-1" });
  open.push(client);
  return client;
}

function entry(path: Uint8Array, type = "ENTRY_TYPE_FILE") {
  const slash = path.lastIndexOf(0x2f);
  return { name: path.slice(slash + 1), path, type, target: type, size: 3, mode: 0o644, modified: { seconds: 1, nanos: 0 }, uid: 0, gid: 0 };
}

test("a file's text that begins with a mark keeps it, and written back is the bytes read", async () => {
  const held = new Uint8Array([...mark, ...utf8("a,b\n1,2\n")]);
  let written: Uint8Array | undefined;
  const client = await reached({
    "Fs.Read": (call: any) => {
      call.write({ entry: entry(utf8("/data/sheet.csv")) });
      call.write({ bytes: held });
      call.write({ end: { sent: held.byteLength } });
      call.end();
    },
    "Fs.Write": (call: any) =>
      new Promise((resolve) => {
        const chunks: Uint8Array[] = [];
        call.on("data", (request: any) => request.chunk && chunks.push(request.chunk.bytes));
        call.on("end", () => {
          written = Buffer.concat(chunks);
          resolve(entry(utf8("/data/sheet.csv")));
        });
      }),
  });
  const text = await client.machine.fs.readText("mch_m1", "/data/sheet.csv");
  expect(text.charCodeAt(0)).toBe(0xfeff);
  expect(text).toBe("\uFEFFa,b\n1,2\n");
  await client.machine.fs.write("mch_m1", "/data/sheet.csv", text);
  expect([...written!]).toEqual([...held]);
});

test("two names that differ by a mark are two names, and the second is removed by its own", async () => {
  let removed: Uint8Array | undefined;
  const client = await reached({
    "Fs.List": (call: any) => {
      call.write(entry(utf8("/d/a.txt")));
      call.write(entry(new Uint8Array([...utf8("/d/"), ...mark, ...utf8("a.txt")])));
      call.end();
    },
    "Fs.Remove": ({ request }: any) => {
      removed = request.path;
      return { removed: request.path };
    },
  });
  const [plain, marked] = await client.machine.fs.list("mch_m1", "/d");
  expect(plain!.name).toBe("a.txt");
  expect(marked!.name).toBe("\uFEFFa.txt");
  expect(marked!.name).not.toBe(plain!.name);
  expect(marked!.path).toBe("/d/\uFEFFa.txt");
  await client.machine.fs.remove("mch_m1", `/d/${marked!.name}`);
  expect([...removed!]).toEqual([...marked!.pathBytes]);
  expect([...removed!]).not.toEqual([...plain!.pathBytes]);
});

test("a link's target and a path made real keep a mark that begins them", async () => {
  const marked = new Uint8Array([...mark, ...utf8("target")]);
  const client = await reached({
    "Fs.Stat": () => ({ ...entry(utf8("/l"), "ENTRY_TYPE_SYMLINK"), symlink: marked }),
    "Fs.Realpath": () => ({ path: new Uint8Array([...mark, ...utf8("/real")]) }),
  });
  expect((await client.machine.fs.stat("mch_m1", "/l")).symlink).toBe("\uFEFFtarget");
  expect(await client.machine.fs.realpath("mch_m1", "/l")).toBe("\uFEFF/real");
});

test("a failure that names a path names it with its mark", async () => {
  const client = await reached({
    "Fs.Read": () => {
      throw new Failed("missing", "nothing is at this path", { path: new Uint8Array([...mark, ...utf8("x")]) });
    },
  });
  const error = await client.machine.fs.readText("mch_m1", "\uFEFFx").catch((caught: unknown) => caught);
  expect(error).toBeInstanceOf(VirtaxError);
  expect((error as VirtaxError).failure).toMatchObject({ path: "\uFEFFx" });
});

test("the testing fake keeps two files whose names differ by a mark apart", async () => {
  const cluster = await control();
  open.push(cluster);
  const client = await connect({ endpoint: "api.virtax.example" });
  open.push(client);
  const network = await client.network.create({ name: "n" });
  const machine = await client.machine.create({ name: "m", cpus: 1, memory: GiB(1), from: await client.image.oci("docker.io/library/nginx:1.29"), devices: [client.machine.device.net({ network })] });
  await client.machine.fs.mkdir(machine, "/d");
  await client.machine.fs.write(machine, "/d/a.txt", "plain");
  await client.machine.fs.write(machine, "/d/\uFEFFa.txt", "marked");
  expect((await client.machine.fs.list(machine, "/d")).map((one) => one.name).sort()).toEqual(["a.txt", "\uFEFFa.txt"].sort());
  expect(await client.machine.fs.readText(machine, "/d/a.txt")).toBe("plain");
  expect(await client.machine.fs.readText(machine, "/d/\uFEFFa.txt")).toBe("marked");
});
