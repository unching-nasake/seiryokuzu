import {
  classifyCeasefireTerm,
  formatCeasefireTermText,
} from '../../shared/ceasefireTerms';
import type {
  CeasefireTermDetail,
  CeasefireTermSummary,
  FactionSummary,
} from '../../shared/protocol';

export interface CeasefireTermsSummaryProps {
  terms: ReadonlyArray<CeasefireTermSummary | CeasefireTermDetail>;
  viewerFactionId: number;
  factionMap: ReadonlyMap<number, Pick<FactionSummary, 'id' | 'name'>>;
  compact?: boolean;
}

/** 停戦条件（要求／提供バッジ＋内容＋詳細時は履行可否・理由）を一覧表示する */
export function CeasefireTermsSummary({
  terms,
  viewerFactionId,
  factionMap,
  compact = false,
}: CeasefireTermsSummaryProps) {
  if (terms.length === 0) return null;
  return (
    <ul class={`ceasefire-terms-list ${compact ? 'is-compact' : ''}`}>
      {terms.map((term, idx) => {
        const role = classifyCeasefireTerm(term, viewerFactionId);
        const isDetail = 'fulfillable' in term;
        const fulfillable = isDetail ? term.fulfillable : true;
        const note = isDetail ? term.block_reason : null;
        return (
          <li
            key={`${term.kind}-${idx}`}
            class={`ceasefire-term-row ${!fulfillable ? 'is-blocked' : ''}`}
          >
            <span
              class={`mini-badge ceasefire-term-badge ${role === 'demand' ? 'badge-cf-demand' : 'badge-cf-offer'}`}
            >
              {role === 'demand' ? '要求' : '提供'}
            </span>
            <span class="ceasefire-term-content">
              <span class="ceasefire-term-text">{formatCeasefireTermText(term, factionMap)}</span>
              {isDetail && !fulfillable && (
                <span class="ceasefire-term-status is-error">
                  不成立{note ? `: ${note}` : ''}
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
