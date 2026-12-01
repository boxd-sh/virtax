import { StrictMode, Suspense, lazy } from "react";
import { createRoot } from "react-dom/client";
import "./index.css";

const Gallery = import.meta.env.DEV ? lazy(() => import("./gallery/gallery").then((module) => ({ default: module.Gallery }))) : null;

const root = document.getElementById("root");

if (root) {
  createRoot(root).render(
    <StrictMode>
      <Suspense>{Gallery && location.pathname === "/kit" ? <Gallery /> : null}</Suspense>
    </StrictMode>,
  );
}
