import { useRef, useState } from "react";
import { fail } from "@/kit/failure";
import { Terminal, type Session } from "@/ui/terminal";

export const title = "Terminal";

const encoder = new TextEncoder();
const bytes = (text: string) => encoder.encode(text.replace(/\n/g, "\r\n"));

const greeting = [
  "\x1b[1mWelcome to web-1\x1b[0m (Ubuntu 24.04, kernel 6.8)\n",
  "\x1b[2mlast login: Mon Nov 30 14:03:12 from 10.0.0.1\x1b[0m\n\n",
  "\x1b[32mboxd@web-1\x1b[0m:\x1b[34m~\x1b[0m$ ls --color\n",
  "\x1b[34mapp\x1b[0m  \x1b[34mdata\x1b[0m  \x1b[32mrun.sh\x1b[0m  notes.txt  \x1b[31marchive.tar.gz\x1b[0m\n",
  "\x1b[32mboxd@web-1\x1b[0m:\x1b[34m~\x1b[0m$ ",
].map(bytes);

const palette = bytes(
  "\n" +
    [0, 1, 2, 3, 4, 5, 6, 7].map((at) => `\x1b[4${at}m  \x1b[0m`).join("") +
    "\n" +
    [0, 1, 2, 3, 4, 5, 6, 7].map((at) => `\x1b[10${at}m  \x1b[0m`).join("") +
    "\n\x1b[32mboxd@web-1\x1b[0m:\x1b[34m~\x1b[0m$ ",
);

function Open() {
  const [written, setWritten] = useState<Uint8Array[]>([...greeting, palette]);
  const [size, setSize] = useState("");
  const line = useRef("");
  return (
    <div className="flex h-[480px] flex-col gap-xs">
      <span className="font-mono text-small text-faint">{size}</span>
      <Terminal
        session={{ state: "open", written }}
        resize={({ columns, rows }) => setSize(`${columns}×${rows}`)}
        type={(typed) => {
          const text = new TextDecoder().decode(typed);
          if (text === "\r") {
            const said = line.current;
            line.current = "";
            setWritten((now) => [...now, bytes(`\n${said ? `\x1b[33m${said}\x1b[0m: you typed it\n` : ""}\x1b[32mboxd@web-1\x1b[0m:\x1b[34m~\x1b[0m$ `)]);
          } else if (text === "\x7f") {
            if (line.current.length > 0) {
              line.current = line.current.slice(0, -1);
              setWritten((now) => [...now, bytes("\b \b")]);
            }
          } else {
            line.current += text;
            setWritten((now) => [...now, typed]);
          }
        }}
        again={() => undefined}
        againLabel="Start a new shell"
      />
    </div>
  );
}

function Shown({ session, label }: { session: Session; label: string }) {
  return (
    <div className="h-[480px]">
      <Terminal session={session} type={() => undefined} again={() => new Promise((done) => setTimeout(done, 800))} againLabel={label} />
    </div>
  );
}

export default function TerminalPart() {
  return (
    <div className="grid grid-cols-2 gap-l">
      <Shown session={{ state: "connecting" }} label="Connect again" />
      <Open />
      <Shown session={{ state: "ended", written: [...greeting, bytes("exit\nlogout\n")], how: "Exited with code 0" }} label="Start a new shell" />
      <Shown session={{ state: "failed", failure: fail("unavailable", "The connection to the worker broke", { worker: "worker-3" }), written: greeting }} label="Connect again" />
    </div>
  );
}
