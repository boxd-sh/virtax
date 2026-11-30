import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";

const console = "http://localhost:7480";

export default defineConfig({
  plugins: [react()],
  server: {
    proxy: {
      "/console": console,
      "/live": { target: console, ws: true },
    },
  },
});
