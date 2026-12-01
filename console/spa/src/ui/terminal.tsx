import { useEffect, useRef, useState } from "react";
import { FitAddon } from "@xterm/addon-fit";
import { Terminal as Xterm, type ITheme } from "@xterm/xterm";
import type { Failure } from "@/kit/failure";
import { Button, type Does } from "@/ui/button";
import { Problem } from "@/ui/problem";
import { Skeleton } from "@/ui/skeleton";
import { ansi, colour, text, typeface, type Look } from "@/ui/tokens";

export type Session =
  | { state: "connecting" }
  | { state: "open"; written: Uint8Array[] }
  | { state: "ended"; written: Uint8Array[]; how: string }
  | { state: "failed"; failure: Failure; written?: Uint8Array[] };

export type Size = { columns: number; rows: number };

const lines = 24;
const twice = 600;

function lookNow(): Look {
  return document.documentElement.classList.contains("dark") ? "dark" : "light";
}

function useLook(): Look {
  const [look, setLook] = useState<Look>(lookNow);
  useEffect(() => {
    const watcher = new MutationObserver(() => setLook(lookNow()));
    watcher.observe(document.documentElement, { attributes: true, attributeFilter: ["class"] });
    return () => watcher.disconnect();
  }, []);
  return look;
}

function themeOf(look: Look): ITheme {
  const [black, red, green, yellow, blue, magenta, cyan, white, brightBlack, brightRed, brightGreen, brightYellow, brightBlue, brightMagenta, brightCyan, brightWhite] = ansi;
  return {
    background: colour.terminal[look],
    foreground: colour.terminalText[look],
    cursor: colour.terminalText[look],
    cursorAccent: colour.terminal[look],
    selectionBackground: `${colour.accent.dark}66`,
    black, red, green, yellow, blue, magenta, cyan, white,
    brightBlack, brightRed, brightGreen, brightYellow, brightBlue, brightMagenta, brightCyan, brightWhite,
  };
}

function Screen({
  written,
  live,
  type,
  resize,
  measured,
}: {
  written: Uint8Array[];
  live: boolean;
  type: (bytes: Uint8Array) => void;
  resize?: (size: Size) => void;
  measured: (cell: number) => void;
}) {
  const host = useRef<HTMLDivElement>(null);
  const term = useRef<Xterm | null>(null);
  const done = useRef(0);
  const look = useLook();
  const latest = useRef({ type, resize, live });
  latest.current = { type, resize, live };

  useEffect(() => {
    const element = host.current;
    if (!element) return;
    const terminal = new Xterm({
      fontFamily: typeface.mono,
      fontSize: text.body.size,
      lineHeight: 1.2,
      scrollback: 10000,
      cursorBlink: true,
      cursorStyle: "block",
      cursorInactiveStyle: "outline",
      allowProposedApi: false,
      theme: themeOf(lookNow()),
    });
    const fit = new FitAddon();
    terminal.loadAddon(fit);
    terminal.open(element);
    term.current = terminal;
    done.current = 0;

    const encoder = new TextEncoder();
    let lastEscape = 0;
    terminal.attachCustomKeyEventHandler((event) => {
      if (event.type !== "keydown") return true;
      if (event.key !== "Escape") {
        lastEscape = 0;
        return true;
      }
      const now = performance.now();
      if (lastEscape !== 0 && now - lastEscape < twice) {
        lastEscape = 0;
        terminal.blur();
        element.closest<HTMLElement>("[data-terminal]")?.focus();
        return false;
      }
      lastEscape = now;
      return true;
    });
    const typed = terminal.onData((data) => latest.current.live && latest.current.type(encoder.encode(data)));
    const binary = terminal.onBinary((data) => {
      if (!latest.current.live) return;
      const bytes = new Uint8Array(data.length);
      for (let at = 0; at < data.length; at++) bytes[at] = data.charCodeAt(at) & 0xff;
      latest.current.type(bytes);
    });
    const sized = terminal.onResize(({ cols, rows }) => latest.current.resize?.({ columns: cols, rows }));
    const chosen = terminal.onSelectionChange(() => {
      const selection = terminal.getSelection();
      if (selection) void navigator.clipboard?.writeText(selection).catch(() => undefined);
    });

    const refit = () => {
      try {
        fit.fit();
      } catch {
        return;
      }
    };
    const cell = element.querySelector<HTMLElement>(".xterm-rows > div")?.getBoundingClientRect().height;
    if (cell) measured(cell);
    refit();
    latest.current.resize?.({ columns: terminal.cols, rows: terminal.rows });
    const watcher = new ResizeObserver(refit);
    watcher.observe(element);

    return () => {
      watcher.disconnect();
      typed.dispose();
      binary.dispose();
      sized.dispose();
      chosen.dispose();
      terminal.dispose();
      term.current = null;
    };
  }, []);

  useEffect(() => {
    const terminal = term.current;
    if (!terminal) return;
    if (written.length < done.current) {
      terminal.reset();
      done.current = 0;
    }
    for (const chunk of written.slice(done.current)) terminal.write(chunk);
    done.current = written.length;
  }, [written]);

  useEffect(() => {
    const terminal = term.current;
    if (!terminal) return;
    terminal.options.disableStdin = !live;
    terminal.options.cursorBlink = live;
    if (!live) terminal.blur();
  }, [live]);

  useEffect(() => {
    if (term.current) term.current.options.theme = themeOf(look);
  }, [look]);

  return <div ref={host} className="h-full min-h-0 w-full" />;
}

export function Terminal({
  session,
  type,
  resize,
  again,
  againLabel,
}: {
  session: Session;
  type: (bytes: Uint8Array) => void;
  resize?: (size: Size) => void;
  again: Does;
  againLabel: string;
}) {
  const [cell, setCell] = useState(Math.ceil(text.body.size * 1.2));
  const height = { minHeight: `${lines * cell + 24}px` };

  if (session.state === "connecting") {
    return (
      <div className="relative flex h-full flex-col overflow-hidden rounded-l bg-terminal p-m" style={height}>
        <div className="dark absolute inset-m flex opacity-60">
          <Skeleton shape="box" />
        </div>
        <div className="relative m-auto font-mono text-body text-terminal-text/70">Connecting</div>
      </div>
    );
  }

  const written = "written" in session && session.written ? session.written : [];

  return (
    <div
      data-terminal
      tabIndex={-1}
      className="flex h-full flex-col overflow-hidden rounded-l bg-terminal text-terminal-text outline-none"
      style={height}
    >
      <div className="min-h-0 flex-1 p-m [&_.xterm-viewport]:bg-transparent!">
        <Screen written={written} live={session.state === "open"} type={type} resize={resize} measured={setCell} />
      </div>
      {session.state === "ended" && (
        <div className="dark flex shrink-0 items-center justify-between gap-m border-t border-line bg-raised px-m py-s text-body text-muted">
          <span>{session.how}</span>
          <Button does={again}>{againLabel}</Button>
        </div>
      )}
      {session.state === "failed" && (
        <div className="dark flex shrink-0 items-center justify-between gap-m border-t border-line bg-danger-soft px-m py-s text-body">
          <Problem of={session.failure} />
          <Button does={again}>{againLabel}</Button>
        </div>
      )}
    </div>
  );
}
