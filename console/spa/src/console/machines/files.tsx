import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { Placed } from "@/api/types/cluster";
import type { Entry } from "@/api/types/files";
import { failed, type Failure } from "@/kit/failure";
import type { Action, ForEach } from "@/ui/action";
import { Button } from "@/ui/button";
import { ByteCount } from "@/ui/byte-count";
import { Callout } from "@/ui/callout";
import type { Loading } from "@/ui/loading";
import { Moment } from "@/ui/moment";
import { DataTable, type Order } from "@/ui/table";
import { api } from "../console";
import { go, useHere } from "../places";
import { called, counted } from "../words";
import { download, entryActions } from "./file-actions";
import { bytes, joined, kind, permissions, readable, shown, tidied } from "./file-words";

export function useHome(machine: Placed, given?: string, round = 0): Loading<string> {
  const [home, setHome] = useState<Loading<string>>(given === undefined ? { state: "waiting" } : { state: "ready", value: given });
  const running = machine.phase === "running";
  useEffect(() => {
    if (given !== undefined) {
      setHome({ state: "ready", value: given });
      return;
    }
    if (!running) return;
    let here = true;
    setHome({ state: "waiting" });
    void api.fs.realpath({ machine: machine.id, path: bytes(".") }).then((answer) => {
      if (!here) return;
      setHome(failed(answer) ? { state: "failed", failure: readable(answer) } : { state: "ready", value: shown(answer.path) });
    });
    return () => {
      here = false;
    };
  }, [machine.id, given, running, round]);
  return home;
}

function useListed(machine: Placed, here: Loading<string>, round: number): Loading<Entry[]> {
  const [entries, setEntries] = useState<Loading<Entry[]>>({ state: "waiting" });
  const at = here.state === "ready" ? here.value : undefined;
  const running = machine.phase === "running";
  useEffect(() => {
    if (!running) return;
    if (here.state === "failed") {
      setEntries({ state: "failed", failure: here.failure });
      return;
    }
    if (at === undefined) {
      setEntries({ state: "waiting" });
      return;
    }
    setEntries((now) => (now.state === "ready" ? { ...now, again: true } : { state: "waiting" }));
    const gathered: Entry[] = [];
    const opened = api.fs.list({ machine: machine.id, path: bytes(at) }).open({
      item: (entry) => gathered.push(entry),
      end: (ending) => setEntries(ending.failure ? { state: "failed", failure: readable(ending.failure as Failure) } : { state: "ready", value: gathered }),
    });
    return () => opened.close();
  }, [machine.id, at, here.state, round, running]);
  return entries;
}

function stepsTo(here: string): { name: string; path: string }[] {
  const steps = [{ name: "/", path: "/" }];
  let path = "";
  for (const name of here.split("/").filter((part) => part !== "")) {
    path = `${path}/${name}`;
    steps.push({ name, path });
  }
  return steps;
}

