import { useCallback, useEffect, useRef, useState } from "react";
import type { Connection } from "@/api/api";
import type { Placed } from "@/api/types/cluster";
import type { Typed } from "@/api/types/init";
import { Button } from "@/ui/button";
import { Callout } from "@/ui/callout";
import { ListField } from "@/ui/list-field";
import { TextField } from "@/ui/text-field";
import { Terminal, type Session, type Size } from "@/ui/terminal";
import { api } from "../console";
import { broke } from "./console";

export function Shell({ machine }: { machine: Placed }) {
  const [command, setCommand] = useState<string[]>(["/bin/sh"]);
  const [user, setUser] = useState("");
  const [session, setSession] = useState<Session | undefined>(undefined);
  const connection = useRef<Connection<Typed> | undefined>(undefined);
  const size = useRef<Size>({ columns: 80, rows: 24 });

  const shut = useCallback(() => {
    connection.current?.close();
    connection.current = undefined;
  }, []);

  useEffect(() => shut, [shut]);

  const open = useCallback(async () => {
    shut();
    setSession({ state: "connecting" });
    let written: Uint8Array[] = [];
    let how: string | undefined;
    const opened = api.inside
      .exec({ machine: machine.id, command, user: user === "" ? undefined : user, terminal: size.current })
      .open({
        item: (item) => {
          if ("output" in item) written = [...written, item.output];
          else if ("errors" in item) written = [...written, item.errors];
          else how = "code" in item.exited ? `Exited with code ${item.exited.code}` : `Ended by signal ${item.exited.signal}`;
          setSession(how === undefined ? { state: "open", written } : { state: "ended", written, how });
        },
        end: (ending) => {
          if (connection.current === opened) connection.current = undefined;
          if (ending.failure) setSession({ state: "failed", failure: ending.failure, written });
          else if (how !== undefined) setSession({ state: "ended", written, how });
          else setSession({ state: "failed", failure: broke(), written });
        },
      });
    connection.current = opened;
  }, [machine.id, command, user, shut]);

  const running = machine.phase === "running";
  useEffect(() => {
    if (!running) shut();
  }, [running, shut]);

  if (!running) {
    return (
      <Callout tone="note" title="A shell is only available while the machine is running">
        {`This machine is ${machine.phase}.`}
      </Callout>
    );
  }
  if (session === undefined) {
    return (
      <div className="flex max-w-form flex-col gap-xl">
        <p className="text-body text-muted">Run a command inside the machine with a terminal, such as a shell. It runs alongside the machine's own command, with the machine's variables.</p>
        <ListField label="Command" holds={command} set={setCommand} add="Add an argument" mono />
        <TextField label="As user" holds={user} set={setUser} example="root" optional mono />
        <div>
          <Button emphasis="primary" does={open} off={command.length === 0 && "Type a command first"}>
            Open shell
          </Button>
        </div>
      </div>
    );
  }
  return (
    <div className="flex flex-col">
      <Terminal
        session={session}
        type={(bytes) => connection.current?.send({ bytes })}
        resize={(next) => {
          size.current = next;
          connection.current?.send({ resize: next });
        }}
        again={open}
        againLabel="Open a new shell"
      />
    </div>
  );
}
