import { extractCeasefireDetailCessions } from '../shared/ceasefireTerms';
import type { CeasefireProposalDetail, FactionSummary } from '../shared/protocol';
import { CeasefireTermsSummary } from './modals/CeasefireTermsSummary';

export interface CeasefirePreviewBarProps {
  detail: CeasefireProposalDetail;
  myFactionId: number;
  canCeasefire: boolean;
  isPhaseLocked: boolean;
  factionMap: ReadonlyMap<number, FactionSummary>;
  busy: boolean;
  pointUnit?: string;
  onFocusRange: () => void;
  onAccept: () => void;
  onCounter: () => void;
  onReject: () => void;
  onCancel: () => void;
  onBackToFaction: () => void;
  onClose: () => void;
}

/** 停戦提案・発効待ち停戦の条件をマップ上で確認・操作する下部バー */
export function CeasefirePreviewBar({
  detail,
  myFactionId,
  canCeasefire,
  isPhaseLocked,
  factionMap,
  busy,
  pointUnit,
  onFocusRange,
  onAccept,
  onCounter,
  onReject,
  onCancel,
  onBackToFaction,
  onClose,
}: CeasefirePreviewBarProps) {
  const fromFac = factionMap.get(detail.from_faction_id);
  const toFac = factionMap.get(detail.to_faction_id);
  const isIncoming = !detail.is_scheduled && detail.to_faction_id === myFactionId;
  const isOutgoing = !detail.is_scheduled && detail.from_faction_id === myFactionId;
  const cessionCount = extractCeasefireDetailCessions(detail).length;
  const canAct = !busy && !isPhaseLocked && canCeasefire;

  return (
    <aside
      class="auto-paint-editor-bar cession-preview-bar ceasefire-preview-bar"
      aria-label="停戦条件マップ確認バー"
    >
      <div class="auto-paint-editor-header">
        <div style={{ display: 'flex', alignItems: 'center', gap: '8px', flexWrap: 'wrap' }}>
          <span class="mini-badge badge-ceasefire">
            {detail.jointWarId ? '一括停戦' : '停戦'}{detail.is_scheduled ? '・発効待ち' : '条件確認'}
          </span>
          <strong style={{ fontSize: '13px' }}>
            {fromFac?.name ?? `勢力 #${detail.from_faction_id}`} ⇄{' '}
            {toFac?.name ?? `勢力 #${detail.to_faction_id}`}
          </strong>
          <span class="muted-note">
            {detail.is_scheduled
              ? `発効まであと ${detail.effective_in} Tick`
              : `回答期限 ${detail.expires_in ?? '-'} Tick ／ 発効まで ${detail.effective_in} Tick`}
          </span>
        </div>

        <div class="auto-paint-camera-btns">
          <button type="button" class="btn btn-sm" onClick={onFocusRange}>
            範囲へ移動
          </button>
          <button type="button" class="btn btn-sm" onClick={onBackToFaction}>
            勢力画面へ戻る
          </button>
          <button type="button" class="btn btn-sm btn-exit" onClick={onClose}>
            閉じる
          </button>
        </div>
      </div>

      {detail.terms.length > 0 && (
        <div style={{ margin: '6px 0' }}>
          <CeasefireTermsSummary
            terms={detail.terms}
            viewerFactionId={myFactionId}
            partnerId={isIncoming || detail.to_faction_id === myFactionId ? detail.from_faction_id : detail.to_faction_id}
            factionMap={factionMap}
            pointUnit={pointUnit}
            compact
          />
          {cessionCount > 2 && <div class="muted-note">割譲 {cessionCount} 件をすべて地図に表示中です。</div>}
          {cessionCount === 2 && (
            <div class="muted-note" style={{ marginTop: '2px' }}>
              ※ 領土交換: 1方向目は黄枠、2方向目は水色枠で表示しています。
            </div>
          )}
        </div>
      )}

      {!detail.can_accept && detail.accept_block_reasons.length > 0 && (
        <div class="cession-inline-alert">
          {detail.accept_block_reasons.join(' ／ ')}
        </div>
      )}

      <div class="auto-paint-editor-tools">
        <span class="muted-note">
          {detail.is_scheduled
            ? '発効時点で1つでも条件が不成立なら停戦自体が不成立となり交戦を継続します。'
            : isIncoming
              ? detail.jointWarId ? '各条件は表示された国の間で一度だけ適用されます。代表交代・陣営分裂で合意は失効します。' : '条件を確認して承認・逆提案・却下を選択してください。'
              : isOutgoing
                ? '相手勢力の回答待ちです。'
                : '閲覧専用プレビューです。'}
        </span>

        <div style={{ display: 'flex', gap: '6px', flexWrap: 'wrap', alignItems: 'center' }}>
          {isIncoming && (
            <>
              <button
                type="button"
                class="btn btn-sm btn-primary"
                disabled={!canAct || !detail.can_accept}
                title={!detail.can_accept ? detail.accept_block_reasons.join(' / ') : undefined}
                onClick={onAccept}
              >
                承認
              </button>
              {!detail.jointWarId && <button
                type="button"
                class="btn btn-sm"
                disabled={!canAct}
                onClick={onCounter}
              >
                条件を変えて逆提案
              </button>}
              <button
                type="button"
                class="btn btn-sm btn-danger"
                disabled={!canAct}
                onClick={onReject}
              >
                却下
              </button>
            </>
          )}
          {isOutgoing && (
            <button
              type="button"
              class="btn btn-sm btn-danger"
              disabled={!canAct}
              onClick={onCancel}
            >
              取り下げ
            </button>
          )}
        </div>
      </div>
    </aside>
  );
}
