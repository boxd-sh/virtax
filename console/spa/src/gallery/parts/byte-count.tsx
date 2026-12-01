import { ByteCount } from "@/ui/byte-count";

export const title = "ByteCount";

const counts = [512, 2048, 512 * 1024 ** 2, 1.5 * 1024 ** 4, 20 * 1024 ** 3, 1536 * 1024, undefined];

export default function ByteCountPart() {
  return (
    <div className="flex flex-wrap gap-l text-body">
      {counts.map((count, index) => (
        <ByteCount key={index} of={count} />
      ))}
    </div>
  );
}
