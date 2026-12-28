import { useProtectorateConnectivity, type SubscribeGeography } from '../hooks/useProtectorateConnectivity';
import { useMemo, useRef } from 'preact/hooks';
import {
  evaluateProtectorateTermEligibility,
  MAX_CEASEFIRE_RELEASE_TERMS,
  releasePairKey,
} from '../../shared/ceasefireTerms';
import { MAX_CESSION_SPANS } from '../../shared/cession';
import {
  type AllianceTermInput,
  CessionDirection,
  DEFAULT_POINT_UNIT,
  DiplomacyState,
  FactionSummary,
  PALETTE_HEX,
} from '../../shared/protocol';
import type {
  CeasefirePointTransferChoice,
  CeasefireProtectorateChoice,
  CeasefireTermsModalDraft,
} from '../hooks/useCeasefireTermsController';
import { useModalFocusTrap } from '../useModalFocusTrap';

export interface CeasefireTermsModalProps {
  draft: CeasefireTermsModalDraft;
  myFactionId: number;
  factionMap: ReadonlyMap<number, FactionSummary>;
  diplomacy: DiplomacyState;
  ceasefireProposalTicks: number;
  ceasefireGraceTicks: number;
  ceasefireDurationTicks: number;
  pointUnit?: string;
  boardSyncSeq?: number;
  subscribeGeography?: SubscribeGeography;
  busy: boolean;
  onUpdateDraft: (updater: (prev: CeasefireTermsModalDraft) => CeasefireTermsModalDraft) => void;
  onPickCession: (direction: CessionDirection) => void;
  onSubmit: () => void;
  onClose: () => void;
}

