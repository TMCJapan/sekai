import { defineConfig } from "vite";
import vize from "@vizejs/vite-plugin";

const page = (name: string) => new URL(name, import.meta.url).pathname;

export default defineConfig({
  base: "./",
  // Vize compiles the SFCs natively; @vitejs/plugin-vue is not part of this project.
  plugins: [vize()],
  // The account API is the Rust worker in `crates/remote-worker`. Proxying it
  // in dev keeps cookies same-origin without a second origin configuration.
  server: {
    proxy: {
      "/api": "http://127.0.0.1:8787",
    },
  },
  build: {
    // `/login` and `/account` are separate HTML entries so Cloudflare Pages
    // resolves them as static assets without redirect rules.
    rollupOptions: {
      input: {
        home: page("index.html"),
        login: page("login.html"),
        account: page("account.html"),
      },
    },
  },
  // Bun formats the non-Vue files in Prettier's style; keep the SFC output consistent.
  vue: {
    formatter: { preset: "prettier" },
  },
});
