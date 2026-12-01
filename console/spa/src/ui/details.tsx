import type { ReactNode } from "react";
import { Item, Line, Lines } from "./item";
import { Skeleton } from "./skeleton";

export function Details<Of>({ of, fields }: { of: Of | undefined; fields: { readonly [name: string]: (item: Of) => ReactNode } }) {
  if (of === undefined) {
    return (
      <Lines>
        {Object.keys(fields).map((name) => (
          <Line key={name} name={name}>
            <Skeleton shape="word" />
          </Line>
        ))}
      </Lines>
    );
  }
  return <Item of={of} fields={fields} />;
}
