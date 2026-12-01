import { type ClassValue, clsx } from "clsx";
import { extendTailwindMerge } from "tailwind-merge";

const colours = [
  "canvas", "surface", "raised", "sunken", "hover", "line", "line-strong", "text", "muted", "faint", "accent", "accent-soft", "on-accent",
  "good", "good-soft", "warning", "warning-soft", "danger", "danger-soft", "focus", "overlay", "shimmer", "terminal", "terminal-text", "raised-border",
  "background", "foreground", "card", "card-foreground", "popover", "popover-foreground", "primary", "primary-foreground", "secondary",
  "secondary-foreground", "muted-foreground", "destructive", "border", "input", "ring", "transparent", "current", "white", "black",
];

const merge = extendTailwindMerge({
  override: {
    theme: {
      color: colours,
    },
  },
  extend: {
    theme: {
      spacing: ["hair", "xs", "s", "m", "l", "xl", "xxl", "page", "small", "control", "row", "bar", "top", "nav", "sheet", "wide", "dialog", "form", "notice", "floating"],
      radius: ["s", "m", "l", "xl", "round", "xs", "sm", "md", "lg"],
      shadow: ["raised", "menu", "sheet", "floating", "dialog", "xs", "sm", "md", "lg"],
      text: ["tiny", "small", "body", "large", "title", "page", "xs", "sm", "base", "lg"],
      "font-weight": ["regular", "medium", "strong"],
    },
    classGroups: {
      z: [{ z: ["sticky", "bar", "sheet", "dialog", "notice", "menu"] }],
    },
  },
});

export function cn(...inputs: ClassValue[]) {
  return merge(clsx(inputs));
}
