import { Item, Table } from "@/ui/item";

export const title = "Item and Table";

type Disk = { name: string; size: string; machine?: string };
const disks: Disk[] = [
  { name: "data-1", size: "20 GiB", machine: "web-1" },
  { name: "data-2", size: "512 MiB" },
  { name: "logs", size: "1.5 TiB", machine: "db-1" },
];

export default function ItemPart() {
  return (
    <div className="flex flex-col gap-xl">
      <div className="flex flex-col gap-s">
        <h3 className="text-small text-faint">Item</h3>
        <Item of={disks[1]} fields={{ Name: (disk) => disk.name, Size: (disk) => disk.size, Machine: (disk) => disk.machine }} />
      </div>
      <div className="flex flex-col gap-s">
        <h3 className="text-small text-faint">Table</h3>
        <Table of={disks} columns={{ Name: (disk) => disk.name, Size: (disk) => disk.size, Machine: (disk) => disk.machine }} />
      </div>
      <div className="flex flex-col gap-s">
        <h3 className="text-small text-faint">Table with no rows</h3>
        <Table of={[] as Disk[]} columns={{ Name: (disk) => disk.name }} empty={<span className="text-muted">No disks</span>} />
      </div>
    </div>
  );
}
