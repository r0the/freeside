import { defineConfig } from 'vite'
import vue from '@vitejs/plugin-vue'

export default defineConfig({
  root: 'src',
  cacheDir: '../node_modules/.vite',
  plugins: [vue()],
  server: {
    proxy: {
      '/api': 'http://127.0.0.1:8000',
      '/status': 'http://127.0.0.1:8000',
      '/v1': 'http://127.0.0.1:8000',
    },
  },
  build: {
    // The Rust server already serves this directory. Keep the source entry in
    // src/ and emit the browser assets at the existing web/ paths.
    outDir: '..',
    emptyOutDir: false,
    rollupOptions: {
      output: {
        entryFileNames: 'app.js',
        assetFileNames: (asset) => asset.name === 'styles.css' ? 'styles.css' : 'assets/[name][extname]',
      },
    },
  },
  test: {
    environment: 'jsdom',
    include: ['**/*.test.js'],
  },
})
