import { defineConfig, type ProxyOptions } from "vite";

// `npm run dev` proxies the API to a running `alephgrid` server on :7878 (ALEPHGRID_URL picks
// another). The server refuses changes and WebSocket upgrades whose Origin is not its own
// (auth/csrf.rs), and the proxy sends its own Host, so the page's Origin (this dev server) is
// rewritten to the target's.
const target = process.env.ALEPHGRID_URL ?? "http://127.0.0.1:7878";

function toServer(ws = false): ProxyOptions {
  return {
    target: ws ? target.replace(/^http/, "ws") : target,
    ws,
    changeOrigin: true,
    configure: (proxy) => {
      proxy.on("proxyReq", (req) => { if (req.getHeader("origin")) req.setHeader("origin", target); });
      proxy.on("proxyReqWs", (req) => { if (req.getHeader("origin")) req.setHeader("origin", target); });
    },
  };
}

export default defineConfig({
  server: {
    port: 5173,
    proxy: {
      "/api": toServer(),
      "/ws": toServer(true),
      "/mcp": toServer(),
      "/.well-known": toServer(),
      "/log": toServer(),
    },
  },
  // Two pages: the app, and the public receipt page (/verify/r/<hash>), which loads only its
  // own small script.
  build: { outDir: "dist", emptyOutDir: true, chunkSizeWarningLimit: 1000, rollupOptions: { input: { main: "index.html", verify: "verify.html" } } },
});
