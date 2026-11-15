import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";

// In dev, the Rust server owns /api and /auth (`just dev` sets both ports).
const backend = process.env.BACKEND_URL ?? "http://127.0.0.1:8080";
const port = Number(process.env.UI_PORT) || 5180;

export default defineConfig({
  plugins: [react(), tailwindcss()],
  server: {
    host: "127.0.0.1",
    port,
    strictPort: true,
    proxy: { "/api": backend, "/auth": backend, "/healthz": backend },
  },
});
