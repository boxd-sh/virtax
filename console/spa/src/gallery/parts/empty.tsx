import { EmptyState } from "@/ui/empty";

export const title = "EmptyState";

export default function EmptyPart() {
  return (
    <div className="grid grid-cols-1 gap-l md:grid-cols-2">
      <div className="rounded-l border border-line">
        <EmptyState
          why="none"
          noun="machines"
          title="No machines yet"
          says="A machine is a computer of its own, with its own disks, networks and address. Make one to run whatever you need."
          first={{ label: "New machine", does: () => undefined }}
        />
      </div>
      <div className="rounded-l border border-line">
        <EmptyState why="filtered" noun="machines" title="No machines yet" says="" clear={() => undefined} />
      </div>
      <div className="rounded-l border border-line">
        <EmptyState why="none" noun="events" title="No events yet" says="Events say when anything in the cluster changed. They come by themselves." />
      </div>
      <div className="rounded-l border border-line">
        <EmptyState why="none" noun="disks" title="No disks yet" says="A disk keeps data for a machine, and stays when the machine is gone." first={{ label: "New disk", does: () => undefined }} />
      </div>
    </div>
  );
}
