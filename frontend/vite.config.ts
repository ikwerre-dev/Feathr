import { defineConfig } from "vite";

// The Feathr API sends no CORS headers on purpose (see SECURITY.md), so the
// dev server proxies /api to it instead.
const target = "http://127.0.0.1:7070";

export default defineConfig({
  server: {
    port: 5173,
    proxy: {
      "/api": { target, rewrite: (path) => path.replace(/^\/api/, "") },
    },
  },
});
