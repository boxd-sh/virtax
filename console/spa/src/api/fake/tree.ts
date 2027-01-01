import type { Entry, EntryType } from "../types/files";

export type Node =
  | { type: "file"; bytes: Uint8Array; mode: number; modified: string; uid: number; gid: number }
  | { type: "directory"; mode: number; modified: string; uid: number; gid: number }
  | { type: "symlink"; to: string; mode: number; modified: string; uid: number; gid: number }
  | { type: "other"; mode: number; modified: string; uid: number; gid: number };

export type Tree = { nodes: Map<string, Node>; home: string; readOnly: string[] };

export const encode = (text: string): Uint8Array => new TextEncoder().encode(text);
export const decode = (bytes: Uint8Array): string => new TextDecoder("utf-8", { ignoreBOM: true }).decode(bytes);

export function normal(path: string, home: string): string {
  const absolute = path.startsWith("/") ? path : `${home}/${path}`;
  const parts: string[] = [];
  for (const part of absolute.split("/")) {
    if (part === "" || part === ".") continue;
    if (part === "..") parts.pop();
    else parts.push(part);
  }
  return `/${parts.join("/")}`;
}

export function parent(path: string): string {
  const at = path.lastIndexOf("/");
  return at <= 0 ? "/" : path.slice(0, at);
}

export function base(path: string): string {
  return path === "/" ? "/" : path.slice(path.lastIndexOf("/") + 1);
}

export function join(directory: string, name: string): string {
  return directory === "/" ? `/${name}` : `${directory}/${name}`;
}

export type Walked = { path: string; node?: Node } | { trouble: "loop" | "not-directory" | "too-long"; at: string };

export function walk(tree: Tree, path: string, follow: boolean, depth = 0): Walked {
  if (depth > 40) return { trouble: "loop", at: path };
  const parts = path.split("/").filter((part) => part !== "");
  let here = "/";
  for (let index = 0; index < parts.length; index++) {
    const name = parts[index];
    if (name.length > 255) return { trouble: "too-long", at: path };
    const at = join(here, name);
    const node = tree.nodes.get(at);
    const last = index === parts.length - 1;
    if (!node) {
      return last ? { path: at } : { path: [at, ...parts.slice(index + 1)].join("/").replace(/\/+/g, "/") };
    }
    if (node.type === "symlink" && (!last || follow)) {
      const target = normal(node.to, parent(at));
      const rest = parts.slice(index + 1).join("/");
      const resolved = walk(tree, rest ? join(target, rest) : target, follow, depth + 1);
      return resolved;
    }
    if (!last && node.type !== "directory") return { trouble: "not-directory", at };
    here = at;
  }
  return { path: here, node: tree.nodes.get(here) };
}

export function children(tree: Tree, directory: string): string[] {
  const out: string[] = [];
  for (const path of tree.nodes.keys()) {
    if (path !== "/" && parent(path) === directory) out.push(path);
  }
  return out.sort();
}

function sizeOf(node: Node): number {
  if (node.type === "file") return node.bytes.length;
  if (node.type === "directory") return 4096;
  if (node.type === "symlink") return node.to.length;
  return 0;
}

export function entry(tree: Tree, path: string, given: string): Entry {
  const node = tree.nodes.get(path);
  if (!node) throw new Error(`no node at ${path}`);
  let target: EntryType | undefined = node.type;
  let size = sizeOf(node);
  if (node.type === "symlink") {
    const resolved = walk(tree, path, true);
    if ("trouble" in resolved || !resolved.node) target = undefined;
    else {
      target = resolved.node.type === "symlink" ? undefined : resolved.node.type;
      size = sizeOf(resolved.node);
    }
  }
  const out: Entry = {
    name: encode(base(given === "" ? path : given)),
    path: encode(given),
    type: node.type,
    size,
    mode: node.mode,
    modified: node.modified,
    uid: node.uid,
    gid: node.gid,
  };
  if (target !== undefined) out.target = target;
  if (node.type === "symlink") out.symlink = encode(node.to);
  return out;
}

const day = 86400_000;

function stamp(daysAgo: number): string {
  return new Date(Date.now() - daysAgo * day - Math.floor(Math.random() * day)).toISOString();
}

