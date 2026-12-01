import { useState } from "react";
import type { AddressBlock, OutsideAddress, Ports, Protocol, RangeName } from "@/api/types/ingress";
import type { MachineId } from "@/api/types/machine";
import type { Described } from "@/api/types/model";
import { failed, type Failure } from "@/kit/failure";
import { Form } from "@/ui/form";
import { tell } from "@/ui/notice";
import { NumberField } from "@/ui/number-field";
import { Section } from "@/ui/section";
import { SelectField } from "@/ui/select-field";
import { Sheet } from "@/ui/sheet";
import { Describing } from "../describe";
import { close, go } from "../places";
import { api } from "../console";
import { BlocksField, blocksOf } from "./blocks-field";
import { useRanges } from "./ports";
import { aimed, MachinePortField, type Aim } from "./target-field";

export type Way = "any" | "one" | "span";

export function wanted(way: Way, one: number | undefined, first: number | undefined, last: number | undefined): number | Ports | undefined {
  if (way === "one") return one;
  if (way === "span" && first !== undefined && last !== undefined) return { from: first, to: last };
  return undefined;
}

export function NewPort({ machine }: { machine?: MachineId }) {
  const all = useRanges();
  const ranges = all.state === "ready" ? all.value.ranges.filter((each) => each.use === "ports") : [];
  const [touched, setTouched] = useState(false);
  const [picked, setPicked] = useState<RangeName | undefined>(undefined);
  const [protocol, setProtocol] = useState<Protocol>("tcp");
  const [way, setWay] = useState<Way>("any");
  const [one, setOne] = useState<number | undefined>(undefined);
  const [first, setFirst] = useState<number | undefined>(undefined);
  const [last, setLast] = useState<number | undefined>(undefined);
  const [address, setAddress] = useState<OutsideAddress | undefined>(undefined);
  const [aim, setAim] = useState<Aim>({ machine });
  const [blocks, setBlocks] = useState<AddressBlock[]>([]);
  const [described, setDescribed] = useState<Described>({});
  const [failure, setFailure] = useState<Failure | undefined>(undefined);

  const changing =
    <T,>(set: (next: T) => void) =>
    (next: T) => {
      setTouched(true);
      set(next);
    };

  const range = picked ?? (ranges.length === 1 ? ranges[0].name : undefined);
  const chosen = ranges.find((each) => each.name === range);
  const target = aimed(aim);
  const ready: true | string =
    range === undefined
      ? "Choose a range"
      : way === "one" && one === undefined
        ? "Type the port"
        : way === "span" && (first === undefined || last === undefined)
          ? "Type the first and the last port"
          : aim.machine !== undefined && target === undefined
            ? "Choose the machine's net and port, or no machine"
            : true;

  return (
    <Sheet title="New public port" unsaved={touched} close={close}>
      <Form
        submit="Get the port"
        ready={ready}
        does={async () => {
          const answer = await api.port.allocate({
            range: range as RangeName,
            protocol,
            address,
            port: wanted(way, one, first, last),
            to: target,
            from: blocksOf(blocks),
            ...described,
          });
          if (failed(answer)) {
            setFailure(answer);
            return;
          }
          tell({ tone: "done", says: `Got port ${answer.address}:${answer.port}` });
          go({ at: "ports", open: answer.id });
        }}
        cancel={close}
        failure={failure}
      >
        <Section title="The port" says="A port on an outside address, for one protocol. A TCP port and a UDP port with the same number are separate ports.">
          <div className="flex flex-col gap-l">
            <SelectField<RangeName>
              label="Range"
              shape="menu"
              options={ranges.map((each) => ({ value: each.name, label: each.name, says: each.blocks.join(", ") }))}
              chosen={range}
              choose={changing((next: RangeName | undefined) => {
                setPicked(next);
                setAddress(undefined);
              })}
              hint={ranges.length === 0 ? "The cluster's configuration has no range that gives out its addresses as ports." : "The outside addresses the port can come from, as set in the cluster's configuration."}
            />
            <SelectField<Protocol>
              label="Protocol"
              shape="segments"
              options={[
                { value: "tcp", label: "TCP" },
                { value: "udp", label: "UDP" },
              ]}
              chosen={protocol}
              choose={changing((next: Protocol | undefined) => setProtocol(next ?? "tcp"))}
            />
            <PortNumber
              way={way}
              setWay={changing(setWay)}
              one={one}
              setOne={changing(setOne)}
              first={first}
              setFirst={changing(setFirst)}
              last={last}
              setLast={changing(setLast)}
              says={{ one: "Exactly the number you type, if it is free." }}
            />
            <SelectField<OutsideAddress>
              label="Address"
              shape="menu"
              none="Any address of the range"
              options={(chosen?.held ?? []).map((held) => ({ value: held.address, label: held.address }))}
              chosen={address}
              choose={changing(setAddress)}
              hint="Let the cluster choose, unless you need a specific address."
            />
          </div>
        </Section>
        <Section title="Where it sends what arrives" says="You can point it at a machine later. Until then, incoming traffic is dropped.">
          <MachinePortField holds={aim} set={changing(setAim)} nets optional />
        </Section>
        <Section title="Who may connect">
          <BlocksField holds={blocks} set={changing(setBlocks)} />
        </Section>
        <Describing described={described} set={changing(setDescribed)} />
      </Form>
    </Sheet>
  );
}

export function PortNumber({
  way,
  setWay,
  one,
  setOne,
  first,
  setFirst,
  last,
  setLast,
  says,
}: {
  way: Way;
  setWay: (way: Way) => void;
  one: number | undefined;
  setOne: (port: number | undefined) => void;
  first: number | undefined;
  setFirst: (port: number | undefined) => void;
  last: number | undefined;
  setLast: (port: number | undefined) => void;
  says: { one: string };
}) {
  return (
    <>
      <SelectField<Way>
        label="Port number"
        shape="cards"
        options={[
          { value: "any", label: "Any free port", says: "The cluster picks one at random." },
          { value: "one", label: "This port", says: says.one },
          { value: "span", label: "A port in a span", says: "A free port between two numbers, picked at random." },
        ]}
        chosen={way}
        choose={(next) => setWay(next ?? "any")}
      />
      {way === "one" && <NumberField label="Port" holds={one} set={setOne} least={1} most={65535} />}
      {way === "span" && (
        <div className="grid grid-cols-2 items-start gap-m">
          <NumberField label="From" holds={first} set={setFirst} least={1} most={65535} />
          <NumberField label="To" holds={last} set={setLast} least={first ?? 1} most={65535} hint="Both numbers included." />
        </div>
      )}
    </>
  );
}