export function Files({ machine, path }: { machine: Placed; path?: string }) {
  const name = called(machine, machine.id);
  const [round, setRound] = useState(0);
  const refresh = useCallback(() => setRound((now) => now + 1), []);
  const home = useHome(machine, path === undefined ? undefined : tidied(path), round);
  const here = home.state === "ready" ? home.value : (path ?? "");
  const parts = useMemo(() => (home.state === "ready" ? stepsTo(here) : []), [home.state, here]);
  const entries = useListed(machine, home, round);
  const [order, setOrder] = useState<Order>({ by: "Name", going: "up" });
  const [selected, setSelected] = useState<Entry[]>([]);

  const place = useHere();
  const doing = place.at === "machines" ? place.doing : undefined;
  const was = useRef(doing);
  useEffect(() => {
    if (was.current !== undefined && doing === undefined) refresh();
    was.current = doing;
  }, [doing, refresh]);

  const later = useRef<number | undefined>(undefined);
  const soon = useCallback(() => {
    window.clearTimeout(later.current);
    later.current = window.setTimeout(refresh, 200);
  }, [refresh]);
  useEffect(() => () => window.clearTimeout(later.current), []);

  useEffect(() => setSelected([]), [here]);

  const into = (next: string) => go({ at: "machines", open: machine.id, tab: "files", path: next });
  const open = (entry: Entry) =>
    entry.target === "directory" ? into(shown(entry.path)) : go({ at: "machines", open: machine.id, tab: "files", path: here, doing: { entry: shown(entry.path) } });

  if (machine.phase !== "running") {
    return (
      <Callout tone="note" title="Files are only available while the machine is running">
        {`This machine is ${machine.phase}. Its files are kept on its disks; start, resume or wake it to browse them here.`}
      </Callout>
    );
  }

  const first = (entry: Entry): string => (entry.target === "directory" ? (order.going === "up" ? "0" : "1") : order.going === "up" ? "1" : "0");
  const ranked = (entry: Entry, value: string | number): string => `${first(entry)} ${typeof value === "number" ? String(value).padStart(20, "0") : value}`;

  const afterwards = (action: Action | "line"): Action | "line" =>
    action === "line" || action.label === "Open" || action.label === "Details" || action.label === "Rename or move"
      ? action
      : {
          ...action,
          does: async () => {
            const answer = await action.does();
            if (!failed(answer)) refresh();
            return answer;
          },
        };

  const removing: ForEach<Entry> = {
    label: "Remove",
    emphasis: "danger",
    each: async (entry) => {
      const answer = readable(await api.fs.remove({ machine: machine.id, path: entry.path, recursive: entry.type === "directory" }));
      soon();
      return answer;
    },
    asks: (count) => ({
      title: `Remove ${counted(count, "entry", "entries")} from ${name}?`,
      says: "Files and symlinks are removed, and directories are removed with everything in them. Removing a symlink does not affect what it points to. Anything removed inside a machine cannot be recovered.",
      confirm: `Remove ${counted(count, "entry", "entries")}`,
      typed: `${count}`,
    }),
    done: (count) => `Removed ${counted(count, "entry", "entries")} from ${name}`,
  };

  const writeHere = () => go({ at: "machines", open: machine.id, tab: "files", path: here, doing: "write" });

  return (
    <div className="flex flex-col gap-m">
      <div className="flex flex-wrap items-center gap-xs">
        <div className="flex min-w-0 flex-1 flex-wrap items-center">
          {parts.map((part) => (
            <Button key={part.path} emphasis="quiet" size="small" does={() => into(part.path)}>
              <span className="font-mono">{part.name}</span>
            </Button>
          ))}
        </div>
        <div className="flex shrink-0 items-center gap-s">
          <Button size="small" does={() => into(tidied(joined(here, "..")))} off={here === "/" && "You are at the top of the file system"}>
            Up
          </Button>
          <Button size="small" does={refresh}>
            Refresh
          </Button>
          <Button size="small" does={() => go({ at: "machines", open: machine.id, tab: "files", path: here, doing: "mkdir" })}>
            New directory
          </Button>
          <Button emphasis="primary" size="small" does={writeHere}>
            Write a file here
          </Button>
        </div>
      </div>
      <p className="text-body text-muted">{`The files as ${name}'s user sees them: the same files its command reads and writes. Directories open in place; files open in a sheet.`}</p>
      <DataTable<Entry>
        rows={entries}
        noun={["entry", "entries"]}
        id={(entry) => shown(entry.path)}
        order={order}
        sort={setOrder}
        columns={[
          {
            heading: "Name",
            shows: (entry) => (entry.type === "symlink" && entry.symlink ? `${shown(entry.name)} → ${shown(entry.symlink)}` : shown(entry.name)),
            sorts: (entry) => ranked(entry, shown(entry.name)),
            waits: "word",
            mono: true,
          },
          { heading: "Kind", shows: kind, sorts: (entry) => ranked(entry, entry.type), waits: "word" },
          {
            heading: "Size",
            shows: (entry) => (entry.target === "directory" ? undefined : <ByteCount of={entry.size} />),
            sorts: (entry) => ranked(entry, entry.size),
            waits: "number",
            align: "end",
          },
          { heading: "Permissions", shows: (entry) => permissions(entry.mode), waits: "word", mono: true },
          { heading: "Owner", shows: (entry) => `${entry.uid}:${entry.gid}`, sorts: (entry) => ranked(entry, entry.uid), waits: "number", mono: true },
          { heading: "Modified", shows: (entry) => <Moment at={new Date(entry.modified)} form="ago" />, sorts: (entry) => ranked(entry, entry.modified), waits: "word" },
        ]}
        open={open}
        actions={(entry) => entryActions(machine, entry, here).map(afterwards)}
        each={[
          removing,
          {
            label: "Download",
            each: (entry) => download(machine, entry),
            takes: (entry) => entry.target === "file",
            done: (count) => `Downloaded ${counted(count, "file", "files")} from ${name}`,
          },
        ]}
        selected={selected}
        select={setSelected}
        empty={{
          title: "This directory is empty",
          says: "Write a file here from your computer, or make a directory.",
          first: { label: "Write a file here", does: writeHere },
        }}
        again={refresh}
      />
    </div>
  );
}
