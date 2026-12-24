import { fileURLToPath } from 'node:url';
import { build as viteBuild, defineConfig } from 'vite';

const standaloneConfigPath = fileURLToPath(
  new URL('./vite.standalone.config.ts', import.meta.url)
);

// 開発サーバーでも /timelapse-viewer.iife.js をオンデマンドで最新ビルドして配信する
const standaloneTimelapseDevPlugin = () => ({
  name: 'standalone-timelapse-dev',
  configureServer(server: {
    middlewares: {
      use: (
        path: string,
        fn: (
          req: unknown,
          res: {
            statusCode: number;
            setHeader: (k: string, v: string) => void;
            end: (body: string) => void;
          },
          next: () => void
        ) => void
      ) => void;
    };
  }) {
    server.middlewares.use('/timelapse-viewer.iife.js', async (_req, res, next) => {
      try {
        const result = await viteBuild({
          configFile: standaloneConfigPath,
          logLevel: 'silent',
          build: { write: false },
        });
        const firstOutput = Array.isArray(result) ? result[0] : result;
        const outputItems = 'output' in firstOutput ? firstOutput.output : [];
        const chunk = outputItems.find((item) => item.type === 'chunk');
        if (!chunk || chunk.type !== 'chunk') {
          res.statusCode = 500;
          res.end('standalone viewer chunk not found');
          return;
        }
        res.statusCode = 200;
        res.setHeader('Content-Type', 'application/javascript; charset=utf-8');
        res.setHeader('Cache-Control', 'no-store');
        res.end(chunk.code);
      } catch (err) {
        next();
        console.error('[standalone-timelapse-dev] build error:', err);
      }
    });
  },
});

// COOP/COEP ヘッダを付与し SharedArrayBuffer を有効化
const crossOriginIsolationPlugin = () => {
  const applyHeaders = (
    _req: unknown,
    res: { setHeader: (k: string, v: string) => void },
    next: () => void
  ) => {
    res.setHeader('Cross-Origin-Opener-Policy', 'same-origin');
    // Turnstile 等の外部リソースを許可しつつ SharedArrayBuffer を維持する
    res.setHeader('Cross-Origin-Embedder-Policy', 'credentialless');
    next();
  };
  return {
    name: 'cross-origin-isolation',
    configureServer(server: { middlewares: { use: (fn: typeof applyHeaders) => void } }) {
      server.middlewares.use(applyHeaders);
    },
    configurePreviewServer(server: { middlewares: { use: (fn: typeof applyHeaders) => void } }) {
      server.middlewares.use(applyHeaders);
    },
  };
};

export default defineConfig({
  plugins: [crossOriginIsolationPlugin(), standaloneTimelapseDevPlugin()],
  esbuild: {
    jsx: 'automatic',
    jsxImportSource: 'preact',
  },
  worker: {
    format: 'es',
  },
  server: {
    port: 5173,
    proxy: {
      '/api': {
        target: 'http://127.0.0.1:3000',
      },
      '/ws': {
        target: 'ws://127.0.0.1:3000',
        ws: true,
      },
    },
  },
  build: {
    target: 'es2022',
    outDir: 'dist',
    emptyOutDir: true,
    rollupOptions: {
      output: {
        onlyExplicitManualChunks: true,
        manualChunks(id) {
          // 認証とログ出力の専用処理は初期チャンクに含めない。
          if (/\/shared\/(turnstile|logExport)\.ts$/.test(id)) return;
          if (/\/src\/(shared|renderer)\//.test(id)) return 'game-core';
          // 盤面描画・複数選択のロジックと共通依存をまとめ、操作パネルは遅延読み込みのままにする。
          if (id.includes('/src/ui/multiSelect/') ||
              id.endsWith('/src/ui/overlayRenderer.ts') ||
              id.endsWith('/src/ui/mapEffects.ts') ||
              id.endsWith('/src/ui/drawMapEffects.ts') ||
              id.endsWith('/src/ui/siegeEffects.ts') ||
              id.endsWith('/src/ui/hooks/glContextGuard.ts') ||
              id.endsWith('/src/workers/logicChunkIndex.ts')) return 'game-core';
          // 盤面操作・編集コントローラー層を分離し、初期チャンクの 500 kB 超過を解消する。
          if (id.includes('/src/ui/hooks/canvasInteraction/') ||
              id.endsWith('/src/ui/hooks/useCanvasInteraction.ts') ||
              id.endsWith('/src/ui/hooks/useAutoPaintEditor.ts') ||
              id.endsWith('/src/ui/hooks/autoPaintGeometry.ts') ||
              id.endsWith('/src/ui/hooks/useCessionController.ts') ||
              id.endsWith('/src/ui/hooks/useCessionGeometry.ts') ||
              id.endsWith('/src/ui/hooks/cessionAnalysis.ts') ||
              id.endsWith('/src/ui/hooks/useAbandonController.ts') ||
              id.endsWith('/src/ui/hooks/useBoardNavigation.ts') ||
              id.endsWith('/src/ui/hooks/useBoardViewState.ts') ||
              id.endsWith('/src/ui/hooks/useCeasefireTermsController.ts')) return 'game-interaction';
        },
      },
    },
  },
});