export type Seeding = { hostname: string; user: string; image?: string; kind: "web" | "api" | "postgres" | "redis" | "build" | "python" | "plain" };

export function seedTree(seeding: Seeding): Tree {
  const nodes = new Map<string, Node>();
  const uid = seeding.user === "root" ? 0 : 1000;
  const home = seeding.user === "root" ? "/root" : `/home/${seeding.user}`;
  const dir = (path: string, mode = 0o755, owner = 0, age = 30): void => {
    nodes.set(path, { type: "directory", mode, modified: stamp(age), uid: owner, gid: owner });
  };
  const file = (path: string, text: string, mode = 0o644, owner = 0, age = 20): void => {
    nodes.set(path, { type: "file", bytes: encode(text), mode, modified: stamp(age), uid: owner, gid: owner });
  };
  const link = (path: string, to: string): void => {
    nodes.set(path, { type: "symlink", to, mode: 0o777, modified: stamp(60), uid: 0, gid: 0 });
  };
  for (const path of ["/", "/etc", "/usr", "/usr/bin", "/usr/lib", "/usr/local", "/usr/local/bin", "/var", "/var/log", "/var/lib", "/home", "/root", "/srv", "/opt", "/dev", "/proc", "/sys", "/run", "/virtax", "/virtax/init", "/virtax/services"]) dir(path);
  dir("/tmp", 0o1777, 0, 0);
  link("/bin", "usr/bin");
  link("/lib", "usr/lib");
  link("/sbin", "usr/bin");
  file("/etc/hostname", `${seeding.hostname}\n`);
  file("/etc/hosts", `127.0.0.1\tlocalhost\n127.0.1.1\t${seeding.hostname}\n`);
  file(
    "/etc/os-release",
    'PRETTY_NAME="Debian GNU/Linux 12 (bookworm)"\nNAME="Debian GNU/Linux"\nVERSION_ID="12"\nVERSION="12 (bookworm)"\nID=debian\nHOME_URL="https://www.debian.org/"\n',
  );
  file("/etc/resolv.conf", "nameserver 10.255.0.53\nsearch virtax.internal\n");
  file("/etc/passwd", `root:x:0:0:root:/root:/bin/bash\nnobody:x:65534:65534:nobody:/nonexistent:/usr/sbin/nologin\n${seeding.user === "root" ? "" : `${seeding.user}:x:1000:1000::${home}:/bin/bash\n`}`);
  nodes.set("/etc/shadow", { type: "file", bytes: encode("root:*:20000:0:99999:7:::\n"), mode: 0o640, modified: stamp(60), uid: 0, gid: 42 });
  for (const name of ["sh", "bash", "ls", "cat", "uname", "uptime", "env", "ps", "grep", "tar"]) file(`/usr/bin/${name}`, `\u007fELF${name}`, 0o755, 0, 90);
  nodes.set("/dev/null", { type: "other", mode: 0o666, modified: stamp(0), uid: 0, gid: 0 });
  nodes.set("/dev/console", { type: "other", mode: 0o600, modified: stamp(0), uid: 0, gid: 0 });
  file("/virtax/init/lib-7f3c91e2.so", "\u007fELFvirtax-init", 0o555, 0, 3);
  if (home !== "/root") dir(home, 0o755, uid);
  file(`${home}/.bashrc`, "export PS1='\\u@\\h:\\w\\$ '\nalias ll='ls -la'\n", 0o644, uid);
  file(`${home}/.profile`, "[ -f ~/.bashrc ] && . ~/.bashrc\n", 0o644, uid);
  file("/root/.bash_history", "uname -a\nls /srv\ncat /etc/os-release\n", 0o600);
  dir("/root/.ssh", 0o700);
  link(`${home}/logs`, "/var/log");
  link("/root/loop", "/root/loop");

  if (seeding.kind === "web") {
    dir("/etc/nginx");
    dir("/etc/nginx/conf.d");
    file("/etc/nginx/nginx.conf", "worker_processes auto;\nevents { worker_connections 1024; }\nhttp {\n  include /etc/nginx/conf.d/*.conf;\n}\n");
    file("/etc/nginx/conf.d/site.conf", "server {\n  listen 80;\n  root /srv/www;\n  location /api/ { proxy_pass http://api.virtax.internal:8080; }\n}\n");
    dir("/srv/www");
    file("/srv/www/index.html", "<!doctype html>\n<html><head><title>Acme</title></head><body><h1>Acme</h1></body></html>\n");
    dir("/srv/www/assets");
    file("/srv/www/assets/app.4f9c2d.js", "console.log('acme');\n".repeat(400));
    file("/srv/www/assets/app.4f9c2d.css", "body{font-family:Inter,sans-serif}\n".repeat(120));
    file("/srv/www/robots.txt", "User-agent: *\nAllow: /\n");
    dir("/var/log/nginx");
    file("/var/log/nginx/access.log", '10.20.0.1 - - [01/Dec/2026:09:12:44 +0000] "GET / HTTP/1.1" 200 612\n'.repeat(80), 0o640, 0, 0);
    file("/var/log/nginx/error.log", "", 0o640, 0, 0);
  }
  if (seeding.kind === "api") {
    dir("/app", 0o755, uid);
    file("/app/server", "\u007fELFacme-api", 0o755, uid, 10);
    file("/app/config.yaml", "listen: 0.0.0.0:8080\ndatabase:\n  url: ${DATABASE_URL}\n  pool: 20\nlog:\n  level: info\n  format: json\n", 0o644, uid);
    dir("/app/migrations", 0o755, uid);
    for (const [index, name] of ["0001_init.sql", "0002_accounts.sql", "0003_invoices.sql", "0004_index_invoices_by_account.sql"].entries()) {
      file(`/app/migrations/${name}`, `-- migration ${index + 1}\nBEGIN;\nCOMMIT;\n`, 0o644, uid);
    }
    file("/app/VERSION", "2.14.0\n", 0o644, uid);
  }
  if (seeding.kind === "postgres") {
    dir("/var/lib/postgresql", 0o755, 999);
    dir("/var/lib/postgresql/data", 0o700, 999);
    file("/var/lib/postgresql/data/PG_VERSION", "17\n", 0o600, 999);
    file("/var/lib/postgresql/data/postgresql.conf", "listen_addresses = '*'\nmax_connections = 200\nshared_buffers = 4GB\nwal_level = replica\n", 0o600, 999);
    file("/var/lib/postgresql/data/pg_hba.conf", "host all all 10.20.0.0/16 scram-sha-256\n", 0o600, 999);
    dir("/var/lib/postgresql/data/base", 0o700, 999);
    dir("/var/lib/postgresql/data/pg_wal", 0o700, 999);
    file("/var/lib/postgresql/data/pg_wal/000000010000002A000000C3", "\u0000".repeat(16384), 0o600, 999, 0);
    dir("/var/lib/backup-agent", 0o700);
    file("/var/lib/backup-agent/last.json", '{"at":"2026-12-01T03:00:12Z","bytes":48213441229,"ok":true}\n', 0o600);
  }
  if (seeding.kind === "redis") {
    dir("/data", 0o755, 999);
    file("/data/dump.rdb", "REDIS0011".padEnd(2048, "\u0000"), 0o644, 999, 0);
    file("/usr/local/etc/redis.conf", "maxmemory 2gb\nmaxmemory-policy allkeys-lru\nappendonly no\n");
  }
  if (seeding.kind === "build") {
    dir("/workspace", 0o755, uid);
    dir("/workspace/acme", 0o755, uid);
    file("/workspace/acme/Makefile", "build:\n\tgo build ./...\ntest:\n\tgo test ./...\n", 0o644, uid);
    file("/workspace/acme/go.mod", "module github.com/acme/acme\n\ngo 1.24\n", 0o644, uid);
    dir("/workspace/.cache", 0o755, uid);
    file("/workspace/runner.log", "job 48213 started\njob 48213 passed in 3m12s\n", 0o644, uid, 0);
  }
  if (seeding.kind === "python") {
    dir("/app", 0o755, uid);
    file("/app/worker.py", "import asyncio\n\nasync def main():\n    while True:\n        await asyncio.sleep(1)\n\nasyncio.run(main())\n", 0o644, uid);
    file("/app/requirements.txt", "redis==5.2.0\nhttpx==0.28.1\npydantic==2.10.3\n", 0o644, uid);
  }
  return { nodes, home, readOnly: ["/virtax", "/proc", "/sys"] };
}
