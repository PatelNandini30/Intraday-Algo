import { defineConfig } from 'vite'
import react from '@vitejs/plugin-react'

export default defineConfig({
  plugins: [react()],
  server: {
    port: 3000,
    host: '0.0.0.0',  // accessible from network
    proxy: {
      '/api/intraday': {
        target: 'http://localhost:8200',
        changeOrigin: true,
      },
      '/api': {
        target: 'http://localhost:8200',
        changeOrigin: true,
      }
    }
  }
})