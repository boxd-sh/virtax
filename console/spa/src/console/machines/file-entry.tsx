import { useLoading } from "@/ui/loading";
import { useEffect, useState } from "react";
import type { Placed } from "@/api/types/cluster";
import type { Entry } from "@/api/types/files";
import { failed, type Failure } from "@/kit/failure";
import { Button } from "@/ui/button";
import { ByteCount } from "@/ui/byte-count";
import { CopyText } from "@/ui/copy";
import { Details } from "@/ui/details";
import type { Loading } from "@/ui/loading";
import { ActionMenu } from "@/ui/menu";
import { Moment } from "@/ui/moment";
import { Problem } from "@/ui/problem";
import { Section } from "@/ui/section";
import { Sheet } from "@/ui/sheet";
import { Awaits } from "@/ui/gives-way";
import { Skeleton } from "@/ui/skeleton";
import { api } from "../console";
import { entryActions } from "./file-actions";
import { above, bytes, kind, permissions, readable, shown } from "./file-words";

export const peek = 65536;

function readText(machine: Placed, path: string): Promise<Loading<string>> {
  return new Promise((done) => {
    const parts: Uint8Array[] = [];
    api.fs.read({ machine: machine.id, path: bytes(path), length: peek }).open({
      item: (item) => {
        if ("bytes" in item) parts.push(item.bytes);
      },
      end: (ending) => {
        if (ending.failure) return done({ state: "failed", failure: readable(ending.failure as Failure) });
        const whole = new Uint8Array(parts.reduce((sum, part) => sum + part.length, 0));
        let at = 0;
        for (const part of parts) {
          whole.set(part, at);
          at += part.length;
        }
        try {
          done({ state: "ready", value: new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(whole, { stream: whole.length >= peek }) });
        } catch {
          done({ state: "ready", value: "This file is not text" });
        }
      },
    });
  });
}

export function FileEntry({ machine, path, back }: { machine: Placed; path: string; back: () => void }) {
  const [entry, setEntry] = useState<Loading<Entry>>({ state: "waiting" });
  const [real, setReal] = useState<string | undefined>(undefined);
  const [contents, setContents] = useState<Loading<string> | undefined>(undefined);
  const here = above(path);

  useEffect(() => {
    let live = true;
    setEntry({ state: "waiting" });
    setReal(undefined);
    setContents(undefined);
    void api.fs.stat({ machine: machine.id, path: bytes(path) }).then((answer) => {
      if (live) setEntry(failed(answer) ? { state: "failed", failure: readable(answer) } : { state: "ready", value: answer });
    });
    void api.fs.realpath({ machine: machine.id, path: bytes(path) }).then((answer) => {
      if (live && !failed(answer)) setReal(shown(answer.path));
    });
    return () => {
      live = false;
    };
  }, [machine.id, path]);

  const show = async () => {
    setContents({ state: "waiting" });
    setContents(await readText(machine, path));
  };

  const held = useLoading(entry);
  const waits = {
    phase: held.phase,
    waiting: (
      <Section title="What it is">
        <Details of={undefined} fields={{ Kind: () => "", Size: () => "", Permissions: () => "", Owner: () => "", Modified: () => "" }} />
      </Section>
    ),
  };
  if (held.face === undefined || held.face.state === "waiting" || entry.state === "waiting") {
    return (
      <Sheet title={path} id={<Skeleton shape="line" length="long" />} close={back} waits={waits}>
        {null}
      </Sheet>
    );
  }
  if (entry.state === "failed") {
    return (
      <Sheet waits={waits} title={path} close={back}>
        <Problem of={entry.failure} />
      </Sheet>
    );
  }
  const it = entry.value;
  return (
    <Sheet waits={waits} title={shown(it.name)} id={<CopyText value={shown(it.path)} />} actions={<ActionMenu actions={entryActions(machine, it, here)} />} close={back}>
      <div className="flex flex-col gap-xl">
        <Section title="What it is">
          <Details<Entry>
            of={it}
            fields={{
              Kind: kind,
              "Points to": (one) => one.symlink && <CopyText value={shown(one.symlink)} />,
              "Real path": () => real && <CopyText value={real} />,
              Size: (one) => <ByteCount of={one.size} />,
              Permissions: (one) => permissions(one.mode),
              Owner: (one) => `user ${one.uid}, group ${one.gid}`,
              Modified: (one) => <Moment at={new Date(one.modified)} form="date" />,
            }}
          />
        </Section>
        {it.target === "file" && (
          <Section title="Contents" says={`The first ${peek / 1024} KiB, as text. Download the file to see all of it.`}>
            {contents === undefined ? (
              <Button size="small" does={show}>
                Show contents
              </Button>
            ) : (
              <Awaits loading={contents} waiting={<Skeleton shape="box" />} failed={(failure) => <Problem of={failure} />}>
                {(value) => <CopyText value={value} showing="block" />}
              </Awaits>
            )}
          </Section>
        )}
      </div>
    </Sheet>
  );
}
