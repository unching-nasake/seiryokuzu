import { developmentSequence, canReadDevelopmentRects } from '../shared/developmentSequence';
import { developmentInvalidated, mapDevelopmentReady, type MapDevelopment } from './mapDevelopment';
import { planUploads, type UploadRect } from '../shared/uploadRects';
import {
  GPU_SEA_FACTION_ID,
  DEFAULT_BOARD_SIZE,
  DEFAULT_MAX_DEVELOPMENT,
  FactionSummary,
  fillGpuTexWithSea,
  isPackedOldCoreCell,
  OverlayMode,
  MAX_FACTION_ID,
  MAX_LAYERS,
  PALETTE_RGBA_U8,
  PALETTE_SIZE,
} from '../shared/protocol';
import { sabLoadSeq, sabReadSeq } from '../shared/sab';
import { FRAGMENT_SHADER_SRC, VERTEX_SHADER_SRC } from './shaders';

const BORDER_PULSE_MASK = 4;

function factionAt(gpu: Uint8Array, offset: number): number {
  return gpu[offset + 2] | (gpu[offset + 3] << 8);
}

/** OS の prefers-reduced-motion 設定を初期反映し、表示中の変更を購読する */
export function subscribeReducedMotion(onChange: (reduced: boolean) => void): () => void {
  if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') {
    return () => {};
  }
  const mql = window.matchMedia('(prefers-reduced-motion: reduce)');
  onChange(mql.matches);
  const handleChange = (ev: MediaQueryListEvent) => {
    onChange(ev.matches);
  };
  if (typeof mql.addEventListener === 'function') {
    mql.addEventListener('change', handleChange);
    return () => {
      mql.removeEventListener('change', handleChange);
    };
  }
  if (typeof mql.addListener === 'function') {
    mql.addListener(handleChange);
    return () => {
      mql.removeListener(handleChange);
    };
  }
  return () => {};
}

export interface CameraState {
  cx: number;
  cy: number;
  zoom: number;
}

/** 現在の表示モードと国境表示設定で、勢力カラー・メタデータの描画が必要か判定する */
export function needsFactionColors(mode: number, showBorders: boolean): boolean {
  if (mode === 0) return false;
  if (mode === 2 || mode === 7) return showBorders;
  return mode >= 1 && mode <= 7;
}

export class BoardGLRenderer {
  private canvas: HTMLCanvasElement;
  private gl: WebGL2RenderingContext;
  private program!: WebGLProgram;
  private vao!: WebGLVertexArrayObject;
  private boardTex!: WebGLTexture;
  private factionTex!: WebGLTexture;
  private paletteTex!: WebGLTexture;
  private devTex!: WebGLTexture;
  private devTexWidth = 1;
  private devTexHeight = 1;
  private devRetryState: 'idle' | 'scheduled' | 'blocked' = 'idle';
  private pendingDevFull = false;
  private pendingDevRects: UploadRect[] = [];
  private lastDevCells: Uint8Array | null = null;
  private lastDevWidth = 0;
  private lastDevHeight = 0;
  private lastDevBufferGen: number | null = null;
  private committedDevBufferGen: number | null = null;
  private committedDevCells: Uint8Array | null = null;
  private devUploadVersion = 0;
  public get hasPendingDevelopmentUpload() {
    return this.pendingDevFull || this.pendingDevRects.length > 0;
  }
  public get developmentRevision() { return this.devUploadVersion; }
  public boardRevision = 0;
  public fullBoardRevision = 0;
  public visibleLayerRevision = 0;
  public visibleDevRevision = 0;
  public get lastQueuedSabSeq() {
    return this.pendingDirtyRects.length ? this.pendingDirtyRects.at(-1)?.writtenSeq : this.lastCommittedSabSeq;
  }
  private plainFactionColors: Map<number, number> | null = null;
  private factionMetaBuf = new Uint8Array(256 * 256 * 4);
  private metadataIds = new Set<number>();
  private forceFullMetadata = true;
  private lastUploadedFactionMeta: Uint8Array | null = null;
  private readonly allianceNamesByFaction = new Map<number, string>();
  private readonly protectorateNamesByFaction = new Map<number, string>();
  private readonly oldCoreCells = new Set<number>();
  /** 再生用の不変フレームなどで事前に旧中核有無が確定している場合のみ保持し、全量転送時の再走査を避ける */
  private knownHasOldCore: boolean | null = null;

  private uResolution!: WebGLUniformLocation;
  private uDrawingBufferSize!: WebGLUniformLocation;
  private uCamOffset!: WebGLUniformLocation;
  private uZoom!: WebGLUniformLocation;
  private uTime!: WebGLUniformLocation;
  private uOverlayMode!: WebGLUniformLocation;
  private uShowCoreMarker!: WebGLUniformLocation;
  private uShowBorders!: WebGLUniformLocation;
  private uExportMap!: WebGLUniformLocation;
  private uShowGrid!: WebGLUniformLocation;
  private uHoverCell!: WebGLUniformLocation;
  private uSelectedCell!: WebGLUniformLocation;
  private uTerritoryWave!: WebGLUniformLocation;
  private waveA = 0;
  private waveB = 0;
  private waveStart = 0;

  /** 停戦した二国間の境界、またはシーズン首位の領土を一度だけ照らす。 */
  public showTerritoryWave(a: number, b: number) {
    this.waveA = a;
    this.waveB = b;
    this.waveStart = performance.now();
    this.requestRender();
  }

  private uHighlightFaction!: WebGLUniformLocation;
  private uHoverAccent!: WebGLUniformLocation;
  private uBoardSize!: WebGLUniformLocation;
  private uMaxLayers!: WebGLUniformLocation;
  private uMaxDevelopment!: WebGLUniformLocation | null;
  private uAssimilationReq!: WebGLUniformLocation;

  public boardWidth = DEFAULT_BOARD_SIZE;
  public boardHeight = DEFAULT_BOARD_SIZE;
  private _maxLayers = MAX_LAYERS;
  private _maxDevelopment = DEFAULT_MAX_DEVELOPMENT;
  private _assimilationRequiredTicks = 10;
  public camera: CameraState = { cx: DEFAULT_BOARD_SIZE / 2, cy: DEFAULT_BOARD_SIZE / 2, zoom: 2.0 };
  /** カメラ操作世代（遅延RAFによる旧HUD補正が最新カメラ移動を上書きするのを防ぐ） */
  public cameraVersion = 0;
  private _overlayMode: OverlayMode = 0;
  private _showCoreMarker = true;
  private _showBorders = true;
  private _showGrid = true;
  private _reducedMotion = false;
  private _hoverX = -1;
  private _hoverY = -1;
  private _selectedX = -1;
  private _selectedY = -1;
  private _highlightFactionId = 0;
  private _hoverAccent: [number, number, number] = [0.98, 0.96, 0.75];
  public onCssResize?: () => void;
  public onAfterRender?: () => void;
  public onContextLost?: () => void;
  public onContextRestored?: () => void;
  /** コンテキスト復元後、最新盤面の全量転送と初回描画が完了したタイミングで呼ばれる */
  public onContextRestoreRendered?: () => void;
  public onContextRestoreFailed?: (err: unknown) => void;
  /** 外部（2D キャンバス等）で継続アニメーションが進行中かを返すコールバック */
  public hasExternalAnimation?: () => boolean;

  private rafId = 0;
  private rafRunning = false;
  private renderingFrame = false;
  private needsRender = true;
  private overlayRequested = false;
  private restorePhase: 'idle' | 'awaiting_upload' | 'awaiting_render' = 'idle';
  private committedGpu?: Uint8Array;
  private committedCtrl?: Int32Array;
  private _lastCommittedSabSeq: number | null = null;
  private hasWarFactions = false;
  private startTime = performance.now();
  private disposed = false;
  private contextLost = false;
  private maxTextureSize = 2048;
  private cachedCssWidth = 1;
  private cachedCssHeight = 1;
  private lastDpr = 0;
  private dprMediaQuery: MediaQueryList | null = null;
  private resizeObserver?: ResizeObserver;
  private needsInitialFit = false;
  private observedBar: Element | null = null;
  private timelapseFitVersion: number | null = null;
  private pendingUpload: {
    gpuTex: Uint8Array;
    boardWidth: number;
    boardHeight: number;
    ctrl?: Int32Array;
  } | null = null;
  private nextCompaction = 2048;
  private pendingDirtyRects: Array<{
    gpuTex: Uint8Array;
    minX: number;
    minY: number;
    maxX: number;
    maxY: number;
    ctrl?: Int32Array;
    writtenSeq?: number;
  }> = [];
  private boardRenderedWaiters: Array<() => void> = [];
  /** SeqLock 検証中に共有メモリから安全にスナップショットを退避するための非共有ステージングバッファ */
  private stagingBuf = new Uint8Array(0);

  public get maxLayers(): number {
    return this._maxLayers;
  }
  public set maxLayers(v: number) {
    if (this._maxLayers !== v) {
      this._maxLayers = v;
      this.requestRender();
    }
  }

  public get maxDevelopment(): number {
    return this._maxDevelopment;
  }
  public set maxDevelopment(v: number) {
    const next = Math.max(1, Math.min(255, Math.trunc(v || DEFAULT_MAX_DEVELOPMENT)));
    if (this._maxDevelopment !== next) {
      this._maxDevelopment = next;
      this.requestRender();
    }
  }

  public get assimilationRequiredTicks(): number {
    return this._assimilationRequiredTicks;
  }
  public set assimilationRequiredTicks(v: number) {
    if (this._assimilationRequiredTicks !== v) {
      this._assimilationRequiredTicks = v;
      this.requestRender();
    }
  }

  public get overlayMode(): OverlayMode {
    return this._overlayMode;
  }
  public set overlayMode(v: OverlayMode) {
    if (this._overlayMode !== v) {
      this._overlayMode = v;
      this.devRetryState = 'idle';
      this.requestRender();
    }
  }

  private relationViewerId = 0;
  public get relationViewerFactionId(): number { return this.relationViewerId; }

  /** 外交モードと同じ判定を勢力名にも使う。メタデータ更新時にラベルも再描画される。 */
  public readonly getFactionRelation = (id: number): number => this.factionMetaBuf[id * 4] ?? 0;

  public get activeAllianceLabels(): ReadonlyMap<number, string> | undefined {
    if (this.overlayMode === 4) return this.allianceNamesByFaction;
    if (this.overlayMode === 6) return this.protectorateNamesByFaction;
    return undefined;
  }

  public get showCoreMarker(): boolean {
    return this._showCoreMarker;
  }
  public set showCoreMarker(v: boolean) {
    if (this._showCoreMarker !== v) {
      this._showCoreMarker = v;
      this.requestRender();
    }
  }

  public get showBorders(): boolean {
    return this._showBorders;
  }
  public set showBorders(v: boolean) {
    if (this._showBorders !== v) {
      this._showBorders = v;
      this.requestRender();
    }
  }

  public get lastCommittedSabSeq(): number | null {
    return this._lastCommittedSabSeq;
  }

  public get hasPendingBoardUpload(): boolean {
    return this.pendingUpload !== null || this.pendingDirtyRects.length > 0;
  }

  public get showGrid(): boolean {
    return this._showGrid;
  }
  public set showGrid(v: boolean) {
    if (this._showGrid !== v) {
      this._showGrid = v;
      this.requestRender();
    }
  }

  public get reducedMotion(): boolean {
    return this._reducedMotion;
  }
  public set reducedMotion(v: boolean) {
    if (this._reducedMotion !== v) {
      this._reducedMotion = v;
      this.requestRender();
    }
  }

  public get hoverX(): number {
    return this._hoverX;
  }
  public set hoverX(v: number) {
    if (this._hoverX !== v) {
      this._hoverX = v;
      this.requestRender();
    }
  }

  public get hoverY(): number {
    return this._hoverY;
  }
  public set hoverY(v: number) {
    if (this._hoverY !== v) {
      this._hoverY = v;
      this.requestRender();
    }
  }

  public get selectedX(): number {
    return this._selectedX;
  }
  public set selectedX(v: number) {
    if (this._selectedX !== v) {
      this._selectedX = v;
      this.requestRender();
    }
  }

