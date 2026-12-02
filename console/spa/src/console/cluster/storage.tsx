import { Fragment, useState } from "react";
import type { Member, PoolVolumeSeen } from "@/api/types/cluster";
import { ByteCount } from "@/ui/byte-count";
import { Callout } from "@/ui/callout";
import { Details } from "@/ui/details";
import { Meter } from "@/ui/meter";
import { PageHeading } from "@/ui/page-heading";
import { Problem } from "@/ui/problem";
import { Section } from "@/ui/section";
import { DataTable, type Order } from "@/ui/table";
import { api } from "../console";
import { useKept } from "../current";
import { HealthMark } from "../marks";
import { go } from "../places";

type Worker = Extract<Member, { kind: "worker" }>;
type OwnDisk = Worker & { disk: number; diskUsed: number; diskUnpushed: number; diskCached: number };
type Whole = { size: number; used: number; handed: number };

function hasDisk(member: Member): member is OwnDisk {
  return member.kind === "worker" && member.disk !== undefined && member.diskUsed !== undefined && member.diskUnpushed !== undefined && member.diskCached !== undefined;
}

const free = (size: number, used: number) => Math.max(size - used, 0);

export function Storage() {
  const pool = useKept(() => api.cluster.pool({}), [], []);
  const nodes = useKept(() => api.cluster.nodes({}), [], []);
  const [volumeOrder, setVolumeOrder] = useState<Order>({ by: "Volume", going: "up" });
  const [diskOrder, setDiskOrder] = useState<Order>({ by: "Worker", going: "up" });

  const whole: Whole | undefined =
    pool.state === "ready"
      ? pool.value.volumes.reduce((sum, volume) => ({ size: sum.size + volume.size, used: sum.used + volume.used, handed: sum.handed + volume.handed }), { size: 0, used: 0, handed: 0 })
      : undefined;
  const short = whole !== undefined && pool.state === "ready" && free(whole.size, whole.used) < pool.value.reserve;

  return (
    <div className="flex flex-col">
      <PageHeading
        title="Storage"
        says="Where disks, points and hibernated memory are kept: a pool every worker shares, and each worker's own disk."
      />
      <Section title="Pool" says="The shared volumes, added up. Workers take room as their machines write and give back what they do not use.">
        <div className="flex flex-col gap-l">
          {pool.state === "failed" && <Problem of={pool.failure} />}
          {short && (
            <Callout tone="warning" title="The pool is almost full">
              Only the room kept for new things is left; other writes wait. Remove disks or points, or grow the pool.
            </Callout>
          )}
          {whole && (
            <Meter
              of={whole.size}
              rest="Free"
              alarm={short ? "warning" : "none"}
              fills={[
                { label: "In use", amount: whole.used, stress: "solid" },
                { label: "Handed out, still empty", amount: Math.max(whole.handed - whole.used, 0), stress: "soft" },
              ]}
            />
          )}
          <Details<Whole & { reserve: number }>
            of={whole && pool.state === "ready" ? { ...whole, reserve: pool.value.reserve } : undefined}
            fields={{
              Size: (one) => <ByteCount of={one.size} />,
              "In use": (one) => <ByteCount of={one.used} />,
              "Handed to workers": (one) => <ByteCount of={one.handed} />,
              Free: (one) => <ByteCount of={free(one.size, one.used)} />,
              "Kept for what is new": (one) => <ByteCount of={one.reserve} />,
            }}
          />
        </div>
      </Section>
      <Section title="Pool volumes" says="Each volume of the pool, such as an NVMe over TCP volume, and the workers that write to it.">
        <DataTable<PoolVolumeSeen>
          rows={pool.state === "ready" ? { state: "ready", value: pool.value.volumes } : pool}
          noun={["volume", "volumes"]}
          id={(volume) => volume.volume}
          columns={[
            { heading: "Volume", shows: (volume) => volume.volume, sorts: (volume) => volume.volume, waits: "word", mono: true },
            {
              heading: "Use",
              shows: (volume) => (
                <Meter
                  shape="cell"
                  of={volume.size}
                  rest="Free"
                  fills={[
                    { label: "In use", amount: volume.used, stress: "solid" },
                    { label: "Handed out, still empty", amount: Math.max(volume.handed - volume.used, 0), stress: "soft" },
                  ]}
                />
              ),
              sorts: (volume) => (volume.size > 0 ? volume.used / volume.size : 0),
              waits: "word",
            },
            { heading: "In use", shows: (volume) => <ByteCount of={volume.used} />, sorts: (volume) => volume.used, waits: "word", align: "end" },
            { heading: "Handed out", shows: (volume) => <ByteCount of={volume.handed} />, sorts: (volume) => volume.handed, waits: "word", align: "end" },
            { heading: "Free", shows: (volume) => <ByteCount of={free(volume.size, volume.used)} />, sorts: (volume) => free(volume.size, volume.used), waits: "word", align: "end" },
            { heading: "Size", shows: (volume) => <ByteCount of={volume.size} />, sorts: (volume) => volume.size, waits: "word", align: "end" },
            {
              heading: "Workers",
              shows: (volume) => (
                <div className="grid grid-cols-[auto_auto_auto_auto] items-baseline justify-start gap-x-xs">
                  {volume.by.map((one) => (
                    <Fragment key={one.node}>
                      <span className="font-mono text-small">{one.node}</span>
                      <span className="text-right">
                        <ByteCount of={one.used} />
                      </span>
                      <span className="text-muted">of</span>
                      <span className="text-right">
                        <ByteCount of={one.handed} />
                      </span>
                    </Fragment>
                  ))}
                </div>
              ),
              waits: "word",
            },
          ]}
          order={volumeOrder}
          sort={setVolumeOrder}
          empty={{ title: "The pool has no volumes", says: "Volumes are named in the workers' configuration. Nothing can be stored until a worker has joined and reached them." }}
          again={pool.again}
        />
      </Section>
      <Section
        title="Workers' own disks"
        says="Writes land on the worker's disk first, then go to the pool. What is already there stays as a cache."
      >
        <DataTable<OwnDisk>
          rows={nodes.state === "ready" ? { state: "ready", value: nodes.value.members.filter(hasDisk) } : nodes}
          noun={["worker", "workers"]}
          id={(worker) => worker.name}
          columns={[
            { heading: "Worker", shows: (worker) => worker.name, sorts: (worker) => worker.name, waits: "word", mono: true },
            { heading: "Health", shows: (worker) => <HealthMark health={worker.health} />, sorts: (worker) => worker.health, waits: "mark" },
            {
              heading: "Use",
              shows: (worker) => (
                <Meter
                  shape="cell"
                  of={worker.disk}
                  rest="Free"
                  fills={[
                    { label: "Not in the pool yet", amount: worker.diskUnpushed, stress: "solid" },
                    { label: "Cache", amount: worker.diskCached, stress: "soft" },
                    { label: "Everything else", amount: Math.max(worker.diskUsed - worker.diskUnpushed - worker.diskCached, 0), stress: "plain" },
                  ]}
                />
              ),
              sorts: (worker) => (worker.disk > 0 ? worker.diskUsed / worker.disk : 0),
              waits: "word",
            },
            { heading: "Not in the pool yet", shows: (worker) => <ByteCount of={worker.diskUnpushed} />, sorts: (worker) => worker.diskUnpushed, waits: "word", align: "end" },
            { heading: "Cache", shows: (worker) => <ByteCount of={worker.diskCached} />, sorts: (worker) => worker.diskCached, waits: "word", align: "end" },
            { heading: "In use", shows: (worker) => <ByteCount of={worker.diskUsed} />, sorts: (worker) => worker.diskUsed, waits: "word", align: "end" },
            { heading: "Free", shows: (worker) => <ByteCount of={free(worker.disk, worker.diskUsed)} />, sorts: (worker) => free(worker.disk, worker.diskUsed), waits: "word", align: "end" },
            { heading: "Size", shows: (worker) => <ByteCount of={worker.disk} />, sorts: (worker) => worker.disk, waits: "word", align: "end" },
          ]}
          order={diskOrder}
          sort={setDiskOrder}
          open={(worker) => go({ at: "nodes", open: worker.name })}
          empty={{ title: "No worker has reported its disk yet", says: "A worker reports its disk a few seconds after it joins. Until then it is not listed." }}
          again={nodes.again}
        />
      </Section>
    </div>
  );
}
