import { useState } from "react";
import { Button } from "@/ui/button";
import { Frame, type Choosing, type Group } from "@/ui/frame";
import { PageHeading } from "@/ui/page-heading";
import { StatusMark } from "@/ui/status";

export const title = "Frame";

const all = ["Machines", "Disks", "Networks", "Points", "Ports", "Gateways", "Nodes", "Services", "Events", "Keys"];

export default function FramePart() {
  const [here, setHere] = useState("Machines");
  const [look, setLook] = useState<Choosing>("system");
  const place = (label: string, count?: number) => ({ label, current: here === label, go: () => setHere(label), count });
  const groups: Group[] = [
    { places: [place("Machines", 24), place("Disks", 31), place("Networks", 3), place("Points", 8)] },
    { heading: "From outside", places: [place("Ports"), place("Gateways")] },
    { heading: "Cluster", places: [place("Nodes", 5), place("Services"), place("Events")] },
    { heading: "You", places: [place("Keys")] },
  ];
  return (
    <div className="h-[560px] overflow-hidden rounded-l border border-line [transform:translateZ(0)]">
      <Frame
        title="The UI kit"
        groups={groups}
        top={<StatusMark tone="good" label="leader node-1" />}
        person={{ name: "Laurentiu Ciobanu", email: "laurentiu@boxd.sh" }}
        look={look}
        setLook={setLook}
        signOut={() => undefined}
      >
        <PageHeading title={here} count={all.indexOf(here) + 3} says="Press g then m, d, n, p or c to go to a place." actions={<Button emphasis="primary" does={() => undefined}>New</Button>} />
      </Frame>
    </div>
  );
}
