import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

// Dev server on 4200 (EOD frontend uses 3000). Proxy API calls to the Rust
// server on 8200 so there's no CORS fuss in dev.
const API = "http://localhost:8200";

export default defineConfig({
  plugins: [react()],
  server: {
    port: 4200,
    proxy: {
      "/health": API,
      "/backtest": API,
      "/optimize": API,
      "/jobs": API,
    },
  },
});
