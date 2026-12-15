export const colour = {
  canvas: { light: "#F7F8FA", dark: "#0D0E10" },
  surface: { light: "#FFFFFF", dark: "#131417" },
  raised: { light: "#FFFFFF", dark: "#1A1B1F" },
  sunken: { light: "#F1F3F5", dark: "#0A0B0D" },
  hover: { light: "#F3F4F6", dark: "#1D1F23" },
  line: { light: "#E5E7EB", dark: "#25272C" },
  lineStrong: { light: "#D1D5DB", dark: "#33363C" },
  text: { light: "#16181D", dark: "#ECEDEF" },
  muted: { light: "#5B616B", dark: "#9CA1AA" },
  faint: { light: "#8A9099", dark: "#6A7079" },
  accent: { light: "#3F5BD8", dark: "#7189F6" },
  accentSoft: { light: "#EDF0FD", dark: "#1B2242" },
  onAccent: { light: "#FFFFFF", dark: "#0D0E10" },
  good: { light: "#1D8048", dark: "#46C281" },
  goodSoft: { light: "#E7F5EC", dark: "#11281C" },
  warning: { light: "#9A5B00", dark: "#EDB24E" },
  warningSoft: { light: "#FCF3E1", dark: "#2C2311" },
  attention: { light: "#F76707", dark: "#F08C3A" },
  onAttention: { light: "#16181D", dark: "#0D0E10" },
  danger: { light: "#C9282F", dark: "#F0585D" },
  dangerSoft: { light: "#FCEBEC", dark: "#341618" },
  focus: { light: "#3F5BD866", dark: "#7189F680" },
  overlay: { light: "#0D0E1052", dark: "#0000008F" },
  shimmer: { light: "#E9EBEE", dark: "#1F2125" },
  terminal: { light: "#0B0C0E", dark: "#08090A" },
  terminalText: { light: "#D7DAE0", dark: "#D7DAE0" },
} as const;

export const ansi = [
  "#1B1D22", "#E5534B", "#57AB5A", "#C69026", "#539BF5", "#B083F0", "#39C5CF", "#ADBAC7",
  "#545D68", "#FF938A", "#6BC46D", "#DAAA3F", "#6CB6FF", "#DCBDFB", "#56D4DD", "#CDD9E5",
] as const;

export const typeface = {
  sans: '"Inter Variable", Inter, ui-sans-serif, system-ui, sans-serif',
  mono: '"JetBrains Mono Variable", "JetBrains Mono", ui-monospace, monospace',
} as const;

export const text = {
  tiny: { size: 11, line: 16 },
  small: { size: 12, line: 16 },
  body: { size: 13, line: 20 },
  large: { size: 14, line: 20 },
  title: { size: 16, line: 24 },
  page: { size: 20, line: 28 },
} as const;

export const scrollbar = { thin: 6, held: 10, least: 32, inset: 2 } as const;

export const motion = { quick: 100, base: 160, slow: 240, shimmer: 1600, wait: 200, hold: 600 } as const;

export type Look = "light" | "dark";
