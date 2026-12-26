import { defineConfig, type Plugin } from "vite";

// The Headless Chicken API sends no CORS headers on purpose (see SECURITY.md), so the
// dev server proxies /api to it instead.
const target = "http://127.0.0.1:7070";

// What the built pages may load. A page's text and pictures come from other
// websites, so nothing they contain should ever run. Not used in development,
// where Vite adds scripts of its own.
const policy = [
  "default-src 'self'",
  "connect-src 'self' https://api.github.com",
  "img-src 'self' blob: data:",
  "font-src 'self' data:",
  "style-src 'self' 'unsafe-inline'",
  "object-src 'none'",
  "base-uri 'none'",
  "form-action 'self'",
].join("; ");

const contentSecurityPolicy: Plugin = {
  name: "content-security-policy",
  apply: "build",
  transformIndexHtml: () => [
    { tag: "meta", attrs: { "http-equiv": "Content-Security-Policy", content: policy }, injectTo: "head-prepend" },
  ],
};

export default defineConfig({
  plugins: [contentSecurityPolicy],
  // The landing page (/), the API demo (/demo.html), image credits and /comparison.
  build: { rollupOptions: { input: ["index.html", "demo.html", "credits.html", "comparison/index.html"] } },
  server: {
    port: 5173,
    proxy: {
      "/api": { target, rewrite: (path) => path.replace(/^\/api/, "") },
    },
  },
});
