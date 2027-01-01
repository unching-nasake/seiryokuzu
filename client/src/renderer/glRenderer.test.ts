import { handleMultiSelectPointerMove } from '../ui/hooks/canvasInteraction/multiSelectPointer';
import { handleAutoPaintPointerMove } from '../ui/hooks/canvasInteraction/autoPaintPointer';
import { beginMapDevelopment, noteMapDevelopment } from './mapDevelopment';
import { createDevelopmentSync } from '../workers/developmentSync';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { createBoardBuffers } from '../shared/sab';
import { syncNonSabDisplayRulesToBoard } from '../ui/hooks/gameWorkers/useRendererDisplaySync';
import { drawLayerHeatmapValues } from '../ui/overlayRenderer';
import { BoardGLRenderer, subscribeReducedMotion } from './glRenderer';

interface MockGlContext {
  gl: WebGL2RenderingContext;
  texSubImage2D: ReturnType<typeof vi.fn>;
  texImage2D: ReturnType<typeof vi.fn>;
  getError: ReturnType<typeof vi.fn>;
  deleteTexture: ReturnType<typeof vi.fn>;
  deleteVertexArray: ReturnType<typeof vi.fn>;
  deleteProgram: ReturnType<typeof vi.fn>;
  failNextTexCreate: boolean;
  nextTexImageError: number;
  nextTexSubImageError: number;
  nextDrawError: number;
}

function createMockGl(): MockGlContext {
  const deleteTexture = vi.fn();
  const deleteVertexArray = vi.fn();
  const deleteProgram = vi.fn();
  let pendingGlError = 0;
  const state: MockGlContext = {
    gl: null as unknown as WebGL2RenderingContext,
    texSubImage2D: vi.fn(() => {
      if (state.nextTexSubImageError !== 0) {
        pendingGlError = state.nextTexSubImageError;
        state.nextTexSubImageError = 0;
      }
    }),
    texImage2D: vi.fn(() => {
      if (state.nextTexImageError !== 0) {
        pendingGlError = state.nextTexImageError;
        state.nextTexImageError = 0;
      }
    }),
    getError: vi.fn(() => {
      const err = pendingGlError;
      pendingGlError = 0;
      return err;
    }),
    deleteTexture,
    deleteVertexArray,
    deleteProgram,
    failNextTexCreate: false,
    nextTexImageError: 0,
    nextTexSubImageError: 0,
    nextDrawError: 0,
  };
  const { texSubImage2D, texImage2D, getError } = state;

  const glObj = {
    NO_ERROR: 0,
    OUT_OF_MEMORY: 0x0505,
    MAX_RENDERBUFFER_SIZE: 0x84e8,
    FRAMEBUFFER_COMPLETE: 0x8cd5,
    createFramebuffer: vi.fn(() => ({})),
    createRenderbuffer: vi.fn(() => ({})),
    bindFramebuffer: vi.fn(),
    bindRenderbuffer: vi.fn(),
    renderbufferStorage: vi.fn(),
    framebufferRenderbuffer: vi.fn(),
    checkFramebufferStatus: vi.fn(() => 0x8cd5),
    readPixels: vi.fn(),
    deleteRenderbuffer: vi.fn(),
    deleteFramebuffer: vi.fn(),
    MAX_TEXTURE_SIZE: 0x0d33,
    VERTEX_SHADER: 0x8b31,
    FRAGMENT_SHADER: 0x8b30,
    COMPILE_STATUS: 0x8b81,
    LINK_STATUS: 0x8b82,
    TEXTURE0: 0x84c0,
    TEXTURE1: 0x84c1,
    TEXTURE2: 0x84c2,
    TEXTURE_2D: 0x0de1,
    TEXTURE_MIN_FILTER: 0x2801,
    TEXTURE_MAG_FILTER: 0x2800,
    TEXTURE_WRAP_S: 0x2802,
    TEXTURE_WRAP_T: 0x2803,
    NEAREST: 0x2600,
    CLAMP_TO_EDGE: 0x812f,
    UNPACK_ALIGNMENT: 0x0cf5,
    RGBA8UI: 0x8d7c,
    RGBA8: 0x8058,
    RGBA: 0x1908,
    RGBA_INTEGER: 0x8d99,
    UNSIGNED_BYTE: 0x1401,
    TRIANGLE_STRIP: 0x0005,
    drawingBufferWidth: 400,
    drawingBufferHeight: 300,
    getParameter: vi.fn((pname: number) => (pname === 0x0d33 || pname === 0x84e8 ? 2048 : 0)),
    createShader: vi.fn(() => ({})),
    shaderSource: vi.fn(),
    compileShader: vi.fn(),
    getShaderParameter: vi.fn(() => true),
    getShaderInfoLog: vi.fn(() => ''),
    deleteShader: vi.fn(),
    createProgram: vi.fn(() => ({})),
    attachShader: vi.fn(),
    linkProgram: vi.fn(),
    getProgramParameter: vi.fn(() => true),
    getProgramInfoLog: vi.fn(() => ''),
    deleteProgram,
    useProgram: vi.fn(),
    createVertexArray: vi.fn(() => ({})),
    bindVertexArray: vi.fn(),
    deleteVertexArray,
    createTexture: vi.fn(() => (state.failNextTexCreate ? null : {})),
    bindTexture: vi.fn(),
    activeTexture: vi.fn(),
    texParameteri: vi.fn(),
    pixelStorei: vi.fn(),
    texImage2D,
    texSubImage2D,
    deleteTexture,
    getUniformLocation: vi.fn((_prog: unknown, name: string) => name),
    uniform1i: vi.fn(),
    uniform1ui: vi.fn(),
    uniform1f: vi.fn(),
    uniform2f: vi.fn(),
    uniform2i: vi.fn(),
    uniform3f: vi.fn(),
    uniform3fv: vi.fn(),
    viewport: vi.fn(),
    drawArrays: vi.fn(() => {
      if (state.nextDrawError !== 0) {
        pendingGlError = state.nextDrawError;
        state.nextDrawError = 0;
      }
    }),
    getError,
    isContextLost: vi.fn(() => false),
  };

  state.gl = glObj as unknown as WebGL2RenderingContext;
  return state;
}

function createMockCanvas(gl: WebGL2RenderingContext | null) {
  const listeners = new Map<string, Set<(e: Event) => void>>();
  const canvas = {
    width: 0,
    height: 0,
    getContext: vi.fn(() => gl),
    getBoundingClientRect: vi.fn(() => ({ width: 400, height: 300, left: 0, top: 0 })),
    addEventListener: vi.fn((type: string, cb: (e: Event) => void) => {
      let set = listeners.get(type);
      if (!set) {
        set = new Set();
        listeners.set(type, set);
      }
      set.add(cb);
    }),
    removeEventListener: vi.fn((type: string, cb: (e: Event) => void) => {
      listeners.get(type)?.delete(cb);
    }),
  };
  const emit = (type: string) => {
    const event = { preventDefault: vi.fn() } as unknown as Event;
    for (const cb of listeners.get(type) ?? []) {
      cb(event);
    }
    return event;
  };
  return { canvas: canvas as unknown as HTMLCanvasElement, emit, listeners };
}

