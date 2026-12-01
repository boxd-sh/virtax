import type { AddressBlock } from "@/api/types/ingress";
import { ListField } from "@/ui/list-field";

export function BlocksField({ holds, set, problem }: { holds: AddressBlock[]; set: (blocks: AddressBlock[]) => void; problem?: string }) {
  return (
    <ListField
      label="Allowed from"
      holds={holds}
      set={(typed) => set(typed.map((block) => block.trim()))}
      add="Add addresses"
      example="203.0.113.0/24"
      hint="Only callers from these addresses get through; everything else is dropped at the edge. Leave empty to let everyone in. A single address is written as a block of one, such as 198.51.100.7/32."
      problem={problem}
      optional
      mono
    />
  );
}

export function blocksOf(typed: AddressBlock[]): AddressBlock[] | undefined {
  const blocks = typed.map((block) => block.trim()).filter((block) => block !== "");
  return blocks.length === 0 ? undefined : blocks;
}

export function from(blocks: AddressBlock[] | undefined): string {
  return blocks === undefined || blocks.length === 0 ? "Everyone" : blocks.join(", ");
}
