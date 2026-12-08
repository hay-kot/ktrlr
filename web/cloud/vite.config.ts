import solid from "@solidjs/vite-plugin";
import { defineConfig } from "vite";

// The fonts and the mark come from the docs site (site/docs/assets), so the
// app and the site share one copy and one license entry.
const repoRoot = decodeURIComponent(new URL("../..", import.meta.url).pathname);

export default defineConfig({
  plugins: [solid()],
  server: {
    fs: { allow: [repoRoot] },
  },
  build: {
    target: "es2023",
    assetsInlineLimit: 0,
  },
});