describe('BoardGLRenderer', () => {
  it('代表色の反映を配列の参照によらずIDと色で照合する', () => {
    const renderer = new BoardGLRenderer(createMockCanvas(createMockGl().gl).canvas, 4);
    const colors = new Map([[1, { color_id: 3 }]]);
    expect(renderer.hasAppliedFactionColors(colors)).toBe(false);
    renderer.updateFactionMetadata([{ id: 1, color_id: 3 }], 0, new Set());
    expect(renderer.hasAppliedFactionColors(colors)).toBe(true);
    colors.set(1, { color_id: 4 });
    expect(renderer.hasAppliedFactionColors(colors)).toBe(false);
    renderer.dispose();
  });

  it.each(['add', 'remove', 'paint', 'erase'])('ブラシ %s の補間は全体表示で区切り、同じ視点では連続する', mode => {
    const renderer = new BoardGLRenderer(createMockCanvas(createMockGl().gl).canvas, 1000, 500);
    Object.assign(renderer.camera, { cx: 10, cy: 10, zoom: 10 });
    const stroke = { active: true, pointerId: 1, mode, lastX: 10, lastY: 10,
      cameraVersion: renderer.cameraVersion, visited: new Set(), lastSoundAt: 0 };
    const touched: number[] = [];
    const batch = (points: {x: number}[]) => { touched.push(...points.map(p => p.x)); return 0; };
    const deps = {
      stateRef: { current: { boardWidth: 1000, boardHeight: 500 } },
      multiSelectToolRef: { current: 'cell' }, multiSelectSpacePanRef: { current: false },
      multiSelectRectDragRef: {}, multiSelectCellStrokeRef: { current: stroke },
      multiSelectCellsRef: { current: new Map() }, addMultiSelectCells: batch, removeMultiSelectCells: batch,
      autoPaintRectTransformRef: {}, autoPaintRectDragRef: {}, autoPaintCellStrokeRef: { current: stroke },
      applyAutoPaintCellStrokeBatch: batch, applyAutoPaintEraseAt: (x: number) => { touched.push(x); return {}; },
    };
    const move = mode === 'add' || mode === 'remove' ? handleMultiSelectPointerMove : handleAutoPaintPointerMove;
    renderer.fitBoard();
    move(deps as never, { pointerId: 1, clientX: 201, clientY: 150 } as PointerEvent, renderer);
    const start = renderer.screenToBoard(201, 150).x;
    expect(touched).toEqual([start]);
    move(deps as never, { pointerId: 1, clientX: 205, clientY: 150 } as PointerEvent, renderer);
    expect(touched).toEqual(Array.from({ length: renderer.screenToBoard(205, 150).x - start + 1 }, (_, i) => start + i));
    renderer.dispose();
  });

  it.each([[844, 390], [390, 844]])('単体版 %d×%d の全体表示は再生バーの実寸に追従する', (width, height) => {
    const { canvas } = createMockCanvas(createMockGl().gl);
    let resize!: () => void;
    vi.stubGlobal('ResizeObserver', class {
      constructor(cb: () => void) { resize = cb; }
      observe() {}
      disconnect() {}
    });
    let barTop = height - 160;
    Object.assign(canvas, {
      getBoundingClientRect: () => ({ width, height, top: 0, left: 0 }),
      closest: () => ({ hasAttribute: () => true, querySelector: (s: string) => s === '.timelapse-bar'
        ? { getBoundingClientRect: () => ({ top: barTop, height: height - barTop - 8 }) } : null }),
    });
    const renderer = new BoardGLRenderer(canvas, 1000, 500);
    for (barTop of [height - 160, height - 52]) {
      resize();
      const { cx, cy, zoom } = renderer.camera;
      expect(zoom).toBeCloseTo(Math.min(width * 0.96 / 1000, (barTop - 8) * 0.97 / 500));
      for (const x of [0, 500, 1000]) {
        expect(width / 2 + (x - cx) * zoom).toBeGreaterThanOrEqual(0);
        expect(width / 2 + (x - cx) * zoom).toBeLessThanOrEqual(width);
      }
      expect(height / 2 - cy * zoom).toBeGreaterThan(0);
      expect(height / 2 + (500 - cy) * zoom).toBeLessThan(barTop);
    }
    renderer.panBy(10, 0);
    const manual = { ...renderer.camera };
    resize();
    expect(renderer.camera).toEqual(manual);
    renderer.dispose();
  });

  it('本体の再生開始後に現れたバーを全体表示時だけ考慮する', () => {
    const { canvas } = createMockCanvas(createMockGl().gl);
    let barTop = 0;
    const bar = { getBoundingClientRect: () => ({ top: barTop, height: 400 - barTop }) };
    Object.assign(canvas, {
      getBoundingClientRect: () => ({ width: 1000, height: 400, left: 0, top: 0 }),
      closest: () => ({ querySelector: (s: string) => s === '.timelapse-bar' && barTop ? bar : null }),
    });
    const r = new BoardGLRenderer(canvas, 500, 500);
    const normal = r.camera.zoom;
    for (barTop of [240, 350]) {
      r.fitBoard();
      expect(r.camera.zoom).toBeLessThan(normal);
      expect(200 + (500 - r.camera.cy) * r.camera.zoom).toBeLessThan(barTop);
    }
    barTop = 0;
    r.fitBoard();
    expect(r.camera.zoom).toBe(normal);
    r.dispose();
  });

  it('CSS幅の変更だけホバー再投影を通知しDPR単独変更は無視する', () => {
    const { canvas } = createMockCanvas(createMockGl().gl);
    let width = 800;
    Object.assign(canvas, { getBoundingClientRect: () => ({ width, height: 400, left: 0, top: 0 }) });
    const renderer = new BoardGLRenderer(canvas, 100);
    renderer.camera.zoom = 10;
    const refresh = vi.fn(() => { renderer.hoverX = renderer.screenToBoard(400, 200).x; });
    renderer.onCssResize = refresh;
    expect(renderer.screenToBoard(400, 200).x).toBe(50);
    width = 1000;
    renderer.resize();
    expect(renderer.hoverX).toBe(40);
    window.devicePixelRatio = 2;
    renderer.resize();
    expect(refresh).toHaveBeenCalledOnce();
    renderer.dispose();
  });

  it('全体表示では固定ヘッダーと操作欄の間に盤面が収まる', () => {
    const { canvas } = createMockCanvas(createMockGl().gl);
    Object.assign(canvas, { closest: () => ({ querySelector: (selector: string) => ({
      getBoundingClientRect: () => selector === '.top-bar'
        ? { bottom: 70, height: 60 } : { top: 255, left: 50, height: 40 },
    }) }) });
    const renderer = new BoardGLRenderer(canvas, 1000);
    const { cy, zoom } = renderer.camera;
    expect(150 - cy * zoom).toBeGreaterThan(70);
    expect(150 + (1000 - cy) * zoom).toBeLessThan(255);
    renderer.dispose();
  });

  let rafQueue: Array<{ id: number; cb: FrameRequestCallback }>;
  let nextRafId: number;

  const flushFrames = (now = 16) => {
    const batch = rafQueue.splice(0, rafQueue.length);
    for (const item of batch) {
      item.cb(now);
    }
  };

  beforeEach(() => {
    rafQueue = [];
    nextRafId = 1;
    vi.stubGlobal('document', {
      hidden: false,
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
    });
    vi.stubGlobal('window', { devicePixelRatio: 1 });
    vi.stubGlobal('ResizeObserver', undefined);
    vi.stubGlobal('requestAnimationFrame', (cb: FrameRequestCallback) => {
      const id = nextRafId++;
      rafQueue.push({ id, cb });
      return id;
    });
    vi.stubGlobal('cancelAnimationFrame', (id: number) => {
      rafQueue = rafQueue.filter((item) => item.id !== id);
    });
  });

  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it.each([true, false])('4001セルの最終要素が届くまで旧版のみを保存できる SAB=%s', sabEnabled => {
    vi.stubGlobal('ImageData', class { data = new Uint8ClampedArray(4); });
    const renderer = new BoardGLRenderer(createMockCanvas(createMockGl().gl).canvas, 100, 50);
    const cells = sabEnabled ? new Uint8Array(new SharedArrayBuffer(5004), 0, 5000) : new Uint8Array(5000);
    const source = { snapshotGen: 1, bufferGen: 1, wsGen: 1, wsConnSeq: 1 };
    const ctx = { ...source, cells, conn: 1 };
    beginMapDevelopment(cells, source);
    noteMapDevelopment(cells, source, true);
    renderer.overlayMode = 7;
    renderer.uploadDevFull(cells, 100, 50, 1);
    const sync = createDevelopmentSync({
      getContext: () => ({ ...source, boardWidth: 100, boardHeight: 50, sabEnabled, devCells: cells }),
      postMessage: () => renderer.uploadDevFull(cells, 100, 50, 1),
    });
    const bytes = new Uint8Array(13 + 4001 * 5);
    const view = new DataView(bytes.buffer);
    view.setBigUint64(1, 1n, true);
    view.setUint32(9, 4001, true);
    for (let i = 0; i <= 4000; i++) {
      view.setUint16(13 + i * 5, i % 100, true);
      view.setUint16(15 + i * 5, Math.floor(i / 100), true);
      bytes[17 + i * 5] = 3;
    }
    sync.handleDiff(bytes.subarray(0, -5));
    renderer.captureNeutralMap(ctx);
    expect(renderer.getCommittedDevCells()?.every(v => !v)).toBe(true);
    sync.handleDiff(bytes);
    renderer.captureNeutralMap(ctx);
    expect(renderer.getCommittedDevCells()?.every((v, i) => v === (i <= 4000 ? 3 : 0))).toBe(true);
    renderer.dispose();
  });

  it('SABの2セル書込途中にモード7へ移っても中間値を公開しない', () => {
    vi.stubGlobal('ImageData', class { data = new Uint8ClampedArray(4); });
    const renderer = new BoardGLRenderer(createMockCanvas(createMockGl().gl).canvas, 2, 1);
    const cells = new Uint8Array(new SharedArrayBuffer(8), 0, 2);
    const gate = new Int32Array(cells.buffer, 4);
    const source = { snapshotGen: 1, bufferGen: 1, wsGen: 1, wsConnSeq: 1 };
    const ctx = { ...source, cells, conn: 1 };
    beginMapDevelopment(cells, source);
    noteMapDevelopment(cells, source, true);
    renderer.uploadDevFull(cells, 2, 1, 1);
    Atomics.add(gate, 0, 1);
    cells[0] = 3;
    renderer.overlayMode = 7;
    flushFrames();
    expect(renderer.getCommittedDevCells()).toBeNull();
    expect(() => renderer.captureNeutralMap(ctx)).toThrow();
    cells[1] = 3;
    Atomics.add(gate, 0, 1);
    renderer.uploadDevSubRect(cells, 2, 1, 0, 0, 1, 0, 1);
    flushFrames();
    expect(renderer.getCommittedDevCells()).toEqual(new Uint8Array([3, 3]));
    renderer.captureNeutralMap(ctx);
    renderer.dispose();
  });

  it('開発度HTTPだけを保留し同寸法再接続でも正本とGPU反映を待つ', async () => {
    vi.stubGlobal('ImageData', class { data = new Uint8ClampedArray(4); });
    const { gl } = createMockGl();
    const renderer = new BoardGLRenderer(createMockCanvas(gl).canvas, 4);
    const cells = new Uint8Array(16);
    for (const conn of [1, 2, 3]) {
      const source = { snapshotGen: conn, bufferGen: 1, wsGen: 1, wsConnSeq: conn };
      const ctx = { ...source, cells, conn };
      beginMapDevelopment(cells, source);
      renderer.overlayMode = 7;
      renderer.uploadDevFull(cells, 4, 4, 1);
      let release!: (res: Response) => void;
      vi.stubGlobal('fetch', () => new Promise<Response>(resolve => { release = resolve; }));
      const sync = createDevelopmentSync({
        getContext: () => ({ ...source, boardWidth: 4, boardHeight: 4, sabEnabled: true, devCells: cells }),
        postMessage: msg => {
          if ((msg as { type: string }).type === 'devSnapshotReady') {
            renderer.uploadDevFull(cells, 4, 4, 1);
            noteMapDevelopment(cells, source, true);
          }
        },
      });
      sync.fetchSnapshot('/dev', 1, conn);
      noteMapDevelopment(cells, { ...source, snapshotGen: conn - 1 }, true);
      expect(() => renderer.captureNeutralMap(ctx)).toThrow();
      renderer.overlayMode = 1;
      expect(renderer.captureNeutralMap().overlayMode).toBe(1);
      renderer.overlayMode = 7;
      if (conn === 3) {
        release(new Response(null, { status: 503 }));
        await Promise.resolve();
        expect(() => renderer.captureNeutralMap(ctx)).toThrow();
      } else {
        release(new Response(new Uint8Array(16).fill(5), { headers: {
          'x-board-width': '4', 'x-board-height': '4', 'x-snapshot-version': '1',
        } }));
        await vi.waitFor(() => expect(renderer.captureNeutralMap(ctx).overlayMode).toBe(7));
        expect(renderer.getCommittedDevCells()?.[0]).toBe(5);
        expect(() => renderer.captureNeutralMap({ ...ctx, conn: conn + 1 })).toThrow();
        noteMapDevelopment(cells, source, false);
        expect(() => renderer.captureNeutralMap(ctx)).toThrow();
        cells.fill(2);
      }
      sync.reset();
    }
    renderer.dispose();
  });

  it('全景保存で外交・操作強調を除き、次のライブ描画に設定を残さない', () => {
    vi.stubGlobal('ImageData', class {
      data = new Uint8ClampedArray(4);
      constructor(public width: number, public height: number) {}
    });
    const { gl } = createMockGl();
    const renderer = new BoardGLRenderer(createMockCanvas(gl).canvas, 100, 50);
    renderer.overlayMode = 5;
    renderer.showGrid = false;
    renderer.showCoreMarker = true;
    renderer.showBorders = false;
    renderer.hoverX = 3;
    renderer.hoverY = 4;
    renderer.highlightFactionId = 9;
    const camera = { ...renderer.camera };
    const result = renderer.captureNeutralMap();
    expect(result).toMatchObject({
      image: { width: 1200, height: 600 }, cam: { cx: 50, cy: 25, zoom: 12 }, overlayMode: 1,
    });
    expect(renderer.camera).toEqual(camera);
    expect(gl.uniform1i).toHaveBeenCalledWith('u_exportMap', 1);
    expect(gl.uniform1i).toHaveBeenCalledWith('u_showGrid', 0);
    expect(gl.uniform1i).toHaveBeenCalledWith('u_showCoreMarker', 1);
    expect(gl.uniform1i).toHaveBeenCalledWith('u_showBorders', 0);
    expect(gl.uniform2i).toHaveBeenCalledWith('u_hoverCell', -1, -1);
    expect(gl.uniform1ui).toHaveBeenCalledWith('u_highlightFaction', 0);
    flushFrames();
    expect(gl.uniform1i).toHaveBeenCalledWith('u_exportMap', 0);
    expect(gl.uniform1i).toHaveBeenCalledWith('u_overlayMode', 5);
    expect(gl.uniform2i).toHaveBeenCalledWith('u_hoverCell', 3, 4);
    expect(gl.uniform1ui).toHaveBeenCalledWith('u_highlightFaction', 9);
    renderer.dispose();
  });

  it('ヒートマップPNG保存は勢力メタデータ未同期でも国境OFFなら成功し、国境ONなら拒否する', () => {
    vi.stubGlobal('ImageData', class {
      data = new Uint8ClampedArray(4);
      constructor(public width: number, public height: number) {}
    });
    const { gl } = createMockGl();
    const renderer = new BoardGLRenderer(createMockCanvas(gl).canvas, 20, 10);
    // retryFactionMetadata を未同期状態にする
    (renderer as unknown as { retryFactionMetadata?: () => void }).retryFactionMetadata = () => {};
    renderer.overlayMode = 2;
    renderer.showBorders = true;
    expect(() => renderer.captureNeutralMap()).toThrow('勢力配色を同期中です');
    renderer.showBorders = false;
    expect(renderer.captureNeutralMap().overlayMode).toBe(2);
    renderer.dispose();
  });

  it.each([1, 2])('PNG確保のOOMが%d回続いても次の保存にエラーを残さない', failures => {
    vi.stubGlobal('ImageData', class { data = new Uint8ClampedArray(4); });
    const { gl, getError } = createMockGl();
    const renderer = new BoardGLRenderer(createMockCanvas(gl).canvas, 4);
    for (let i = 0; i < failures; i++) {
      vi.mocked(gl.renderbufferStorage).mockImplementationOnce(() => {
        getError.mockReturnValueOnce(gl.OUT_OF_MEMORY);
      });
      vi.mocked(gl.checkFramebufferStatus).mockReturnValueOnce(0);
      expect(() => renderer.captureNeutralMap()).toThrow('0x505');
      expect(gl.getError()).toBe(gl.NO_ERROR);
      expect(gl.readPixels).not.toHaveBeenCalled();
      expect(gl.deleteFramebuffer).toHaveBeenCalledTimes(i + 1);
      expect(gl.deleteRenderbuffer).toHaveBeenCalledTimes(i + 1);
    }
    renderer.captureNeutralMap();
    expect(gl.readPixels).toHaveBeenCalledOnce();
    renderer.dispose();
  });

  it('保存先の確保に失敗しても画面の描画先を復元する', () => {
    const { gl } = createMockGl();
    const renderer = new BoardGLRenderer(createMockCanvas(gl).canvas, 1024, 512);
    vi.mocked(gl.checkFramebufferStatus).mockReturnValueOnce(0);
    expect(() => renderer.captureNeutralMap()).toThrow('画像用バッファ');
    expect(gl.renderbufferStorage).toHaveBeenCalledWith(gl.RENDERBUFFER, gl.RGBA8, 2048, 1024);
    expect(gl.bindFramebuffer).toHaveBeenLastCalledWith(gl.FRAMEBUFFER, null);
    expect(gl.viewport).toHaveBeenLastCalledWith(0, 0, 400, 300);
    expect(gl.deleteFramebuffer).toHaveBeenCalledOnce();
    expect(gl.deleteRenderbuffer).toHaveBeenCalledOnce();
    renderer.dispose();
  });

  it('2D 点滅中は盤面の描画要求があるフレームだけ WebGL を更新する', () => {
    const { gl } = createMockGl();
    const renderer = new BoardGLRenderer(createMockCanvas(gl).canvas, 100);
    const overlay = vi.fn();
    renderer.hasExternalAnimation = () => true;
    renderer.onAfterRender = overlay;
    renderer.requestRender();
    flushFrames(0);
    flushFrames(16);
    flushFrames(32);
    expect(overlay).toHaveBeenCalledTimes(3);
    expect(gl.drawArrays).toHaveBeenCalledTimes(1);
    const done = vi.fn();
    renderer.onceBoardRendered(done);
    flushFrames(48);
    expect(done).toHaveBeenCalledOnce();
    expect(gl.drawArrays).toHaveBeenCalledTimes(2);
    renderer.dispose();
  });

  it('勢力色の重複転送を省き同じ配列内の色変更も反映する', () => {
    const mock = createMockGl();
    const renderer = new BoardGLRenderer(createMockCanvas(mock.gl).canvas, 100);
    const factions = [{ id: 2, color_id: 4 }];
    mock.texSubImage2D.mockClear();
    renderer.updateFactionMetadata(factions, 0, new Set());
    renderer.updateFactionMetadata([...factions], 0, new Set());
    factions[0].color_id++;
    renderer.updateFactionMetadata(factions, 0, new Set());
    expect(mock.texSubImage2D).toHaveBeenCalledTimes(2);
    renderer.dispose();
  });

  it('勢力が行境界を跨いで消滅・再利用された場合も関係を消去する', () => {
    const mock = createMockGl();
    const renderer = new BoardGLRenderer(createMockCanvas(mock.gl).canvas, 100);
    const factions = [255, 256, 257].map(id => ({ id, color_id: 3 }));
    renderer.updateFactionMetadata(factions, 255, new Set(), [], undefined,
      [{ suzerain_faction_id: 255, protectorate_faction_id: 256 }]);
    mock.texSubImage2D.mockClear();
    renderer.updateFactionMetadata([], 0, new Set());
    expect(mock.texSubImage2D.mock.calls.map(c => c.slice(2, 6))).toEqual([
      [255, 0, 1, 1], [0, 1, 2, 1],
    ]);
    for (const c of mock.texSubImage2D.mock.calls) expect(c[8].every((v: number) => v === 0)).toBe(true);
    renderer.updateFactionMetadata([factions[1]], 0, new Set());
    expect([...mock.texSubImage2D.mock.calls[2][8]]).toEqual([0, 3, 0, 0]);
    renderer.dispose();
  });

  it('同盟モードだけで加盟勢力に同盟名を表示し、改名・脱退を反映する', () => {
    const { canvas } = createMockCanvas(createMockGl().gl);
    const renderer = new BoardGLRenderer(canvas, 100);
    const alliance = { id: 7, name: '北部同盟', members: [1, 2], color_id: 3 };
    renderer.updateFactionMetadata([], 0, new Set(), [alliance]);
    expect(renderer.activeAllianceLabels).toBeUndefined();
    renderer.overlayMode = 4;
    expect(renderer.activeAllianceLabels?.get(1)).toBe('北部同盟');
    expect(renderer.activeAllianceLabels?.get(2)).toBe('北部同盟');
    expect(renderer.activeAllianceLabels?.get(3)).toBeUndefined();
    renderer.updateFactionMetadata([], 0, new Set(), [
      { ...alliance, name: '北部連合', members: [1] },
    ]);
    expect(renderer.activeAllianceLabels?.get(1)).toBe('北部連合');
    expect(renderer.activeAllianceLabels?.get(2)).toBeUndefined();
    renderer.overlayMode = 5;
    expect(renderer.activeAllianceLabels).toBeUndefined();
    renderer.dispose();
  });

  it('同盟色 0 を未加盟と区別し、脱退後は同盟関係と色を消す', () => {
    const mock = createMockGl();
    const { canvas } = createMockCanvas(mock.gl);
    const renderer = new BoardGLRenderer(canvas, 100);
    const factions = [1, 2, 3, 4].map(id => ({ id, color_id: id } as import('../shared/protocol').FactionSummary));
    mock.texSubImage2D.mockClear();
    renderer.updateFactionMetadata(factions, 1, new Set([3]), [
      { id: 1, name: '同盟', members: [1, 2], color_id: 0 },
    ]);
    const data = mock.texSubImage2D.mock.calls[0][8] as Uint8Array;
    expect([...data.slice(4, 20)]).toEqual([1, 1, 0, 1, 3, 2, 0, 1, 2, 3, 0, 0, 0, 4, 0, 0]);
    renderer.updateFactionMetadata(factions, 1, new Set());
    expect([...data.slice(8, 12)]).toEqual([0, 2, 0, 0]);
    renderer.dispose();
  });

  it('外交メタデータで停戦勢力を relation=4 に設定し、自勢力・戦争・同盟より下位で停戦解除時に再転送する', () => {
    const mock = createMockGl();
    const { canvas } = createMockCanvas(mock.gl);
    const renderer = new BoardGLRenderer(canvas, 100);
    const factions = [1, 2, 3, 4, 5].map(id => ({ id, color_id: id } as import('../shared/protocol').FactionSummary));
    const uploads: Uint8Array[] = [];
    mock.texSubImage2D.mockClear();
    mock.texSubImage2D.mockImplementation((...args: unknown[]) => {
      uploads.push(new Uint8Array(args[8] as Uint8Array));
    });

    renderer.updateFactionMetadata(
      factions,
      1,
      new Set([3]),
      [{ id: 1, name: '同盟', members: [1, 2], color_id: 0 }],
      new Set([1, 2, 3, 4])
    );
    expect(uploads).toHaveLength(1);
    // 1: 自勢力(1), 2: 同盟国(3), 3: 戦争中(2), 4: 停戦中(4), 5: その他(0)
    expect([...uploads[0].slice(4, 24)]).toEqual([
      1, 1, 0, 1,
      3, 2, 0, 1,
      2, 3, 0, 0,
      4, 4, 0, 0,
      0, 5, 0, 0,
    ]);

    // 停戦集合変更で再転送され relation=0 に戻る（再利用バッファではなく2回目の転送スナップショットを検査）
    renderer.updateFactionMetadata(
      factions,
      1,
      new Set([3]),
      [{ id: 1, name: '同盟', members: [1, 2], color_id: 0 }],
      new Set()
    );
    expect(uploads).toHaveLength(2);
    expect(mock.texSubImage2D.mock.calls[1].slice(2, 6)).toEqual([4, 0, 1, 1]);
    expect([...uploads[1]]).toEqual([0, 4, 0, 0]);
    // 1回目のスナップショットは停戦中のまま汚染されていないこと
    expect([...uploads[0].slice(16, 20)]).toEqual([4, 4, 0, 0]);
    renderer.dispose();
  });

  it('通常モードでも描画用の値が同じなら勢力テクスチャを再転送せず、色・外交・表示切替・GL復旧では再転送する', () => {
    const mock = createMockGl();
    const { canvas, emit } = createMockCanvas(mock.gl);
    const renderer = new BoardGLRenderer(canvas, 100);
    const factions = [
      { id: 1, color_id: 2, initial_core_used: 0 },
      { id: 2, color_id: 4, initial_core_used: 1 },
    ] as import('../shared/protocol').FactionSummary[];
    mock.texSubImage2D.mockClear();

    renderer.updateFactionMetadata(factions, 1, new Set([2]));
    expect(mock.texSubImage2D).toHaveBeenCalledTimes(1);

    // 初期中核枠だけ変化しても描画値（関係・色・同盟色）が同じなら転送しない
    const quotaOnlyChanged = [
      { id: 1, color_id: 2, initial_core_used: 5 },
      { id: 2, color_id: 4, initial_core_used: 3 },
    ] as import('../shared/protocol').FactionSummary[];
    renderer.updateFactionMetadata(quotaOnlyChanged, 1, new Set([2]));
    expect(mock.texSubImage2D).toHaveBeenCalledTimes(1);

    // 色変更で転送される
    renderer.updateFactionMetadata(
      [{ id: 1, color_id: 3 }, { id: 2, color_id: 4 }],
      1,
      new Set([2])
    );
    expect(mock.texSubImage2D).toHaveBeenCalledTimes(2);

    // 外交（戦争集合）変更で転送される
    renderer.updateFactionMetadata(
      [{ id: 1, color_id: 3 }, { id: 2, color_id: 4 }],
      1,
      new Set()
    );
    expect(mock.texSubImage2D).toHaveBeenCalledTimes(3);

    // 表示切替（自勢力ID変更）で転送される
    renderer.updateFactionMetadata(
      [{ id: 1, color_id: 3 }, { id: 2, color_id: 4 }],
      2,
      new Set()
    );
    expect(mock.texSubImage2D).toHaveBeenCalledTimes(4);

    // GLコンテキスト復旧時は一括転送され、以後の同一内容では二重転送しない
    const texImageCallsBefore = mock.texImage2D.mock.calls.length;
    emit('webglcontextlost');
    emit('webglcontextrestored');
    expect(mock.texImage2D.mock.calls.length).toBeGreaterThan(texImageCallsBefore);
    mock.texSubImage2D.mockClear();
    renderer.updateFactionMetadata(
      [{ id: 1, color_id: 3 }, { id: 2, color_id: 4 }],
      2,
      new Set()
    );
    expect(mock.texSubImage2D).toHaveBeenCalledTimes(0);

    renderer.dispose();
  });

  it('WebGL2 非対応時と不正盤面サイズを拒否する', () => {
    const { canvas: noGlCanvas } = createMockCanvas(null);
    expect(() => new BoardGLRenderer(noGlCanvas, 100)).toThrow('WebGL2');

    const mock = createMockGl();
    const { canvas } = createMockCanvas(mock.gl);
    expect(() => new BoardGLRenderer(canvas, 0)).toThrow(RangeError);
    expect(() => new BoardGLRenderer(canvas, 2049)).toThrow(RangeError);
  });

  it.each([false, true])('非正方形盤面で疎な更新の転送範囲を保つ SAB=%s', sab => {
    const mock = createMockGl();
    const { canvas, emit } = createMockCanvas(mock.gl);
    const renderer = new BoardGLRenderer(canvas, 1000, 500);
    const gpu = new Uint8Array(sab ? new SharedArrayBuffer(2000000) : new ArrayBuffer(2000000));
    const texture = new Uint8Array(gpu.length);
    // WebGL の行長・読み出し位置を模擬し、転送引数から最終テクスチャを再構築する。
    const gl = mock.gl;
    Object.assign(gl, { UNPACK_ROW_LENGTH: 3314, UNPACK_SKIP_ROWS: 3315, UNPACK_SKIP_PIXELS: 3316 });
    const store = new Map<number, number>();
    vi.mocked(gl.pixelStorei).mockImplementation((key, value) => { store.set(key, Number(value)); });
    mock.texSubImage2D.mockImplementation((...args: unknown[]) => {
      const [x, y, width, height] = args.slice(2, 6) as number[];
      const bytes = args[8] as Uint8Array;
      const stride = store.get(gl.UNPACK_ROW_LENGTH) || width;
      const left = store.get(gl.UNPACK_SKIP_PIXELS) ?? 0;
      const top = store.get(gl.UNPACK_SKIP_ROWS) ?? 0;
      for (let row = 0; row < height; row++) {
        const start = ((top + row) * stride + left) * 4;
        texture.set(bytes.subarray(start, start + width * 4), ((y + row) * 1000 + x) * 4);
      }
    });
    const ctrl = sab ? new Int32Array(new SharedArrayBuffer(8)) : undefined;
    renderer.uploadFullBoard(gpu, 1000, ctrl, 500);
    flushFrames(0);
    for (const n of [2, 64, 65]) {
      mock.texSubImage2D.mockClear();
      for (let j = 0; j < n; j++) {
        const x = 999 - j % 13 * 80;
        const y = 499 - Math.floor(j / 13) * 100;
        gpu.set([n, j, n - j, 1], (y * 1000 + x) * 4);
        renderer.uploadDirtyRect(gpu, x, y, x, y, ctrl);
      }
      flushFrames(n);
      const calls = mock.texSubImage2D.mock.calls;
      expect(calls).toHaveLength(n);
      expect(calls.reduce((a, c) => a + c[4] * c[5], 0)).toBe(n);
      expect(calls.reduce((a, c) => a + c[4] * c[5] * 4, 0)).toBe(n * 4);
      expect(texture.every((byte, i) => byte === gpu[i])).toBe(true);
    }
    renderer.onContextRestored = () => renderer.uploadFullBoard(gpu, 1000, ctrl, 500);
    emit('webglcontextlost');
    texture.fill(0);
    gpu[0] = 77;
    emit('webglcontextrestored');
    flushFrames(100);
    expect(texture.every((byte, i) => byte === gpu[i])).toBe(true);
    renderer.dispose();
  });

  it('50万マスで画面外の10フレームも転送と版確定を続け、パン先に最新値を描く', () => {
    const { gl, texSubImage2D } = createMockGl();
    const renderer = new BoardGLRenderer(createMockCanvas(gl).canvas, 1000, 500);
    const gpu = new Uint8Array(new SharedArrayBuffer(2000000));
    const ctrl = new Int32Array(new SharedArrayBuffer(16));
    renderer.uploadFullBoard(gpu, 1000, ctrl, 500);
    renderer.focusOn(500, 250, 10);
    flushFrames(0);
    texSubImage2D.mockClear();
    const overlay = vi.fn();
    renderer.onAfterRender = overlay;
    let uploaded = 0;
    texSubImage2D.mockImplementation((...args: unknown[]) => {
      if (args[2] === 100 && args[3] === 250) uploaded = (args[8] as Uint8Array)[0];
    });
    const drawn: number[] = [];
    vi.mocked(gl.drawArrays).mockImplementation(() => { drawn.push(uploaded); });
    function update(x: number, seq: number, empty = false) {
      if (!empty) gpu[(250 * 1000 + x) * 4] = seq;
      Atomics.store(ctrl, 0, seq);
      if (renderer.acceptGpuBatch(gpu, ctrl, seq, empty)) {
        renderer.uploadDirtyRect(gpu, x, 250, x, 250, ctrl, seq);
      }
      flushFrames(seq * 8);
      expect(renderer.lastCommittedSabSeq).toBe(seq);
    }
    for (let seq = 2; seq <= 20; seq += 2) update(100, seq);
    expect(texSubImage2D).toHaveBeenCalledTimes(10);
    expect(overlay).toHaveBeenCalledTimes(10);
    expect(drawn).toEqual([]);
    update(0, 22, true);
    expect(rafQueue).toHaveLength(0);
    renderer.requestOverlayFrame();
    flushFrames(180);
    expect(overlay).toHaveBeenCalledTimes(11);
    expect(drawn).toEqual([]);
    renderer.panBy(4000, 0);
    flushFrames(184);
    expect(drawn).toEqual([20]);
    expect(texSubImage2D).toHaveBeenCalledTimes(10);
    // 表示範囲 [80,120) の左隣と中央、縮小時は右端の1 CSS px先も参照する。
    update(79, 24);
    update(100, 26);
    renderer.focusOn(500, 250, 0.5);
    flushFrames(216);
    update(901, 28);
    const done = vi.fn();
    renderer.onceBoardRendered(done);
    update(0, 30);
    expect(done).toHaveBeenCalledOnce();
    update(0, 34);
    expect(drawn).toHaveLength(7);
    renderer.dispose();
  });

  it.each(['戦争', '旧中核'])('画面外の%sでは停止し、移動と差分で再開する', kind => {
    const { canvas } = createMockCanvas(createMockGl().gl);
    const renderer = new BoardGLRenderer(canvas, 2048, 2048);
    const gpu = new Uint8Array(2048 * 2048 * 4);
    const mark = (pos: number) => {
      const offset = (pos * 2048 + pos) * 4;
      if (kind === '戦争') gpu[offset + 2] = 2;
      else gpu[offset + 1] = 7 << 4;
    };
    mark(50);
    renderer.uploadFullBoard(gpu, 2048, undefined, 2048);
    if (kind === '戦争') {
      renderer.updateFactionMetadata([{ id: 2, color_id: 2 } as never], 1, new Set([2]));
    } else renderer.overlayMode = 3;
    renderer.focusOn(500, 500, 4);
    flushFrames();
    expect(rafQueue).toHaveLength(0);
    renderer.focusOn(50, 50, 20);
    flushFrames(16);
    expect(rafQueue).toHaveLength(1);
    renderer.focusOn(500, 500, 4);
    flushFrames(32);
    expect(rafQueue).toHaveLength(0);
    mark(500);
    renderer.uploadDirtyRect(gpu, 500, 500, 500, 500);
    flushFrames(48);
    expect(rafQueue).toHaveLength(1);
    gpu.fill(0, (500 * 2048 + 500) * 4, (500 * 2048 + 501) * 4);
    renderer.uploadDirtyRect(gpu, 500, 500, 500, 500);
    flushFrames(64);
    expect(rafQueue).toHaveLength(0);
    renderer.dispose();
  });
  it('共有盤面で表示中の敵が変われば空区画の判定を更新する', () => {
    const { canvas } = createMockCanvas(createMockGl().gl);
    const renderer = new BoardGLRenderer(canvas, 256, 128);
    const gpu = new Uint8Array(256 * 128 * 4);
    const ctrl = new Int32Array(new SharedArrayBuffer(16));
    gpu[(50 * 256 + 50) * 4 + 2] = 3;
    const factions = [2, 3].map(id => ({ id, color_id: id } as never));
    renderer.uploadFullBoard(gpu, 256, ctrl, 128);
    renderer.focusOn(50, 50, 4);
    renderer.updateFactionMetadata(factions, 1, new Set([2]));
    flushFrames();
    expect(rafQueue).toHaveLength(0);
    renderer.updateFactionMetadata(factions, 1, new Set([3]));
    flushFrames(16);
    expect(rafQueue).toHaveLength(1);
    renderer.dispose();
  });
  it('画面外の選択は消去後に停止し、再入場で点滅する', () => {
    const { canvas } = createMockCanvas(createMockGl().gl);
    const renderer = new BoardGLRenderer(canvas, 1000, 500);
    renderer.focusOn(500, 250, 20);
    renderer.selectedX = 50;
    renderer.selectedY = 50;
    flushFrames();
    expect(rafQueue).toHaveLength(0);
    renderer.focusOn(50, 50, 20);
    flushFrames(32);
    expect(rafQueue).toHaveLength(1);
    renderer.focusOn(500, 250, 20);
    flushFrames(48);
    expect(rafQueue).toHaveLength(0);
    renderer.dispose();
  });

  it('50万マスを先取りした後の遅着通知を転送せず、次の部分更新へ復帰する', () => {
    const mock = createMockGl();
    const { canvas } = createMockCanvas(mock.gl);
    const renderer = new BoardGLRenderer(canvas, 1000, 500);
    const gpu = new Uint8Array(1000 * 500 * 4);
    const ctrl = new Int32Array(new SharedArrayBuffer(16));
    renderer.uploadFullBoard(gpu, 1000, ctrl, 500);
    flushFrames(0);
    mock.texSubImage2D.mockClear();
    Atomics.store(ctrl, 0, 40);
    for (let seq = 4; seq <= 40; seq += 2) {
      expect(renderer.acceptGpuBatch(gpu, ctrl, seq, seq % 4 === 0)).toBe(false);
    }
    expect(mock.texSubImage2D).toHaveBeenCalledTimes(1);
    Atomics.store(ctrl, 0, 42);
    expect(renderer.acceptGpuBatch(gpu, ctrl, 42, false)).toBe(true);
    renderer.uploadDirtyRect(gpu, 0, 0, 0, 0, ctrl, 42);
    flushFrames(16);
    expect(renderer.lastCommittedSabSeq).toBe(42);
    expect(mock.texSubImage2D.mock.calls.at(-1)?.slice(4, 6)).toEqual([1, 1]);
    Atomics.store(ctrl, 0, 2147483646);
    renderer.uploadFullBoard(gpu, 1000, ctrl, 500);
    Atomics.store(ctrl, 0, -2147483648);
    expect(renderer.acceptGpuBatch(gpu, ctrl, -2147483648, true)).toBe(false);
    expect(renderer.lastCommittedSabSeq).toBe(-2147483648);
    expect(renderer.acceptGpuBatch(gpu, ctrl, 2147483646, false)).toBe(false);
    expect(renderer.acceptGpuBatch(gpu.slice(), ctrl, 2147483646, false)).toBe(false);
    renderer.dispose();
  });

  it('空のGPU差分では転送せず、欠落版では全量を同期する', () => {
    const mock = createMockGl();
    const { canvas } = createMockCanvas(mock.gl);
    const renderer = new BoardGLRenderer(canvas, 16);
    const gpu = new Uint8Array(16 * 16 * 4);
    const ctrl = new Int32Array(new SharedArrayBuffer(16));
    renderer.uploadFullBoard(gpu, 16, ctrl, 16);
    flushFrames(0);
    mock.texSubImage2D.mockClear();
    Atomics.store(ctrl, 0, 2);
    expect(renderer.acceptGpuBatch(gpu, ctrl, 2, true)).toBe(false);
    flushFrames(16);
    expect(renderer.lastCommittedSabSeq).toBe(2);
    expect(mock.texSubImage2D).not.toHaveBeenCalled();
    Atomics.store(ctrl, 0, 6);
    expect(renderer.acceptGpuBatch(gpu, ctrl, 6, true)).toBe(false);
    flushFrames(32);
    expect(renderer.lastCommittedSabSeq).toBe(6);
    expect(mock.texSubImage2D).toHaveBeenCalledTimes(1);
    renderer.dispose();
  });

  it('uploadDirtyRect は同一バッファの矩形を最小包含矩形へマージし無効座標を無視する', () => {
    const mock = createMockGl();
    const { canvas } = createMockCanvas(mock.gl);
    const renderer = new BoardGLRenderer(canvas, 100);
    flushFrames(0);
    mock.texSubImage2D.mockClear();

    const gpuTex = new Uint8Array(100 * 100 * 4);
    renderer.uploadDirtyRect(gpuTex, 10, 12, 12, 15);
    renderer.uploadDirtyRect(gpuTex, 8, 14, 20, 18);
    // 範囲外座標・サイズ不一致は無視される
    renderer.uploadDirtyRect(gpuTex, -1, 0, 5, 5);
    renderer.uploadDirtyRect(gpuTex, 10, 10, 100, 10);
    renderer.uploadDirtyRect(new Uint8Array(16), 0, 0, 1, 1);

    flushFrames(16);
    expect(mock.texSubImage2D).toHaveBeenCalledTimes(1);
    const call = mock.texSubImage2D.mock.calls[0];
    expect(call.slice(2, 6)).toEqual([8, 12, 13, 7]); // minX=8, minY=12, width=13, height=7
    renderer.dispose();
  });

  it('uploadDirtyRect は離れた複数矩形を個別転送し密度に応じて集約する', () => {
    const mock = createMockGl();
    const { canvas } = createMockCanvas(mock.gl);
    const renderer = new BoardGLRenderer(canvas, 100);
    flushFrames(0);
    mock.texSubImage2D.mockClear();

    const gpuTex = new Uint8Array(100 * 100 * 4);
    renderer.uploadDirtyRect(gpuTex, 2, 2, 3, 3);
    renderer.uploadDirtyRect(gpuTex, 80, 80, 81, 81);
    flushFrames(16);
    expect(mock.texSubImage2D).toHaveBeenCalledTimes(2);
    expect(mock.texSubImage2D.mock.calls[0].slice(2, 6)).toEqual([2, 2, 2, 2]);
    expect(mock.texSubImage2D.mock.calls[1].slice(2, 6)).toEqual([80, 80, 2, 2]);

    // 同じ行の近接矩形だけをまとめる
    mock.texSubImage2D.mockClear();
    for (let i = 0; i < 65; i++) {
      const rx = (i % 25) * 4;
      const ry = Math.floor(i / 25) * 4;
      renderer.uploadDirtyRect(gpuTex, rx, ry, rx + 1, ry + 1);
    }
    flushFrames(32);
    expect(mock.texSubImage2D).toHaveBeenCalledTimes(3);

    // 累積矩形面積が盤面面積の 75% を超えた場合は全盤面1回アップロードへフォールバックする
    mock.texSubImage2D.mockClear();
    renderer.uploadDirtyRect(gpuTex, 0, 0, 99, 81);
    flushFrames(40);
    expect(mock.texSubImage2D).toHaveBeenCalledTimes(1);
    expect(mock.texSubImage2D.mock.calls[0].slice(2, 6)).toEqual([0, 0, 100, 100]);

    // SAB ctrl 付き・盤面全幅帯の転送でも正しく1回で転送される
    mock.texSubImage2D.mockClear();
    const ctrl = new Int32Array([0]);
    renderer.uploadDirtyRect(gpuTex, 0, 10, 99, 12, ctrl);
    flushFrames(48);
    expect(mock.texSubImage2D).toHaveBeenCalledTimes(1);
    expect(mock.texSubImage2D.mock.calls[0].slice(2, 6)).toEqual([0, 10, 100, 3]);
    renderer.dispose();
  });

  it('復旧待ちの超過を一度通知し、遅れて復元された場合も再描画できる', () => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    const { canvas, emit } = createMockCanvas(createMockGl().gl);
    const renderer = new BoardGLRenderer(canvas, 4);
    const failed = vi.fn();
    const rendered = vi.fn();
    renderer.onContextRestoreFailed = failed;
    renderer.onContextRestoreRendered = rendered;
    renderer.onContextRestored = () => renderer.uploadFullBoard(new Uint8Array(64), 4);
    try {
      emit('webglcontextlost');
      vi.advanceTimersByTime(15000);
      expect(failed).toHaveBeenCalledTimes(1);
      emit('webglcontextrestored');
      flushFrames(16);
      expect(rendered).toHaveBeenCalledOnce();
      emit('webglcontextlost');
      emit('webglcontextrestored');
      flushFrames(32);
      vi.advanceTimersByTime(15000);
      expect(failed).toHaveBeenCalledTimes(1);
      renderer.onContextRestored = () => { throw new Error('転送失敗'); };
      emit('webglcontextlost');
      emit('webglcontextrestored');
      expect(failed).toHaveBeenCalledTimes(2);
    } finally {
      renderer.dispose();
      vi.useRealTimers();
    }
  });
  it('webglcontextlost / webglcontextrestored / 復元失敗 / dispose を正しく処理する', () => {
    const mock = createMockGl();
    const { canvas, emit, listeners } = createMockCanvas(mock.gl);
    const renderer = new BoardGLRenderer(canvas, 50);
    const onLost = vi.fn();
    const onRestored = vi.fn();
    const onRestoreFailed = vi.fn();
    renderer.onContextLost = onLost;
    renderer.onContextRestored = onRestored;
    renderer.onContextRestoreFailed = onRestoreFailed;
    flushFrames(0);

    const ev = emit('webglcontextlost');
    expect(ev.preventDefault).toHaveBeenCalledTimes(1);
    expect(onLost).toHaveBeenCalledTimes(1);

    // ロスト中は uploadDirtyRect を無視する
    mock.texSubImage2D.mockClear();
    const gpuTex = new Uint8Array(50 * 50 * 4);
    renderer.uploadDirtyRect(gpuTex, 1, 1, 2, 2);
    flushFrames(16);
    expect(mock.texSubImage2D).not.toHaveBeenCalled();

    // 正常復元
    emit('webglcontextrestored');
    expect(onRestored).toHaveBeenCalledTimes(1);
    expect(onRestoreFailed).not.toHaveBeenCalled();

    // 復元失敗時
    emit('webglcontextlost');
    mock.failNextTexCreate = true;
    emit('webglcontextrestored');
    expect(onRestoreFailed).toHaveBeenCalledTimes(1);

    renderer.dispose();
    expect(renderer.onContextLost).toBeUndefined();
    expect(renderer.onContextRestoreFailed).toBeUndefined();
    expect(listeners.get('webglcontextlost')?.size ?? 0).toBe(0);
    expect(listeners.get('webglcontextrestored')?.size ?? 0).toBe(0);
    expect(mock.deleteTexture).toHaveBeenCalled();
    expect(mock.deleteProgram).toHaveBeenCalled();
  });

  it('256色パレットテクスチャ (256x1 RGBA8) と海センチネル盤面を初期化し dispose で3枚解放する', () => {
    const mock = createMockGl();
    const { canvas } = createMockCanvas(mock.gl);
    const renderer = new BoardGLRenderer(canvas, 50);
    const boardCall = mock.texImage2D.mock.calls.find(
      (c) => c[2] === 0x8d7c && c[3] === 50 && c[4] === 50
    );
    expect(boardCall).toBeDefined();
    const boardInit = boardCall![8] as Uint8Array;
    expect(boardInit.length).toBe(50 * 50 * 4);
    expect(Array.from(boardInit.slice(0, 4))).toEqual([0, 0, 0xff, 0xff]);

    const paletteCall = mock.texImage2D.mock.calls.find(
      (c) => c[2] === 0x8058 && c[3] === 256 && c[4] === 1
    );
    expect(paletteCall).toBeDefined();
    expect((paletteCall![8] as Uint8Array).length).toBe(256 * 4);

    mock.deleteTexture.mockClear();
    renderer.dispose();
    expect(mock.deleteTexture).toHaveBeenCalledTimes(4);
  });

  it('重ね塗り層数など非標準 overlayMode でも勢力ハイライト・戦争・選択セルの連続点滅描画が継続する', () => {
    const mock = createMockGl();
    const { canvas } = createMockCanvas(mock.gl);
    const renderer = new BoardGLRenderer(canvas, 50);
    flushFrames(16);

    const uniform1i = mock.gl.uniform1i as unknown as ReturnType<typeof vi.fn>;
    const uniform1ui = mock.gl.uniform1ui as unknown as ReturnType<typeof vi.fn>;
    const uniform1f = mock.gl.uniform1f as unknown as ReturnType<typeof vi.fn>;

    const baseNow = performance.now();
    for (const mode of [1, 2, 3, 4] as const) {
      renderer.overlayMode = mode;
      renderer.highlightFactionId = 7;
      uniform1i.mockClear();
      uniform1ui.mockClear();
      uniform1f.mockClear();

      flushFrames(baseNow + 100);
      flushFrames(baseNow + 250);

      expect(uniform1i).toHaveBeenCalledWith('u_overlayMode', mode);
      expect(uniform1ui).toHaveBeenCalledWith('u_highlightFaction', 7);
      const timeCalls = uniform1f.mock.calls.filter((c) => c[0] === 'u_time');
      expect(timeCalls.length).toBeGreaterThanOrEqual(2);
      expect(timeCalls[timeCalls.length - 1][1]).toBeGreaterThan(timeCalls[0][1]);
    }

    // ハイライト解除後、重ね塗り層数モードでも選択セルまたは戦争中勢力があれば連続描画が継続する
    renderer.overlayMode = 2;
    renderer.highlightFactionId = 0;
    renderer.selectedX = 5;
    renderer.selectedY = 6;
    uniform1f.mockClear();
    flushFrames(baseNow + 300);
    flushFrames(baseNow + 420);
    expect(uniform1f.mock.calls.filter((c) => c[0] === 'u_time').length).toBeGreaterThanOrEqual(2);

    renderer.selectedX = -1;
    renderer.selectedY = -1;
    renderer.updateFactionMetadata(
      [{ id: 1, name: '自勢力', color_id: 1, cell_count: 10, core_count: 1 } as never],
      1,
      new Set([2])
    );
    uniform1f.mockClear();
    flushFrames(baseNow + 500);
    flushFrames(baseNow + 620);
    expect(uniform1f.mock.calls.filter((c) => c[0] === 'u_time').length).toBeGreaterThanOrEqual(2);

    // 国境色非表示時は戦争中勢力があっても連続描画を停止し、再表示で再開する
    renderer.overlayMode = 0;
    renderer.showBorders = false;
    flushFrames(baseNow + 900);
    uniform1i.mockClear();
    uniform1f.mockClear();
    flushFrames(baseNow + 1000);
    expect(uniform1f).not.toHaveBeenCalled();

    renderer.showBorders = true;
    flushFrames(baseNow + 1100);
    flushFrames(baseNow + 1220);
    expect(uniform1i).toHaveBeenCalledWith('u_showBorders', 1);
    expect(uniform1f.mock.calls.filter((c) => c[0] === 'u_time').length).toBeGreaterThanOrEqual(2);

    renderer.overlayMode = 4;
    flushFrames(baseNow + 1300);
    uniform1f.mockClear();
    flushFrames(baseNow + 1400);
    expect(uniform1f).not.toHaveBeenCalled();

    renderer.dispose();
  });

  it('50時間稼働相当の経過時刻でも u_time は 4π 周期で折り返され float32 精度劣化を防ぐ', () => {
    const mock = createMockGl();
    const { canvas } = createMockCanvas(mock.gl);
    const renderer = new BoardGLRenderer(canvas, 50);
    const uniform1f = mock.gl.uniform1f as unknown as ReturnType<typeof vi.fn>;

    uniform1f.mockClear();
    flushFrames(180_000_000); // 50時間 = 180,000秒
    const uTimeCall = uniform1f.mock.calls.find((c) => c[0] === 'u_time');
    expect(uTimeCall).toBeDefined();
    const uTimeVal = uTimeCall![1] as number;
    expect(uTimeVal).toBeGreaterThanOrEqual(0);
    expect(uTimeVal).toBeLessThan(4 * Math.PI);

    renderer.dispose();
  });

  it('非正方形盤面 (1000×500) のテクスチャ確保・フィット・uniform2i・部分更新を正しく処理する', () => {
    const mock = createMockGl();
    const { canvas } = createMockCanvas(mock.gl);
    const renderer = new BoardGLRenderer(canvas, 1000, 500);

    expect(renderer.boardWidth).toBe(1000);
    expect(renderer.boardHeight).toBe(500);
    expect(renderer.camera.cx).toBe(500);
    expect(renderer.camera.cy).toBe(250);
    // キャンバス 400×300 に 1000×500 をフィット → 幅基準 (400*0.9)/1000 = 0.36
    expect(renderer.camera.zoom).toBeCloseTo(0.36, 4);

    const boardCall = mock.texImage2D.mock.calls.find(
      (c) => c[2] === 0x8d7c && c[3] === 1000 && c[4] === 500
    );
    expect(boardCall).toBeDefined();

    const uniform2i = mock.gl.uniform2i as unknown as ReturnType<typeof vi.fn>;
    uniform2i.mockClear();
    flushFrames(16);
    expect(uniform2i).toHaveBeenCalledWith('u_boardSize', 1000, 500);

    // 部分更新と範囲外チェック（x=999, y=499 は有効、y=500 は無効）
    mock.texSubImage2D.mockClear();
    const gpuTex = new Uint8Array(1000 * 500 * 4);
    renderer.uploadDirtyRect(gpuTex, 990, 490, 999, 499);
    renderer.uploadDirtyRect(gpuTex, 0, 500, 10, 500);
    flushFrames(32);
    expect(mock.texSubImage2D).toHaveBeenCalledTimes(1);
    expect(mock.texSubImage2D.mock.calls[0].slice(2, 6)).toEqual([990, 490, 10, 10]);

    // フルアップロードも非正方形サイズで動作する
    mock.texSubImage2D.mockClear();
    renderer.uploadFullBoard(gpuTex, 1000, undefined, 500);
    expect(mock.texSubImage2D).toHaveBeenCalledTimes(1);
    expect(mock.texSubImage2D.mock.calls[0].slice(2, 6)).toEqual([0, 0, 1000, 500]);

    mock.texImage2D.mockClear();
    mock.texSubImage2D.mockClear();
    const resized = new Uint8Array(400 * 200 * 4);
    renderer.uploadFullBoard(resized, 400, undefined, 200);
    expect(mock.texImage2D).toHaveBeenCalledTimes(1);
    expect(mock.texImage2D.mock.calls[0][8]).toBe(resized);
    expect(mock.texSubImage2D).not.toHaveBeenCalled();

    renderer.dispose();
  });

  it('全転送・SAB競合・オーバーレイ再試行・連続アニメーションが重なっても1フレームの次回予約と描画は各1回以下', () => {
    const mock = createMockGl();
    const { canvas } = createMockCanvas(mock.gl);
    const renderer = new BoardGLRenderer(canvas, 8, 8);
    const drawArrays = mock.gl.drawArrays as unknown as ReturnType<typeof vi.fn>;

    // 初回フレームを消化
    flushFrames(16);
    expect(rafQueue).toHaveLength(0);

    // 1) SAB 競合 + オーバーレイ再試行 + 連続アニメーションをすべて重ねる
    const gpuTex = new Uint8Array(8 * 8 * 4);
    const ctrl = new Int32Array(2);
    Atomics.store(ctrl, 0, 1); // 奇数 = 書き込み中（SeqLock 競合）
    renderer.selectedX = 2;
    renderer.selectedY = 2; // 連続アニメーション有効
    renderer.onAfterRender = () => {
      // overlayBridge の needsRetryRedraw 相当
      renderer.requestRender();
    };

    renderer.uploadFullBoard(gpuTex, 8, ctrl, 8);
    expect(rafQueue).toHaveLength(1);

    // フレーム1: pendingUpload 再試行も競合 + onAfterRender も requestRender + 連続アニメーション
    drawArrays.mockClear();
    flushFrames(32);
    expect(drawArrays).toHaveBeenCalledTimes(1);
    expect(rafQueue).toHaveLength(1);

    // フレーム2: 書き込み完了で pendingUpload 成功 + onAfterRender も requestRender + 連続アニメーション
    Atomics.store(ctrl, 0, 2);
    drawArrays.mockClear();
    mock.texSubImage2D.mockClear();
    flushFrames(48);
    expect(mock.texSubImage2D).toHaveBeenCalledTimes(1);
    expect(drawArrays).toHaveBeenCalledTimes(1);
    expect(rafQueue).toHaveLength(1);

    // 連続アニメーションとオーバーレイ再試行を止め、pendingUpload 成功だけでは余分な次フレーム予約をしない
    renderer.selectedX = -1;
    renderer.selectedY = -1;
    renderer.onAfterRender = undefined;
    flushFrames(64);
    expect(rafQueue).toHaveLength(0);

    Atomics.store(ctrl, 0, 3);
    renderer.uploadFullBoard(gpuTex, 8, ctrl, 8);
    expect(rafQueue).toHaveLength(1);
    Atomics.store(ctrl, 0, 4);
    drawArrays.mockClear();
    flushFrames(80);
    expect(drawArrays).toHaveBeenCalledTimes(1);
    expect(rafQueue).toHaveLength(0);

    renderer.dispose();
  });

  it('離れた2矩形の部分転送途中にSAB書き込みが入ったら一部だけを反映せず同一世代で揃える', () => {
    const mock = createMockGl();
    const { canvas } = createMockCanvas(mock.gl);
    const renderer = new BoardGLRenderer(canvas, 16, 16);
    flushFrames(16);

    const gpuTex = new Uint8Array(16 * 16 * 4);
    const ctrl = new Int32Array(2);
    Atomics.store(ctrl, 0, 2);

    // 初期世代 2 を確定
    renderer.uploadFullBoard(gpuTex, 16, ctrl, 16);
    expect(renderer.lastCommittedSabSeq).toBe(2);
    flushFrames(32);

    // 離れた2矩形を予約
    gpuTex[(0 * 16 + 0) * 4] = 10;
    gpuTex[(10 * 16 + 10) * 4] = 20;
    renderer.uploadDirtyRect(gpuTex, 0, 0, 1, 1, ctrl);
    renderer.uploadDirtyRect(gpuTex, 10, 10, 11, 11, ctrl);

    // 1つ目の矩形読み取り後に書き込みが入り続けるケース → どちらの矩形も texSubImage2D されない
    const origSubarray = gpuTex.subarray.bind(gpuTex);
    let subarrayCalls = 0;
    vi.spyOn(gpuTex, 'subarray').mockImplementation((begin?: number, end?: number) => {
      subarrayCalls += 1;
      if (subarrayCalls === 2) {
        // 1矩形目の途中で書き込み発生（奇数へ遷移しそのまま）
        Atomics.store(ctrl, 0, 3);
      }
      return origSubarray(begin, end);
    });

    mock.texSubImage2D.mockClear();
    flushFrames(48);
    expect(mock.texSubImage2D).not.toHaveBeenCalled();
    expect(renderer.lastCommittedSabSeq).toBe(2);
    expect(renderer.hasPendingBoardUpload).toBe(true);

    // 次フレームで書き込みが完了し世代 4 になれば、フル再転送で世代 4 が確定する
    vi.restoreAllMocks();
    gpuTex[(0 * 16 + 0) * 4] = 30;
    gpuTex[(10 * 16 + 10) * 4] = 40;
    Atomics.store(ctrl, 0, 4);
    mock.texSubImage2D.mockClear();
    flushFrames(64);
    expect(mock.texSubImage2D).toHaveBeenCalledTimes(1);
    expect(renderer.lastCommittedSabSeq).toBe(4);
    expect(renderer.hasPendingBoardUpload).toBe(false);

    // 途中書き込みが一度だけ起き世代 6 で完了するケース → リトライで両矩形とも世代 6 の値で転送される
    gpuTex[(0 * 16 + 0) * 4] = 50;
    gpuTex[(10 * 16 + 10) * 4] = 60;
    renderer.uploadDirtyRect(gpuTex, 0, 0, 1, 1, ctrl);
    renderer.uploadDirtyRect(gpuTex, 10, 10, 11, 11, ctrl);

    let injectedOnce = false;
    let callIdx = 0;
    vi.spyOn(gpuTex, 'subarray').mockImplementation((begin?: number, end?: number) => {
      callIdx += 1;
      if (!injectedOnce && callIdx === 2) {
        injectedOnce = true;
        // 1矩形目の読み取り後に世代 6 へ更新
        gpuTex[(0 * 16 + 0) * 4] = 77;
        gpuTex[(10 * 16 + 10) * 4] = 88;
        Atomics.store(ctrl, 0, 6);
      }
      return origSubarray(begin, end);
    });

    mock.texSubImage2D.mockClear();
    flushFrames(80);
    expect(mock.texSubImage2D).toHaveBeenCalledTimes(2);
    expect(renderer.lastCommittedSabSeq).toBe(6);
    const firstUploaded = mock.texSubImage2D.mock.calls[0][8] as Uint8Array;
    const secondUploaded = mock.texSubImage2D.mock.calls[1][8] as Uint8Array;
    expect(firstUploaded[0]).toBe(77);
    expect(secondUploaded[0]).toBe(88);

    renderer.dispose();
  });

  it('テクスチャハンドル作成成功後に領域確保だけGLエラーで失敗した場合を初期確保・復元・再確保で検出し、通常描画中は検査しない', () => {
    // 1) 初期確保: createTexture は成功するが texImage2D が OUT_OF_MEMORY を記録 → コンストラクタが失敗し資源を解放
    const initMock = createMockGl();
    initMock.nextTexImageError = 0x0505; // OUT_OF_MEMORY
    const { canvas: initCanvas } = createMockCanvas(initMock.gl);
    expect(() => new BoardGLRenderer(initCanvas, 50)).toThrow(/領域確保/);
    expect(initMock.deleteTexture).toHaveBeenCalled();
    expect(initMock.deleteVertexArray).toHaveBeenCalled();
    expect(initMock.deleteProgram).toHaveBeenCalled();

    // 2) 通常描画中は getError を呼ばない
    const mock = createMockGl();
    const { canvas, emit } = createMockCanvas(mock.gl);
    const renderer = new BoardGLRenderer(canvas, 32);
    const onRestored = vi.fn();
    const onRestoreFailed = vi.fn();
    renderer.onContextRestored = onRestored;
    renderer.onContextRestoreFailed = onRestoreFailed;

    mock.getError.mockClear();
    flushFrames(16);
    const gpuTex = new Uint8Array(32 * 32 * 4);
    renderer.uploadDirtyRect(gpuTex, 0, 0, 2, 2);
    flushFrames(32);
    expect(mock.getError).not.toHaveBeenCalled();

    // 3) コンテキスト復元時: createTexture 成功後に texImage2D が OUT_OF_MEMORY → 復元成功にせず失敗コールバックを呼ぶ
    emit('webglcontextlost');
    mock.nextTexImageError = 0x0505;
    emit('webglcontextrestored');
    expect(onRestored).not.toHaveBeenCalled();
    expect(onRestoreFailed).toHaveBeenCalledTimes(1);

    // 正常復元後は再び操作可能
    emit('webglcontextrestored');
    expect(onRestored).toHaveBeenCalledTimes(1);

    // 4) 再確保 (resizeBoard): texImage2D が OUT_OF_MEMORY → 失敗コールバックを呼び描画を止める
    onRestoreFailed.mockClear();
    mock.nextTexImageError = 0x0505;
    renderer.resizeBoard(64, 64);
    expect(onRestoreFailed).toHaveBeenCalledTimes(1);
    const drawArrays = mock.gl.drawArrays as unknown as ReturnType<typeof vi.fn>;
    drawArrays.mockClear();
    renderer.requestRender();
    flushFrames(48);
    expect(drawArrays).not.toHaveBeenCalled();

    renderer.dispose();
  });

  it.each([true, false])('同寸再接続・失効時は旧開発色と数値を隠す SAB=%s', sab => {
    const { gl } = createMockGl();
    const r = new BoardGLRenderer(createMockCanvas(gl).canvas, 8, 8);
    const cells = sab ? new Uint8Array(new SharedArrayBuffer(68), 0, 64) : new Uint8Array(64);
    const source = { snapshotGen: 1, bufferGen: 1, wsGen: 1, wsConnSeq: 1 };
    r.overlayMode = 7;
    for (const level of [5, 2, 1]) {
      beginMapDevelopment(cells, source);
      r.uploadDevFull(cells, 8, 8, 1);
      flushFrames(16);
      expect(r.isDevTextureReady(8, 8)).toBe(false);
      expect(gl.uniform1i).toHaveBeenCalledWith('u_overlayMode', -1);
      vi.mocked(gl.uniform1i).mockClear();
      cells.fill(level);
      r.uploadDevFull(cells, 8, 8, 1);
      noteMapDevelopment(cells, source, true);
      flushFrames(32);
      expect(gl.uniform1i).toHaveBeenCalledWith('u_overlayMode', 7);
      expect(r.isDevTextureReady(8, 8)).toBe(true);
      expect(r.getCommittedDevCells()?.[0]).toBe(level);
      noteMapDevelopment(cells, source, false);
      expect(r.isDevTextureReady(8, 8)).toBe(false);
      source.wsConnSeq++;
    }
    r.dispose();
  });

  it('勢力色転送失敗後の同一入力も全量再送し成功後だけ適用済みになる', () => {
    const mock = createMockGl();
    const r = new BoardGLRenderer(createMockCanvas(mock.gl).canvas, 4);
    const list = [{ id: 1, color_id: 4 }];
    const rows = new Map([[1, list[0]]]);
    const alliances: [] = [];
    r.overlayMode = 1;
    mock.nextTexSubImageError = 0x0505;
    r.updateFactionMetadata(list, 0, new Set(), alliances);
    expect(r.hasAppliedFactionColors(rows)).toBe(false);
    expect(r.hasAppliedDiplomacy(4, list, alliances)).toBe(false);
    expect(() => r.captureNeutralMap()).toThrow('勢力配色');
    mock.texSubImage2D.mockClear();
    r.retryFailedFactionMetadata();
    expect(mock.texSubImage2D).toHaveBeenCalledTimes(1);
    expect(mock.texSubImage2D.mock.calls[0][8][5]).toBe(4);
    expect(r.hasAppliedFactionColors(rows)).toBe(true);
    expect(r.hasAppliedDiplomacy(4, list, alliances)).toBe(true);
    r.dispose();
  });

  it('建国差分が一覧より先着した時は対象勢力の色反映まで保存を保留する', () => {
    const r = new BoardGLRenderer(createMockCanvas(createMockGl().gl).canvas, 2, 1);
    const gpu = new Uint8Array([1, 1, 1, 0, 1, 1, 0, 0]);
    r.uploadFullBoard(gpu, 2, undefined, 1);
    const rows = new Map([[1, { id: 1, name: 'A', color_id: 3 }]]);
    const ready = () => r.hasBoardFactionMetadata(rows, true) && r.hasAppliedFactionColors(rows);
    r.updateFactionMetadata([...rows.values()], 0, new Set());
    expect(ready()).toBe(true);
    gpu[6] = 2;
    r.uploadFullBoard(gpu, 2, undefined, 1);
    expect(ready()).toBe(false);
    rows.set(2, { id: 2, name: 'B', color_id: 7 });
    expect(ready()).toBe(false);
    r.updateFactionMetadata([...rows.values()], 0, new Set());
    expect(ready()).toBe(true);
    r.dispose();
  });

  it('開発度書込中の復旧は実描画まで待機する', () => {
    const { gl } = createMockGl();
    const { canvas, emit } = createMockCanvas(gl);
    const renderer = new BoardGLRenderer(canvas, 8, 8);
    renderer.overlayMode = 7;
    const dev = new Uint8Array(new SharedArrayBuffer(68), 0, 64);
    const seq = new Int32Array(dev.buffer, 64);
    renderer.uploadDevFull(dev, 8, 8, 1);
    renderer.onContextRestored = () => { renderer.uploadFullBoard(new Uint8Array(256), 8, undefined, 8); };
    const done = renderer.onContextRestoreRendered = vi.fn();
    emit('webglcontextlost');
    Atomics.store(seq, 0, 1);
    emit('webglcontextrestored');
    flushFrames(16);
    expect(gl.drawArrays).not.toHaveBeenCalled();
    expect(done).not.toHaveBeenCalled();
    Atomics.store(seq, 0, 2);
    renderer.uploadDevFull(dev, 8, 8, 1);
    renderer.requestRender();
    flushFrames(32);
    renderer.requestRender();
    flushFrames(48);
    expect(gl.drawArrays).toHaveBeenCalled();
    expect(done).toHaveBeenCalledTimes(1);
    renderer.dispose();
  });

  it('コンテキスト復元時は最新盤面の全量転送と初回描画の完了後にのみ onContextRestoreRendered を呼ぶ', () => {
    const mock = createMockGl();
    const { canvas, emit } = createMockCanvas(mock.gl);
    const renderer = new BoardGLRenderer(canvas, 8, 8);
    flushFrames(16);

    const gpuTex = new Uint8Array(8 * 8 * 4);
    const ctrl = new Int32Array(2);
    Atomics.store(ctrl, 0, 1); // 書き込み中（SeqLock 競合）

    const onRestoreRendered = vi.fn();
    renderer.onContextRestored = () => {
      renderer.uploadFullBoard(gpuTex, 8, ctrl, 8);
    };
    renderer.onContextRestoreRendered = onRestoreRendered;

    emit('webglcontextlost');
    emit('webglcontextrestored');
    // コンテキスト再生成直後はまだ描画完了していない
    expect(onRestoreRendered).not.toHaveBeenCalled();

    // 1フレーム目: pendingUpload が SAB 競合で未完了なので再開しない
    flushFrames(32);
    expect(onRestoreRendered).not.toHaveBeenCalled();
    expect(renderer.hasPendingBoardUpload).toBe(true);

    // 2フレーム目: SAB 書き込み完了後に全量転送＋描画が終わり再開通知が1回だけ走る
    Atomics.store(ctrl, 0, 2);
    flushFrames(48);
    expect(renderer.hasPendingBoardUpload).toBe(false);
    expect(onRestoreRendered).toHaveBeenCalledTimes(1);

    // 追加フレームで二重発火しない
    renderer.requestRender();
    flushFrames(64);
    expect(onRestoreRendered).toHaveBeenCalledTimes(1);

    renderer.dispose();
  });

  it('Aの通知(seq=4)だけ受信しSABにB(seq=6)まで書き込み済みのとき、部分反映でseq=6を確定せず全量再同期でBの色と層数を揃える', () => {
    const mock = createMockGl();
    const { canvas } = createMockCanvas(mock.gl);
    const renderer = new BoardGLRenderer(canvas, 16, 16);
    flushFrames(16);

    const gpuTex = new Uint8Array(16 * 16 * 4);
    const rawCells = new Uint8Array(16 * 16 * 8);
    const ctrl = new Int32Array(2);
    Atomics.store(ctrl, 0, 2);

    // 初期世代 2 を確定（B=(10,10) は層数1）
    const offB = (10 * 16 + 10) * 8;
    rawCells[offB] = 1;
    rawCells[offB + 2] = 1;
    rawCells[offB + 4] = 1;
    renderer.uploadFullBoard(gpuTex, 16, ctrl, 16);
    expect(renderer.lastCommittedSabSeq).toBe(2);
    flushFrames(32);

    // Worker が A (seq=4) に続き B (seq=6, 層数7) まで SAB へ書き込み済みだが、画面側は A (writtenSeq=4) だけ受信
    gpuTex[(0 * 16 + 0) * 4] = 11;
    gpuTex[(10 * 16 + 10) * 4] = 22;
    rawCells[offB + 2] = 7;
    Atomics.store(ctrl, 0, 6);

    renderer.uploadDirtyRect(gpuTex, 0, 0, 1, 1, ctrl, 4);
    mock.texSubImage2D.mockClear();
    flushFrames(48);

    // A だけの部分転送で seq=6 を確定しない（フル再同期へ昇格し、確定世代は 2 のまま）
    expect(mock.texSubImage2D).not.toHaveBeenCalled();
    expect(renderer.lastCommittedSabSeq).toBe(2);
    expect(renderer.hasPendingBoardUpload).toBe(true);

    // 2D 層数オーバーレイも B の世代6の数値を世代2の色へ重ねずリトライを要求する
    const fillText = vi.fn();
    const mock2d = {
      save: vi.fn(),
      restore: vi.fn(),
      fillText,
      strokeText: vi.fn(),
      font: '',
      textAlign: 'center',
      textBaseline: 'middle',
      lineWidth: 1,
      strokeStyle: '',
      fillStyle: '',
    } as unknown as CanvasRenderingContext2D;
    const buf = {
      boardWidth: 16,
      boardHeight: 16,
      sabEnabled: true,
      rawCellsBuffer: rawCells.buffer,
      gpuTexBuffer: gpuTex.buffer,
      rawCells,
      gpuTex,
      ctrl,
    };
    expect(
      drawLayerHeatmapValues(
        mock2d,
        { cx: 10.5, cy: 10.5, zoom: 32 },
        200,
        200,
        buf,
        renderer.lastCommittedSabSeq,
        renderer.hasPendingBoardUpload
      )
    ).toBe(true);
    expect(fillText).not.toHaveBeenCalled();

    // 次フレームで全量再同期が完了し seq=6 が確定すれば、B の色と層数(7)が一致して描画される
    flushFrames(64);
    expect(mock.texSubImage2D).toHaveBeenCalledTimes(1);
    expect(mock.texSubImage2D.mock.calls[0].slice(2, 6)).toEqual([0, 0, 16, 16]);
    expect(renderer.lastCommittedSabSeq).toBe(6);
    expect(renderer.hasPendingBoardUpload).toBe(false);
    expect(
      drawLayerHeatmapValues(
        mock2d,
        { cx: 10.5, cy: 10.5, zoom: 32 },
        200,
        200,
        buf,
        renderer.lastCommittedSabSeq,
        renderer.hasPendingBoardUpload
      )
    ).toBe(false);
    expect(fillText).toHaveBeenCalledWith('7', expect.any(Number), expect.any(Number));

    renderer.dispose();
  });

  it('サイズ変更を伴う全量転送とフレーム内保留再試行でGPU再確保に失敗したとき、未反映世代を確定せず描画・後続通知も止める', () => {
    // 1) 直接 uploadFullBoard でサイズ変更再確保が GL エラー失敗するケース
    const mock1 = createMockGl();
    const { canvas: canvas1 } = createMockCanvas(mock1.gl);
    const r1 = new BoardGLRenderer(canvas1, 8, 8);
    flushFrames(16);

    const onFailed1 = vi.fn();
    const onAfter1 = vi.fn();
    r1.onContextRestoreFailed = onFailed1;
    r1.onAfterRender = onAfter1;

    const ctrl1 = new Int32Array(2);
    Atomics.store(ctrl1, 0, 10);
    mock1.nextTexImageError = 0x0505;
    r1.uploadFullBoard(new Uint8Array(16 * 16 * 4), 16, ctrl1, 16);

    expect(onFailed1).toHaveBeenCalledTimes(1);
    expect(r1.lastCommittedSabSeq).toBeNull();
    const draw1 = mock1.gl.drawArrays as unknown as ReturnType<typeof vi.fn>;
    draw1.mockClear();
    flushFrames(32);
    expect(draw1).not.toHaveBeenCalled();
    expect(onAfter1).not.toHaveBeenCalled();
    r1.dispose();

    // 2) フレーム内の保留再試行 (pendingUpload) でサイズ変更再確保が GL エラー失敗するケース
    const mock2 = createMockGl();
    const { canvas: canvas2 } = createMockCanvas(mock2.gl);
    const r2 = new BoardGLRenderer(canvas2, 8, 8);
    flushFrames(16);

    const onFailed2 = vi.fn();
    const onAfter2 = vi.fn();
    r2.onContextRestoreFailed = onFailed2;
    r2.onAfterRender = onAfter2;

    const ctrl2 = new Int32Array(2);
    Atomics.store(ctrl2, 0, 11); // 奇数: SAB 競合で pendingUpload に積む
    const resizedGpu = new Uint8Array(16 * 16 * 4);
    r2.uploadFullBoard(resizedGpu, 16, ctrl2, 16);
    expect(r2.hasPendingBoardUpload).toBe(true);

    // 競合解消後にフレーム先頭の再試行で OUT_OF_MEMORY 発生
    Atomics.store(ctrl2, 0, 12);
    mock2.nextTexImageError = 0x0505;
    const draw2 = mock2.gl.drawArrays as unknown as ReturnType<typeof vi.fn>;
    draw2.mockClear();
    flushFrames(32);

    expect(onFailed2).toHaveBeenCalledTimes(1);
    expect(r2.lastCommittedSabSeq).toBeNull();
    expect(draw2).not.toHaveBeenCalled();
    expect(onAfter2).not.toHaveBeenCalled();
    expect(rafQueue).toHaveLength(0);
    r2.dispose();
  });

  it('盤面未転送のままでは復旧完了にならず、初回タイムラプス転送・SAB再試行成功・再転送失敗を正しく区別する', () => {
    // 1) 初回タイムラプス転送待ち: onContextRestored 時点で未転送ならフレーム描画後も復旧完了にならない
    const mockTl = createMockGl();
    const { canvas: canvasTl, emit: emitTl } = createMockCanvas(mockTl.gl);
    const rTl = new BoardGLRenderer(canvasTl, 8, 8);
    flushFrames(16);

    const onRestoreRenderedTl = vi.fn();
    rTl.onContextRestored = () => {
      // タイムラプス初回フレーム未着のため uploadFullBoard を呼ばない
    };
    rTl.onContextRestoreRendered = onRestoreRenderedTl;

    emitTl('webglcontextlost');
    emitTl('webglcontextrestored');
    flushFrames(32);
    expect(onRestoreRenderedTl).not.toHaveBeenCalled();

    // 初回タイムラプスフレームが到着して全量転送→描画後に初めて復旧完了になる
    rTl.uploadFullBoard(new Uint8Array(8 * 8 * 4), 8, undefined, 8);
    expect(onRestoreRenderedTl).not.toHaveBeenCalled();
    flushFrames(48);
    expect(onRestoreRenderedTl).toHaveBeenCalledTimes(1);
    rTl.dispose();

    // 2) SAB 再試行後の成功 + 3) 再転送失敗で失敗表示を維持
    const mockFail = createMockGl();
    const { canvas: canvasFail, emit: emitFail } = createMockCanvas(mockFail.gl);
    const rFail = new BoardGLRenderer(canvasFail, 8, 8);
    flushFrames(16);

    const onRestoreRenderedFail = vi.fn();
    const onRestoreFailed = vi.fn();
    const ctrl = new Int32Array(2);
    Atomics.store(ctrl, 0, 1); // 書き込み中で保留にする
    const biggerBoard = new Uint8Array(16 * 16 * 4);
    rFail.onContextRestored = () => {
      rFail.uploadFullBoard(biggerBoard, 16, ctrl, 16);
    };
    rFail.onContextRestoreRendered = onRestoreRenderedFail;
    rFail.onContextRestoreFailed = onRestoreFailed;

    emitFail('webglcontextlost');
    emitFail('webglcontextrestored');
    flushFrames(32);
    expect(onRestoreRenderedFail).not.toHaveBeenCalled();
    expect(onRestoreFailed).not.toHaveBeenCalled();

    // SAB 競合解消後の再転送でサイズ変更 GL エラー → 失敗コールバックを呼び復旧完了にはしない
    Atomics.store(ctrl, 0, 2);
    mockFail.nextTexImageError = 0x0505;
    flushFrames(48);
    expect(onRestoreFailed).toHaveBeenCalledTimes(1);
    expect(onRestoreRenderedFail).not.toHaveBeenCalled();
    expect(rFail.lastCommittedSabSeq).toBeNull();
    rFail.dispose();
  });

  it('ルール先着時の未受信非SABバッファや、転送後・描画前のタイムラプス閉鎖による空再確保では復旧完了にしない', () => {
    const mock = createMockGl();
    const { canvas, emit } = createMockCanvas(mock.gl);
    const renderer = new BoardGLRenderer(canvas, 8, 8);
    flushFrames(16);

    const onRestoreRendered = vi.fn();
    renderer.onContextRestored = () => {
      // 未受信バッファなので uploadFullBoard は呼ばない
    };
    renderer.onContextRestoreRendered = onRestoreRendered;

    emit('webglcontextlost');
    emit('webglcontextrestored');

    // 1) スナップショット未受信 (terrainRev=0) の非SABバッファにルール変更が先着しても全量転送せず復旧完了しない
    const unreceivedBuf = createBoardBuffers(8, 8);
    unreceivedBuf.sabEnabled = false;
    unreceivedBuf.ctrl = undefined;
    expect(syncNonSabDisplayRulesToBoard(unreceivedBuf, renderer, false, 15, 20)).toBe(false);
    flushFrames(32);
    expect(onRestoreRendered).not.toHaveBeenCalled();

    // 2) タイムラプスフレームを転送した直後（描画前）にタイムラプスを閉じて空盤面へ再確保した場合、前の転送は無効化される
    renderer.uploadFullBoard(new Uint8Array(8 * 8 * 4), 8, undefined, 8);
    renderer.resizeBoard(8, 8, true); // closeTimelapse -> reallocateForBoardSize 相当
    flushFrames(48);
    expect(onRestoreRendered).not.toHaveBeenCalled();

    // 3) 現行ライブバッファがスナップショットを受理 (terrainRev=1) した後に転送・描画されると復旧完了になる
    unreceivedBuf.terrainRev = 1;
    expect(syncNonSabDisplayRulesToBoard(unreceivedBuf, renderer, false, 15, 20)).toBe(true);
    flushFrames(64);
    expect(onRestoreRendered).toHaveBeenCalledTimes(1);

    renderer.dispose();
  });

  it('復旧境界の同サイズ texSubImage2D や初回描画がGLエラーで失敗したとき確定世代と復旧状態を進めず、通常描画時は getError を呼ばない', () => {
    // 1) 同サイズ再転送 (texSubImage2D) の GL エラー
    const mock1 = createMockGl();
    const { canvas: canvas1, emit: emit1 } = createMockCanvas(mock1.gl);
    const r1 = new BoardGLRenderer(canvas1, 8, 8);
    flushFrames(16);

    const onRestoreRendered1 = vi.fn();
    const onRestoreFailed1 = vi.fn();
    const ctrl1 = new Int32Array(2);
    Atomics.store(ctrl1, 0, 10);
    r1.onContextRestored = () => {
      mock1.nextTexSubImageError = 0x0505;
      r1.uploadFullBoard(new Uint8Array(8 * 8 * 4), 8, ctrl1, 8);
    };
    r1.onContextRestoreRendered = onRestoreRendered1;
    r1.onContextRestoreFailed = onRestoreFailed1;

    emit1('webglcontextlost');
    emit1('webglcontextrestored');
    flushFrames(32);
    expect(onRestoreFailed1).toHaveBeenCalledTimes(1);
    expect(onRestoreRendered1).not.toHaveBeenCalled();
    expect(r1.lastCommittedSabSeq).toBeNull();
    r1.dispose();

    // 2) 復旧後の初回 drawArrays で GL エラー → 復旧完了にせず失敗コールバックを呼ぶ
    const mock2 = createMockGl();
    const { canvas: canvas2, emit: emit2 } = createMockCanvas(mock2.gl);
    const r2 = new BoardGLRenderer(canvas2, 8, 8);
    flushFrames(16);

    const onRestoreRendered2 = vi.fn();
    const onRestoreFailed2 = vi.fn();
    const onAfter2 = vi.fn();
    r2.onContextRestored = () => {
      r2.uploadFullBoard(new Uint8Array(8 * 8 * 4), 8, undefined, 8);
    };
    r2.onContextRestoreRendered = onRestoreRendered2;
    r2.onContextRestoreFailed = onRestoreFailed2;
    r2.onAfterRender = onAfter2;

    emit2('webglcontextlost');
    emit2('webglcontextrestored');
    mock2.nextDrawError = 0x0505;
    flushFrames(32);
    expect(onRestoreFailed2).toHaveBeenCalledTimes(1);
    expect(onRestoreRendered2).not.toHaveBeenCalled();
    expect(onAfter2).not.toHaveBeenCalled();
    r2.dispose();

    // 3) 通常フレーム（復旧完了後）の同サイズ全量転送と描画では getError を呼ばない
    const mock3 = createMockGl();
    const { canvas: canvas3 } = createMockCanvas(mock3.gl);
    const r3 = new BoardGLRenderer(canvas3, 8, 8);
    flushFrames(16);
    mock3.getError.mockClear();
    r3.uploadFullBoard(new Uint8Array(8 * 8 * 4), 8, undefined, 8);
    flushFrames(32);
    expect(mock3.getError).not.toHaveBeenCalled();
    r3.dispose();
  });

  it('SAB競合でライブ盤面の転送を保留したままタイムラプスへ切り替えても、競合解消だけでは復旧完了にならず初回タイムラプス描画で完了する', () => {
    const mock = createMockGl();
    const { canvas, emit } = createMockCanvas(mock.gl);
    const renderer = new BoardGLRenderer(canvas, 8, 8);
    flushFrames(16);

    const liveGpu = new Uint8Array(8 * 8 * 4);
    const ctrl = new Int32Array(2);
    Atomics.store(ctrl, 0, 1); // 書き込み中（SeqLock 競合）

    const onRestoreRendered = vi.fn();
    renderer.onContextRestored = () => {
      renderer.uploadFullBoard(liveGpu, 8, ctrl, 8);
    };
    renderer.onContextRestoreRendered = onRestoreRendered;

    emit('webglcontextlost');
    emit('webglcontextrestored');
    expect(renderer.hasPendingBoardUpload).toBe(true);

    // 保留全量転送が残った状態でタイムラプスへ切替（openTimelapse 相当）
    renderer.invalidateRestoreUpload();
    expect(renderer.hasPendingBoardUpload).toBe(false);

    // SAB 競合だけ解消してフレームが進んでも、旧ライブ盤面は転送されず復旧完了にならない
    Atomics.store(ctrl, 0, 2);
    mock.texSubImage2D.mockClear();
    flushFrames(32);
    expect(mock.texSubImage2D).not.toHaveBeenCalled();
    expect(onRestoreRendered).not.toHaveBeenCalled();

    // タイムラプスの有効な初回フレームが転送・描画されて初めて復旧完了になる
    const tlGpu = new Uint8Array(8 * 8 * 4);
    renderer.uploadFullBoard(tlGpu, 8, undefined, 8);
    flushFrames(48);
    expect(mock.texSubImage2D).toHaveBeenCalledTimes(1);
    expect(onRestoreRendered).toHaveBeenCalledTimes(1);

    renderer.dispose();
  });

  it('復旧中の初回全量転送成功後に、初回描画前の追加全量転送や差分転送だけが失敗したら世代を確定せず復旧失敗へ進める', () => {
    // 1) 初回全量転送成功後、初回描画前の追加の同サイズ全量転送が GL エラー失敗
    const mock1 = createMockGl();
    const { canvas: canvas1, emit: emit1 } = createMockCanvas(mock1.gl);
    const r1 = new BoardGLRenderer(canvas1, 8, 8);
    flushFrames(16);

    const onRestoreRendered1 = vi.fn();
    const onRestoreFailed1 = vi.fn();
    const ctrl1 = new Int32Array(2);
    const gpu1 = new Uint8Array(8 * 8 * 4);
    Atomics.store(ctrl1, 0, 10);
    r1.onContextRestored = () => {
      r1.uploadFullBoard(gpu1, 8, ctrl1, 8);
    };
    r1.onContextRestoreRendered = onRestoreRendered1;
    r1.onContextRestoreFailed = onRestoreFailed1;

    emit1('webglcontextlost');
    emit1('webglcontextrestored');
    expect(r1.lastCommittedSabSeq).toBe(10);

    // 初回描画前に追加の同サイズ全量転送 (seq=12) が GL エラー
    Atomics.store(ctrl1, 0, 12);
    mock1.nextTexSubImageError = 0x0505;
    r1.uploadFullBoard(gpu1, 8, ctrl1, 8);
    expect(onRestoreFailed1).toHaveBeenCalledTimes(1);
    expect(r1.lastCommittedSabSeq).toBe(10);
    flushFrames(32);
    expect(onRestoreRendered1).not.toHaveBeenCalled();
    r1.dispose();

    // 2) 初回全量転送成功後、初回描画前の差分転送 (flushDirtyRects) が GL エラー失敗
    const mock2 = createMockGl();
    const { canvas: canvas2, emit: emit2 } = createMockCanvas(mock2.gl);
    const r2 = new BoardGLRenderer(canvas2, 8, 8);
    flushFrames(16);

    const onRestoreRendered2 = vi.fn();
    const onRestoreFailed2 = vi.fn();
    const onAfter2 = vi.fn();
    const ctrl2 = new Int32Array(2);
    const gpu2 = new Uint8Array(8 * 8 * 4);
    Atomics.store(ctrl2, 0, 20);
    r2.onContextRestored = () => {
      r2.uploadFullBoard(gpu2, 8, ctrl2, 8);
    };
    r2.onContextRestoreRendered = onRestoreRendered2;
    r2.onContextRestoreFailed = onRestoreFailed2;
    r2.onAfterRender = onAfter2;

    emit2('webglcontextlost');
    emit2('webglcontextrestored');
    expect(r2.lastCommittedSabSeq).toBe(20);

    // 初回描画前に差分 (seq=22) が届き、flushDirtyRects の texSubImage2D で GL エラー
    Atomics.store(ctrl2, 0, 22);
    r2.uploadDirtyRect(gpu2, 0, 0, 1, 1, ctrl2, 22);
    mock2.nextTexSubImageError = 0x0505;
    const draw2 = mock2.gl.drawArrays as unknown as ReturnType<typeof vi.fn>;
    draw2.mockClear();
    flushFrames(32);

    expect(onRestoreFailed2).toHaveBeenCalledTimes(1);
    expect(r2.lastCommittedSabSeq).toBe(20);
    expect(draw2).not.toHaveBeenCalled();
    expect(onAfter2).not.toHaveBeenCalled();
    expect(onRestoreRendered2).not.toHaveBeenCalled();
    r2.dispose();
  });

  it('onceBoardRendered は盤面アップロード再試行完了と描画後まで待機し、コンテキスト喪失で破棄される', () => {
    const mock = createMockGl();
    const { canvas, emit } = createMockCanvas(mock.gl);
    const renderer = new BoardGLRenderer(canvas, 50);

    const gpuTex = new Uint8Array(50 * 50 * 4);
    const ctrl = new Int32Array(new ArrayBuffer(16));
    // SeqLock 書込中（奇数）にして uploadFullBoard を再試行保留にする
    ctrl[0] = 1;
    renderer.uploadFullBoard(gpuTex, 50, ctrl, 50);

    const onRendered = vi.fn();
    renderer.onceBoardRendered(onRendered);

    // まだアップロード未完了のためフレーム描画してもコールバックは呼ばれない
    flushFrames(16);
    expect(onRendered).not.toHaveBeenCalled();

    // SeqLock 解放後のフレームでアップロード完了＋描画され、コールバックが1回だけ呼ばれる
    ctrl[0] = 2;
    flushFrames(32);
    expect(onRendered).toHaveBeenCalledTimes(1);
    flushFrames(48);
    expect(onRendered).toHaveBeenCalledTimes(1);

    // コンテキスト喪失時は待機中のコールバックが破棄される
    const onRenderedLost = vi.fn();
    ctrl[0] = 1;
    renderer.uploadFullBoard(gpuTex, 50, ctrl, 50);
    renderer.onceBoardRendered(onRenderedLost);
    emit('webglcontextlost');
    expect(renderer.isContextLost()).toBe(true);
    ctrl[0] = 2;
    flushFrames(64);
    expect(onRenderedLost).not.toHaveBeenCalled();

    renderer.dispose();
  });

  it('中核表示モード(3)でも旧中核・戦争等の点滅要素がなければ連続描画を停止し、差分での出現/消失に連動して再開/停止する', () => {
    const mock = createMockGl();
    const { canvas } = createMockCanvas(mock.gl);
    const renderer = new BoardGLRenderer(canvas, 16, 16);
    const gpuTex = new Uint8Array(16 * 16 * 4);
    // 初期盤面: 陸地・旧中核なし（state4 = 0, fid = 1）
    for (let i = 0; i < 16 * 16; i++) {
      gpuTex[i * 4] = 1;
      gpuTex[i * 4 + 1] = 0;
      gpuTex[i * 4 + 2] = 1;
      gpuTex[i * 4 + 3] = 0;
    }

    renderer.uploadFullBoard(gpuTex, 16, undefined, 16);
    renderer.overlayMode = 3;
    flushFrames(16);
    expect(rafQueue.length).toBe(0);

    // 1. 差分矩形で最初の旧中核 (state4 = 7) が出現 → 連続 rAF が再開される
    const cellIdx = 3 * 16 + 4;
    gpuTex[cellIdx * 4 + 1] = 7 << 4;
    renderer.uploadDirtyRect(gpuTex, 4, 3, 4, 3);
    flushFrames(32);
    expect(rafQueue.length).toBe(1);

    // 低モーション有効時は旧中核があっても停止する
    renderer.reducedMotion = true;
    flushFrames(48);
    expect(rafQueue.length).toBe(0);

    // 低モーション解除で再び継続する
    renderer.reducedMotion = false;
    flushFrames(64);
    expect(rafQueue.length).toBe(1);

    // 2. 差分矩形で最後の旧中核が消失 (state4 = 0) → 連続 rAF が停止する
    gpuTex[cellIdx * 4 + 1] = 0;
    renderer.uploadDirtyRect(gpuTex, 4, 3, 4, 3);
    flushFrames(80);
    expect(rafQueue.length).toBe(0);

    // 3. 全量更新で旧中核 (state4 = 15: 中核+旧中核) が入ると再開し、無し全量で停止する
    gpuTex[cellIdx * 4 + 1] = 15 << 4;
    renderer.uploadFullBoard(gpuTex, 16, undefined, 16);
    flushFrames(96);
    expect(rafQueue.length).toBe(1);

    gpuTex[cellIdx * 4 + 1] = 0;
    renderer.uploadFullBoard(gpuTex, 16, undefined, 16);
    flushFrames(112);
    expect(rafQueue.length).toBe(0);

    renderer.dispose();
  });

  it('再生フレームで knownHasOldCore を渡した全量転送は oldCore 再走査を行わず、表示モード変更とライブ復帰を維持する', () => {
    const mock = createMockGl();
    const { canvas } = createMockCanvas(mock.gl);
    const renderer = new BoardGLRenderer(canvas, 16, 16);
    const rebuildSpy = vi.spyOn(
      renderer as unknown as { rebuildOldCoreIndex: (data: Uint8Array) => void },
      'rebuildOldCoreIndex'
    );
    const gpuTex = new Uint8Array(16 * 16 * 4);
    const cellIdx = 3 * 16 + 4;

    // 1. 旧中核ありの不変フレーム（knownHasOldCore = true）
    gpuTex[cellIdx * 4 + 1] = 7 << 4;
    renderer.uploadFullBoard(gpuTex, 16, undefined, 16, true);
    expect(rebuildSpy).not.toHaveBeenCalled();
    renderer.overlayMode = 0;
    flushFrames(16);
    expect(rafQueue.length).toBe(0);
    // 再生途中で中核表示モード(3)へ切り替えても再走査なしで点滅継続
    renderer.overlayMode = 3;
    flushFrames(32);
    expect(rafQueue.length).toBe(1);
    expect(rebuildSpy).not.toHaveBeenCalled();

    // 2. 旧中核なしの不変フレーム（knownHasOldCore = false）
    gpuTex[cellIdx * 4 + 1] = 0;
    renderer.uploadFullBoard(gpuTex, 16, undefined, 16, false);
    flushFrames(48);
    expect(rafQueue.length).toBe(0);
    expect(rebuildSpy).not.toHaveBeenCalled();

    // 3. ライブ復帰（knownHasOldCore = undefined）で再走査が有効になり、旧中核を検出して点滅する
    gpuTex[cellIdx * 4 + 1] = 15 << 4;
    renderer.uploadFullBoard(gpuTex, 16, undefined, 16);
    expect(rebuildSpy).toHaveBeenCalledTimes(1);
    flushFrames(64);
    expect(rafQueue.length).toBe(1);

    // ライブ差分更新で旧中核が消えれば停止する
    gpuTex[cellIdx * 4 + 1] = 0;
    renderer.uploadDirtyRect(gpuTex, 4, 3, 4, 3);
    flushFrames(80);
    expect(rafQueue.length).toBe(0);

    renderer.dispose();
  });

  it('開発度はモード7の初回描画で同期し、未変更の再表示時は転送しない', () => {
    const mock = createMockGl();
    const { canvas } = createMockCanvas(mock.gl);
    const renderer = new BoardGLRenderer(canvas, 16);
    const cells = new Uint8Array(256);
    mock.texImage2D.mockClear();
    mock.texSubImage2D.mockClear();
    renderer.uploadDevFull(cells, 16, 16, 1);
    cells[0] = 3;
    renderer.uploadDevSubRect(cells, 16, 16, 0, 0, 0, 0, 1);
    flushFrames();
    expect(mock.texImage2D).not.toHaveBeenCalled();
    renderer.overlayMode = 7;
    flushFrames(32);
    expect(renderer.getCommittedDevCells()?.[0]).toBe(3);
    renderer.overlayMode = 0;
    cells[255] = 5;
    const before = renderer.developmentRevision;
    renderer.uploadDevSubRect(cells, 16, 16, 15, 15, 15, 15, 1);
    expect(renderer.hasPendingDevelopmentUpload).toBe(true);
    expect(renderer.developmentRevision).toBe(before);
    flushFrames(48);
    expect(mock.texSubImage2D).not.toHaveBeenCalled();
    renderer.overlayMode = 7;
    flushFrames(64);
    expect(renderer.hasPendingDevelopmentUpload).toBe(false);
    expect(renderer.developmentRevision).toBeGreaterThan(before);
    expect(renderer.getCommittedDevCells()).toEqual(cells);
    renderer.overlayMode = 0;
    flushFrames(80);
    renderer.overlayMode = 7;
    flushFrames(96);
    expect(mock.texSubImage2D).toHaveBeenCalledTimes(1);
    expect(mock.texImage2D).toHaveBeenCalledTimes(1);
    Object.assign(document, { hidden: true });
    const next = cells.slice();
    next[1] = 9;
    renderer.uploadDevFull(next, 16, 16, 2);
    expect(mock.texImage2D).toHaveBeenCalledTimes(1);
    Object.assign(document, { hidden: false });
    const resume = vi.mocked(document.addEventListener).mock.calls.find(c => c[0] === 'visibilitychange')!;
    (resume[1] as () => void)();
    flushFrames(112);
    expect(renderer.getDevCommittedBufferGen()).toBe(2);
    expect(renderer.getCommittedDevCells()).toEqual(next);
    renderer.dispose();
  });

  it('GL喪失中に同寸バッファBへ切り替えて開発度B(Lv1)を受信すると、復旧後に旧世代A(Lv5)ではなくB(Lv1)を全量転送する', () => {
    const mock = createMockGl();
    const { canvas, emit } = createMockCanvas(mock.gl);
    const renderer = new BoardGLRenderer(canvas, 16, 16);
    renderer.overlayMode = 7;
    flushFrames(16);

    // 世代1 (盤面A): 対象セル Lv5 を転送済み
    const devA = new Uint8Array(16 * 16);
    devA[2 * 16 + 3] = 5;
    expect(renderer.uploadDevFull(devA, 16, 16, 1)).toBe(true);
    expect(renderer.getDevCommittedBufferGen()).toBe(1);

    // GL 喪失
    emit('webglcontextlost');

    // 同寸の世代2 (盤面B) へ切替: 旧世代Aの lastDevCells を無効化
    renderer.invalidateRestoreUpload();
    renderer.resizeBoard(16, 16, true);
    expect(renderer.getDevCommittedBufferGen()).toBeNull();

    // GL 喪失中に B の全量 (Lv1) を受信 → まだ GPU 未転送だが最新世代として保持される
    const devB = new Uint8Array(16 * 16);
    devB[2 * 16 + 3] = 1;
    expect(renderer.uploadDevFull(devB, 16, 16, 2)).toBe(false);

    // GL 復旧: 差分なしでも B の Lv1 が全量転送され、A の Lv5 は出ない
    mock.texImage2D.mockClear();
    emit('webglcontextrestored');
    const r8uiCalls = mock.texImage2D.mock.calls.filter((c) => c[2] === mock.gl.R8UI);
    expect(r8uiCalls.length).toBeGreaterThanOrEqual(1);
    const uploadedData = r8uiCalls[r8uiCalls.length - 1][8] as Uint8Array;
    expect(uploadedData[2 * 16 + 3]).toBe(1);
    expect(renderer.getDevCommittedBufferGen()).toBe(2);

    renderer.dispose();
  });

  it('初回開発度受信がGL喪失中でも、復旧時にそのバッファが全量転送される', () => {
    const mock = createMockGl();
    const { canvas, emit } = createMockCanvas(mock.gl);
    const renderer = new BoardGLRenderer(canvas, 16, 16);
    renderer.overlayMode = 7;
    flushFrames(16);

    emit('webglcontextlost');
    const devFirst = new Uint8Array(16 * 16);
    devFirst[1 * 16 + 1] = 3;
    expect(renderer.uploadDevFull(devFirst, 16, 16, 1)).toBe(false);

    mock.texImage2D.mockClear();
    emit('webglcontextrestored');
    const r8uiCalls = mock.texImage2D.mock.calls.filter((c) => c[2] === mock.gl.R8UI);
    expect(r8uiCalls.length).toBeGreaterThanOrEqual(1);
    const uploadedData = r8uiCalls[r8uiCalls.length - 1][8] as Uint8Array;
    expect(uploadedData[1 * 16 + 1]).toBe(3);
    expect(renderer.getDevCommittedBufferGen()).toBe(1);

    renderer.dispose();
  });

  it('50万セルの連続OOMでは選択アニメーション中も再確保を一度に制限する', () => {
    const mock = createMockGl();
    const r = new BoardGLRenderer(createMockCanvas(mock.gl).canvas, 1000, 500);
    r.overlayMode = 7;
    r.highlightFactionId = 1;
    const dev = new Uint8Array(500000);
    mock.texImage2D.mockClear();
    mock.nextTexImageError = 0x0505;
    expect(r.uploadDevFull(dev, 1000, 500, 1)).toBe(false);
    mock.nextTexImageError = 0x0505;
    for (let frame = 1; frame <= 8; frame++) flushFrames(frame * 16);
    expect(mock.texImage2D).toHaveBeenCalledTimes(2);
    expect(r.isDevTextureReady(1000, 500)).toBe(false);
    expect(r.uploadDevFull(dev, 1000, 500, 1)).toBe(true);
    expect(r.isDevTextureReady(1000, 500)).toBe(true);
    r.dispose();
  });

  it('通常表示の復旧後に初めて開発度を割り当てる際のOOMを検出し再試行する', () => {
    vi.stubGlobal('ImageData', class { data = new Uint8ClampedArray(4); });
    const mock = createMockGl();
    const { canvas, emit } = createMockCanvas(mock.gl);
    const renderer = new BoardGLRenderer(canvas, 4);
    const cells = new Uint8Array(16).fill(4);
    const source = { snapshotGen: 1, bufferGen: 1, wsGen: 1, wsConnSeq: 1 };
    const ctx = { ...source, cells, conn: 1 };
    beginMapDevelopment(cells, source);
    noteMapDevelopment(cells, source, true);
    renderer.uploadDevFull(cells, 4, 4, 1);
    renderer.onContextRestored = () => renderer.uploadFullBoard(new Uint8Array(64), 4, undefined, 4);
    emit('webglcontextlost');
    emit('webglcontextrestored');
    flushFrames();
    renderer.captureNeutralMap();
    const original = mock.texImage2D.getMockImplementation() as (...args: unknown[]) => unknown;
    mock.texImage2D.mockImplementationOnce((...args: unknown[]) => {
      expect(args[2]).toBe(mock.gl.R8UI);
      mock.nextTexImageError = 0x0505;
      return original?.(...args);
    });
    renderer.overlayMode = 7;
    flushFrames(32);
    expect(renderer.getCommittedDevCells()).toBeNull();
    expect(renderer.getDevCommittedBufferGen()).toBeNull();
    expect(renderer.isDevTextureReady(4, 4)).toBe(false);
    expect(() => renderer.captureNeutralMap(ctx)).toThrow();
    flushFrames(48);
    expect(renderer.getCommittedDevCells()).toEqual(cells);
    renderer.captureNeutralMap(ctx);
    renderer.dispose();
  });

  it('復旧時にR8UI開発度テクスチャだけOUT_OF_MEMORYになった場合は復旧完了とせず、再試行成功で寸法と世代を確定する', () => {
    const mock = createMockGl();
    const { canvas, emit } = createMockCanvas(mock.gl);
    const renderer = new BoardGLRenderer(canvas, 16, 16);
    renderer.overlayMode = 7;
    const onRestoreFailed = vi.fn();
    const onRestored = vi.fn();
    renderer.onContextRestoreFailed = onRestoreFailed;
    renderer.onContextRestored = onRestored;
    flushFrames(16);

    const dev = new Uint8Array(16 * 16);
    dev[0] = 4;
    expect(renderer.uploadDevFull(dev, 16, 16, 1)).toBe(true);

    // 通常描画で毎回 getError を呼ばないことを確認
    mock.getError.mockClear();
    flushFrames(32);
    expect(mock.getError).not.toHaveBeenCalled();

    emit('webglcontextlost');

    // 復旧時: R8UI だけ OUT_OF_MEMORY を返す（RGBA 盤面転送と draw は成功する想定）
    const origTexImage2D = mock.texImage2D.getMockImplementation() as
      | ((...args: unknown[]) => unknown)
      | undefined;
    mock.texImage2D.mockImplementation((...args: unknown[]) => {
      if (args[2] === mock.gl.R8UI && args[8] !== null) {
        mock.nextTexImageError = 0x0505; // OUT_OF_MEMORY
      }
      return origTexImage2D?.(...args);
    });
    emit('webglcontextrestored');
    expect(onRestoreFailed).toHaveBeenCalledTimes(1);
    expect(onRestored).not.toHaveBeenCalled();
    expect(renderer.isDevTextureReady(16, 16)).toBe(false);
    expect(renderer.getDevCommittedBufferGen()).toBeNull();

    // 再試行で R8UI が成功すれば復旧完了となり、寸法・世代が確定する
    mock.texImage2D.mockImplementation(origTexImage2D ?? (() => undefined));
    mock.nextTexImageError = 0;
    emit('webglcontextrestored');
    expect(onRestored).toHaveBeenCalledTimes(1);
    expect(renderer.isDevTextureReady(16, 16)).toBe(true);
    expect(renderer.getDevCommittedBufferGen()).toBe(1);

    renderer.dispose();
  });

  it('開発度全量転送中に元SABが3→4へ変化してもGPU転送データとcommittedDevCellsは双方3で一致し、次の差分転送後に双方4になる', () => {
    const mock = createMockGl();
    const { canvas } = createMockCanvas(mock.gl);
    const renderer = new BoardGLRenderer(canvas, 16, 16);
    renderer.overlayMode = 7;
    flushFrames(16);

    const sab = new SharedArrayBuffer(16 * 16);
    const dev = new Uint8Array(sab);
    dev[5] = 3;

    let uploadedFullVal = -1;
    let uploadedSubVal = -1;
    const origTexImage2D = mock.texImage2D.getMockImplementation() as
      | ((...args: unknown[]) => unknown)
      | undefined;
    mock.texImage2D.mockImplementation((...args: unknown[]) => {
      if (args[2] === mock.gl.R8UI && args[8] instanceof Uint8Array) {
        uploadedFullVal = args[8][5];
        // texImage2D 実行中に別スレッドが元 SAB を 3 -> 4 に書き換えた競合を再現
        dev[5] = 4;
      }
      return origTexImage2D?.(...args);
    });
    const origTexSubImage2D = mock.texSubImage2D.getMockImplementation() as
      | ((...args: unknown[]) => unknown)
      | undefined;
    mock.texSubImage2D.mockImplementation((...args: unknown[]) => {
      if (args[8] instanceof Uint8Array) {
        uploadedSubVal = args[8][0];
      }
      return origTexSubImage2D?.(...args);
    });

    expect(renderer.uploadDevFull(dev, 16, 16, 1)).toBe(true);
    expect(uploadedFullVal).toBe(3);
    expect(renderer.getCommittedDevCells()?.[5]).toBe(3);

    // 次の差分転送後は GPU・数字ともに 4 になる
    expect(renderer.uploadDevSubRect(dev, 16, 16, 5, 0, 5, 0, 1)).toBe(true);
    flushFrames(64);
    expect(uploadedSubVal).toBe(4);
    expect(renderer.getCommittedDevCells()?.[5]).toBe(4);

    renderer.dispose();
  });

  it('prefers-reduced-motion の動的変更を購読し、解除時にリスナーを外して継続RAFを軽減設定へ追従させる', () => {
    const listeners = new Set<(ev: MediaQueryListEvent) => void>();
    const origMatchMedia = window.matchMedia;
    const mql = {
      matches: false,
      addEventListener: vi.fn((_type: string, cb: (ev: MediaQueryListEvent) => void) => {
        listeners.add(cb);
      }),
      removeEventListener: vi.fn((_type: string, cb: (ev: MediaQueryListEvent) => void) => {
        listeners.delete(cb);
      }),
    };
    window.matchMedia = vi.fn((query: string) =>
      query === '(prefers-reduced-motion: reduce)'
        ? (mql as unknown as MediaQueryList)
        : ({
            matches: false,
            addEventListener: vi.fn(),
            removeEventListener: vi.fn(),
          } as unknown as MediaQueryList)
    );
    const mock = createMockGl();
    const { canvas } = createMockCanvas(mock.gl);
    const renderer = new BoardGLRenderer(canvas, 16, 16);
    const seen: boolean[] = [];

    try {
      const unsubscribe = subscribeReducedMotion((reduced) => {
        seen.push(reduced);
        renderer.reducedMotion = reduced;
      });
      expect(seen).toEqual([false]);

      // 選択枠の連続アニメーションを有効にする
      renderer.selectedX = 1;
      renderer.selectedY = 1;
      // 1フレームだけ実行して継続RAFが再予約されるか確認する
      const runOneFrame = (ts: number) => {
        const batch = rafQueue.splice(0, rafQueue.length);
        for (const item of batch) item.cb(ts);
      };
      runOneFrame(16);
      expect(rafQueue.length).toBe(1);

      // 表示中に reduced-motion を ON に変更 → 継続RAFが停止する
      for (const cb of listeners) {
        cb({ matches: true } as MediaQueryListEvent);
      }
      expect(seen).toEqual([false, true]);
      runOneFrame(32);
      expect(rafQueue.length).toBe(0);

      // 再度 OFF に戻す → 継続RAFが再開する
      for (const cb of listeners) {
        cb({ matches: false } as MediaQueryListEvent);
      }
      expect(seen).toEqual([false, true, false]);
      runOneFrame(48);
      expect(rafQueue.length).toBe(1);

      // 解除時にリスナーが外れる
      unsubscribe();
      expect(mql.removeEventListener).toHaveBeenCalledTimes(1);
      expect(listeners.size).toBe(0);
    } finally {
      window.matchMedia = origMatchMedia;
      renderer.dispose();
    }
  });
});
