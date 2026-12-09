import { defineConfig } from "vite";
import vize from "@vizejs/vite-plugin";

export default defineConfig({
  // History-mode routes (`/login`, `/account`, `/new`, `/organizations/new`) all resolve to one index.html.
  base: "/",
  // Vize compiles the SFCs natively; @vitejs/plugin-vue is not part of this project.
  plugins: [vize()],
  // The API is the Rust worker in `crates/remote-worker`. Proxying it in dev
  // keeps cookies same-origin without a second origin configuration.
  server: {
    proxy: {
      "/api": "http://127.0.0.1:8787",
      "/v1": "http://127.0.0.1:8787",
    },
  },
  // Bun formats the non-Vue files in Prettier's style; keep the SFC output consistent.
  vue: {
    formatter: { preset: "prettier" },
  },
});