  public get selectedY(): number {
    return this._selectedY;
  }
  public set selectedY(v: number) {
    if (this._selectedY !== v) {
      this._selectedY = v;
      this.requestRender();
    }
  }

  public get highlightFactionId(): number {
    return this._highlightFactionId;
  }
  public set highlightFactionId(v: number) {
    if (this._highlightFactionId !== v) {
      this._highlightFactionId = v;
      this.requestRender();
    }
  }

  public get hoverAccent(): [number, number, number] {
    return this._hoverAccent;
  }
  public set hoverAccent(v: [number, number, number]) {
    if (
      this._hoverAccent[0] !== v[0] ||
      this._hoverAccent[1] !== v[1] ||
      this._hoverAccent[2] !== v[2]
    ) {
      this._hoverAccent = v;
      this.requestRender();
    }
  }

  /** キャッシュ済みの CSS ピクセルサイズを返す（Forced Reflow 回避用） */
  public getCssSize(): { width: number; height: number } {
    return { width: this.cachedCssWidth, height: this.cachedCssHeight };
  }

  private recoveryPending = false;
  private recoveryTimer?: ReturnType<typeof setTimeout>;

  private watchRecovery(pending: boolean): void {
    clearTimeout(this.recoveryTimer);
    this.recoveryPending = pending;
    if (!pending || document.hidden) return;
    // 復元通知が遅れて届いた場合はそのまま復旧できるよう、案内だけを切り替える。
    this.recoveryTimer = setTimeout(() => {
      if (document.hidden) return;
      this.recoveryPending = false;
      const phase = this.contextLost ? 'webglcontextrestored' : this.restorePhase;
      const error = new Error('マップ描画の復旧待ちが15秒を超えました: ' + phase);
      console.warn('[BoardGLRenderer]', error);
      this.onContextRestoreFailed?.(error);
    }, 15000);
  }

  private handleVisibilityChange = (): void => {
    if (this.recoveryPending) this.watchRecovery(true);
    if (!document.hidden && !this.disposed && !this.contextLost) {
      this.requestRender();
    }
  };

  /** ウィンドウが別 DPR のモニターへ移動した際などに静止中でも解像度を即時追従させる */
  private handleDprChange = (): void => {
    if (this.disposed) return;
    this.watchDevicePixelRatio();
    this.resize();
  };

  private unwatchDevicePixelRatio(): void {
    const mq = this.dprMediaQuery;
    if (!mq) return;
    this.dprMediaQuery = null;
    if (typeof mq.removeEventListener === 'function') {
      mq.removeEventListener('change', this.handleDprChange);
    } else if (typeof mq.removeListener === 'function') {
      mq.removeListener(this.handleDprChange);
    }
  }

  private watchDevicePixelRatio(): void {
    this.unwatchDevicePixelRatio();
    if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') return;
    const dpr = window.devicePixelRatio || 1;
    const mq = window.matchMedia(`(resolution: ${dpr}dppx)`);
    if (typeof mq.addEventListener === 'function') {
      mq.addEventListener('change', this.handleDprChange);
    } else if (typeof mq.addListener === 'function') {
      mq.addListener(this.handleDprChange);
    }
    this.dprMediaQuery = mq;
  }

  private handleContextLost = (e: Event): void => {
    e.preventDefault();
    if (this.disposed) return;
    this.contextLost = true;
    this.restorePhase = 'idle';
    this.watchRecovery(true);
    console.warn('[BoardGLRenderer] WebGL コンテキスト喪失', {
      width: this.canvas.width, height: this.canvas.height,
      boardWidth: this.boardWidth, boardHeight: this.boardHeight,
      mode: this.overlayMode, hidden: document.hidden,
    });
    // コンテキストロスト中は保留中のテクスチャアップロードを破棄する
    this.pendingUpload = null;
    this.pendingDirtyRects = [];
    this._lastCommittedSabSeq = null;
    this.boardRenderedWaiters = [];
    try {
      this.onContextLost?.();
    } catch (err) {
      console.error('[BoardGLRenderer] コンテキスト喪失コールバックでエラーが発生しました:', err);
    }
  };

  private handleContextRestored = (): void => {
    if (this.disposed) return;
    try {
      // リソース再構築が完全に成功した場合のみコンテキストロスト状態を解除する
      this.initGLResources();
      this.contextLost = false;
      this.restorePhase = 'awaiting_upload';
      if (this.lastDevCells && this.lastDevWidth > 0 && this.lastDevHeight > 0) {
        const devOk = this.uploadDevFull(
          this.lastDevCells,
          this.lastDevWidth,
          this.lastDevHeight,
          this.lastDevBufferGen ?? undefined
        );
        if (!devOk) {
          return;
        }
      }
      this.resize();
    } catch (err) {
      this.failContextRecovery('[BoardGLRenderer] WebGL コンテキスト復元に失敗しました:', err);
      return;
    }
    // 外部コールバックで最新盤面・メタデータを再転送してから描画を予約する
    try {
      this.onContextRestored?.();
    } catch (err) {
      this.failContextRecovery('[BoardGLRenderer] コンテキスト復元コールバックでエラーが発生しました:', err);
    }
    if (!this.contextLost && !this.disposed) {
      this.requestRender();
    }
  };

  constructor(
    canvas: HTMLCanvasElement,
    initialBoardWidth = DEFAULT_BOARD_SIZE,
    initialBoardHeight = initialBoardWidth
  ) {
    this.canvas = canvas;

    const gl = canvas.getContext('webgl2', {
      antialias: false,
      alpha: false,
      depth: false,
      stencil: false,
      powerPreference: 'high-performance',
    });
    if (!gl) {
      throw new Error('お使いのブラウザは WebGL2 に対応していません');
    }
    this.gl = gl;

    const maxTex = Number(gl.getParameter(gl.MAX_TEXTURE_SIZE));
    this.maxTextureSize = Number.isInteger(maxTex) && maxTex > 0 ? maxTex : 2048;
    if (!this.isValidBoardSize(initialBoardWidth) || !this.isValidBoardSize(initialBoardHeight)) {
      throw new RangeError(
        `不正な盤面サイズです: ${initialBoardWidth}×${initialBoardHeight}（1〜${this.maxTextureSize} の整数である必要があります）`
      );
    }
    this.boardWidth = initialBoardWidth;
    this.boardHeight = initialBoardHeight;

    this.canvas.addEventListener('webglcontextlost', this.handleContextLost);
    this.canvas.addEventListener('webglcontextrestored', this.handleContextRestored);
    document.addEventListener('visibilitychange', this.handleVisibilityChange);

    try {
      this.initGLResources();
    } catch (err) {
      this.canvas.removeEventListener('webglcontextlost', this.handleContextLost);
      this.canvas.removeEventListener('webglcontextrestored', this.handleContextRestored);
      document.removeEventListener('visibilitychange', this.handleVisibilityChange);
      throw err;
    }

    this.watchDevicePixelRatio();

    if (typeof ResizeObserver !== 'undefined') {
      this.resizeObserver = new ResizeObserver(() => {
        if (!this.disposed) {
          const keepFit = this.timelapseFitVersion === this.cameraVersion;
          this.resize();
          // 再生バーの開閉・回転時も、手動で視点を変えるまでは全体表示を維持する。
          if (keepFit) this.fitBoard();
          // 初回マウント時に 0 サイズだった場合は有効サイズになった瞬間に 1 回だけフィットさせる
          if (this.needsInitialFit && this.cachedCssWidth > 1 && this.cachedCssHeight > 1) {
            this.fitBoard();
            this.needsInitialFit = false;
          }
        }
      });
      this.resizeObserver.observe(this.canvas);
    }

    const initialRect = this.canvas.getBoundingClientRect();
    if (initialRect.width <= 0 || initialRect.height <= 0) {
      this.needsInitialFit = true;
    }

    this.resize();
    this.fitBoard();
    this.requestRender();
  }

  /** シェーダー・VAO・テクスチャ・Uniform ロケーションを初期化（コンテキスト復元時にも再利用） */
  private initGLResources(): void {
    const gl = this.gl;
    const maxTex = Number(gl.getParameter(gl.MAX_TEXTURE_SIZE));
    if (Number.isInteger(maxTex) && maxTex > 0) {
      this.maxTextureSize = maxTex;
    }
    let program: WebGLProgram | null = null;
    let vao: WebGLVertexArrayObject | null = null;
    let boardTex: WebGLTexture | null = null;
    let factionTex: WebGLTexture | null = null;
    let paletteTex: WebGLTexture | null = null;

    try {
      program = this.createProgram(VERTEX_SHADER_SRC, FRAGMENT_SHADER_SRC);
      gl.useProgram(program);

      vao = gl.createVertexArray();
      if (!vao) throw new Error('VAO の作成に失敗しました');
      gl.bindVertexArray(vao);

      // 盤面テクスチャ (boardWidth × boardHeight RGBA8UI)
      boardTex = gl.createTexture();
      if (!boardTex) throw new Error('盤面テクスチャの作成に失敗しました');
      this.allocateBoardTexture(this.boardWidth, this.boardHeight, boardTex);

      // 勢力メタデータテクスチャ (256×256 RGBA8UI)
      factionTex = gl.createTexture();
      if (!factionTex) throw new Error('勢力テクスチャの作成に失敗しました');
      gl.activeTexture(gl.TEXTURE1);
      gl.bindTexture(gl.TEXTURE_2D, factionTex);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.NEAREST);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.NEAREST);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
      this.drainGlErrors();
      gl.texImage2D(
        gl.TEXTURE_2D,
        0,
        gl.RGBA8UI,
        256,
        256,
        0,
        gl.RGBA_INTEGER,
        gl.UNSIGNED_BYTE,
        this.factionMetaBuf
      );
      this.assertNoGlError('勢力テクスチャの領域確保に失敗しました');

