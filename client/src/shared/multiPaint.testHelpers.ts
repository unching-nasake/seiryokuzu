import { DEFAULT_COST_CONFIG, type MultiSelectPlanParams } from './multiPaint';
import { CELL_BYTES } from './protocol';

export function createLandBoard(size: number): Uint8Array {
  const buf = new Uint8Array(size * size * CELL_BYTES);
  for (let i = 0; i < size * size; i++) {
    buf[i * CELL_BYTES] = 1; // terrain = land
  }
  return buf;
}

export function setCell(
  buf: Uint8Array,
  size: number,
  x: number,
  y: number,
  opts: {
    land?: boolean;
    colorId?: number;
    layers?: number;
    isCore?: boolean;
    factionId?: number;
    oldCoreFaction?: number;
    oldCoreTtl?: number;
  }
): void {
  const off = (y * size + x) * CELL_BYTES;
  buf[off] = opts.land === false ? 0 : 1;
  buf[off + 1] = (opts.colorId ?? 0) & 0xff;
  buf[off + 2] = opts.layers ?? 0;
  buf[off + 3] = (opts.isCore ? 1 : 0) | (((opts.oldCoreTtl ?? 0) & 0x0f) << 4);
  const fid = opts.factionId ?? 0;
  buf[off + 4] = fid & 0xff;
  buf[off + 5] = (fid >> 8) & 0xff;
  const ocf = opts.oldCoreFaction ?? 0;
  buf[off + 6] = ocf & 0xff;
  buf[off + 7] = (ocf >> 8) & 0xff;
}

export function naiveNearestOwnedDist(
  buf: Uint8Array,
  size: number,
  x: number,
  y: number,
  fid: number
): number {
  let best = Number.MAX_SAFE_INTEGER;
  for (let cy = 0; cy < size; cy++) {
    for (let cx = 0; cx < size; cx++) {
      const off = (cy * size + cx) * CELL_BYTES;
      if ((buf[off] & 1) === 1 && (buf[off + 4] | (buf[off + 5] << 8)) === fid) {
        const d = Math.max(Math.abs(cx - x), Math.abs(cy - y));
        if (d < best) best = d;
      }
    }
  }
  return best === Number.MAX_SAFE_INTEGER ? -1 : best;
}

export function baseParams(overrides: Partial<MultiSelectPlanParams> = {}): MultiSelectPlanParams {
  return {
    myFactionId: 1,
    isLoggedIn: true,
    mode: 0,
    selectedColorId: 5,
    warFactionIds: new Set<number>(),
    canDeclareWar: true,
    canRecolor: true,
    phase: 'active',
    costConfig: DEFAULT_COST_CONFIG,
    maxLayers: 10,
    availableAp: 100,
    ...overrides,
  };
}
