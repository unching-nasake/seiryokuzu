import type { UploadRect } from '../shared/uploadRects';
import { useCallback, useEffect, useRef, useState } from 'preact/hooks';
import { GPU_SEA_FACTION_ID, PALETTE_RGBA_U8 } from '../shared/protocol';
import { sabTrySnapshotRead } from '../shared/sab';

const MINIMAP_SIZE = 132;
const MINIMAP_WIDE_SIZE = 176;
// ミニマップ全体ピクセル再生成の最小間隔（ms）
const MINIMAP_REBUILD_INTERVAL_MS = 150;
// SeqLock 競合時の連続リトライ上限回数と最大バックオフ（ms）
const MAX_SEQ_CONFLICT_RETRIES = 8;
const MAX_SEQ_CONFLICT_DELAY_MS = 2000;

function computeMinimapDimensions(boardWidth: number, boardHeight: number): { width: number; height: number } {
  if (boardWidth <= 0 || boardHeight <= 0 || boardWidth === boardHeight) {
    return { width: MINIMAP_SIZE, height: MINIMAP_SIZE };
  }
  if (boardWidth > boardHeight) {
    return {
      width: MINIMAP_WIDE_SIZE,
      height: Math.max(44, Math.round((MINIMAP_WIDE_SIZE * boardHeight) / boardWidth)),
    };
  }
  return {
    width: Math.max(44, Math.round((MINIMAP_WIDE_SIZE * boardWidth) / boardHeight)),
    height: MINIMAP_WIDE_SIZE,
  };
}

export type MinimapChange = readonly UploadRect[] | 'viewport';

// 順方向と同じ浮動小数演算で、指定セル以上を参照する最初の画素を求める。
export function sampleStart(cell: number, size: number, pixels: number) {
  let lo = 0, hi = pixels;
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    if (Math.floor((mid / pixels) * size) < cell) lo = mid + 1;
    else hi = mid;
  }
  return lo;
}

export interface MinimapProps {
  boardWidth: number;
  boardHeight: number;
  getGpuTex: () => Uint8Array | null;
  getCtrl?: () => Int32Array | undefined;
  getViewport: () => { minX: number; minY: number; maxX: number; maxY: number } | null;
  onJumpTo: (bx: number, by: number) => void;
  subscribeBoardChange: (cb: (change?: MinimapChange) => void) => () => void;
}

export interface MinimapViewportRect {
  x: number;
  y: number;
  w: number;
  h: number;
}

/** 表示範囲と盤面の交差をミニマップ座標へ写像し、枠線がキャンバス内側に収まる矩形を返す */
export function computeMinimapViewportRect(
  vp: { minX: number; minY: number; maxX: number; maxY: number },
  boardW: number,
  boardH: number,
  minimapW: number,
  minimapH: number,
  lineWidth = 1.5
): MinimapViewportRect | null {
  if (boardW <= 0 || boardH <= 0 || minimapW <= 0 || minimapH <= 0) {
    return null;
  }
  const visMinX = Math.max(0, vp.minX);
  const visMinY = Math.max(0, vp.minY);
  const visMaxX = Math.min(boardW, vp.maxX);
  const visMaxY = Math.min(boardH, vp.maxY);
  if (visMaxX <= visMinX || visMaxY <= visMinY) {
    return null;
  }

  const scaleX = minimapW / boardW;
  const scaleY = minimapH / boardH;
  const half = lineWidth * 0.5;
  const left = Math.max(half, visMinX * scaleX);
  const top = Math.max(half, visMinY * scaleY);
  const right = Math.min(minimapW - half, visMaxX * scaleX);
  const bottom = Math.min(minimapH - half, visMaxY * scaleY);
  const w = Math.max(2, right - left);
  const h = Math.max(2, bottom - top);
  const x = Math.min(left, Math.max(half, minimapW - half - w));
  const y = Math.min(top, Math.max(half, minimapH - half - h));
  return { x, y, w, h };
}

