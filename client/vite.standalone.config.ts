import { defineConfig } from 'vite';

export default defineConfig({
  esbuild: {
    jsx: 'automatic',
    jsxImportSource: 'preact',
    legalComments: 'none',
  },
  build: {
    target: 'es2022',
    outDir: 'dist',
    emptyOutDir: false,
    copyPublicDir: false,
    minify: 'esbuild',
    lib: {
      entry: 'src/timelapse-standalone/main.tsx',
      name: 'SeiryokuzuTimelapseViewer',
      formats: ['iife'],
      fileName: () => 'timelapse-viewer.iife.js',
    },
    rollupOptions: {
      output: {
        inlineDynamicImports: true,
      },
    },
  },
});
