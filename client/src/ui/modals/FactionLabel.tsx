import { FactionSummary, PALETTE_HEX } from '../../shared/protocol';

export interface FactionLabelProps {
  factionId: number;
  factionMap: ReadonlyMap<number, FactionSummary>;
}

/** 勢力カラーと勢力名を折り返し対応で表示する共通ラベル */
export function FactionLabel({ factionId, factionMap }: FactionLabelProps) {
  const f = factionMap.get(factionId);
  if (!f) return <>勢力 #{factionId}</>;
  return (
    <span style={{ overflowWrap: 'anywhere', wordBreak: 'break-word' }}>
      <span class="color-dot" style={{ background: PALETTE_HEX[f.color_id] }} />
      {f.name}
    </span>
  );
}
