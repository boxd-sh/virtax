import type { LucideIcon } from "lucide-react";
import {
  Boxes,
  Cable,
  Cpu,
  FileKey,
  FolderOpen,
  HardDrive,
  Image,
  Inbox,
  KeyRound,
  Layers,
  ListFilter,
  MapPin,
  Network,
  Plug,
  Server,
  ShieldCheck,
  Tag,
  Users,
} from "lucide-react";
import { Button, type Does } from "./button";

export type Why = "none" | "filtered";

const drawings: [RegExp, LucideIcon][] = [
  [/machine/i, Server],
  [/disk|volume/i, HardDrive],
  [/network|subnet/i, Network],
  [/point|address/i, MapPin],
  [/worker|node/i, Cpu],
  [/image/i, Image],
  [/certificate/i, ShieldCheck],
  [/key/i, KeyRound],
  [/secret/i, FileKey],
  [/file|folder/i, FolderOpen],
  [/person|people|member|user/i, Users],
  [/label|tag/i, Tag],
  [/gateway|port|ingress/i, Plug],
  [/link|connection|pairing/i, Cable],
  [/snapshot|checkpoint|layer/i, Layers],
  [/pool|group|kind/i, Boxes],
];

function drawingOf(noun: string): LucideIcon {
  return drawings.find(([pattern]) => pattern.test(noun))?.[1] ?? Inbox;
}

export function EmptyState({
  why,
  noun,
  title,
  says,
  first,
  clear,
}: {
  why: Why;
  noun: string;
  title: string;
  says: string;
  first?: { label: string; does: Does };
  clear?: Does;
}) {
  const Drawing = why === "filtered" ? ListFilter : drawingOf(noun);
  return (
    <div className="flex w-full justify-center px-l pt-page pb-xxl">
      <div className="flex max-w-[400px] flex-col items-center gap-m text-center">
        <Drawing aria-hidden className="size-10 text-line-strong" strokeWidth={1.25} />
        {why === "filtered" ? (
          <>
            <h3 className="text-large font-strong text-text">{`No ${noun} match`}</h3>
            <p className="text-body text-muted">Nothing here matches what the list is narrowed to.</p>
            {clear && <Button does={clear}>Clear filters</Button>}
          </>
        ) : (
          <>
            <h3 className="text-large font-strong text-text">{title}</h3>
            <p className="text-body text-muted">{says}</p>
            {first && (
              <Button emphasis="primary" does={first.does}>
                {first.label}
              </Button>
            )}
          </>
        )}
      </div>
    </div>
  );
}
