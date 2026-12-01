import { useState } from "react";
import { Tabs } from "@/ui/tabs";

export const title = "Tabs";

type Key = "about" | "disks" | "console" | "events";

export default function TabsPart() {
  const [current, setCurrent] = useState<Key>("about");
  return (
    <Tabs<Key>
      tabs={[
        { key: "about", label: "About" },
        { key: "disks", label: "Disks", count: 2 },
        { key: "console", label: "Console" },
        { key: "events", label: "Events", count: 140 },
      ]}
      current={current}
      choose={setCurrent}
    />
  );
}