/** 停戦条件提示・交換条件・逆提案を作成するモーダル */
export function CeasefireTermsModal({
  draft,
  myFactionId,
  factionMap,
  diplomacy,
  ceasefireProposalTicks,
  ceasefireGraceTicks,
  ceasefireDurationTicks,
  pointUnit = DEFAULT_POINT_UNIT,
  boardSyncSeq = 0,
  subscribeGeography,
  busy,
  onUpdateDraft,
  onPickCession,
  onSubmit,
  onClose,
}: CeasefireTermsModalProps) {
  const cardRef = useRef<HTMLDivElement>(null);
  useModalFocusTrap(cardRef);

  const myFaction = factionMap.get(myFactionId);
  const targetFaction = factionMap.get(draft.targetFactionId);
  const myName = myFaction?.name ?? `勢力 #${myFactionId}`;
  const targetName = targetFaction?.name ?? `勢力 #${draft.targetFactionId}`;
  const isCounter = draft.counterProposalId != null;

  const releasedPairSet = useMemo(() => new Set(draft.releaseKeys), [draft.releaseKeys]);

  const targetSubjects = useMemo(
    () =>
      (diplomacy.protectorates ?? []).filter(
        (rel) => rel.suzerain_faction_id === draft.targetFactionId
      ),
    [diplomacy.protectorates, draft.targetFactionId]
  );
  const mySubjects = useMemo(
    () =>
      (diplomacy.protectorates ?? []).filter((rel) => rel.suzerain_faction_id === myFactionId),
    [diplomacy.protectorates, myFactionId]
  );
  const activeReleaseKeySet = useMemo(
    () =>
      new Set(
        [...targetSubjects, ...mySubjects].map((rel) =>
          releasePairKey(rel.suzerain_faction_id, rel.protectorate_faction_id)
        )
      ),
    [mySubjects, targetSubjects]
  );
  const staleReleaseKeys = useMemo(
    () => draft.releaseKeys.filter((key) => !activeReleaseKeySet.has(key)),
    [activeReleaseKeySet, draft.releaseKeys]
  );

  // 割譲後の中核数・順位はサーバーが割譲対象を検証した後に確定する。
  const ranking = draft.offerCession?.spans.length || draft.requestCession?.spans.length ? undefined : factionMap;
  const projectedDiplomacy = useMemo(() => ({
    ...diplomacy,
    alliances: diplomacy.alliances?.filter(a => !draft.allianceTerms?.some(t =>
      t.kind === 'disband_alliance' && t.alliance_id === a.id && a.members[0] === t.faction_id)),
  }), [diplomacy, draft.allianceTerms]);
  const demandProtCheck = useMemo(
    () =>
      evaluateProtectorateTermEligibility({
        jointWarId: draft.jointWarId,
        diplomacy: projectedDiplomacy,
        factionMap: ranking,
        viewerFactionId: myFactionId,
        suzerainId: myFactionId,
        protectorateId: draft.targetFactionId,
        releasedPairs: releasedPairSet,
        effectiveInTicks: draft.effectiveInTicks,
      }),
    [projectedDiplomacy, draft.jointWarId, draft.effectiveInTicks, draft.targetFactionId, ranking, myFactionId, releasedPairSet]
  );
  const offerProtCheck = useMemo(
    () =>
      evaluateProtectorateTermEligibility({
        jointWarId: draft.jointWarId,
        diplomacy: projectedDiplomacy,
        factionMap: ranking,
        viewerFactionId: myFactionId,
        suzerainId: draft.targetFactionId,
        protectorateId: myFactionId,
        releasedPairs: releasedPairSet,
        effectiveInTicks: draft.effectiveInTicks,
      }),
    [projectedDiplomacy, draft.jointWarId, draft.effectiveInTicks, draft.targetFactionId, ranking, myFactionId, releasedPairSet]
  );
  const showDemandProtOption = demandProtCheck.eligible || draft.protectorateChoice === 'demand_target';
  const showOfferProtOption = offerProtCheck.eligible || draft.protectorateChoice === 'offer_self';

  // 保護国化条件を選んでいる間だけ、現在の割譲案を含めて地理的可否を版付きで事前照会する
  const protCessions = useMemo(() => {
    const out: Array<{
      from_faction_id: number;
      to_faction_id: number;
      spans: Array<[number, number, number]>;
    }> = [];
    if (draft.offerCession && draft.offerCession.spans.length > 0) {
      out.push({
        from_faction_id: myFactionId,
        to_faction_id: draft.targetFactionId,
        spans: draft.offerCession.spans,
      });
    }
    if (draft.requestCession && draft.requestCession.spans.length > 0) {
      out.push({
        from_faction_id: draft.targetFactionId,
        to_faction_id: myFactionId,
        spans: draft.requestCession.spans,
      });
    }
    return out;
  }, [draft.offerCession, draft.requestCession, draft.targetFactionId, myFactionId]);

  const myTerr = subscribeGeography ? null : factionMap.get(myFactionId)?.territory_count;
  const targetTerr = subscribeGeography ? null : factionMap.get(draft.targetFactionId)?.territory_count;
  const protConnKey = useMemo(() => {
    if (draft.protectorateChoice === 'none' || draft.targetFactionId <= 0) return '';
    return JSON.stringify([myFactionId, draft.targetFactionId, diplomacy.season_id,
      diplomacy.map_generation, boardSyncSeq, myTerr, targetTerr, protCessions]);
  }, [draft.protectorateChoice, myFactionId, draft.targetFactionId, diplomacy.season_id,
    diplomacy.map_generation, boardSyncSeq, myTerr, targetTerr, protCessions]);
  const activeProtConnCheck = useProtectorateConnectivity(
    myFactionId, draft.targetFactionId, protConnKey, subscribeGeography, protCessions
  );
  const protConnBlocked = Boolean(activeProtConnCheck && !activeProtConnCheck.connected);

  const parsedPointAmount = Number(draft.pointTransferAmount.trim());
  const pointAmountInvalid =
    draft.pointTransferChoice !== 'none' &&
    (!Number.isSafeInteger(parsedPointAmount) || parsedPointAmount <= 0);
  const totalSpans =
    (draft.offerCession?.spans.length ?? 0) + (draft.requestCession?.spans.length ?? 0);
  const allianceTerms = draft.allianceTerms ?? [];
  const banTicks = diplomacy.ceasefire_alliance_ban_ticks ?? 100;
  const ledBy = (fid: number) => diplomacy.alliances?.find(a => a.members[0] === fid);
  const staleAlliance = allianceTerms.some(t => t.kind === 'disband_alliance'
    ? ledBy(t.faction_id)?.id !== t.alliance_id : t.ticks !== banTicks);
  const termCount =
    allianceTerms.length +
    (draft.offerCession ? 1 : 0) +
    (draft.requestCession ? 1 : 0) +
    (draft.protectorateChoice !== 'none' ? 1 : 0) +
    (draft.pointTransferChoice !== 'none' ? 1 : 0) +
    draft.releaseKeys.length;
  const spansOver = totalSpans > MAX_CESSION_SPANS;
  const protSelectionInvalid =
    (draft.protectorateChoice === 'demand_target' && !demandProtCheck.eligible) ||
    (draft.protectorateChoice === 'offer_self' && !offerProtCheck.eligible);
  const emptyCession = [draft.offerCession, draft.requestCession]
    .some(c => c && (!c.cellCount || !c.spans.length));
  const canSubmit = (!draft.conference || termCount > 0) &&
    !staleAlliance &&
    !emptyCession &&
    !busy &&
    !spansOver &&
    !protSelectionInvalid &&
    !protConnBlocked &&
    !pointAmountInvalid &&
    staleReleaseKeys.length === 0;

  const submitLabel = draft.conference ? '講和会議に提出' : isCounter
    ? '逆提案を送信'
    : termCount === 0
      ? '無条件で停戦を提案'
      : '条件付き停戦を提案';

  const toggleReleaseKey = (key: string) => {
    onUpdateDraft((prev) => {
      const exists = prev.releaseKeys.includes(key);
      if (exists) {
        return { ...prev, releaseKeys: prev.releaseKeys.filter((k) => k !== key) };
      }
      if (prev.releaseKeys.length >= MAX_CEASEFIRE_RELEASE_TERMS) {
        return prev;
      }
      return { ...prev, releaseKeys: [...prev.releaseKeys, key] };
    });
  };

  const clearStaleReleaseKeys = () => {
    onUpdateDraft((prev) => ({
      ...prev,
      releaseKeys: prev.releaseKeys.filter((k) => activeReleaseKeySet.has(k)),
    }));
  };

  const setProtChoice = (choice: CeasefireProtectorateChoice) => {
    onUpdateDraft((prev) => ({ ...prev, protectorateChoice: choice }));
  };

  const setPointChoice = (choice: CeasefirePointTransferChoice) => {
    onUpdateDraft((prev) => ({
      ...prev,
      pointTransferChoice: choice,
      ...(choice === 'none' ? { pointTransferAmount: '' } : {}),
    }));
  };

  return (
    <div class="modal-backdrop" onClick={() => !busy && onClose()}>
      <div
        ref={cardRef}
        class="modal-card modal-wide"
        role="dialog"
        aria-modal="true"
        aria-labelledby="ceasefire-terms-modal-title"
        tabIndex={-1}
        onClick={(e) => e.stopPropagation()}
      >
        <div class="modal-header">
          <h2 id="ceasefire-terms-modal-title">
            {draft.conference ? '講和会議への要求' : draft.jointWarId ? '一括停戦の条件提示' : isCounter ? '停戦の逆提案（条件変更）' : '停戦の条件提示'}
          </h2>
          <button type="button" class="btn btn-sm btn-exit" disabled={busy} onClick={onClose}>
            閉じる
          </button>
        </div>

        <div class="modal-body" style={{ fontSize: '12.5px', lineHeight: 1.6 }}>
          <div style={{ marginBottom: '10px' }}>
            {draft.conference && <p>自国の提供分にも同意して提出します。自陣営代表の採用と対象国の同意を経て、両代表が最終決定します。期限は正式提案から始まります。</p>}
            {draft.jointWarId && !draft.conference && <p>承認時の交戦・待機のうち、発効時も資格が有効な組が対象です。条件付きの場合、代表交代や陣営分裂で合意は失効します。</p>}
            相手勢力:{' '}
            <strong>
              {targetFaction && (
                <span
                  class="color-dot"
                  style={{ background: PALETTE_HEX[targetFaction.color_id & 0xff] }}
                />
              )}
              {targetName}
            </strong>
          </div>

          <div class="ceasefire-terms-notice">
            承認後も従来どおり猶予期間を経て、提案から{' '}
            <strong>{ceasefireProposalTicks + ceasefireGraceTicks} Tick 後</strong>
            （回答期限 {ceasefireProposalTicks} Tick ＋ 猶予 {ceasefireGraceTicks} Tick）に発効します。
            {ceasefireDurationTicks > 0 && ` 発効後 ${ceasefireDurationTicks} Tick は不可侵です。`}
            <br />
            発効時点で条件が<strong>1つでも不成立</strong>の場合、停戦自体が不成立となり交戦を継続します（履行済みの条件はそのまま通過します）。
          </div>

          <div class="section-title">領土割譲（部分割譲のみ・各方向1件まで）</div>
          <div class="ceasefire-cession-grid">
            <div class="ceasefire-cession-box">
              <div style={{ display: 'flex', alignItems: 'center', gap: '6px', marginBottom: '4px' }}>
                <span class="mini-badge badge-cf-demand">要求</span>
                <strong>相手の領土を割譲させる</strong>
              </div>
              <div class="muted-note" style={{ marginBottom: '6px' }}>
                {draft.requestCession
                  ? `${targetName} → ${myName}: 有効${draft.requestCession.cellCount.toLocaleString()}マス` +
                    (draft.requestCession.lostCount ? `／失効${draft.requestCession.lostCount}マス` : '') +
                    (draft.requestCession.coreCount > 0
                      ? `（うち中核 ${draft.requestCession.coreCount.toLocaleString()}マス）`
                      : '')
                  : '指定なし'}
              </div>
              <div style={{ display: 'flex', gap: '6px', flexWrap: 'wrap' }}>
                <button
                  type="button"
                  class="btn btn-sm"
                  disabled={busy}
                  onClick={() => onPickCession('request')}
                >
                  {draft.requestCession ? '範囲を変更' : 'マップで選択'}
                </button>
                {draft.requestCession && (
                  <button
                    type="button"
                    class="btn btn-sm btn-danger"
                    disabled={busy}
                    onClick={() => onUpdateDraft((prev) => ({ ...prev, requestCession: null }))}
                  >
                    クリア
                  </button>
                )}
              </div>
            </div>

            <div class="ceasefire-cession-box">
              <div style={{ display: 'flex', alignItems: 'center', gap: '6px', marginBottom: '4px' }}>
                <span class="mini-badge badge-cf-offer">提供</span>
                <strong>自勢力の領土を割譲する</strong>
              </div>
              <div class="muted-note" style={{ marginBottom: '6px' }}>
                {draft.offerCession
                  ? `${myName} → ${targetName}: 有効${draft.offerCession.cellCount.toLocaleString()}マス` +
                    (draft.offerCession.lostCount ? `／失効${draft.offerCession.lostCount}マス` : '') +
                    (draft.offerCession.coreCount > 0
                      ? `（うち中核 ${draft.offerCession.coreCount.toLocaleString()}マス）`
                      : '')
                  : '指定なし'}
              </div>
              <div style={{ display: 'flex', gap: '6px', flexWrap: 'wrap' }}>
                <button
                  type="button"
                  class="btn btn-sm"
                  disabled={busy}
                  onClick={() => onPickCession('offer')}
                >
                  {draft.offerCession ? '範囲を変更' : 'マップで選択'}
                </button>
                {draft.offerCession && (
                  <button
                    type="button"
                    class="btn btn-sm btn-danger"
                    disabled={busy}
                    onClick={() => onUpdateDraft((prev) => ({ ...prev, offerCession: null }))}
                  >
                    クリア
                  </button>
                )}
              </div>
            </div>
          </div>
          <div class="muted-note" style={{ marginTop: '4px', color: spansOver ? '#fca5a5' : undefined }}>
            両方向合計スパン数: {totalSpans.toLocaleString()} / {MAX_CESSION_SPANS.toLocaleString()}
          </div>

          <div class="section-title">同盟解散・加入禁止</div>
          <p>加入禁止は発効後の新規加入・設立に適用されます。現在の所属は変わりません。</p>
          {([draft.targetFactionId, myFactionId]).map(fid => {
            const alliance = ledBy(fid);
            const party = fid === myFactionId ? myName : targetName;
            const options: [AllianceTermInput, string][] = [];
            if (alliance) options.push([{ kind: 'disband_alliance', faction_id: fid, alliance_id: alliance.id },
              `${party} が盟主の同盟「${alliance.name}」を解散`]);
            if (banTicks > 0) options.push([{ kind: 'alliance_ban', faction_id: fid, ticks: banTicks },
              `${party} の同盟加入・設立を ${banTicks} Tick 禁止`]);
            return options.map(([option, label]) => {
              const matches = (t: typeof option) => t.kind === option.kind && t.faction_id === fid;
              return <label key={fid + option.kind} style={{ display: 'block' }}>
                <input type="checkbox" checked={allianceTerms.some(matches)} disabled={busy || staleAlliance}
                  onChange={() => onUpdateDraft(prev => {
                    const terms = prev.allianceTerms ?? [];
                    return { ...prev, allianceTerms: terms.some(matches)
                      ? terms.filter(t => !matches(t)) : [...terms, option] };
                  })} /> {label}
              </label>;
            });
          })}
          {staleAlliance && <p>盟主または禁止期間が変更されました。
            <button type="button" class="btn btn-sm" disabled={busy}
              onClick={() => onUpdateDraft(prev => ({ ...prev, allianceTerms: [] }))}>同盟条件をクリア</button>
          </p>}
          <div class="section-title">保護国解除（最大 {MAX_CEASEFIRE_RELEASE_TERMS} 件・保護国化判定の前に適用）</div>
          {targetSubjects.length === 0 && mySubjects.length === 0 && staleReleaseKeys.length === 0 ? (
            <p class="muted-note">当事国が現在宗主国となっている保護国はありません。</p>
          ) : (
            <div style={{ display: 'flex', flexDirection: 'column', gap: '6px' }}>
              {staleReleaseKeys.length > 0 && (
                <div class="cession-inline-alert" style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: '8px', flexWrap: 'wrap' }}>
                  <span>既に解除済みの保護関係が条件に含まれています。チェックを外してから送信してください。</span>
                  <button type="button" class="btn btn-sm" disabled={busy} onClick={clearStaleReleaseKeys}>
                    解除済みをまとめて外す
                  </button>
                </div>
              )}
              {staleReleaseKeys.map((key) => {
                const [suzStr, protStr] = key.split(':');
                const suzId = Number(suzStr);
                const protId = Number(protStr);
                const suzName = factionMap.get(suzId)?.name ?? `勢力 #${suzId}`;
                const protName = factionMap.get(protId)?.name ?? `勢力 #${protId}`;
                return (
                  <label key={`stale:${key}`} class="ceasefire-check-row">
                    <input
                      type="checkbox"
                      checked
                      disabled={busy}
                      onChange={() => toggleReleaseKey(key)}
                    />
                    <span class="mini-badge">解除済み</span>
                    <span>
                      {suzName} による「{protName}」の保護解除（現在は存在しません）
                    </span>
                  </label>
                );
              })}
              {targetSubjects.map((rel) => {
                const key = releasePairKey(rel.suzerain_faction_id, rel.protectorate_faction_id);
                const checked = releasedPairSet.has(key);
                const pName =
                  factionMap.get(rel.protectorate_faction_id)?.name ??
                  `勢力 #${rel.protectorate_faction_id}`;
                const limitHit = !checked && draft.releaseKeys.length >= MAX_CEASEFIRE_RELEASE_TERMS;
                return (
                  <label key={key} class="ceasefire-check-row">
                    <input
                      type="checkbox"
                      checked={checked}
                      disabled={busy || limitHit}
                      onChange={() => toggleReleaseKey(key)}
                    />
                    <span class="mini-badge badge-cf-demand">要求</span>
                    <span>
                      {targetName} による「{pName}」の保護を解除する
                    </span>
                  </label>
                );
              })}
              {mySubjects.map((rel) => {
                const key = releasePairKey(rel.suzerain_faction_id, rel.protectorate_faction_id);
                const checked = releasedPairSet.has(key);
                const pName =
                  factionMap.get(rel.protectorate_faction_id)?.name ??
                  `勢力 #${rel.protectorate_faction_id}`;
                const limitHit = !checked && draft.releaseKeys.length >= MAX_CEASEFIRE_RELEASE_TERMS;
                return (
                  <label key={key} class="ceasefire-check-row">
                    <input
                      type="checkbox"
                      checked={checked}
                      disabled={busy || limitHit}
                      onChange={() => toggleReleaseKey(key)}
                    />
                    <span class="mini-badge badge-cf-offer">提供</span>
                    <span>
                      {myName} による「{pName}」の保護を解除する
                    </span>
                  </label>
                );
              })}
            </div>
          )}

          <div class="section-title">保護国化（いずれか 1 件のみ）</div>
          <div style={{ display: 'flex', flexDirection: 'column', gap: '6px' }}>
            <label class="ceasefire-check-row">
              <input
                type="radio"
                name="cf-prot-choice"
                checked={draft.protectorateChoice === 'none'}
                disabled={busy}
                onChange={() => setProtChoice('none')}
              />
              <span>指定なし</span>
            </label>
            {showDemandProtOption && (
              <>
                <label class="ceasefire-check-row">
                  <input
                    type="radio"
                    name="cf-prot-choice"
                    checked={draft.protectorateChoice === 'demand_target'}
                    disabled={busy || !demandProtCheck.eligible}
                    onChange={() => setProtChoice('demand_target')}
                  />
                  <span class="mini-badge badge-cf-demand">要求</span>
                  <span>「{targetName}」を自勢力の保護国にする</span>
                </label>
                {!demandProtCheck.eligible && demandProtCheck.reason && (
                  <div class="muted-note" style={{ marginLeft: '24px', color: '#fca5a5' }}>
                    ※ {demandProtCheck.reason}
                  </div>
                )}
              </>
            )}
            {showOfferProtOption && (
              <>
                <label class="ceasefire-check-row">
                  <input
                    type="radio"
                    name="cf-prot-choice"
                    checked={draft.protectorateChoice === 'offer_self'}
                    disabled={busy || !offerProtCheck.eligible}
                    onChange={() => setProtChoice('offer_self')}
                  />
                  <span class="mini-badge badge-cf-offer">提供</span>
                  <span>自勢力が「{targetName}」の保護国になる</span>
                </label>
                {!offerProtCheck.eligible && offerProtCheck.reason && (
                  <div class="muted-note" style={{ marginLeft: '24px', color: '#fca5a5' }}>
                    ※ {offerProtCheck.reason}
                  </div>
                )}
              </>
            )}
            {!showDemandProtOption && !showOfferProtOption && (
              <p class="muted-note" style={{ margin: '2px 0 0' }}>
                現在、選択可能な保護国化条件はありません。
              </p>
            )}
            {protConnBlocked && activeProtConnCheck?.reason && (
              <div class="muted-note" style={{ marginLeft: '24px', color: '#fca5a5' }}>
                ※ {activeProtConnCheck.reason}
              </div>
            )}
          </div>

          <div class="section-title">勢力ポイント移譲（賠償・支払・1件まで）</div>
          <div style={{ display: 'flex', flexDirection: 'column', gap: '6px' }}>
            <label class="ceasefire-check-row">
              <input
                type="radio"
                name="cf-point-choice"
                checked={draft.pointTransferChoice === 'none'}
                disabled={busy}
                onChange={() => setPointChoice('none')}
              />
              <span>指定なし</span>
            </label>
            <label class="ceasefire-check-row">
              <input
                type="radio"
                name="cf-point-choice"
                checked={draft.pointTransferChoice === 'demand'}
                disabled={busy}
                onChange={() => setPointChoice('demand')}
              />
              <span class="mini-badge badge-cf-demand">要求</span>
              <span>
                「{targetName}」から賠償として受け取る（相手保有:{' '}
                {(targetFaction?.points ?? 0).toLocaleString()}
                {pointUnit}）
              </span>
            </label>
            <label class="ceasefire-check-row">
              <input
                type="radio"
                name="cf-point-choice"
                checked={draft.pointTransferChoice === 'offer'}
                disabled={busy}
                onChange={() => setPointChoice('offer')}
              />
              <span class="mini-badge badge-cf-offer">提供</span>
              <span>
                自勢力から支払う（自勢力保有: {(myFaction?.points ?? 0).toLocaleString()}
                {pointUnit}）
              </span>
            </label>
            {draft.pointTransferChoice !== 'none' && (
              <div style={{ marginLeft: '24px', display: 'flex', gap: '8px', alignItems: 'center', flexWrap: 'wrap' }}>
                <input
                  type="number"
                  class="input"
                  aria-label="ポイント移譲額"
                  min={1}
                  step={1}
                  style={{ width: '130px', padding: '4px 8px', fontSize: '12.5px' }}
                  disabled={busy}
                  placeholder={`金額 (${pointUnit})`}
                  value={draft.pointTransferAmount}
                  onInput={(e) =>
                    onUpdateDraft((prev) => ({
                      ...prev,
                      pointTransferAmount: (e.target as HTMLInputElement).value,
                    }))
                  }
                />
                <span class="muted-note">
                  {pointUnit}（発効Tickの産出加算後の残高で最終判定されます）
                </span>
                {pointAmountInvalid && (
                  <span class="muted-note" style={{ color: '#fca5a5' }}>
                    1以上の整数を入力してください
                  </span>
                )}
              </div>
            )}
          </div>
        </div>

        <div
          style={{
            display: 'flex',
            justifyContent: 'space-between',
            alignItems: 'center',
            gap: '8px',
            flexWrap: 'wrap',
            marginTop: '14px',
          }}
        >
          <span class="muted-note">
            選択条件: <strong>{termCount} 件</strong>
            {isCounter && '（送信すると元提案は削除され却下クールダウンなしで置き換わります）'}
          </span>
          <div style={{ display: 'flex', gap: '8px' }}>
            {emptyCession && <span role="alert">有効0マスの割譲条件を削除するか再選択してください</span>}
            <button type="button" class="btn" disabled={busy} onClick={onClose}>
              キャンセル
            </button>
            <button
              type="button"
              class="btn btn-primary"
              disabled={!canSubmit}
              onClick={onSubmit}
            >
              {busy ? '送信中...' : submitLabel}
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}
