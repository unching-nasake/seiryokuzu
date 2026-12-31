import { useEffect, useMemo, useRef, useState } from 'preact/hooks';
import type { CessionDirection } from '../../shared/protocol';
import { geographyRevision, sabLoadSeq, type SharedBoardBuffers } from '../../shared/sab';
import { analyzeCession, type AnalysisInput } from './cessionAnalysis';

type Result = ReturnType<typeof analyzeCession>;

export function useCessionGeometry(
  buf: SharedBoardBuffers | null, faction: number,
  direction: CessionDirection, summarySeq: number, actionSeq: number,
  urgent = false
) {
  const terrain = useMemo(() => ({ buf }),
    [buf, buf?.terrainRev, buf?.boardWidth, buf?.boardHeight]);
  const key = useMemo(() => ({ terrain, faction, direction }), [terrain, faction, direction]);
  const [snapshot, setSnapshot] = useState<{ key: typeof key; result: Result; fallback: boolean } | null>(null);
  const urgentRef = useRef(urgent);
  urgentRef.current = urgent;
  const refresh = useRef<((request: typeof key, accelerate?: boolean) => void) | null>(null);

  useEffect(() => {
    if (!buf) {
      setSnapshot(null);
      return;
    }
    const { rawCells, ctrl, boardWidth, boardHeight } = buf;
    const revision = () => ctrl ? geographyRevision(ctrl, sabLoadSeq(ctrl)) : buf.geographyRev ?? buf.fallbackRev ?? 0;
    const terrainRev = () => ctrl && ctrl.length >= 4 ? Atomics.load(ctrl, 3) : buf.geographyTerrainRev ?? 0;
    let sentTerrain = terrainRev();
    let retries = 0;
    const retryDelay = () => Math.min(urgentRef.current ? 128 : 1000, 16 * 2 ** Math.min(6, retries++));
    const cooldownMs = () => urgentRef.current ? 100 : 1000;
    let completed: { key: typeof key; rev: number } | undefined;
    let sentRev: number | undefined;
    let latest = key;
    let sent = key;
    function input(): AnalysisInput {
      return {
        rawCells,
        ctrl,
        boardWidth,
        boardHeight,
        faction: sent.faction,
        direction: sent.direction,
        terrain: sentTerrain,
        rev: sentRev ?? revision(),
      };
    }
    let worker: Worker | undefined;
    let regions: Uint32Array | null | undefined;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let running = false;
    let pending = false;
    let closed = false;
    let next = 0;
    // 更新中の再要求は一つにまとめる。選択変更だけでは再計算しない。
    function schedule(request = latest, accelerate = false) {
      if (closed) return;
      if (latest !== request) {
        latest = request;
        clearTimeout(timer);
        timer = undefined;
        next = 0;
        retries = 0;
      } else if (accelerate && !running) {
        clearTimeout(timer);
        timer = undefined;
        next = Math.min(next, Date.now());
      }
      if (running) { pending = true; return; }
      if (timer !== undefined) return;
      timer = setTimeout(() => {
        timer = undefined;
        if (sentTerrain !== terrainRev()) {
          sentTerrain = terrainRev();
          regions = undefined;
          completed = undefined;
        }
        sentRev = revision();
        if (completed?.key === latest && sentRev === completed.rev) return;
        running = true;
        next = Date.now() + cooldownMs();
        sent = latest;
        if (worker) worker.postMessage(input());
        else finish(analyzeCession(input(), regions));
      }, Math.max(0, next - Date.now()));
    }
    function finish(result: Result) {
      if (closed) return;
      running = false;
      const curRev = revision();
      const stale = Boolean(result && (result.rev !== curRev || sentTerrain !== terrainRev() || (ctrl && (sabLoadSeq(ctrl) & 1) !== 0)));
      if (result) {
        if (regions === undefined) regions = result.seaCache.seaRegionIds;
        result.seaCache.seaRegionIds = regions;
        if (sent === latest && !stale) {
          retries = 0;
          completed = { key: sent, rev: result.rev };
          setSnapshot({ key: sent, result, fallback: !worker });
        } else if (sent === latest && stale) {
          completed = undefined;
          pending = true;
          next = Date.now() + retryDelay();
        }
      } else {
        next = Date.now() + retryDelay();
      }
      if (pending || !result) schedule();
      pending = false;
    }
    try {
      worker = new Worker(new URL('./cession.worker.ts', import.meta.url), { type: 'module' });
      worker.onmessage = (event: MessageEvent<Result>) => finish(event.data);
      worker.onerror = () => {
        worker?.terminate();
        worker = undefined;
        if (!closed && running) finish(analyzeCession(input(), regions));
      };
    } catch {
      // Worker を生成できない環境では従来どおり同期計算する。
    }
    refresh.current = schedule;
    return () => {
      closed = true;
      refresh.current = null;
      clearTimeout(timer);
      worker?.terminate();
    };
  }, [terrain]);
  useEffect(() => refresh.current?.(key, urgent), [key, summarySeq, actionSeq, urgent]);
  // 非共有フォールバックでは同じ配列が上書きされる。再集計まで旧版の合計と混ぜない。
  if (buf && !buf.ctrl && snapshot?.fallback && snapshot.result?.rev !== (buf.geographyRev ?? buf.fallbackRev ?? 0)) return null;
  return snapshot?.key === key ? snapshot.result : null;
}
