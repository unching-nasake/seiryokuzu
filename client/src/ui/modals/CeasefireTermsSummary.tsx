import {
  classifyCeasefireTerm,
  formatCeasefireTermText,
} from '../../shared/ceasefireTerms';
import {
  DEFAULT_POINT_UNIT,
  type CeasefireTermDetail,
  type CeasefireTermSummary,
  type FactionSummary,
} from '../../shared/protocol';

export interface CeasefireTermsSummaryProps {
  terms: ReadonlyArray<CeasefireTermSummary | CeasefireTermDetail>;
  viewerFactionId: number;
  partnerId?: number;
  factionMap: ReadonlyMap<number, Pick<FactionSummary, 'id' | 'name'>>;
  compact?: boolean;
  pointUnit?: string;
}

/** 停戦条件（要求／提供バッジ＋内容＋詳細時は履行可否・理由）を一覧表示する */
export function CeasefireTermsSummary({
  terms,
  viewerFactionId, partnerId,
  factionMap,
  compact = false,
  pointUnit = DEFAULT_POINT_UNIT,
}: CeasefireTermsSummaryProps) {
  if (terms.length === 0) return null;
  return (
    <ul class={`ceasefire-terms-list ${compact ? 'is-compact' : ''}`}>
      {terms.map((term, idx) => {
        const thirdParty = 'from_faction_id' in term
          ? ![term.from_faction_id, term.to_faction_id].includes(viewerFactionId)
          : term.kind === 'protectorate' && ![term.suzerain_faction_id, term.protectorate_faction_id].includes(viewerFactionId);
        const role = thirdParty ? 'other' : classifyCeasefireTerm(term, viewerFactionId, partnerId);
        const isDetail = 'fulfillable' in term;
        const fulfillable = isDetail ? term.fulfillable : true;
        const note = isDetail ? term.block_reason : null;
        const isSoftPointWarn = term.kind === 'point_transfer' && !fulfillable;
        return (
          <li
            key={`${term.kind}-${idx}`}
            class={`ceasefire-term-row ${!fulfillable && !isSoftPointWarn ? 'is-blocked' : ''}`}
          >
            <span
              class={`mini-badge ceasefire-term-badge ${role === 'demand' ? 'badge-cf-demand' : 'badge-cf-offer'}`}
            >
              {role === 'other' ? '参戦国間' : role === 'demand' ? '要求' : '提供'}
            </span>
            <span class="ceasefire-term-content">
              <span class="ceasefire-term-text">
                {formatCeasefireTermText(term, factionMap, pointUnit)}
              </span>
              {isDetail && !fulfillable && (
                <span class={`ceasefire-term-status ${isSoftPointWarn ? 'is-muted' : 'is-error'}`}>
                  {isSoftPointWarn
                    ? `残高注意${note ? `: ${note}` : ''}`
                    : `不成立${note ? `: ${note}` : ''}`}
                </span>
              )}
              {isDetail && fulfillable && note && (
                <span class="ceasefire-term-status is-muted">{note}</span>
              )}
            </span>
          </li>
        );
      })}
    </ul>
  );
}
