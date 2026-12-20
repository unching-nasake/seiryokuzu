import { useState } from 'preact/hooks';
import {
  calcAutoPaintRectsArea, MAX_AUTO_PAINT_CELLS, MAX_AUTO_PAINT_RECTS,
  MAX_AUTO_PAINT_TOTAL_CELLS, upsertAutoPaintRect,
} from '../../../shared/autoPaint';
import type { AutoPaintTargets } from '../../../shared/protocol';

const emptyRect = { x1: '', y1: '', x2: '', y2: '' };
const emptyCell = { x: '', y: '' };
const empty = { ...emptyRect, ...emptyCell };

export function useManualTargets(
  targets: AutoPaintTargets, width: number, height: number,
  apply: (next: AutoPaintTargets) => void,
  toast: (message: string, kind: 'info' | 'error' | 'success') => void
) {
  const [fields, setFields] = useState(empty);
  const [rectColor, setRectColor] = useState<number | null>(null);
  const [cellColor, setCellColor] = useState<number | null>(null);
  const pendingRect = Boolean(fields.x1 || fields.y1 || fields.x2 || fields.y2);
  const pendingCell = Boolean(fields.x || fields.y);
  const setField = (key: keyof typeof empty, value: string) =>
    setFields(prev => ({ ...prev, [key]: value }));

  const valid = (raw: string, limit: number) => /^\d+$/.test(raw) && Number(raw) < limit;
  const focusKey = () => {
    const keys: (keyof typeof empty)[] = [];
    if (pendingRect) keys.push('x1', 'y1', 'x2', 'y2');
    if (pendingCell) keys.push('x', 'y');
    return keys.find(k => !valid(fields[k], k.startsWith('x') ? width : height)) ?? keys[0];
  };

  // 両方の行をまとめて追加するときは、全件検証してから下書きに反映する。
  function add(kind: 'rect' | 'cell' | 'both'): AutoPaintTargets | undefined {
    const rect = kind === 'rect' || (kind === 'both' && pendingRect);
    const cell = kind === 'cell' || (kind === 'both' && pendingCell);
    let { rects, cells } = targets;
    const invalid = () => {
      toast(`座標をすべて整数で入力してください（X: 0〜${width - 1}, Y: 0〜${height - 1}）`, 'error');
    };
    let updated = false;
    if (rect) {
      if (!valid(fields.x1, width) || !valid(fields.x2, width) ||
          !valid(fields.y1, height) || !valid(fields.y2, height)) {
        invalid();
        return;
      }
      const x1 = Math.min(+fields.x1, +fields.x2);
      const x2 = Math.max(+fields.x1, +fields.x2);
      const y1 = Math.min(+fields.y1, +fields.y2);
      const y2 = Math.max(+fields.y1, +fields.y2);
      const result = upsertAutoPaintRect(rects, {
        x1, y1, x2, y2, ...(rectColor !== null ? { color_id: rectColor } : {}),
      });
      if (result.status === 'added') {
        if (rects.length >= MAX_AUTO_PAINT_RECTS) {
          toast(`矩形範囲は最大 ${MAX_AUTO_PAINT_RECTS} 件まで指定できます`, 'error');
          return;
        }
        if (calcAutoPaintRectsArea(result.rects) > MAX_AUTO_PAINT_TOTAL_CELLS) {
          toast(`矩形範囲の合計面積は最大 ${MAX_AUTO_PAINT_TOTAL_CELLS.toLocaleString()} マスまで指定できます`, 'error');
          return;
        }
      } else {
        updated = result.status !== 'unchanged';
      }
      rects = result.rects;
    }
    if (cell) {
      if (!valid(fields.x, width) || !valid(fields.y, height)) {
        invalid();
        return;
      }
      const x = +fields.x, y = +fields.y;
      const next = { x, y, ...(cellColor !== null ? { color_id: cellColor } : {}) };
      const index = cells.findIndex(c => c.x === x && c.y === y);
      if (index < 0) {
        if (cells.length >= MAX_AUTO_PAINT_CELLS) {
          toast(`個別マスは最大 ${MAX_AUTO_PAINT_CELLS} 件まで指定できます`, 'error');
          return;
        }
        cells = [...cells, next];
      } else if ((cells[index].color_id ?? null) !== cellColor) {
        cells = cells.map((c, i) => i === index ? next : c);
        updated = true;
      }
    }
    setFields({ ...fields, ...(rect && emptyRect), ...(cell && emptyCell) });
    if (rects === targets.rects && cells === targets.cells) {
      toast('すでに登録されています', 'info');
      return targets;
    }
    const next = { ...targets, rects, cells };
    apply(next);
    if (updated) toast('既存の対象を更新しました', 'success');
    return next;
  }

  return { fields, setField, rectColor, cellColor, setRectColor, setCellColor,
    pendingRect, pendingCell, focusKey, add, clear: () => setFields(empty) };
}
