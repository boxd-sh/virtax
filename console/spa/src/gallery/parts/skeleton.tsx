import type { ReactNode } from "react";
import { Skeleton, type Shape } from "@/ui/skeleton";

export const title = "Skeleton";

const shapes: Shape[] = ["word", "id", "line", "heading", "mark", "chips", "number", "button"];

function Case({ heading, children }: { heading: string; children: ReactNode }) {
  return (
    <div className="grid grid-cols-[96px_1fr] items-center gap-m">
      <span className="text-small text-faint">{heading}</span>
      <div className="min-w-0">{children}</div>
    </div>
  );
}

export default function SkeletonPart() {
  return (
    <div className="flex flex-col gap-l">
      <div className="flex max-w-[480px] flex-col gap-s">
        {shapes.map((shape) => (
          <Case key={shape} heading={shape}>
            <Skeleton shape={shape} />
          </Case>
        ))}
        <Case heading="line, short">
          <Skeleton shape="line" length="short" />
        </Case>
        <Case heading="line, long">
          <Skeleton shape="line" length="long" />
        </Case>
      </div>
      <div className="flex flex-col gap-s">
        <h3 className="text-small text-faint">Rows of a table, while they come</h3>
        <div className="flex flex-col">
          {[0, 1, 2, 3, 4].map((row) => (
            <div key={row} className="grid h-row grid-cols-[96px_1fr_80px_160px_48px] items-center gap-l border-b border-line">
              <Skeleton shape="id" />
              <Skeleton shape="word" />
              <Skeleton shape="mark" />
              <Skeleton shape="chips" />
              <Skeleton shape="number" />
            </div>
          ))}
        </div>
      </div>
      <Case heading="box">
        <div className="h-[160px]">
          <Skeleton shape="box" />
        </div>
      </Case>
    </div>
  );
}