      // パレットテクスチャ (PALETTE_SIZE×1 RGBA8)
      paletteTex = gl.createTexture();
      if (!paletteTex) throw new Error('パレットテクスチャの作成に失敗しました');
      gl.activeTexture(gl.TEXTURE2);
      gl.bindTexture(gl.TEXTURE_2D, paletteTex);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.NEAREST);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.NEAREST);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
      gl.pixelStorei(gl.UNPACK_ALIGNMENT, 1);
      this.drainGlErrors();
      gl.texImage2D(
        gl.TEXTURE_2D,
        0,
        gl.RGBA8,
        PALETTE_SIZE,
        1,
        0,
        gl.RGBA,
        gl.UNSIGNED_BYTE,
        PALETTE_RGBA_U8
      );
      this.assertNoGlError('パレットテクスチャの領域確保に失敗しました');

      gl.uniform1i(gl.getUniformLocation(program, 'u_boardTex'), 0);
      gl.uniform1i(gl.getUniformLocation(program, 'u_factionTex'), 1);
      gl.uniform1i(gl.getUniformLocation(program, 'u_paletteTex'), 2);
      const uDevTexLoc = gl.getUniformLocation(program, 'u_devTex');
      if (uDevTexLoc) {
        gl.uniform1i(uDevTexLoc, 3);
      }

      // 開発度テクスチャ (R8UI)。タイムラプス単体版など未供給環境では 1x1 ダミー [0] を維持する
      const devTex = gl.createTexture();
      if (!devTex) throw new Error('開発度テクスチャの作成に失敗しました');
      gl.activeTexture(gl.TEXTURE0 + 3);
      gl.bindTexture(gl.TEXTURE_2D, devTex);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.NEAREST);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.NEAREST);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
      gl.pixelStorei(gl.UNPACK_ALIGNMENT, 1);
      gl.texImage2D(
        gl.TEXTURE_2D,
        0,
        gl.R8UI,
        1,
        1,
        0,
        gl.RED_INTEGER,
        gl.UNSIGNED_BYTE,
        new Uint8Array(1)
      );
      this.devTex = devTex;
      this.devTexWidth = 1;
      this.devTexHeight = 1;

      this.uResolution = gl.getUniformLocation(program, 'u_resolution')!;
      this.uDrawingBufferSize = gl.getUniformLocation(program, 'u_drawingBufferSize')!;
      this.uCamOffset = gl.getUniformLocation(program, 'u_camOffset')!;
      this.uZoom = gl.getUniformLocation(program, 'u_zoom')!;
      this.uTime = gl.getUniformLocation(program, 'u_time')!;
      this.uOverlayMode = gl.getUniformLocation(program, 'u_overlayMode')!;
      this.uShowCoreMarker = gl.getUniformLocation(program, 'u_showCoreMarker')!;
      this.uShowBorders = gl.getUniformLocation(program, 'u_showBorders')!;
      this.uExportMap = gl.getUniformLocation(program, 'u_exportMap')!;
      this.uShowGrid = gl.getUniformLocation(program, 'u_showGrid')!;
      this.uHoverCell = gl.getUniformLocation(program, 'u_hoverCell')!;
      this.uSelectedCell = gl.getUniformLocation(program, 'u_selectedCell')!;
      this.uTerritoryWave = gl.getUniformLocation(program, 'u_territoryWave')!;
      this.uHighlightFaction = gl.getUniformLocation(program, 'u_highlightFaction')!;
      this.uHoverAccent = gl.getUniformLocation(program, 'u_hoverAccent')!;
      this.uBoardSize = gl.getUniformLocation(program, 'u_boardSize')!;
      this.uMaxLayers = gl.getUniformLocation(program, 'u_maxLayers')!;
      this.uMaxDevelopment = gl.getUniformLocation(program, 'u_maxDevelopment');
      this.uAssimilationReq = gl.getUniformLocation(program, 'u_assimilationReq')!;

      // すべてのリソースと Uniform 取得が成功した後にのみインスタンスへ反映する
      this.program = program;
      this.vao = vao;
      this.boardTex = boardTex;
      this.factionTex = factionTex;
      this.lastUploadedFactionMeta = new Uint8Array(this.factionMetaBuf);
      this.paletteTex = paletteTex;
    } catch (err) {
      if (paletteTex) gl.deleteTexture(paletteTex);
      if (factionTex) gl.deleteTexture(factionTex);
      if (boardTex) gl.deleteTexture(boardTex);
      if (vao) gl.deleteVertexArray(vao);
      if (program) gl.deleteProgram(program);
      throw err;
    }
  }

  private isValidBoardSize(size: number): boolean {
    return Number.isInteger(size) && size > 0 && size <= this.maxTextureSize;
  }

  private resetInteractionAndPendingUpload(): void {
    this.pendingUpload = null;
    this.pendingDirtyRects = [];
    this._hoverX = -1;
    this._hoverY = -1;
    this._selectedX = -1;
    this._selectedY = -1;
    this._highlightFactionId = 0;
  }

  /** 確保境界の前に残留 GL エラーを掃き出す（通常フレーム描画では呼ばない） */
  private drainGlErrors(): void {
    const gl = this.gl;
    if (typeof gl.getError !== 'function') return;
    const noError = gl.NO_ERROR ?? 0;
    for (let i = 0; i < 8; i++) {
      if (gl.getError() === noError) break;
    }
  }

  /** 例外を投げない GL 確保エラーおよびコンテキスト喪失を検出して送出する */
  private assertNoGlError(context: string): void {
    const gl = this.gl;
    if (typeof gl.isContextLost === 'function' && gl.isContextLost()) {
      throw new Error(`${context}: WebGL コンテキストが喪失しています`);
    }
    if (typeof gl.getError !== 'function') return;
    const noError = gl.NO_ERROR ?? 0;
    const err = gl.getError();
    if (err !== noError) {
      throw new Error(`${context}: WebGL エラー (0x${err.toString(16)})`);
    }
  }

  private allocateBoardTexture(
    width: number,
    height: number,
    targetTex: WebGLTexture = this.boardTex,
    initialData?: Uint8Array
  ): void {
    if (this.disposed) return;
    if (!this.isValidBoardSize(width) || !this.isValidBoardSize(height)) {
      throw new Error(`盤面サイズが WebGL テクスチャ上限を超えています: ${width}×${height}`);
    }
    const gl = this.gl;
    gl.activeTexture(gl.TEXTURE0);
    gl.bindTexture(gl.TEXTURE_2D, targetTex);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.NEAREST);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.NEAREST);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
    gl.pixelStorei(gl.UNPACK_ALIGNMENT, 1);
    const pixels = initialData ?? this.ensureStagingCapacity(width * height * 4);
    if (!initialData) fillGpuTexWithSea(pixels);
    this.drainGlErrors();
    gl.texImage2D(
      gl.TEXTURE_2D,
      0,
      gl.RGBA8UI,
      width,
      height,
      0,
      gl.RGBA_INTEGER,
      gl.UNSIGNED_BYTE,
      pixels
    );
    this.assertNoGlError('盤面テクスチャの領域確保に失敗しました');
  }

  /** 開発度テクスチャの保持バッファと確定世代を無効化する（盤面再確保・世代切替時） */
  public invalidateDevTexture(): void {
    this.pendingDevFull = false;
    this.pendingDevRects = [];
    this.lastDevCells = null;
    this.lastDevWidth = 0;
    this.lastDevHeight = 0;
    this.devTexWidth = 0;
    this.devTexHeight = 0;
    this.lastDevBufferGen = null;
    this.committedDevBufferGen = null;
    this.committedDevCells = null;
  }

  /** GPU へ転送確定済みの開発度バッファ写し（色と数字の一致描画用） */
  public getCommittedDevCells(): Uint8Array | null {
    return this.committedDevCells;
  }

  /** GPU へ転送確定済みの開発度バッファ世代（未転送時は null） */
  public getDevCommittedBufferGen(): number | null {
    return this.committedDevBufferGen;
  }

  /** 開発度テクスチャが有効寸法で転送確定済みか */
  public isDevTextureReady(width: number, height: number): boolean {
    return !developmentInvalidated(this.lastDevCells) && !this.pendingDevFull && this.devTexWidth === width && this.devTexHeight === height && width > 0 && height > 0;
  }

  /** 盤面再確保・表示対象切替時に、旧対象の保留全量転送・差分と直前の復旧転送完了を破棄する */
  public invalidateRestoreUpload(): void {
    this.forceFullMetadata = true;
    this.plainFactionColors = null;
    this.pendingUpload = null;
    this.pendingDirtyRects = [];
    this.invalidateDevTexture();
    if (this.restorePhase === 'awaiting_render') {
      this.restorePhase = 'awaiting_upload';
    }
  }

  /** 盤面サイズ変更時（または強制再確保時）に VRAM テクスチャを再確保しカメラをフィットさせる */
  public resizeBoard(
    newWidth: number,
    newHeightOrForce: number | boolean = newWidth,
    force = false
  ): void {
    const newHeight = typeof newHeightOrForce === 'boolean' ? newWidth : newHeightOrForce;
    const shouldForce = typeof newHeightOrForce === 'boolean' ? newHeightOrForce : force;
    if (this.disposed || !this.isValidBoardSize(newWidth) || !this.isValidBoardSize(newHeight)) {
      return;
    }
    if (this.boardWidth === newWidth && this.boardHeight === newHeight && !shouldForce) {
      // 同サイズ再確保時でも旧バッファ向けの保留アップロードと選択状態を破棄する
      this.resetInteractionAndPendingUpload();
      this.invalidateRestoreUpload();
      this.requestRender();
      return;
    }
    this.replaceBoardTexture(newWidth, newHeight);
  }

  private failContextRecovery(logPrefix: string, err: unknown): void {
    this.watchRecovery(false);
    this.contextLost = true;
    this.restorePhase = 'idle';
    this.pendingUpload = null;
    this.pendingDirtyRects = [];
    this.rafRunning = false;
    cancelAnimationFrame(this.rafId);
    console.error(logPrefix, err);
    try {
      this.onContextRestoreFailed?.(err);
    } catch (cbErr) {
      console.error(
        '[BoardGLRenderer] コンテキスト復元失敗コールバックでエラーが発生しました:',
        cbErr
      );
    }
  }

  private replaceBoardTexture(
    newWidth: number,
    newHeight: number,
    pixels?: Uint8Array,
    scheduleRender = true,
    knownHasOldCore?: boolean
  ): boolean {
    this.resetInteractionAndPendingUpload();
    this._lastCommittedSabSeq = null;
    if (!pixels) {
      // 空盤面（海センチネル）への再確保は復旧用の有効盤面転送ではないため、直前の転送完了を無効化する
      this.invalidateRestoreUpload();
    }
    if (!this.contextLost) {
      try {
        this.allocateBoardTexture(newWidth, newHeight, this.boardTex, pixels);
      } catch (err) {
        this.failContextRecovery('[BoardGLRenderer] 盤面テクスチャの再確保に失敗しました:', err);
        return false;
      }
    }
    if (newWidth * newHeight < this.boardWidth * this.boardHeight) {
      this.stagingBuf = new Uint8Array(0);
    }
    this.boardWidth = newWidth;
    this.boardHeight = newHeight;
    if (pixels) {
      this.boardRevision++;
      this.fullBoardRevision++;
      this.applyOldCoreState(pixels, knownHasOldCore);
    } else {
      this.knownHasOldCore = null;
      this.oldCoreCells.clear();
    }
    this.fitBoard();
    if (!scheduleRender) {
      this.needsRender = false;
    }
    return true;
  }

  private createProgram(vsSrc: string, fsSrc: string): WebGLProgram {
    const gl = this.gl;
    const vs = this.compileShader(gl.VERTEX_SHADER, vsSrc);
    let fs: WebGLShader;
    try {
      fs = this.compileShader(gl.FRAGMENT_SHADER, fsSrc);
    } catch (err) {
      gl.deleteShader(vs);
      throw err;
    }

    const prog = gl.createProgram();
    if (!prog) {
      gl.deleteShader(vs);
      gl.deleteShader(fs);
      throw new Error('シェーダープログラムの作成に失敗しました');
    }

    gl.attachShader(prog, vs);
    gl.attachShader(prog, fs);
    gl.linkProgram(prog);
    if (!gl.getProgramParameter(prog, gl.LINK_STATUS)) {
      const log = gl.getProgramInfoLog(prog);
      gl.deleteProgram(prog);
      gl.deleteShader(vs);
      gl.deleteShader(fs);
      throw new Error(`シェーダーリンク失敗: ${log}`);
    }
    gl.deleteShader(vs);
    gl.deleteShader(fs);
    return prog;
  }

  private compileShader(type: number, src: string): WebGLShader {
    const gl = this.gl;
    const shader = gl.createShader(type);
    if (!shader) {
      throw new Error('シェーダーオブジェクトの作成に失敗しました');
    }
    gl.shaderSource(shader, src);
    gl.compileShader(shader);
    if (!gl.getShaderParameter(shader, gl.COMPILE_STATUS)) {
      const log = gl.getShaderInfoLog(shader);
      gl.deleteShader(shader);
      throw new Error(`シェーダーコンパイル失敗: ${log}`);
    }
    return shader;
  }

  public resize(): void {
    if (this.disposed) return;
    const rect = this.canvas.getBoundingClientRect();
    const cssChanged = this.cachedCssWidth !== Math.max(1, rect.width) ||
      this.cachedCssHeight !== Math.max(1, rect.height);
    if (cssChanged) this.cameraVersion++;
    this.cachedCssWidth = Math.max(1, rect.width);
    this.cachedCssHeight = Math.max(1, rect.height);
    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    this.lastDpr = dpr;
    const w = Math.max(1, Math.floor(this.cachedCssWidth * dpr));
    const h = Math.max(1, Math.floor(this.cachedCssHeight * dpr));
    if (this.canvas.width !== w || this.canvas.height !== h) {
      this.canvas.width = w;
      this.canvas.height = h;
    }
    if (!this.contextLost) {
      // ドライバによりバックバッファが縮小クランプされた場合でも実寸に合わせる
      const dbW = Math.max(1, this.gl.drawingBufferWidth);
      const dbH = Math.max(1, this.gl.drawingBufferHeight);
      this.gl.viewport(0, 0, dbW, dbH);
      if (cssChanged) this.onCssResize?.();
      this.requestRender();
    }
  }

  private fittedZoom = 0.4;

  private getMinZoom(): number {
    const effW = Math.max(200, this.cachedCssWidth);
    const effH = Math.max(200, this.cachedCssHeight);
    return Math.min(
      this.fittedZoom,
      (effW * 0.85) / Math.max(1, this.boardWidth),
      (effH * 0.85) / Math.max(1, this.boardHeight)
    );
  }

  /** 盤面全体が収まる初期ズームへ調整 */
  public fitBoard(): void {
    const effW = Math.max(200, this.cachedCssWidth);
    const effH = Math.max(200, this.cachedCssHeight);
    this.camera.cx = this.boardWidth / 2;
    this.camera.cy = this.boardHeight / 2;
    // 全体表示の時だけ固定パネルの占有域を測る。小さな隅のパネルは地図と交差する時だけ考慮。
    const host = this.canvas.closest?.('.viewport');
    const header = host?.querySelector('.top-bar')?.getBoundingClientRect();
    const tools = host?.querySelector('.tool-panel')?.getBoundingClientRect();
    const top = Math.min(effH * 0.35, header?.height ? header.bottom + 8 : 0);
    const width = Math.min(effW * 0.96, (effH - top) * this.boardWidth / this.boardHeight);
    // 本体では再生開始後にバーがマウントされるため、全体表示時に監視対象を更新する。
    const element = host?.querySelector('.timelapse-bar') ?? null;
    if (element !== this.observedBar) {
      if (this.observedBar) this.resizeObserver?.unobserve?.(this.observedBar);
      this.observedBar = element;
      if (element) this.resizeObserver?.observe(element);
    }
    const bar = element?.getBoundingClientRect();
    const bottom = bar?.height
      ? Math.max(0, Math.min(effH - top - 1, effH - bar.top + 8))
      : tools?.height && tools.left < (effW + width) / 2
      ? Math.min(effH * 0.35, effH - tools.top + 8) : 0;
    const fitZoomX = (effW * (host ? 0.96 : 0.9)) / Math.max(1, this.boardWidth);
    const fitZoomY = ((effH - top - bottom) * (host ? 0.97 : 0.9)) / Math.max(1, this.boardHeight);
    this.fittedZoom = Math.min(0.4, fitZoomX, fitZoomY);
    this.camera.zoom = Math.min(
      48,
      Math.max(this.getMinZoom(), Math.min(fitZoomX, fitZoomY))
    );
    this.cameraVersion++;
    this.timelapseFitVersion = bar ? this.cameraVersion : null;
    this.camera.cy -= (top - bottom) / (2 * this.camera.zoom);
    this.requestRender();
  }

  /** 必要バイト長以上の再利用可能な非共有ステージングビューを返す */
  private ensureStagingCapacity(requiredBytes: number): Uint8Array {
    if (this.stagingBuf.byteLength < requiredBytes) {
      this.stagingBuf = new Uint8Array(requiredBytes);
    }
    return this.stagingBuf.subarray(0, requiredBytes);
  }

  /** SAB SeqLock の偶数・前後一致を確認しつつ非共有ステージングへ CPU コピーを実行し確定世代を返す */
  private copyWithSeqLock(ctrl: Int32Array, copyFn: () => void): number | null {
    for (let attempt = 0; attempt < 8; attempt++) {
      let seq1 = sabLoadSeq(ctrl);
      // 書き込み中（奇数）であれば短スピンして完了を待つ
      for (let spin = 0; spin < 256 && (seq1 & 1) !== 0; spin++) {
        seq1 = sabLoadSeq(ctrl);
      }
      // スピン上限後も書き込み中なら不整合データをコピーせず再試行する
      if ((seq1 & 1) !== 0) {
        continue;
      }
      copyFn();
      const seq2 = sabReadSeq(ctrl);
      if (seq1 === seq2) {
        return seq1;
      }
    }
    return null;
  }

  /** 盤面全体の RGBA8UI テクスチャを VRAM へ転送 */
  public uploadFullBoard(
    gpuTex: Uint8Array,
    boardWidth: number,
    ctrl?: Int32Array,
    boardHeight = boardWidth,
    knownHasOldCore?: boolean
  ): void {
    this.uploadFullBoardInternal(gpuTex, boardWidth, ctrl, boardHeight, true, knownHasOldCore);
  }

  private uploadFullBoardInternal(
    gpuTex: Uint8Array,
    boardWidth: number,
    ctrl: Int32Array | undefined,
    boardHeight: number,
    scheduleRenderOnSuccess: boolean,
    knownHasOldCore?: boolean
  ): boolean {
    if (this.contextLost || this.disposed) return false;
    if (!this.isValidBoardSize(boardWidth) || !this.isValidBoardSize(boardHeight)) return false;
    if (gpuTex.byteLength !== boardWidth * boardHeight * 4) return false;

    let uploadData: Uint8Array;
    let committedSeq: number | null = null;
    if (ctrl) {
      const staging = this.ensureStagingCapacity(gpuTex.byteLength);
      const seq = this.copyWithSeqLock(ctrl, () => {
        staging.set(gpuTex);
      });
      if (seq === null) {
        // 競合時は VRAM へ書き込まず次フレーム先頭で再試行する
        this.pendingUpload = {
          gpuTex,
          boardWidth,
          boardHeight,
          ctrl,
        };
        this.requestRender();
        return false;
      }
      committedSeq = seq;
      uploadData = staging;
    } else {
      uploadData = gpuTex;
    }
    if (boardWidth !== this.boardWidth || boardHeight !== this.boardHeight) {
      const replaced = this.replaceBoardTexture(
        boardWidth,
        boardHeight,
        uploadData,
        scheduleRenderOnSuccess,
        knownHasOldCore
      );
      if (replaced) {
        this.committedGpu = gpuTex;
        this.committedCtrl = ctrl;
        this._lastCommittedSabSeq = committedSeq;
        if (this.restorePhase === 'awaiting_upload') {
          this.restorePhase = 'awaiting_render';
        }
      }
      return replaced;
    }

    const gl = this.gl;
    const checkRestoreUpload = this.restorePhase !== 'idle';
    gl.activeTexture(gl.TEXTURE0);
    gl.bindTexture(gl.TEXTURE_2D, this.boardTex);
    gl.pixelStorei(gl.UNPACK_ALIGNMENT, 1);
    gl.pixelStorei(gl.UNPACK_ROW_LENGTH, 0);
    gl.pixelStorei(gl.UNPACK_SKIP_PIXELS, 0);
    gl.pixelStorei(gl.UNPACK_SKIP_ROWS, 0);
    if (checkRestoreUpload) {
      this.drainGlErrors();
    }
    gl.texSubImage2D(
      gl.TEXTURE_2D,
      0,
      0,
      0,
      this.boardWidth,
      this.boardHeight,
      gl.RGBA_INTEGER,
      gl.UNSIGNED_BYTE,
      uploadData
    );
    if (checkRestoreUpload) {
      try {
        this.assertNoGlError('盤面テクスチャの復旧転送に失敗しました');
      } catch (err) {
        this.failContextRecovery('[BoardGLRenderer] 盤面テクスチャの復旧転送に失敗しました:', err);
        return false;
      }
    }
    this.committedGpu = gpuTex;
    this.committedCtrl = ctrl;
    this._lastCommittedSabSeq = committedSeq;
    this.boardRevision++;
    this.fullBoardRevision++;
    this.applyOldCoreState(uploadData, knownHasOldCore);
    this.pendingUpload = null;
    this.pendingDirtyRects = [];
    if (this.restorePhase === 'awaiting_upload') {
      this.restorePhase = 'awaiting_render';
    }
    if (scheduleRenderOnSuccess) {
      this.requestRender();
    }
    return true;
  }

  /** 変更があった最小包含矩形を予約し、次フレーム先頭で 1 回にマージして VRAM へ部分更新 */
  public coversSabUpdate(gpu: Uint8Array, ctrl?: Int32Array, seq?: number): boolean {
    if (!ctrl || gpu !== this.committedGpu || ctrl !== this.committedCtrl ||
        this._lastCommittedSabSeq === null || seq === undefined || (seq & 1)) return false;
    const delta = (seq - this._lastCommittedSabSeq) | 0;
    return delta <= 0 && delta !== -2147483648;
  }

  /** 空の表示差分でも連続版を記録する。欠落時は未反映の矩形を推測しない。 */
  public acceptGpuBatch(gpuTex: Uint8Array, ctrl: Int32Array | undefined, seq: number | undefined, empty: boolean): boolean {
    if (!ctrl) return !empty;
    if (this.disposed || this.contextLost || this.pendingUpload) return false;
    const last = this.pendingDirtyRects.at(-1);
    const previous = last ? last.writtenSeq : this._lastCommittedSabSeq;
    const sameSource = gpuTex === this.committedGpu && ctrl === this.committedCtrl;
    // 同じ確定盤面に追いつくまでの遅着分。符号境界をまたぐ差も32bitで比較する。
    if (this.coversSabUpdate(gpuTex, ctrl, seq)) return false;
    if (!sameSource || previous == null || seq === undefined || ((previous + 2) | 0) !== seq ||
        (last && (last.gpuTex !== gpuTex || last.ctrl !== ctrl))) {
      this.uploadFullBoard(gpuTex, this.boardWidth, ctrl, this.boardHeight);
      return false;
    }
    if (!empty) return true;
    if (last) last.writtenSeq = seq;
    else this._lastCommittedSabSeq = seq;
    return false;
  }

  public uploadDirtyRect(
    gpuTex: Uint8Array,
    minX: number,
    minY: number,
    maxX: number,
    maxY: number,
    ctrl?: Int32Array,
    writtenSeq?: number
  ): void {
    if (this.contextLost || this.disposed) return;
    if (
      !Number.isInteger(minX) ||
      !Number.isInteger(minY) ||
      !Number.isInteger(maxX) ||
      !Number.isInteger(maxY) ||
      minX < 0 ||
      minY < 0 ||
      maxX >= this.boardWidth ||
      maxY >= this.boardHeight ||
      minX > maxX ||
      minY > maxY
    ) {
      return;
    }
    if (gpuTex.byteLength !== this.boardWidth * this.boardHeight * 4) return;
    if (this.pendingUpload) {
      // フル再アップロード予約中はそちらを優先する
      return;
    }

    if (
      this.pendingDirtyRects.length > 0 &&
      (this.pendingDirtyRects[0].gpuTex !== gpuTex || this.pendingDirtyRects[0].ctrl !== ctrl)
    ) {
      this.pendingDirtyRects = [];
    }
    this.pendingDirtyRects.push({ gpuTex, minX, minY, maxX, maxY, ctrl, writtenSeq });
    // 非表示タブなどで RAF が停止していても予約を無制限に保持しない。
    // 件数は再圧縮の契機だけに使い、転送範囲は通常フレームと同じ費用で決める。
    if (this.pendingDirtyRects.length >= this.nextCompaction) {
      const pending = this.pendingDirtyRects;
      let seq = writtenSeq;
      for (const r of pending) {
        seq = seq === undefined || r.writtenSeq === undefined ? undefined : writtenSeq;
      }
      this.pendingDirtyRects = planUploads(pending, this.boardWidth, this.boardHeight, 4)
        .map(r => ({ ...r, gpuTex, ctrl, writtenSeq: seq }));
      this.nextCompaction = Math.max(2048, this.pendingDirtyRects.length * 2);
    }
    this.scheduleNextFrame();
  }

  /** 予約済みの部分更新矩形群を VRAM へ転送し、全矩形が表示に影響しないと確定した場合のみ true を返す */
  private flushDirtyRects(
    dirties: Array<{
      gpuTex: Uint8Array;
      minX: number;
      minY: number;
      maxX: number;
      maxY: number;
      ctrl?: Int32Array;
      writtenSeq?: number;
    }>
  ): boolean {
    if (dirties.length === 0) return false;
    const gpuTex = dirties[0].gpuTex;
    const ctrl = dirties[0].ctrl;
    let coveredSeq: number | undefined = dirties[0].writtenSeq;
    for (let i = 1; i < dirties.length; i++) {
      const ws = dirties[i].writtenSeq;
      if (coveredSeq !== undefined && ws !== undefined) {
        coveredSeq = ws;
      } else {
        coveredSeq = undefined;
      }
    }
    const validRects: Array<{
      minX: number;
      minY: number;
      width: number;
      height: number;
      offset: number;
      byteLength: number;
    }> = [];
    let totalBytes = 0;
    const planned = planUploads(dirties, this.boardWidth, this.boardHeight, 4);
    if (planned.length === 1 && planned[0].minX === 0 && planned[0].minY === 0 &&
        planned[0].maxX === this.boardWidth - 1 && planned[0].maxY === this.boardHeight - 1) {
      // 全量時は旧中核集合を一括再構築し、全セル分の Set.delete を避ける。
      this.uploadFullBoardInternal(gpuTex, this.boardWidth, ctrl, this.boardHeight, false);
      return false;
    }
    // 全量・競合・出所不明では省略しない。輪郭は隣接セルと縮小時の1 CSS px先を読む。
    const view = this.getViewportBounds();
    const margin = Math.max(1, 1 / this.camera.zoom);
    let outside = gpuTex === this.committedGpu && ctrl === this.committedCtrl &&
      (!ctrl || coveredSeq !== undefined) && this.cachedCssWidth > 0 && this.cachedCssHeight > 0;
    for (const d of planned) {
      if (outside && !(d.maxX + 1 < view.minX - margin || d.minX > view.maxX + margin ||
                       d.maxY + 1 < view.minY - margin || d.minY > view.maxY + margin)) {
        outside = false;
      }
      const width = d.maxX - d.minX + 1;
      const height = d.maxY - d.minY + 1;
      if (width <= 0 || height <= 0) continue;
      const byteLength = width * height * 4;
      validRects.push({
        minX: d.minX,
        minY: d.minY,
        width,
        height,
        offset: totalBytes,
        byteLength,
      });
      totalBytes += byteLength;
    }
    if (validRects.length === 0) return false;

    const gl = this.gl;
    gl.activeTexture(gl.TEXTURE0);
    gl.bindTexture(gl.TEXTURE_2D, this.boardTex);
    gl.pixelStorei(gl.UNPACK_ALIGNMENT, 1);

    if (ctrl) {
      const staging = this.ensureStagingCapacity(totalBytes);
      const srcStride = this.boardWidth * 4;
      const seq = this.copyWithSeqLock(ctrl, () => {
        for (const rect of validRects) {
          if (rect.width === this.boardWidth) {
            const startOff = rect.minY * srcStride;
            staging.set(gpuTex.subarray(startOff, startOff + rect.byteLength), rect.offset);
          } else {
            const rowBytes = rect.width * 4;
            let srcOff = (rect.minY * this.boardWidth + rect.minX) * 4;
            let dstOff = rect.offset;
            for (let y = 0; y < rect.height; y++) {
              staging.set(gpuTex.subarray(srcOff, srcOff + rowBytes), dstOff);
              srcOff += srcStride;
              dstOff += rowBytes;
            }
          }
        }
      });
      if (seq === null || (coveredSeq !== undefined && seq !== coveredSeq)) {
        // 競合時または未受信の後続世代が SAB に先行書き込み済みの場合は部分反映せずフル再同期する
        this.pendingUpload = {
          gpuTex,
          boardWidth: this.boardWidth,
          boardHeight: this.boardHeight,
          ctrl,
        };
        this.requestRender();
        return false;
      }
      const checkRestoreUpload = this.restorePhase !== 'idle';
      gl.pixelStorei(gl.UNPACK_ROW_LENGTH, 0);
      gl.pixelStorei(gl.UNPACK_SKIP_PIXELS, 0);
      gl.pixelStorei(gl.UNPACK_SKIP_ROWS, 0);
      if (checkRestoreUpload) {
        this.drainGlErrors();
      }
      for (const rect of validRects) {
        gl.texSubImage2D(
          gl.TEXTURE_2D,
          0,
          rect.minX,
          rect.minY,
          rect.width,
          rect.height,
          gl.RGBA_INTEGER,
          gl.UNSIGNED_BYTE,
          staging.subarray(rect.offset, rect.offset + rect.byteLength)
        );
        this.updateOldCoreIndexFromRect(
          staging,
          rect.minX,
          rect.minY,
          rect.width,
          rect.height,
          rect.width,
          rect.offset
        );
      }
      if (checkRestoreUpload) {
        try {
          this.assertNoGlError('盤面テクスチャの復旧差分転送に失敗しました');
        } catch (err) {
          this.failContextRecovery(
            '[BoardGLRenderer] 盤面テクスチャの復旧差分転送に失敗しました:',
            err
          );
          return false;
        }
      }
      this.boardRevision++;
      this._lastCommittedSabSeq = seq;
      return outside;
    }

    const checkRestoreUpload = this.restorePhase !== 'idle';
    if (checkRestoreUpload) {
      this.drainGlErrors();
    }
    try {
      gl.pixelStorei(gl.UNPACK_ROW_LENGTH, this.boardWidth);
      for (const rect of validRects) {
        gl.pixelStorei(gl.UNPACK_SKIP_PIXELS, rect.minX);
        gl.pixelStorei(gl.UNPACK_SKIP_ROWS, rect.minY);
        gl.texSubImage2D(
          gl.TEXTURE_2D,
          0,
          rect.minX,
          rect.minY,
          rect.width,
          rect.height,
          gl.RGBA_INTEGER,
          gl.UNSIGNED_BYTE,
          gpuTex
        );
        this.updateOldCoreIndexFromRect(
          gpuTex,
          rect.minX,
          rect.minY,
          rect.width,
          rect.height,
          this.boardWidth,
          (rect.minY * this.boardWidth + rect.minX) * 4
        );
      }
    } finally {
      gl.pixelStorei(gl.UNPACK_ROW_LENGTH, 0);
      gl.pixelStorei(gl.UNPACK_SKIP_PIXELS, 0);
      gl.pixelStorei(gl.UNPACK_SKIP_ROWS, 0);
    }
    if (checkRestoreUpload) {
      try {
        this.assertNoGlError('盤面テクスチャの復旧差分転送に失敗しました');
      } catch (err) {
        this.failContextRecovery(
          '[BoardGLRenderer] 盤面テクスチャの復旧差分転送に失敗しました:',
          err
        );
        return false;
      }
    }
    this.boardRevision++;
    this._lastCommittedSabSeq = null;
    return outside;
  }

  private retryFactionMetadata?: () => void;

  public retryFailedFactionMetadata() {
    if (!this.contextLost && !this.disposed) this.retryFactionMetadata?.();
  }

  private appliedDiplomacy?: { factions: Pick<FactionSummary, 'id' | 'color_id'>[]; alliances: object; protectorates: object };

  /** PNG 保存境界でのみ、通知より先に盤面へ現れた勢力を検出する。 */
  public hasBoardFactionMetadata(rows: ReadonlyMap<number, { name: string }>, names: boolean) {
    const gpu = this.committedGpu;
    const ctrl = this.committedCtrl;
    if (!gpu || this.hasPendingBoardUpload || (ctrl && sabLoadSeq(ctrl) !== this.lastCommittedSabSeq)) return false;
    let previous = 0;
    for (let i = 2; i < gpu.length; i += 4) {
      const id = gpu[i] | (gpu[i + 1] << 8);
      if (!id || id === previous || id === GPU_SEA_FACTION_ID) continue;
      const row = rows.get(id);
      if (!row || (names && !row.name)) return false;
      previous = id;
    }
    return !ctrl || sabLoadSeq(ctrl) === this.lastCommittedSabSeq;
  }

  public hasAppliedFactionColors(rows: ReadonlyMap<number, { color_id: number }>) {
    if (!this.appliedDiplomacy || this.contextLost || this.disposed ||
        this.appliedDiplomacy.factions.length !== rows.size) return false;
    for (const [id, row] of rows) {
      if (!this.metadataIds.has(id) || this.factionMetaBuf[id * 4 + 1] !== row.color_id) return false;
    }
    return true;
  }

  public hasAppliedDiplomacy(mode: number, factions: object, relations: object): boolean {
    const applied = this.appliedDiplomacy;
    return !this.contextLost && !this.disposed && applied?.factions === factions &&
      (mode === 4 ? applied.alliances : applied.protectorates) === relations;
  }

  public updateFactionMetadata(
    factions: Pick<FactionSummary, 'id' | 'color_id'>[],
    myFactionId: number,
    warFactionIds: Set<number>,
    alliances: import('../shared/protocol').Alliance[] = [],
    truceFactionIds?: ReadonlySet<number>,
    protectorates: ReadonlyArray<{ suzerain_faction_id: number; protectorate_faction_id: number }> = [],
    factionNamesById?: ReadonlyMap<number, string>
  ): void {
    if (this.disposed) return;
    this.retryFactionMetadata = undefined;
    const applied = { factions, alliances, protectorates };
    this.appliedDiplomacy = undefined;
    // タイムラプスではフレーム切替と表示同期の両方から同じ配色が届く。
    if (
      myFactionId === 0 &&
      !warFactionIds.size &&
      !alliances.length &&
      !truceFactionIds?.size &&
      !protectorates.length
    ) {
      const prev = this.plainFactionColors;
      if (prev && prev.size === factions.length &&
          factions.every(f => prev.get(f.id) === f.color_id)) {
        this.appliedDiplomacy = applied;
        return;
      }
      this.plainFactionColors = new Map(factions.map(f => [f.id, f.color_id]));
    } else {
      this.plainFactionColors = null;
    }
    this.relationViewerId = myFactionId;
    this.hasWarFactions = myFactionId > 0 && warFactionIds.size > 0;
    const previousIds = this.metadataIds;
    this.metadataIds = new Set<number>();
    const words = new Uint32Array(this.factionMetaBuf.buffer);
    for (const id of previousIds) words[id] = 0;
    this.allianceNamesByFaction.clear();
    this.protectorateNamesByFaction.clear();

    const colorById = new Map<number, number>();
    for (const f of factions) {
      if (f.id > 0 && f.id <= MAX_FACTION_ID) {
        this.metadataIds.add(f.id);
        colorById.set(f.id, f.color_id & 0xff);
      }
    }

    for (const alliance of alliances) {
      const friendly = alliance.members.includes(myFactionId);
      for (const id of alliance.members) {
        if (id <= 0 || id > MAX_FACTION_ID) continue;
        this.metadataIds.add(id);
        this.allianceNamesByFaction.set(id, alliance.name);
        const off = id * 4;
        if (friendly) this.factionMetaBuf[off] = 3;
        this.factionMetaBuf[off + 2] = alliance.color_id;
        this.factionMetaBuf[off + 3] |= 1;
      }
    }

    const suzerainIds = new Set<number>();
    const suzerainOf = new Map<number, number>();
    for (const rel of protectorates) {
      const suz = rel.suzerain_faction_id;
      const sub = rel.protectorate_faction_id;
      if (suz <= 0 || suz > MAX_FACTION_ID || sub <= 0 || sub > MAX_FACTION_ID) continue;
      this.metadataIds.add(suz);
      this.metadataIds.add(sub);
      suzerainIds.add(suz);
      suzerainOf.set(sub, suz);
      const suzOff = suz * 4;
      const subOff = sub * 4;
      this.factionMetaBuf[suzOff + 3] |= 2;
      this.factionMetaBuf[subOff + 3] |= 4;
      // 保護国は同盟非加盟のため fmeta.b に宗主国の勢力カラーIDを格納する
      const suzColor = colorById.get(suz) ?? 0;
      this.factionMetaBuf[subOff + 2] = suzColor;
      if (myFactionId > 0) {
        if (sub === myFactionId) this.factionMetaBuf[suzOff] = 5;
        if (suz === myFactionId) this.factionMetaBuf[subOff] = 6;
      }
    }

    if (factionNamesById && protectorates.length > 0) {
      for (const suzId of suzerainIds) {
        const name = factionNamesById.get(suzId);
        if (name) this.protectorateNamesByFaction.set(suzId, `${name} [宗主]`);
      }
      for (const [subId, suzId] of suzerainOf) {
        const subName = factionNamesById.get(subId);
        const suzName = factionNamesById.get(suzId);
        if (subName && suzName) {
          this.protectorateNamesByFaction.set(subId, `${subName}（宗主:${suzName}）`);
        }
      }
    }

    for (const f of factions) {
      if (f.id <= 0 || f.id > MAX_FACTION_ID) continue;
      const off = f.id * 4;
      let relation = this.factionMetaBuf[off];
      if (f.id === myFactionId) {
        relation = 1;
      } else if (warFactionIds.has(f.id)) {
        relation = 2;
      } else if (relation === 0 && truceFactionIds?.has(f.id)) {
        relation = 4;
      }
      this.factionMetaBuf[off] = relation;
      this.factionMetaBuf[off + 1] = f.color_id & 0xff;
    }
    // コンテキストロスト中は CPU バッファのみ更新し、復元時に initGLResources 側で一括転送する
    if (this.contextLost) return;

    // 消滅・脱退した ID も比較対象に含め、未使用に戻ったテクセルをゼロ化する。
    const last = this.lastUploadedFactionMeta;
    const changed: number[] = [];
    if (last && !this.forceFullMetadata) {
      const uploaded = new Uint32Array(last.buffer);
      for (const id of this.metadataIds) previousIds.add(id);
      for (const id of previousIds) {
        if (words[id] !== uploaded[id]) changed.push(id);
      }
      if (!changed.length) {
        this.appliedDiplomacy = applied;
        return;
      }
    }
    const gl = this.gl;
    this.drainGlErrors();
    try {
      gl.activeTexture(gl.TEXTURE1);
      gl.bindTexture(gl.TEXTURE_2D, this.factionTex);
      gl.pixelStorei(gl.UNPACK_ALIGNMENT, 1);
      if (!last || this.forceFullMetadata) {
        gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, 256, 256, gl.RGBA_INTEGER,
          gl.UNSIGNED_BYTE, this.factionMetaBuf);
      } else {
        changed.sort((a, b) => a - b);
        for (let i = 0; i < changed.length;) {
          const start = changed[i++];
          let end = start + 1;
          while (i < changed.length && changed[i] === end && (end & 255) !== 0) {
            end++;
            i++;
          }
          const bytes = this.factionMetaBuf.subarray(start * 4, end * 4);
          gl.texSubImage2D(gl.TEXTURE_2D, 0, start & 255, start >>> 8, end - start, 1,
            gl.RGBA_INTEGER, gl.UNSIGNED_BYTE, bytes);
        }
      }
      this.assertNoGlError('勢力メタデータの転送に失敗しました');
    } catch (error) {
      // 一部だけ書き込まれた可能性があるため、同じ入力でも全量で再同期する。
      this.forceFullMetadata = true;
      this.plainFactionColors = null;
      this.retryFactionMetadata = () => this.updateFactionMetadata(
        factions, myFactionId, warFactionIds, alliances, truceFactionIds, protectorates, factionNamesById);
      console.error(error);
      return;
    }
    if (!last || this.forceFullMetadata) {
      this.lastUploadedFactionMeta = this.factionMetaBuf.slice();
      this.forceFullMetadata = false;
    } else {
      const uploaded = new Uint32Array(last.buffer);
      for (const id of changed) uploaded[id] = words[id];
    }
    this.emptyPulseTiles.clear();
    this.pulseView = undefined;
    this.appliedDiplomacy = applied;
    this.requestRender();
  }

  public screenToBoard(clientX: number, clientY: number): { x: number; y: number } {
    const rect = this.canvas.getBoundingClientRect();
    const cssW = rect.width > 0 ? rect.width : this.cachedCssWidth;
    const cssH = rect.height > 0 ? rect.height : this.cachedCssHeight;
    const sx = clientX - rect.left;
    const sy = clientY - rect.top;
    const bx = this.camera.cx + (sx - cssW * 0.5) / this.camera.zoom;
    const by = this.camera.cy + (sy - cssH * 0.5) / this.camera.zoom;
    return { x: Math.floor(bx), y: Math.floor(by) };
  }

  public zoomAt(clientX: number, clientY: number, factor: number): void {
    if (
      this.disposed ||
      !Number.isFinite(clientX) ||
      !Number.isFinite(clientY) ||
      !Number.isFinite(factor) ||
      factor <= 0
    ) {
      return;
    }
    const rect = this.canvas.getBoundingClientRect();
    const cssW = rect.width > 0 ? rect.width : this.cachedCssWidth;
    const cssH = rect.height > 0 ? rect.height : this.cachedCssHeight;
    const sx = clientX - rect.left;
    const sy = clientY - rect.top;
    const halfW = cssW * 0.5;
    const halfH = cssH * 0.5;
    const beforeX = this.camera.cx + (sx - halfW) / this.camera.zoom;
    const beforeY = this.camera.cy + (sy - halfH) / this.camera.zoom;

    const minZoom = this.getMinZoom();
    const nextZoom = Math.min(48, Math.max(minZoom, this.camera.zoom * factor));
    this.needsInitialFit = false;
    this.camera.zoom = nextZoom;
    this.camera.cx = beforeX - (sx - halfW) / nextZoom;
    this.camera.cy = beforeY - (sy - halfH) / nextZoom;
    this.cameraVersion += 1;
    this.clampCamera();
    this.requestRender();
  }

  public panBy(dxPx: number, dyPx: number): void {
    if (this.disposed || !Number.isFinite(dxPx) || !Number.isFinite(dyPx)) return;
    this.needsInitialFit = false;
    this.camera.cx -= dxPx / this.camera.zoom;
    this.camera.cy -= dyPx / this.camera.zoom;
    this.cameraVersion += 1;
    this.clampCamera();
    this.requestRender();
  }

  /** 指定盤面座標へカメラを移動（任意でズームも変更） */
  public focusOn(cx: number, cy: number, targetZoom?: number): void {
    if (this.disposed || !Number.isFinite(cx) || !Number.isFinite(cy)) return;
    this.needsInitialFit = false;
    if (targetZoom !== undefined && Number.isFinite(targetZoom) && targetZoom > 0) {
      const minZoom = this.getMinZoom();
      this.camera.zoom = Math.min(48, Math.max(minZoom, targetZoom));
    }
    this.camera.cx = cx;
    this.camera.cy = cy;
    this.cameraVersion += 1;
    this.clampCamera();
    this.requestRender();
  }

  /** 現在の表示範囲（盤面座標系）を取得 */
  public getViewportBounds(): { minX: number; minY: number; maxX: number; maxY: number } {
    const halfW = (this.cachedCssWidth * 0.5) / this.camera.zoom;
    const halfH = (this.cachedCssHeight * 0.5) / this.camera.zoom;
    return {
      minX: this.camera.cx - halfW,
      minY: this.camera.cy - halfH,
      maxX: this.camera.cx + halfW,
      maxY: this.camera.cy + halfH,
    };
  }

  private clampCamera(): void {
    const padX = Math.max(20, this.boardWidth * 0.08);
    const padY = Math.max(20, this.boardHeight * 0.08);
    this.camera.cx = Math.min(this.boardWidth + padX, Math.max(-padX, this.camera.cx));
    this.camera.cy = Math.min(this.boardHeight + padY, Math.max(-padY, this.camera.cy));
  }

  /** 事前計算済みの旧中核有無があれば全走査を省き、なければ集合を再構築する */
  private applyOldCoreState(uploadData: Uint8Array, knownHasOldCore?: boolean): void {
    this.emptyPulseTiles.clear();
    this.pulseView = undefined;
    if (knownHasOldCore !== undefined) {
      this.knownHasOldCore = knownHasOldCore;
      this.oldCoreCells.clear();
      return;
    }
    this.knownHasOldCore = null;
    this.rebuildOldCoreIndex(uploadData);
  }

  /** 全量アップロードデータから旧中核点滅対象セル集合を再構築する */
  private rebuildOldCoreIndex(uploadData: Uint8Array): void {
    this.oldCoreCells.clear();
    const totalCells = this.boardWidth * this.boardHeight;
    for (let i = 0; i < totalCells; i++) {
      if (isPackedOldCoreCell(uploadData, i * 4)) {
        this.oldCoreCells.add(i);
      }
    }
  }

  /** 差分矩形のアップロード内容で旧中核点滅対象セル集合を更新する */
  private updateOldCoreIndexFromRect(
    data: Uint8Array,
    minX: number,
    minY: number,
    width: number,
    height: number,
    srcStrideCells: number,
    dataBaseOffset: number
  ): void {
    this.pulseView = undefined;
    if (this.emptyPulseTiles.size) {
      // ヒートマップでは更新矩形の外側1マスも国境の有無が変わる。
      // 国境非表示中にモードが変わることもあるので、保存済みの判定条件を使う。
      const pad = this.pulseMask & BORDER_PULSE_MASK ? 1 : 0;
      const x0 = Math.max(0, minX - pad) >> 5;
      const y0 = Math.max(0, minY - pad) >> 5;
      const x1 = Math.min(this.boardWidth - 1, minX + width - 1 + pad) >> 5;
      const y1 = Math.min(this.boardHeight - 1, minY + height - 1 + pad) >> 5;
      for (let y = y0; y <= y1; y++) {
        for (let x = x0; x <= x1; x++) {
          this.emptyPulseTiles.delete((y << 16) | x);
        }
      }
    }
    for (let row = 0; row < height; row++) {
      const boardRow = (minY + row) * this.boardWidth + minX;
      let byteOff = dataBaseOffset + row * srcStrideCells * 4;
      for (let col = 0; col < width; col++) {
        const idx = boardRow + col;
        if (isPackedOldCoreCell(data, byteOff)) {
          this.oldCoreCells.add(idx);
        } else {
          this.oldCoreCells.delete(idx);
        }
        byteOff += 4;
      }
    }
  }

  /** 点滅や波紋エフェクト等の連続アニメーションが必要か判定 */
  private selectedCellVisible(): boolean {
    if (this._selectedX < 0 || this._selectedY < 0) return false;
    const v = this.getViewportBounds();
    return this._selectedX + 1 > v.minX && this._selectedX < v.maxX &&
      this._selectedY + 1 > v.minY && this._selectedY < v.maxY;
  }

  // 点滅対象のない32×32区画を記録し、パンや部分更新のたびに全セルを調べない。
  private readonly emptyPulseTiles = new Set<number>();
  private pulseView?: { version: number; visible: boolean };
  private pulseMask = 0;

  private get borderPulseOnly(): boolean {
    return this._overlayMode === 2 || this._overlayMode === 7;
  }

  private pulseVisible(core: boolean, war: boolean): boolean {
    if (!core && !war) return false;
    const gpu = this.committedGpu;
    const ctrl = this.committedCtrl;
    const meta = this.lastUploadedFactionMeta;
    if (!gpu || !meta || gpu.length !== this.boardWidth * this.boardHeight * 4) return true;
    const borderOnly = war && this.borderPulseOnly;
    const mask = Number(core) + 2 * Number(war) + BORDER_PULSE_MASK * Number(borderOnly);
    if (mask !== this.pulseMask) {
      this.pulseMask = mask;
      this.emptyPulseTiles.clear();
      this.pulseView = undefined;
    }
    if (this.pulseView?.version === this.cameraVersion) return this.pulseView.visible;
    const v = this.getViewportBounds();
    const left = Math.max(0, Math.floor(v.minX));
    const top = Math.max(0, Math.floor(v.minY));
    const right = Math.min(this.boardWidth, Math.ceil(v.maxX));
    const bottom = Math.min(this.boardHeight, Math.ceil(v.maxY));
    // 全景では既存の全体判定を利用し、再生フレームごとの再走査を避ける。
    if (!borderOnly && !left && !top && right === this.boardWidth && bottom === this.boardHeight) return true;
    if (ctrl && sabLoadSeq(ctrl) !== this.lastCommittedSabSeq) return true;
    let visible = false;
    scan: for (let y = top & ~31; y < bottom; y += 32) {
      for (let x = left & ~31; x < right; x += 32) {
        const key = ((y >> 5) << 16) | (x >> 5);
        if (this.emptyPulseTiles.has(key)) continue;
        const endX = Math.min(right, x + 32);
        const endY = Math.min(bottom, y + 32);
        for (let row = Math.max(top, y); row < endY; row++) {
          for (let col = Math.max(left, x); col < endX; col++) {
            const i = (row * this.boardWidth + col) * 4;
            if (core && isPackedOldCoreCell(gpu, i)) {
              visible = true;
              break scan;
            }
            if (!war) continue;
            const id = factionAt(gpu, i);
            if (meta[id * 4] !== 2) continue;
            // シェーダーと同じ上下左右の所有者比較。盤面外は海なので端の敵領は国境。
            const stride = this.boardWidth * 4;
            if (!borderOnly || !col || !row || col === this.boardWidth - 1 || row === this.boardHeight - 1 ||
                factionAt(gpu, i - 4) !== id || factionAt(gpu, i + 4) !== id ||
                factionAt(gpu, i - stride) !== id || factionAt(gpu, i + stride) !== id) {
              visible = true;
              break scan;
            }
          }
        }
        if (x >= left && y >= top && endX === x + 32 && endY === y + 32) {
          this.emptyPulseTiles.add(key);
        }
      }
    }
    // 共有盤面の更新と競合した場合は停止を見送り、確定後に再判定する。
    if (ctrl && sabLoadSeq(ctrl) !== this.lastCommittedSabSeq) {
      this.emptyPulseTiles.clear();
      return true;
    }
    this.pulseView = { version: this.cameraVersion, visible };
    return visible;
  }
  private needsContinuousAnimation(): boolean {
    if (
      this.pendingUpload !== null ||
      this.pendingDirtyRects.length > 0
    ) {
      return true;
    }
    if (this._reducedMotion) {
      return false;
    }
    const hasOldCore =
      this.knownHasOldCore !== null ? this.knownHasOldCore : this.oldCoreCells.size > 0;
    return (
      this.waveA > 0 ||
      this._highlightFactionId > 0 ||
      this.selectedCellVisible() ||
      this.pulseVisible(
        this._overlayMode === 3 && hasOldCore,
        this._showBorders && this.hasWarFactions && this._overlayMode !== 4 && this._overlayMode !== 6
      )
    );
  }

  /** WebGL コンテキスト喪失中か返す */
  public isContextLost(): boolean {
    return this.contextLost;
  }

  /** 最新盤面の転送と描画が1フレーム完了したタイミングで一度だけ通知する */
  public onceBoardRendered(cb: () => void): void {
    if (this.disposed || this.contextLost) return;
    this.boardRenderedWaiters.push(cb);
    this.requestRender();
  }

  /** 次回フレームの rAF 予約を一本化する */
  private scheduleNextFrame(): void {
    if (
      this.disposed ||
      this.contextLost ||
      document.hidden ||
      this.rafRunning ||
      this.renderingFrame
    ) {
      return;
    }
    if (!this.overlayRequested && !this.needsRender && !this.needsContinuousAnimation() && !this.hasExternalAnimation?.()) {
      return;
    }
    this.rafRunning = true;
    this.rafId = requestAnimationFrame(this.onFrame);
  }

  /** 再描画を予約する（静止時は rAF ループを自動停止し GPU/バッテリー消費を抑制） */
  public requestRender(): void {
    this.needsRender = true;
    this.scheduleNextFrame();
  }

  /** 生セルの変更だけで2D表示が変わる場合も、盤面の再描画とは独立に通知する。 */
  public requestOverlayFrame(): void {
    this.overlayRequested = true;
    this.scheduleNextFrame();
  }

  private onFrame = (now: number): void => {
    this.rafRunning = false;
    if (this.disposed || document.hidden || this.contextLost) return;

    this.renderingFrame = true;
    let notifyRestoreRendered = false;
    try {
      const overlayRequested = this.overlayRequested;
      this.overlayRequested = false;
      if (this.needsRender || this.needsContinuousAnimation()) {
        const uploadOnly = !this.needsRender && this.restorePhase === 'idle' && !this.boardRenderedWaiters.length;
        this.needsRender = false;
        const elapsedSec = Math.max(0, (now - this.startTime) * 0.001);
        const drawn = this.render(elapsedSec, uploadOnly);
        const revision = this.boardRevision;
        if (!this.contextLost && !this.disposed) {
          this.onAfterRender?.();
          if (drawn && revision === this.boardRevision && !this.hasPendingBoardUpload && !this.contextLost && !this.disposed && this.boardRenderedWaiters.length) {
            const waiters = this.boardRenderedWaiters.splice(0);
            for (const cb of waiters) cb();
          }
          if (drawn && revision === this.boardRevision && this.restorePhase === 'awaiting_render' && !this.hasPendingBoardUpload) {
            this.restorePhase = 'idle';
            this.watchRecovery(false);
            notifyRestoreRendered = true;
          }
        }
      } else if (overlayRequested || this.hasExternalAnimation?.()) {
        this.onAfterRender?.();
      }
    } finally {
      this.renderingFrame = false;
    }

    if (notifyRestoreRendered && !this.contextLost && !this.disposed) {
      try {
        this.onContextRestoreRendered?.();
      } catch (err) {
        console.error(
          '[BoardGLRenderer] コンテキスト復元完了コールバックでエラーが発生しました:',
          err
        );
      }
    }

    this.scheduleNextFrame();
  };

  private render(elapsedSec: number, uploadOnly: boolean): true | undefined {
    if (this._overlayMode === 7 && this.lastDevCells && !document.hidden && this.devRetryState !== 'blocked') {
      const gen = this.lastDevBufferGen ?? undefined;
      if (this.pendingDevFull || this.pendingDevRects.length) uploadOnly = false;
      if (this.pendingDevFull) {
        if (!this.uploadDevFull(this.lastDevCells, this.lastDevWidth, this.lastDevHeight, gen) || this.pendingDevFull) return;
      } else if (this.pendingDevRects.length) {
        const rects = planUploads(this.pendingDevRects, this.lastDevWidth, this.lastDevHeight, 1);
        this.pendingDevRects = [];
        if (!this.flushDevRects(this.lastDevCells, this.lastDevWidth, this.lastDevHeight, rects, gen)) return;
      }
    }
    if (this.contextLost || this.disposed) return;
    const currentDpr = Math.min(window.devicePixelRatio || 1, 2);
    if (currentDpr !== this.lastDpr) {
      this.resize();
    }
    // SeqLock 競合で保留されていたフル再アップロードをフレーム先頭で 1 回だけ試行する
    if (this.pendingUpload) {
      const pending = this.pendingUpload;
      this.pendingUpload = null;
      this.pendingDirtyRects = [];
      this.uploadFullBoardInternal(
        pending.gpuTex,
        pending.boardWidth,
        pending.ctrl,
        pending.boardHeight,
        false
      );
    } else if (this.pendingDirtyRects.length > 0) {
      const dirties = this.pendingDirtyRects;
      this.pendingDirtyRects = [];
      const outside = this.flushDirtyRects(dirties);
      // 転送後に判定し、再同期予約や点滅など別の描画理由を優先する。
      if (uploadOnly && outside && !this.needsRender && !this.needsContinuousAnimation()) return;
    }
    if (this.contextLost || this.disposed) return;
    this.drawBoard(elapsedSec);
    return true;
  }

  /** 表示中のカメラや描画バッファを変更せず、確定済みのテクスチャから全景を取得する。 */
  public captureNeutralMap(development?: MapDevelopment) {
    const gl = this.gl;
    const { boardWidth, boardHeight } = this;
    if (this.disposed || this.isContextLost() || this.restorePhase !== 'idle' ||
        this.hasPendingBoardUpload) {
      throw new Error('盤面を更新中です');
    }
    if (needsFactionColors(this.overlayMode, this._showBorders) && this.retryFactionMetadata) {
      throw new Error('勢力配色を同期中です');
    }
    if (this.overlayMode === 7 &&
          (!development || !mapDevelopmentReady(development) || development.cells !== this.lastDevCells ||
           development.bufferGen !== this.committedDevBufferGen || !this.committedDevCells ||
           !this.isDevTextureReady(boardWidth, boardHeight) || this.pendingDevRects.length)) {
      throw new Error('開発度の同期が完了していません');
    }
    // 既定盤面ではグリッドも見える倍率にし、大盤面では一時メモリを制限する。
    const limit = Math.min(3072, gl.getParameter(gl.MAX_RENDERBUFFER_SIZE));
    const zoom = Math.min(12, Math.floor(limit / Math.max(boardWidth, boardHeight)));
    if (zoom < 1) throw new Error('画像サイズが端末の上限を超えています');
    const width = boardWidth * zoom;
    const height = boardHeight * zoom;
    const cam = { cx: boardWidth / 2, cy: boardHeight / 2, zoom };
    const overlayMode = this.overlayMode === 5 ? 1 : this.overlayMode;
    this.drainGlErrors();
    const frame = gl.createFramebuffer();
    const color = gl.createRenderbuffer();
    try {
      if (!frame || !color) {
        this.assertNoGlError('画像用バッファを確保できません');
        throw new Error('画像用バッファを確保できません');
      }
      gl.bindFramebuffer(gl.FRAMEBUFFER, frame);
      gl.bindRenderbuffer(gl.RENDERBUFFER, color);
      gl.renderbufferStorage(gl.RENDERBUFFER, gl.RGBA8, width, height);
      gl.framebufferRenderbuffer(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.RENDERBUFFER, color);
      const status = gl.checkFramebufferStatus(gl.FRAMEBUFFER);
      this.assertNoGlError('画像用バッファを初期化できません');
      if (status !== gl.FRAMEBUFFER_COMPLETE) {
        throw new Error('画像用バッファを初期化できません');
      }
      gl.viewport(0, 0, width, height);
      this.drawBoard(0, { width, height, cam, overlayMode });
      const image = new ImageData(width, height);
      gl.readPixels(0, 0, width, height, gl.RGBA, gl.UNSIGNED_BYTE, new Uint8Array(image.data.buffer));
      this.assertNoGlError('盤面画像の取得に失敗しました');
      return { image, cam, overlayMode };
    } finally {
      gl.bindFramebuffer(gl.FRAMEBUFFER, null);
      gl.bindRenderbuffer(gl.RENDERBUFFER, null);
      gl.viewport(0, 0, gl.drawingBufferWidth, gl.drawingBufferHeight);
      gl.deleteRenderbuffer(color);
      gl.deleteFramebuffer(frame);
    }
  }

  private drawBoard(elapsedSec: number, snapshot?: {
    width: number; height: number; cam: CameraState; overlayMode: OverlayMode;
  }): void {
    const gl = this.gl;
    const cssW = snapshot?.width ?? Math.max(1, this.cachedCssWidth);
    const cssH = snapshot?.height ?? Math.max(1, this.cachedCssHeight);
    const dbW = snapshot?.width ?? Math.max(1, gl.drawingBufferWidth);
    const dbH = snapshot?.height ?? Math.max(1, gl.drawingBufferHeight);
    const cam = snapshot?.cam ?? this.camera;

    gl.useProgram(this.program);
    gl.uniform1i(this.uExportMap, snapshot ? 1 : 0);
    gl.bindVertexArray(this.vao);
    // シェーダの閾値判定・座標変換を CSS ピクセル基準（screenToBoard と同一）に揃える
    gl.uniform2f(this.uResolution, cssW, cssH);
    gl.uniform2f(this.uDrawingBufferSize, dbW, dbH);
    gl.uniform2f(this.uCamOffset, cam.cx, cam.cy);
    gl.uniform1f(this.uZoom, cam.zoom);
    // シェーダーの点滅周波数 (4.0, 6.0, 7.5, 9.0) はすべて 0.5 の倍数のため 4π 周期で折り返し長時間稼働時の float32 精度劣化を防ぐ
    gl.uniform1f(this.uTime, this._reducedMotion ? 0.0 : elapsedSec % (4 * Math.PI));
    gl.uniform1i(this.uOverlayMode, snapshot?.overlayMode ?? (this._overlayMode === 7 &&
      (this.devRetryState === 'blocked' || developmentInvalidated(this.lastDevCells)) ? -1 : this._overlayMode));
    gl.uniform1i(this.uShowCoreMarker, this._showCoreMarker ? 1 : 0);
    gl.uniform1i(this.uShowBorders, this._showBorders ? 1 : 0);
    gl.uniform1i(this.uShowGrid, this._showGrid ? 1 : 0);
    if (snapshot) {
      gl.uniform2i(this.uHoverCell, -1, -1);
      gl.uniform2i(this.uSelectedCell, -1, -1);
      gl.uniform3f(this.uTerritoryWave, 0, 0, 0);
      gl.uniform1ui(this.uHighlightFaction, 0);
    } else {
      this.setInteractionUniforms();
    }
    gl.uniform2i(this.uBoardSize, this.boardWidth, this.boardHeight);
    gl.uniform1i(this.uMaxLayers, this._maxLayers);
    if (this.uMaxDevelopment) {
      gl.uniform1i(this.uMaxDevelopment, this._maxDevelopment);
    }
    gl.uniform1i(this.uAssimilationReq, this._assimilationRequiredTicks);

    const checkRestoreDraw = this.restorePhase === 'awaiting_render';
    if (checkRestoreDraw) {
      this.drainGlErrors();
    }
    gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
    if (checkRestoreDraw) {
      try {
        this.assertNoGlError('復旧後の初回描画に失敗しました');
      } catch (err) {
        this.failContextRecovery('[BoardGLRenderer] 復旧後の初回描画に失敗しました:', err);
        return;
      }
    }
  }

  private setInteractionUniforms(): void {
    const gl = this.gl;
    gl.uniform2i(this.uHoverCell, this._hoverX, this._hoverY);
    gl.uniform2i(this.uSelectedCell, this._selectedX, this._selectedY);
    const waveProgress = this.waveA ? (performance.now() - this.waveStart) / 1700 : 0;
    if (waveProgress >= 1 || this._reducedMotion) this.waveA = 0;
    gl.uniform3f(this.uTerritoryWave, this.waveA, this.waveB, waveProgress);
    gl.uniform1ui(this.uHighlightFaction, this._highlightFactionId);
    gl.uniform3f(
      this.uHoverAccent,
      this._hoverAccent[0],
      this._hoverAccent[1],
      this._hoverAccent[2]
    );
  }

  public dispose(): void {
    this.watchRecovery(false);
    this.disposed = true;
    this.rafRunning = false;
    cancelAnimationFrame(this.rafId);
    this.canvas.removeEventListener('webglcontextlost', this.handleContextLost);
    this.canvas.removeEventListener('webglcontextrestored', this.handleContextRestored);
    document.removeEventListener('visibilitychange', this.handleVisibilityChange);
    this.unwatchDevicePixelRatio();
    this.resizeObserver?.disconnect();
    this.resizeObserver = undefined;
    this.pendingUpload = null;
    this.pendingDirtyRects = [];
    this.boardRenderedWaiters = [];
    this.stagingBuf = new Uint8Array(0);
    this.onCssResize = undefined;
    this.onAfterRender = undefined;
    this.onContextLost = undefined;
    this.onContextRestoreFailed = undefined;
    this.onContextRestored = undefined;
    this.onContextRestoreRendered = undefined;
    this.restorePhase = 'idle';
    this.hasExternalAnimation = undefined;
    const gl = this.gl;
    gl.deleteTexture(this.boardTex);
    gl.deleteTexture(this.factionTex);
    gl.deleteTexture(this.paletteTex);
    if (this.devTex) {
      gl.deleteTexture(this.devTex);
    }
    this.lastDevCells = null;
    gl.deleteVertexArray(this.vao);
    gl.deleteProgram(this.program);
  }

  /** 開発度テクスチャ (R8UI) を全量転送する */
  public uploadDevFull(
    devCells: Uint8Array,
    width: number,
    height: number,
    bufferGen?: number
  ): boolean {
    if (this.disposed) return false;
    if (width <= 0 || height <= 0 || devCells.byteLength < width * height) return false;
    // 明示的な全量再同期・コンテキスト復旧は自動再試行の上限を解除する。
    if (!this.renderingFrame) this.devRetryState = 'idle';
    // GL 喪失中でも現行世代の開発度バッファを保持し、復旧時に再転送できるようにする
    this.lastDevCells = devCells;
    this.lastDevWidth = width;
    this.lastDevHeight = height;
    if (bufferGen !== undefined) {
      this.lastDevBufferGen = bufferGen;
    }
    if (this.contextLost || !this.devTex) return false;
    this.pendingDevRects = [];
    this.pendingDevFull = this._overlayMode !== 7 || document.hidden;
    if (this.pendingDevFull) {
      this.committedDevBufferGen = null;
      this.committedDevCells = null;
      return true;
    }
    const gl = this.gl;
    const view =
      devCells.byteLength === width * height ? devCells : devCells.subarray(0, width * height);
    // 共有配列(SAB)の全量転送でも GPU と committedDevCells が必ず同じ不変データになるよう先に退避する
    const snapshot = new Uint8Array(width * height);
    const sequence = developmentSequence(devCells);
    const before = sequence ? Atomics.load(sequence, 0) : 0;
    if (!(before & 1)) snapshot.set(view);
    if (sequence && (before & 1 || Atomics.load(sequence, 0) !== before)) {
      // 書込完了通知で再描画する。復旧処理自体は継続できる。
      this.pendingDevFull = true;
      return true;
    }
    // texImage2D は同寸でもストレージを再定義する。差分転送の通常経路では検査しない。
    const restoring = this.restorePhase !== 'idle';
    gl.activeTexture(gl.TEXTURE0 + 3);
    gl.bindTexture(gl.TEXTURE_2D, this.devTex);
    gl.pixelStorei(gl.UNPACK_ALIGNMENT, 1);
    this.drainGlErrors();
    gl.texImage2D(
      gl.TEXTURE_2D,
      0,
      gl.R8UI,
      width,
      height,
      0,
      gl.RED_INTEGER,
      gl.UNSIGNED_BYTE,
      snapshot
    );
    try {
      this.assertNoGlError('開発度テクスチャの転送に失敗しました');
    } catch (err) {
      this.devTexWidth = 0;
      this.devTexHeight = 0;
      this.committedDevBufferGen = null;
      this.committedDevCells = null;
      this.pendingDevFull = true;
      if (restoring) {
        this.failContextRecovery('[BoardGLRenderer] 開発度テクスチャの復旧転送に失敗しました:', err);
      } else {
        console.error(err);
        // 一度だけ自動再試行し、以降は他のアニメーションでも全量転送しない。
        this.devRetryState = this.devRetryState === 'idle' ? 'scheduled' : 'blocked';
        this.requestRender();
      }
      return false;
    }
    this.devRetryState = 'idle';
    this.devTexWidth = width;
    this.devTexHeight = height;
    // GPU 転送に成功した同一の不変スナップショットをそのまま確定写しとして保持する
    this.committedDevCells = snapshot;
    if (bufferGen !== undefined) {
      this.committedDevBufferGen = bufferGen;
    } else if (this.lastDevBufferGen !== null) {
      this.committedDevBufferGen = this.lastDevBufferGen;
    }
    this.visibleDevRevision++;
    this.devUploadVersion += 1;
    if (this._overlayMode === 7 && !this.renderingFrame) {
      this.requestRender();
    }
    return true;
  }

  /** 開発度テクスチャ (R8UI) の指定矩形を部分転送する */
  public uploadDevSubRect(
    devCells: Uint8Array,
    width: number,
    height: number,
    minX: number,
    minY: number,
    maxX: number,
    maxY: number,
    bufferGen?: number
  ): boolean {
    return this.uploadDevSubRects(devCells, width, height, [{ minX, minY, maxX, maxY }], bufferGen);
  }

  /** 開発度テクスチャの複数小矩形をまとめて部分転送する（疎な差分で全盤面外接矩形転送を回避） */
  public uploadDevSubRects(
    devCells: Uint8Array,
    width: number,
    height: number,
    rects: ReadonlyArray<{ minX: number; minY: number; maxX: number; maxY: number }>,
    bufferGen?: number
  ): boolean {
    if (rects.length === 0) return true;
    if (this.disposed || width <= 0 || height <= 0 || devCells.length < width * height) return false;
    if (this.contextLost || this.lastDevCells !== devCells ||
        this.lastDevWidth !== width || this.lastDevHeight !== height ||
        (bufferGen !== undefined && bufferGen !== this.lastDevBufferGen)) {
      return this.uploadDevFull(devCells, width, height, bufferGen);
    }
    // 未表示中も CPU 正本には差分が適用済み。転送時に最新値を読む。
    if (!this.pendingDevFull) {
      for (const rect of rects) this.pendingDevRects.push(rect);
      if (this.pendingDevRects.length >= 2048) {
        this.pendingDevRects = planUploads(this.pendingDevRects, width, height, 1);
      }
    }
    if (this._overlayMode === 7) this.requestRender();
    return true;
  }

  private flushDevRects(
    devCells: Uint8Array, width: number, height: number, rects: UploadRect[], bufferGen?: number
  ): boolean {
    if (rects.length === 1 && rects[0].minX === 0 && rects[0].minY === 0 &&
        rects[0].maxX === width - 1 && rects[0].maxY === height - 1) {
      return this.uploadDevFull(devCells, width, height, bufferGen);
    }
    const gl = this.gl;
    const checkRestoreDev = this.restorePhase !== 'idle';
    gl.activeTexture(gl.TEXTURE0 + 3);
    gl.bindTexture(gl.TEXTURE_2D, this.devTex);
    gl.pixelStorei(gl.UNPACK_ALIGNMENT, 1);
    if (checkRestoreDev) {
      this.drainGlErrors();
    }
    const sequence = developmentSequence(devCells);
    const before = sequence ? Atomics.load(sequence, 0) : 0;
    if (sequence && ((before & 1) || !canReadDevelopmentRects(devCells, before))) {
      this.pendingDevRects = rects;
      return false;
    }
    // 全矩形を同じ確定版から退避してから GL へ渡す。
    const patches = [];
    for (let i = 0; i < rects.length; i++) {
      const r = rects[i];
      const x0 = Math.max(0, r.minX);
      const y0 = Math.max(0, r.minY);
      const x1 = Math.min(width - 1, r.maxX);
      const y1 = Math.min(height - 1, r.maxY);
      if (x0 > x1 || y0 > y1) continue;
      const rw = x1 - x0 + 1;
      const rh = y1 - y0 + 1;
      const need = rw * rh;
      const sub = new Uint8Array(need);
      for (let row = 0; row < rh; row++) {
        const srcStart = (y0 + row) * width + x0;
        sub.set(devCells.subarray(srcStart, srcStart + rw), row * rw);
      }
      patches.push({ x0, y0, rw, rh, sub });
    }
    if (sequence && Atomics.load(sequence, 0) !== before) {
      this.pendingDevRects = rects;
      return false;
    }
    for (const { x0, y0, rw, rh, sub } of patches) {
      gl.texSubImage2D(
        gl.TEXTURE_2D,
        0,
        x0,
        y0,
        rw,
        rh,
        gl.RED_INTEGER,
        gl.UNSIGNED_BYTE,
        sub
      );
      if (this.committedDevCells && this.committedDevCells.byteLength === width * height) {
        for (let row = 0; row < rh; row++) {
          const dstStart = (y0 + row) * width + x0;
          this.committedDevCells.set(sub.subarray(row * rw, (row + 1) * rw), dstStart);
        }
      }
    }
    if (!patches.length) return true;
    if (checkRestoreDev) {
      try {
        this.assertNoGlError('開発度テクスチャの復旧部分転送に失敗しました');
      } catch (err) {
        this.devTexWidth = 0;
        this.devTexHeight = 0;
        this.committedDevBufferGen = null;
        this.failContextRecovery(
          '[BoardGLRenderer] 開発度テクスチャの復旧部分転送に失敗しました:',
          err
        );
        return false;
      }
    }
    if (bufferGen !== undefined) {
      this.committedDevBufferGen = bufferGen;
    }
    this.devUploadVersion += 1;
    const size = this.getCssSize();
    const { cx, cy, zoom } = this.camera;
    const dx = size.width / (2 * zoom), dy = size.height / (2 * zoom);
    if (rects.some(r => r.minX <= Math.floor(cx + dx) && r.maxX >= Math.floor(cx - dx) &&
        r.minY <= Math.floor(cy + dy) && r.maxY >= Math.floor(cy - dy))) this.visibleDevRevision++;
    if (this._overlayMode === 7 && !this.renderingFrame) {
      this.requestRender();
    }
    return true;
  }
}
