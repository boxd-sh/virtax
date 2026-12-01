import { expect, test } from "bun:test";
import { cn } from "../src/ui/lib/utils";
test("cn", () => {
  expect(cn("text-body text-muted")).toBe("text-body text-muted");
  expect(cn("h-9 h-control")).toBe("h-control");
  expect(cn("text-sm text-body")).toBe("text-body");
  expect(cn("bg-surface bg-accent")).toBe("bg-accent");
  expect(cn("p-m px-l")).toBe("p-m px-l");
  expect(cn("font-medium font-strong")).toBe("font-strong");
});
