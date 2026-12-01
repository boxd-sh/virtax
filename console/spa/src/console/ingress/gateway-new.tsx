import { useRef, useState } from "react";
import type { PublicKey } from "@/api/types/gateways";
import type { AddressBlock, OutsideAddress, RangeName } from "@/api/types/ingress";
import type { MachineId } from "@/api/types/machine";
import type { Described } from "@/api/types/model";
import { failed, type Failure } from "@/kit/failure";
import { Button } from "@/ui/button";
import { Form } from "@/ui/form";
import { tell } from "@/ui/notice";
import { Section } from "@/ui/section";
import { SelectField } from "@/ui/select-field";
import { Sheet } from "@/ui/sheet";
import { TextField } from "@/ui/text-field";
import { api } from "../console";
import { Describing } from "../describe";
import { close, go } from "../places";
import { BlocksField, blocksOf } from "./blocks-field";
import { KeyFields, usersOf } from "./gateway-key";
import { OciMachineField } from "./gateway-point";
import { PortNumber, wanted, type Way } from "./port-new";
import { useRanges } from "./ports";

type Adding = { at: number; key: string; users: string[]; name: string };

export function NewGateway({ machine }: { machine?: MachineId }) {
  const all = useRanges();
  const ranges = all.state === "ready" ? all.value.ranges.filter((each) => each.use === "ports") : [];
  const counter = useRef(1);
  const [touched, setTouched] = useState(false);
  const [picked, setPicked] = useState<RangeName | undefined>(undefined);
  const [way, setWay] = useState<Way>("any");
  const [one, setOne] = useState<number | undefined>(undefined);
  const [first, setFirst] = useState<number | undefined>(undefined);
  const [last, setLast] = useState<number | undefined>(undefined);
  const [address, setAddress] = useState<OutsideAddress | undefined>(undefined);
  const [to, setTo] = useState<MachineId | undefined>(machine);
  const [blocks, setBlocks] = useState<AddressBlock[]>([]);
  const [keys, setKeys] = useState<Adding[]>([{ at: 0, key: "", users: [], name: "" }]);
  const [described, setDescribed] = useState<Described>({});
  const [failure, setFailure] = useState<Failure | undefined>(undefined);

  const changing =
    <T,>(set: (next: T) => void) =>
    (next: T) => {
      setTouched(true);
      set(next);
    };
  const changeKey = (at: number, change: Partial<Adding>) => {
    setTouched(true);
    setKeys((now) => now.map((each) => (each.at === at ? { ...each, ...change } : each)));
  };

  const range = picked ?? (ranges.length === 1 ? ranges[0].name : undefined);
  const chosen = ranges.find((each) => each.name === range);
  const ready: true | string =
    range === undefined ? "Choose a range" : way === "one" && one === undefined ? "Type the port" : way === "span" && (first === undefined || last === undefined) ? "Type the first and the last port" : true;

  return (
    <Sheet title="New SSH gateway" unsaved={touched} close={close}>
      <Form
        submit="Create gateway"
        ready={ready}
        does={async () => {
          const answer = await api.gateway.create({
            range: range as RangeName,
            address,
            port: wanted(way, one, first, last),
            to,
            from: blocksOf(blocks),
            keys: keys.filter((each) => each.key.trim() !== "").map((each) => ({ key: each.key.trim() as PublicKey, users: usersOf(each.users), name: each.name.trim() || undefined })),
            ...described,
          });
          if (failed(answer)) {
            setFailure(answer);
            return;
          }
          tell({ tone: "done", says: `Created ${answer.address}:${answer.port}` });
          go({ at: "gateways", open: answer.id });
        }}
        cancel={close}
        failure={failure}
      >
        <Section title="The port" says="One TCP port on an outside address, chosen the same way as for a public port. The cluster generates the gateway's host key along with it.">
          <div className="flex flex-col gap-l">
            <SelectField<RangeName>
              label="Range"
              shape="menu"
              options={ranges.map((each) => ({ value: each.name, label: each.name }))}
              chosen={range}
              choose={changing((next: RangeName | undefined) => {
                setPicked(next);
                setAddress(undefined);
              })}
              hint={ranges.length === 0 ? "The cluster's configuration has no range that gives out its addresses as ports." : undefined}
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
              says={{ one: "Exactly the number you type, if it is free, such as 22." }}
            />
            <SelectField<OutsideAddress>
              label="Address"
              shape="menu"
              none="Any address of the range"
              options={(chosen?.held ?? []).map((held) => ({ value: held.address, label: held.address }))}
              chosen={address}
              choose={changing(setAddress)}
            />
          </div>
        </Section>
        <Section title="Where clients land" says="You can point it at a machine later. Until then, every sign-in is refused.">
          <OciMachineField holds={to} set={changing(setTo)} optional />
        </Section>
        <Section title="Keys that may sign in" says="Nobody can sign in until it has a key. Keys can be added and revoked later.">
          <div className="flex flex-col gap-xl">
            {keys.map((each) => (
              <div key={each.at} className="flex flex-col gap-l">
                <KeyFields holds={each.key} set={(key) => changeKey(each.at, { key })} users={each.users} setUsers={(users) => changeKey(each.at, { users })} />
                <TextField label="Name of the key" holds={each.name} set={(name) => changeKey(each.at, { name })} example="ana's laptop" optional />
                <div>
                  <Button
                    emphasis="quiet"
                    size="small"
                    does={() => {
                      setTouched(true);
                      setKeys((now) => now.filter((other) => other.at !== each.at));
                    }}
                  >
                    Remove this key
                  </Button>
                </div>
              </div>
            ))}
            <div>
              <Button
                size="small"
                does={() => {
                  setTouched(true);
                  setKeys((now) => [...now, { at: counter.current++, key: "", users: [], name: "" }]);
                }}
              >
                Add another key
              </Button>
            </div>
          </div>
        </Section>
        <Section title="Who may connect">
          <BlocksField holds={blocks} set={changing(setBlocks)} />
        </Section>
        <Describing described={described} set={changing(setDescribed)} />
      </Form>
    </Sheet>
  );
}
