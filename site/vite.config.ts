import { defineConfig } from "vite";
import vize from "@vizejs/vite-plugin";

export default defineConfig({
  base: "./",
  // Vize compiles the SFCs natively; @vitejs/plugin-vue is not part of this project.
  plugins: [vize()],
  // Bun formats the non-Vue files in Prettier's style; keep the SFC output consistent.
  vue: {
    formatter: { preset: "prettier" },
  },
});