/** 盤面全体を俯瞰し、現在表示範囲の確認とジャンプ操作を行うミニマップ */
export function Minimap(props: MinimapProps) {
  const {
    boardWidth: boardW,
    boardHeight: boardH,
    getGpuTex,
    getCtrl,
    getViewport,
    onJumpTo,
    subscribeBoardChange,
  } = props;
  const { width: minimapW, height: minimapH } = computeMinimapDimensions(boardW, boardH);

  // PC幅では展開、モバイル幅(<=768px)では折りたたみを初期状態とし、保存値があれば優先する
  const [collapsed, setCollapsed] = useState<boolean>(() => {
    try {
      const saved = localStorage.getItem('seiryokuzu_minimap_collapsed');
      if (saved === '1') return true;
      if (saved === '0') return false;
    } catch {
      // ignore
    }
    return typeof window !== 'undefined' ? window.innerWidth <= 768 : false;
  });

  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const viewportRef = useRef<HTMLCanvasElement | null>(null);
  const pendingRef = useRef<UploadRect[] | null>(null);
  const sourceRef = useRef<Uint8Array | null>(null);
  const baseImageRef = useRef<ImageData | null>(null);
  const scratchImageRef = useRef<ImageData | null>(null);
  const lastVpRef = useRef<{ minX: number; minY: number; maxX: number; maxY: number } | null>(null);
  const activePointerIdRef = useRef<number | null>(null);
  const collapsedRef = useRef<boolean>(collapsed);
  collapsedRef.current = collapsed;
  const lastRebuildAtRef = useRef<number>(0);
  const rebuildTimerRef = useRef<number | null>(null);
  const rebuildRafRef = useRef<number | null>(null);
  const seqConflictCountRef = useRef<number>(0);
  const getGpuTexRef = useRef(getGpuTex);
  getGpuTexRef.current = getGpuTex;
  const getCtrlRef = useRef(getCtrl);
  getCtrlRef.current = getCtrl;
  const getViewportRef = useRef(getViewport);
  getViewportRef.current = getViewport;

  /** キャッシュ済みベース画像と現在ビューポート枠線をキャンバスへ描画 */
  const drawFrame = useCallback((viewportOnly = false) => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const ctx = canvas.getContext('2d');
    if (!ctx) return;

    if (!viewportOnly) {
      const base = baseImageRef.current;
      if (base && base.width === minimapW && base.height === minimapH) {
        ctx.putImageData(base, 0, 0);
      } else {
        ctx.fillStyle = '#122338';
        ctx.fillRect(0, 0, minimapW, minimapH);
      }
    }
    const frame = viewportRef.current?.getContext('2d');
    if (!frame) return;
    frame.clearRect(0, 0, minimapW, minimapH);
    const vp = getViewportRef.current();
    if (vp) {
      const lineWidth = 1.5;
      const rect = computeMinimapViewportRect(vp, boardW, boardH, minimapW, minimapH, lineWidth);
      if (rect) {
        frame.strokeStyle = 'rgba(248, 250, 252, 0.9)';
        frame.lineWidth = lineWidth;
        frame.strokeRect(rect.x, rect.y, rect.w, rect.h);
      }
    }
  }, [boardW, boardH, minimapW, minimapH]);

  /** 予約済みのミニマップ再生成タイマーおよび rAF を解除 */
  const clearRebuildSchedule = useCallback(() => {
    if (rebuildTimerRef.current !== null) {
      window.clearTimeout(rebuildTimerRef.current);
      rebuildTimerRef.current = null;
    }
    if (rebuildRafRef.current !== null) {
      window.cancelAnimationFrame(rebuildRafRef.current);
      rebuildRafRef.current = null;
    }
  }, []);

  /** オフスクリーン ImageData の再生成をスロットル＋rAF で予約 */
  const scheduleRebuild = useCallback(
    (immediate = false, minDelayMs = 0) => {
      if (collapsedRef.current) return;
      if (rebuildTimerRef.current !== null || rebuildRafRef.current !== null) return;

      const runInRaf = () => {
        rebuildRafRef.current = window.requestAnimationFrame(() => {
          rebuildRafRef.current = null;
          if (collapsedRef.current) return;

          const gpuTex = getGpuTexRef.current();
          if (!gpuTex || boardW <= 0 || boardH <= 0 || gpuTex.byteLength < boardW * boardH * 4) {
            baseImageRef.current = null;
            drawFrame();
            return;
          }

          let img = scratchImageRef.current;
          if (!img || img.width !== minimapW || img.height !== minimapH) {
            img = new ImageData(minimapW, minimapH);
          }
          scratchImageRef.current = img;
          const data = img.data;
          const base = baseImageRef.current;
          const dirty = sourceRef.current === gpuTex && base ? pendingRef.current : null;
          const regions = dirty ?? [{ minX: 0, minY: 0, maxX: boardW - 1, maxY: boardH - 1 }];
          if (dirty && base) data.set(base.data);
          let changed = !dirty;
          const ctrl = getCtrlRef.current?.();

          // SAB 有効時は非ブロッキングで少数回のみ SeqLock 読み取りを試行し、競合時はスロットル／バックオフ付きで再試行する
          const res = sabTrySnapshotRead(
            ctrl,
            () => {
              for (const r of regions) {
                const left = sampleStart(r.minX, boardW, minimapW);
                const right = sampleStart(r.maxX + 1, boardW, minimapW);
                const top = sampleStart(r.minY, boardH, minimapH);
                const bottom = sampleStart(r.maxY + 1, boardH, minimapH);
                for (let py = top; py < bottom; py++) {
                  const by = Math.floor((py / minimapH) * boardH);
                  const rowOffset = by * boardW;
                  for (let px = left; px < right; px++) {
                    const bx = Math.floor((px / minimapW) * boardW);
                    const off = (rowOffset + bx) * 4;

                    const colorId = gpuTex[off];
                    const facLo = gpuTex[off + 2];
                    const facHi = gpuTex[off + 3];
                    const fid = facLo | (facHi << 8);
                    const isSea = fid === GPU_SEA_FACTION_ID;

                    const dst = (py * minimapW + px) * 4;
                    if (isSea) {
                      // 海色 #122338
                      data[dst + 0] = 18;
                      data[dst + 1] = 35;
                      data[dst + 2] = 56;
                    } else if (fid === 0) {
                      // 空き陸地色
                      data[dst + 0] = 203;
                      data[dst + 1] = 184;
                      data[dst + 2] = 148;
                    } else {
                      // 勢力所有マス色
                      const pOff = colorId * 4;
                      data[dst + 0] = PALETTE_RGBA_U8[pOff + 0];
                      data[dst + 1] = PALETTE_RGBA_U8[pOff + 1];
                      data[dst + 2] = PALETTE_RGBA_U8[pOff + 2];
                    }
                    data[dst + 3] = 255;
                    if (!changed && base) {
                      changed = data[dst] !== base.data[dst] || data[dst + 1] !== base.data[dst + 1] ||
                        data[dst + 2] !== base.data[dst + 2];
                    }
                  }
                }
              }
            },
            2
          );

          if (!res.ok) {
            pendingRef.current = null;
            // 書き込みと競合したため既存キャッシュを保持し、現在時刻を更新した上でスロットル＋バックオフ再試行
            lastRebuildAtRef.current = performance.now();
            const failures = ++seqConflictCountRef.current;
            if (failures <= MAX_SEQ_CONFLICT_RETRIES) {
              const retryDelay = Math.min(
                MAX_SEQ_CONFLICT_DELAY_MS,
                MINIMAP_REBUILD_INTERVAL_MS * Math.pow(2, failures - 1)
              );
              scheduleRebuild(false, retryDelay);
            }
            return;
          }

          seqConflictCountRef.current = 0;
          sourceRef.current = gpuTex;
          pendingRef.current = [];
          lastRebuildAtRef.current = performance.now();
          if (!changed) return;
          scratchImageRef.current = baseImageRef.current;
          baseImageRef.current = img;
          drawFrame();
        });
      };

      const elapsed = performance.now() - lastRebuildAtRef.current;
      if (minDelayMs > 0) {
        const wait = Math.max(minDelayMs, MINIMAP_REBUILD_INTERVAL_MS - elapsed);
        rebuildTimerRef.current = window.setTimeout(() => {
          rebuildTimerRef.current = null;
          if (!collapsedRef.current) {
            runInRaf();
          }
        }, wait);
      } else if (immediate || baseImageRef.current === null || elapsed >= MINIMAP_REBUILD_INTERVAL_MS) {
        runInRaf();
      } else {
        const wait = Math.max(0, MINIMAP_REBUILD_INTERVAL_MS - elapsed);
        rebuildTimerRef.current = window.setTimeout(() => {
          rebuildTimerRef.current = null;
          if (!collapsedRef.current) {
            runInRaf();
          }
        }, wait);
      }
    },
    [boardW, boardH, minimapW, minimapH, drawFrame]
  );

  // 展開状態・盤面サイズ変化時およびアンマウント時の初期化とクリーンアップ
  useEffect(() => {
    clearRebuildSchedule();
    seqConflictCountRef.current = 0;
    baseImageRef.current = null;
    scratchImageRef.current = null;
    pendingRef.current = null;
    sourceRef.current = null;
    if (collapsed) {
      activePointerIdRef.current = null;
      return;
    }
    lastVpRef.current = null;
    lastRebuildAtRef.current = 0;
    scheduleRebuild(true);
    return () => {
      clearRebuildSchedule();
      activePointerIdRef.current = null;
    };
  }, [collapsed, boardW, boardH, clearRebuildSchedule, scheduleRebuild]);

  // 盤面差分通知時は再レンダリングを伴わずスロットル付きでミニマップ再生成を予約
  useEffect(() => {
    return subscribeBoardChange(change => {
      if (collapsedRef.current || change === 'viewport') return;
      const pending = pendingRef.current;
      if (!change || !pending || pending.length + change.length > 1024) pendingRef.current = null;
      else pending.push(...change);
      seqConflictCountRef.current = 0;
      scheduleRebuild(false);
    });
  }, [subscribeBoardChange, scheduleRebuild]);

  // 盤面の描画完了通知でビューポート変化時だけ枠線を再描画する（非表示タブ時はスキップ）
  useEffect(() => {
    if (collapsed) return;
    lastVpRef.current = getViewportRef.current();
    drawFrame();
    const syncViewportFrame = () => {
      if (typeof document !== 'undefined' && document.hidden) return;
      const vp = getViewportRef.current();
      const prev = lastVpRef.current;
      if (
        vp &&
        prev &&
        Math.abs(vp.minX - prev.minX) < 0.01 &&
        Math.abs(vp.minY - prev.minY) < 0.01 &&
        Math.abs(vp.maxX - prev.maxX) < 0.01 &&
        Math.abs(vp.maxY - prev.maxY) < 0.01
      ) {
        return;
      }
      lastVpRef.current = vp ? { ...vp } : null;
      drawFrame(true);
    };
    const unsubscribe = subscribeBoardChange(change => {
      if (change === 'viewport') syncViewportFrame();
    });
    const onVisibilityChange = () => {
      if (!document.hidden) {
        syncViewportFrame();
      }
    };
    if (typeof document !== 'undefined') {
      document.addEventListener('visibilitychange', onVisibilityChange);
    }
    return () => {
      unsubscribe();
      if (typeof document !== 'undefined') {
        document.removeEventListener('visibilitychange', onVisibilityChange);
      }
    };
  }, [collapsed, drawFrame, subscribeBoardChange]);

  const jumpFromPointer = (e: PointerEvent & { currentTarget: HTMLCanvasElement }) => {
    if (boardW <= 0 || boardH <= 0) return;
    const rect = e.currentTarget.getBoundingClientRect();
    if (rect.width <= 0 || rect.height <= 0) return;
    const nx = Math.min(1, Math.max(0, (e.clientX - rect.left) / rect.width));
    const ny = Math.min(1, Math.max(0, (e.clientY - rect.top) / rect.height));
    onJumpTo(nx * boardW, ny * boardH);
  };

  const handlePointerDown = (e: PointerEvent & { currentTarget: HTMLCanvasElement }) => {
    // マウス操作時は主ボタン（左クリック）のみを受け付ける
    if (e.pointerType === 'mouse' && e.button !== 0) return;
    // すでに別のポインターでドラッグ中ならマルチタッチ混線を防ぐため無視
    if (activePointerIdRef.current !== null && activePointerIdRef.current !== e.pointerId) return;

    e.preventDefault();
    try {
      e.currentTarget.setPointerCapture(e.pointerId);
      // キャプチャに成功した場合のみドラッグ追跡状態へ移行
      activePointerIdRef.current = e.pointerId;
    } catch {
      // キャプチャ失敗時は張り付き防止のためドラッグ状態へ移行せず単発ジャンプのみ実行
    }
    jumpFromPointer(e);
  };

  const handlePointerMove = (e: PointerEvent & { currentTarget: HTMLCanvasElement }) => {
    if (activePointerIdRef.current !== e.pointerId) return;
    if (e.pointerType === 'mouse' && (e.buttons & 1) === 0) {
      activePointerIdRef.current = null;
      return;
    }
    jumpFromPointer(e);
  };

  const handlePointerEnd = (e: PointerEvent & { currentTarget: HTMLCanvasElement }) => {
    if (activePointerIdRef.current !== e.pointerId) return;
    activePointerIdRef.current = null;
    try {
      if (e.currentTarget.hasPointerCapture(e.pointerId)) {
        e.currentTarget.releasePointerCapture(e.pointerId);
      }
    } catch {
      // 既にキャプチャが解放されている場合等の例外は無視
    }
  };

  return (
    <div class={`minimap-wrap${collapsed ? ' collapsed' : ''}`}>
      <div class="minimap-header">
        <span>ミニマップ</span>
        <button
          type="button"
          class="btn btn-sm"
          aria-label={collapsed ? 'ミニマップを展開' : 'ミニマップを折りたたむ'}
          aria-expanded={!collapsed}
          onClick={() =>
            setCollapsed((v) => {
              const next = !v;
              try {
                localStorage.setItem('seiryokuzu_minimap_collapsed', next ? '1' : '0');
              } catch {
                // ignore
              }
              return next;
            })
          }
        >
          {collapsed ? '▲' : '▼'}
        </button>
      </div>
      {!collapsed && (
        <div style={{ position: 'relative' }}>
          <canvas
            ref={canvasRef}
            class="minimap-canvas"
            width={minimapW}
            height={minimapH}
            style={{ width: `${minimapW}px`, height: `${minimapH}px` }}
            onPointerDown={handlePointerDown}
            onPointerMove={handlePointerMove}
            onPointerUp={handlePointerEnd}
            onPointerCancel={handlePointerEnd}
            onLostPointerCapture={handlePointerEnd}
          />
          <canvas ref={viewportRef} width={minimapW} height={minimapH} aria-hidden="true"
            style={{ position: 'absolute', inset: 0, pointerEvents: 'none' }} />
        </div>
      )}
    </div>
  );
}
