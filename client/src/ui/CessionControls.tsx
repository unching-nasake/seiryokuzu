import { useEffect, useRef, useState } from 'preact/hooks';
import {
  canAcceptCession,
  canManageOutgoingCession,
  CessionEditTool,
  CessionSelectionSummary,
  formatAnnexationMembers,
  isIncomingCessionForFaction,
  isOutgoingCessionForFaction,
  normalizeCessionDirection,
} from '../shared/cession';
import {
  CessionDirection,
  CessionMode,
  CessionProposalDetail,
  DEFAULT_POINT_UNIT,
  DiplomacyState,
  FactionSummary,
  HoverInfo,
  PALETTE_HEX,
} from '../shared/protocol';
import { useCompactViewport } from './useCompactViewport';
import { useModalFocusTrap } from './useModalFocusTrap';

function CessionHoverReadout({
  subscribeInspect,
  getActiveInfo,
  factionMap,
  maxLayers,
}: {
  subscribeInspect: (cb: () => void) => () => void;
  getActiveInfo: () => HoverInfo | null;
  factionMap: Map<number, FactionSummary>;
  maxLayers: number;
}) {
  const [, setTick] = useState(0);
  useEffect(() => subscribeInspect(() => setTick((t) => t + 1)), [subscribeInspect]);
  const info = getActiveInfo();
  if (!info) {
    return <span class="auto-paint-hover-readout muted">座標 (--, --)</span>;
  }
  const ownerName =
    info.terrain !== 1
      ? '海域'
      : info.factionId > 0
        ? factionMap.get(info.factionId)?.name ?? `勢力#${info.factionId}`
        : '空き地';
  return (
    <span class="auto-paint-hover-readout">
      ({info.x}, {info.y}) {info.terrain === 1 ? '陸' : '海'} · {ownerName}
      {info.terrain === 1 && info.factionId > 0
        ? ` (${info.layers}/${maxLayers}層${info.isCore ? ' · 中核' : ''})`
        : ''}
    </span>
  );
}

export interface CeasefirePickModeProps {
  targetFactionId: number;
  maxSpans: number;
  onConfirmPick: () => void;
  onCancelPick: () => void;
}

interface CessionEditorBarProps {
  direction: CessionDirection;
  myFaction: FactionSummary;
  factions: FactionSummary[];
  diplomacy: DiplomacyState;
  targetFactionId: number;
  requestAdjacentFactionIds?: number[];
  isLeader: boolean;
  annexationMembers: string | null;
  maxLayers: number;
  tool: CessionEditTool;
  spacePanning: boolean;
  summary: CessionSelectionSummary;
  spanCount: number;
  maxSpans: number;
  busy: boolean;
  ceasefirePickMode?: CeasefirePickModeProps | null;
  subscribeInspect: (cb: () => void) => () => void;
  getActiveInfo: () => HoverInfo | null;
  onChangeTargetFaction: (factionId: number) => void;
  onChangeTool: (tool: CessionEditTool) => void;
  onSelectAllTerritory: () => void;
  onClear: () => void;
  onFocusSelection: () => void;
  onBackToFaction: () => void;
  onExit: () => void;
  onSubmitClick: () => void;
  onZoomIn: () => void;
  onZoomOut: () => void;
}

/** マップ上で割譲領土（提案または要求）を選択する下部ツールバー */
export function CessionEditorBar({
  direction,
  myFaction,
  factions,
  diplomacy,
  targetFactionId,
  requestAdjacentFactionIds = [],
  isLeader,
  annexationMembers,
  maxLayers,
  tool,
  spacePanning,
  summary,
  spanCount,
  maxSpans,
  busy,
  ceasefirePickMode = null,
  subscribeInspect,
  getActiveInfo,
  onChangeTargetFaction,
  onChangeTool,
  onSelectAllTerritory,
  onClear,
  onFocusSelection,
  onBackToFaction,
  onExit,
  onSubmitClick,
  onZoomIn,
  onZoomOut,
}: CessionEditorBarProps) {
  const { isMobile, isTouchUi } = useCompactViewport();
  const [collapsed, setCollapsed] = useState<boolean>(isMobile);

  useEffect(() => {
    setCollapsed(isMobile);
  }, [isMobile]);

  const isRequest = direction === 'request';
  const adjacentFactionIdSet = new Set(
    isRequest ? requestAdjacentFactionIds : summary.adjacentFactionIds
  );
  const adjacentFactions = factions.filter(
    (f) => f.id !== myFaction.id && adjacentFactionIdSet.has(f.id)
  );
  const warSet = new Set<number>();
  for (const w of diplomacy.wars) {
    if (w.faction_a === myFaction.id) warSet.add(w.faction_b);
    else if (w.faction_b === myFaction.id) warSet.add(w.faction_a);
  }
  const truceSet = new Set<number>();
  for (const t of diplomacy.truces ?? []) {
    if (t.remaining_ticks <= 0) continue;
    if (t.faction_a === myFaction.id) truceSet.add(t.faction_b);
    else if (t.faction_b === myFaction.id) truceSet.add(t.faction_a);
  }
  const allySet = new Set<number>();
  for (const a of diplomacy.alliances ?? []) {
    if (!a.members.includes(myFaction.id)) continue;
    for (const memberId of a.members) {
      if (memberId !== myFaction.id) allySet.add(memberId);
    }
  }
  const alreadyProposedSet = new Set<number>(
    (diplomacy.cession_proposals ?? [])
      .filter((p) =>
        isRequest
          ? normalizeCessionDirection(p.direction) === 'request' && p.to_faction_id === myFaction.id
          : normalizeCessionDirection(p.direction) === 'offer' && p.from_faction_id === myFaction.id
      )
      .map((p) => (isRequest ? p.from_faction_id : p.to_faction_id))
  );

  const isPickMode = ceasefirePickMode !== null;
  const effectiveMaxSpans = ceasefirePickMode ? ceasefirePickMode.maxSpans : maxSpans;
  const fMap = new Map(factions.map((f) => [f.id, f]));
  const targetFaction = isPickMode
    ? (fMap.get(ceasefirePickMode.targetFactionId) ?? null)
    : targetFactionId > 0 && adjacentFactionIdSet.has(targetFactionId)
      ? (fMap.get(targetFactionId) ?? null)
      : null;
  const remainingCount = Math.max(0, summary.totalTerritory - summary.selectedCount);
  const canManageAnnex = canManageOutgoingCession({ direction, mode: 'all' }, isLeader, true);
  const pickBlockedAll = isPickMode && summary.isAnnexation;
  const viceBlockedAll = !isPickMode && summary.isAnnexation && !canManageAnnex;
  const allCoresBlockedPartial = summary.wouldLoseAllCoresOnPartial;
  const spansExceeded = (isPickMode || !summary.isAnnexation) && spanCount > effectiveMaxSpans;
  const noAdjacentTarget = isPickMode
    ? summary.selectedCount > 0 &&
      !summary.adjacentFactionIds.includes(
        isRequest ? myFaction.id : ceasefirePickMode.targetFactionId
      )
    : isRequest
      ? summary.selectedCount > 0 && !summary.adjacentFactionIds.includes(myFaction.id)
      : summary.selectedCount > 0 && adjacentFactions.length === 0;
  const alreadyProposedToTarget =
    !isPickMode && targetFaction !== null && alreadyProposedSet.has(targetFaction.id);

  const canPropose =
    !busy &&
    targetFaction !== null &&
    !alreadyProposedToTarget &&
    !noAdjacentTarget &&
    summary.selectedCount > 0 &&
    !pickBlockedAll &&
    !viceBlockedAll &&
    !allCoresBlockedPartial &&
    !spansExceeded;

  const submitLabel = isPickMode
    ? 'この範囲を停戦条件に設定'
    : isRequest
      ? summary.isAnnexation
        ? '併合を要求...'
        : '割譲を要求...'
      : summary.isAnnexation
        ? '併合を提案...'
        : '割譲を提案...';
  const handleSubmit = isPickMode ? ceasefirePickMode.onConfirmPick : onSubmitClick;
  const handleBack = isPickMode ? ceasefirePickMode.onCancelPick : onBackToFaction;

  const toolGuide =
    !isTouchUi && spacePanning
      ? 'Space押下中: ドラッグでマップ移動'
      : tool === 'cluster'
        ? isRequest
          ? isTouchUi
            ? '相手勢力の領土をタップすると陸続きの領域を一括選択/解除します'
            : '相手勢力の領土をクリックすると陸続きの領域を一括選択/解除します'
          : isTouchUi
            ? '自勢力の領土をタップすると陸続きの領域を一括選択/解除します'
            : '自勢力の領土をクリックすると陸続きの領域を一括選択/解除します'
        : tool === 'rect'
          ? isRequest
            ? isTouchUi
              ? 'ドラッグで矩形範囲内の相手勢力領土を選択します'
              : 'ドラッグで矩形選択 · Alt+ドラッグで解除'
            : isTouchUi
              ? 'ドラッグで矩形範囲内の自勢力領土を選択します'
              : 'ドラッグで矩形選択 · Alt+ドラッグで解除'
          : tool === 'cell'
            ? isRequest
              ? isTouchUi
                ? 'タップ・なぞりで相手勢力マスを個別選択/解除します'
                : 'クリック・なぞりで相手勢力マスを個別選択/解除します'
              : isTouchUi
                ? 'タップ・なぞりで自勢力マスを個別選択/解除します'
                : 'クリック・なぞりで自勢力マスを個別選択/解除します'
            : tool === 'erase'
              ? isTouchUi
                ? 'タップ・なぞりで選択を解除します'
                : 'クリック・なぞりで選択を解除します'
              : 'ドラッグでマップ移動（選択は変わりません）';

  const proposeButtonTitle =
    summary.selectedCount === 0
      ? isRequest
        ? '割譲を要求する領土を1マス以上選択してください'
        : '割譲する領土を1マス以上選択してください'
      : noAdjacentTarget
        ? isRequest
          ? '選択した範囲が自勢力と隣接または同じ海域の沿岸で接続されていません（隣接マスまたは沿岸マスを含めてください）'
          : '選択したマスと隣接または同じ海域の沿岸で接続できる他勢力がありません'
        : !targetFaction
          ? isRequest
            ? '要求先勢力を選択してください'
            : '割譲先勢力を選択してください'
          : alreadyProposedToTarget
            ? isRequest
              ? 'この勢力へは既に割譲を要求中です'
              : 'この勢力へは既に割譲を提案中です'
            : pickBlockedAll
              ? '停戦条件の割譲では全領土（併合）は指定できません（1マス以上残してください）'
              : viceBlockedAll
                ? '全領土割譲（併合）を提案できるのは勢力主のみです（1マス以上残してください）'
                : allCoresBlockedPartial
                  ? isRequest
                    ? '部分割譲要求では相手勢力の中核マスをすべて指定することはできません（最低1マスの中核を残してください）'
                    : '部分割譲では自勢力の中核マスをすべて手放すことはできません（最低1マスの中核を残してください）'
                  : spansExceeded
                    ? `選択形状が複雑すぎます（分割数 ${spanCount}/${effectiveMaxSpans}）`
                    : undefined;

  return (
    <aside
      class={`auto-paint-editor-bar cession-editor-bar ${collapsed ? 'toolbar-collapsed' : ''}`}
      aria-label={isRequest ? '割譲要求範囲選択ツールバー' : '領土割譲範囲選択ツールバー'}
    >
      <div class="auto-paint-editor-header">
        <div style={{ display: 'flex', alignItems: 'center', gap: '8px', flexWrap: 'wrap' }}>
          <span class="debug-badge">
            {isPickMode
              ? isRequest
                ? '停戦条件: 割譲要求を選択中'
                : '停戦条件: 割譲提供を選択中'
              : isRequest
                ? '割譲要求を選択中'
                : '領土割譲を選択中'}
          </span>
          <label
            style={{
              display: 'inline-flex',
              alignItems: 'center',
              gap: '6px',
              fontSize: '12px',
              fontWeight: 600,
            }}
          >
            <span>{isRequest ? '要求先:' : '割譲先:'}</span>
            {targetFaction && (
              <span
                class="color-dot"
                style={{
                  background: PALETTE_HEX[targetFaction.color_id & 0xff],
                  marginRight: 0,
                }}
              />
            )}
            <select
              class="input"
              style={{ width: 'auto', minWidth: '150px', padding: '3px 8px', fontSize: '12px' }}
              value={targetFaction ? targetFaction.id : 0}
              disabled={busy || isPickMode || adjacentFactions.length === 0}
              onChange={(e) => onChangeTargetFaction(Number((e.target as HTMLSelectElement).value))}
            >
              {isPickMode ? (
                <option value={targetFaction?.id ?? ceasefirePickMode.targetFactionId}>
                  {targetFaction?.name ?? `勢力 #${ceasefirePickMode.targetFactionId}`}（固定）
                </option>
              ) : !isRequest && summary.selectedCount === 0 ? (
                <option value={0}>マスを選択してください</option>
              ) : adjacentFactions.length === 0 ? (
                <option value={0}>接している勢力なし</option>
              ) : (
                <>
                  {targetFaction === null && (
                    <option value={0}>
                      {isRequest ? '要求先を選択してください' : '割譲先を選択してください'}
                    </option>
                  )}
                  {adjacentFactions.map((f) => {
                    const statusLabel = warSet.has(f.id)
                      ? '戦争中'
                      : truceSet.has(f.id)
                        ? '停戦中'
                        : allySet.has(f.id)
                          ? '同盟'
                          : '中立';
                    const proposedTag = alreadyProposedSet.has(f.id)
                      ? isRequest
                        ? '・要求中'
                        : '・提案中'
                      : '';
                    return (
                      <option key={f.id} value={f.id}>
                        {f.name} ({statusLabel}
                        {proposedTag})
                      </option>
                    );
                  })}
                </>
              )}
            </select>
          </label>
          <span style={{ fontSize: '12px', fontWeight: 700, fontVariantNumeric: 'tabular-nums' }}>
            選択 {summary.selectedCount.toLocaleString()} / {summary.totalTerritory.toLocaleString()}{' '}
            マス
          </span>
        </div>

        <div class="auto-paint-camera-btns">
          <button
            type="button"
            class="btn btn-sm"
            disabled={summary.selectedCount === 0}
            title="選択中の範囲へカメラを合わせます"
            onClick={onFocusSelection}
          >
            範囲表示
          </button>
          <button type="button" class="btn btn-sm" title="拡大" aria-label="マップを拡大" onClick={onZoomIn}>
            ＋
          </button>
          <button type="button" class="btn btn-sm" title="縮小" aria-label="マップを縮小" onClick={onZoomOut}>
            －
          </button>
          <button
            type="button"
            class="btn btn-sm"
            aria-expanded={!collapsed}
            onClick={() => setCollapsed((prev) => !prev)}
          >
            {collapsed ? '▲ ツール' : '▼ 畳む'}
          </button>
        </div>
      </div>

      {collapsed && annexationMembers && (
        <div class="multi-select-chip chip-capture">{annexationMembers}</div>
      )}
      {collapsed ? (
        <div class="toolbar-collapsed-actions">
          <div class="toolbar-collapsed-tools" role="group" aria-label="選択ツール">
            <button
              type="button"
              class={`btn btn-sm ${tool === 'cell' ? 'btn-primary' : ''}`}
              aria-pressed={tool === 'cell'}
              disabled={busy}
              onClick={() => onChangeTool('cell')}
            >
              マス
            </button>
            <button
              type="button"
              class={`btn btn-sm ${tool === 'rect' ? 'btn-primary' : ''}`}
              aria-pressed={tool === 'rect'}
              disabled={busy}
              onClick={() => onChangeTool('rect')}
            >
              矩形
            </button>
            <button
              type="button"
              class={`btn btn-sm ${tool === 'cluster' ? 'btn-primary' : ''}`}
              aria-pressed={tool === 'cluster'}
              disabled={busy}
              onClick={() => onChangeTool('cluster')}
            >
              塊
            </button>
            <button
              type="button"
              class={`btn btn-sm ${tool === 'erase' ? 'btn-danger' : ''}`}
              aria-pressed={tool === 'erase'}
              disabled={busy}
              onClick={() => onChangeTool('erase')}
            >
              削除
            </button>
            <button
              type="button"
              class={`btn btn-sm ${tool === 'pan' ? 'btn-primary' : ''}`}
              aria-pressed={tool === 'pan'}
              disabled={busy}
              onClick={() => onChangeTool('pan')}
            >
              移動
            </button>
          </div>
          <div class="toolbar-collapsed-primary">
            <button type="button" class="btn btn-sm" disabled={busy} onClick={handleBack}>
              {isPickMode ? '条件設定へ戻る' : '戻る'}
            </button>
            <button
              type="button"
              class={`btn btn-sm ${!isPickMode && summary.isAnnexation ? 'btn-danger' : 'btn-primary'}`}
              disabled={!canPropose}
              title={proposeButtonTitle}
              onClick={handleSubmit}
            >
              {submitLabel}
            </button>
          </div>
        </div>
      ) : (
        <>
          <div class="auto-paint-meta-row">
            <CessionHoverReadout
              subscribeInspect={subscribeInspect}
              getActiveInfo={getActiveInfo}
              factionMap={fMap}
              maxLayers={maxLayers}
            />
            <div class="multi-select-chips">
              <span class="multi-select-chip chip-claim">
                {isRequest ? '要求' : '割譲'} {summary.selectedCount.toLocaleString()}マス
              </span>
              {summary.selectedCoreCount > 0 && (
                <span
                  class="multi-select-chip chip-war"
                  title="中核マスは重ね塗り数を維持したまま、受取勢力の非中核マスになります"
                >
                  うち中核 {summary.selectedCoreCount.toLocaleString()}マス
                </span>
              )}
              <span class="multi-select-chip chip-reinforce">
                {isRequest ? '相手残存' : '残存'} {remainingCount.toLocaleString()}マス
              </span>
              {summary.isAnnexation && (
                <span class="multi-select-chip chip-capture">
                  ⚠️ {isRequest ? '併合要求' : '併合提案'} · {annexationMembers}
                </span>
              )}
            </div>
            <span style={{ fontSize: '11px', color: 'var(--text-muted)', marginLeft: 'auto' }}>
              {toolGuide}
            </span>
          </div>

          {(pickBlockedAll ||
            viceBlockedAll ||
            allCoresBlockedPartial ||
            noAdjacentTarget ||
            alreadyProposedToTarget ||
            spansExceeded) && (
            <div class="cession-inline-alert">
              {pickBlockedAll
                ? '※ 停戦条件の割譲では全領土（併合）を指定できません。最低1マス残すよう選択を解除してください。'
                : viceBlockedAll
                  ? '※ 全領土の割譲（併合）を提案できるのは勢力主のみです。1マス以上残すよう選択を解除してください。'
                  : allCoresBlockedPartial
                    ? isRequest
                      ? '※ 部分割譲要求では相手勢力の中核マスをすべて指定することはできません。最低1マスの中核を残すか、全領土を選択（併合要求）してください。'
                      : '※ 部分割譲では自勢力の中核マスをすべて手放すことはできません。最低1マスの中核を残すか、全領土を選択（併合）してください。'
                    : noAdjacentTarget
                      ? isRequest
                        ? '※ 選択したマスが自勢力と隣接または同じ海域の沿岸で接続されていません。自勢力と隣接するマス、または同じ海域に面した沿岸マスを含めて選択してください。'
                        : '※ 選択したマスと隣接または同じ海域の沿岸で接続できる他勢力がありません。割譲先勢力と隣接するマス、または同じ海域の沿岸マスを含めて選択してください。'
                      : alreadyProposedToTarget
                        ? isRequest
                          ? '※ この勢力には既に割譲を要求中です（別の勢力を選ぶか、既存要求を取り下げてください）。'
                          : '※ この勢力には既に割譲を提案中です（別の勢力を選ぶか、既存提案を取り下げてください）。'
                        : `※ 選択形状が複雑すぎます（分割数 ${spanCount} / 上限 ${effectiveMaxSpans}）。矩形選択などでまとまった形に整理してください。`}
            </div>
          )}

          <div class="auto-paint-editor-tools">
            <div style={{ display: 'flex', gap: '5px', flexWrap: 'wrap', alignItems: 'center' }}>
              <button
                type="button"
                class={`btn btn-sm ${tool === 'cell' ? 'btn-primary' : ''}`}
                disabled={busy}
                title={
                  isRequest
                    ? isTouchUi
                      ? 'タップ・なぞりで相手勢力マスを個別選択/解除'
                      : 'クリック・なぞりで相手勢力マスを個別選択/解除 (C)'
                    : isTouchUi
                      ? 'タップ・なぞりで個別マスを選択/解除'
                      : 'クリック・なぞりで個別マスを選択/解除 (C)'
                }
                onClick={() => onChangeTool('cell')}
              >
                マス選択{!isTouchUi && <span class="desktop-only-inline"> (C)</span>}
              </button>
              <button
                type="button"
                class={`btn btn-sm ${tool === 'rect' ? 'btn-primary' : ''}`}
                disabled={busy}
                title={
                  isRequest
                    ? 'ドラッグで矩形内の相手勢力領土を選択 (R)'
                    : 'ドラッグで矩形内の自勢力領土を選択 (R)'
                }
                onClick={() => onChangeTool('rect')}
              >
                矩形選択{!isTouchUi && <span class="desktop-only-inline"> (R)</span>}
              </button>
              <button
                type="button"
                class={`btn btn-sm ${tool === 'cluster' ? 'btn-primary' : ''}`}
                disabled={busy}
                title={
                  isRequest
                    ? isTouchUi
                      ? 'タップした位置から陸続きの相手勢力領土を一括選択/解除'
                      : 'クリックした位置から陸続きの相手勢力領土を一括選択/解除 (K)'
                    : isTouchUi
                      ? 'タップした位置から陸続きの自勢力領土を一括選択/解除'
                      : 'クリックした位置から陸続きの自勢力領土を一括選択/解除 (K)'
                }
                onClick={() => onChangeTool('cluster')}
              >
                塊選択{!isTouchUi && <span class="desktop-only-inline"> (K)</span>}
              </button>
              <button
                type="button"
                class={`btn btn-sm ${tool === 'erase' ? 'btn-danger' : ''}`}
                disabled={busy}
                title={isTouchUi ? 'タップ・なぞりで選択解除' : 'クリック・なぞりで選択解除 (E)'}
                onClick={() => onChangeTool('erase')}
              >
                解除{!isTouchUi && <span class="desktop-only-inline"> (E)</span>}
              </button>
              <button
                type="button"
                class={`btn btn-sm ${tool === 'pan' ? 'btn-primary' : ''}`}
                disabled={busy}
                title="マップ移動 (V / Space長押し)"
                onClick={() => onChangeTool('pan')}
              >
                移動{!isTouchUi && <span class="desktop-only-inline"> (V)</span>}
              </button>
              {!isPickMode && (
                <>
                  <span class="multi-select-tool-sep" aria-hidden="true" />
                  <button
                    type="button"
                    class="btn btn-sm btn-gold"
                    disabled={
                      busy ||
                      !canManageAnnex ||
                      summary.totalTerritory === 0 ||
                      (isRequest && targetFaction === null)
                    }
                    title={
                      isRequest
                        ? '要求先勢力の全領土を選択して併合（全メンバー移籍）として要求します'
                        : isLeader
                          ? '自勢力の全領土を選択して併合（全メンバー移籍）として提案します'
                          : '全領土割譲（併合）の選択は勢力主のみ実行できます'
                    }
                    onClick={onSelectAllTerritory}
                  >
                    {isRequest ? '全領土を選択（併合要求）' : '全領土を選択（併合）'}
                  </button>
                </>
              )}
            </div>

            <div style={{ display: 'flex', gap: '6px', flexWrap: 'wrap', alignItems: 'center' }}>
              <button
                type="button"
                class="btn btn-sm"
                disabled={busy || summary.selectedCount === 0}
                title={
                  isTouchUi
                    ? '選択中のマスをすべて解除します'
                    : '選択中のマスをすべて解除します (Delete / Backspace)'
                }
                onClick={onClear}
              >
                クリア
              </button>
              <button type="button" class="btn btn-sm" disabled={busy} onClick={handleBack}>
                {isPickMode ? '条件設定へ戻る' : '勢力画面へ戻る'}
              </button>
              {!isPickMode && (
                <button type="button" class="btn btn-sm btn-exit" disabled={busy} onClick={onExit}>
                  終了
                </button>
              )}
              <button
                type="button"
                class={`btn btn-sm ${!isPickMode && summary.isAnnexation ? 'btn-danger' : 'btn-primary'}`}
                disabled={!canPropose}
                title={proposeButtonTitle}
                onClick={handleSubmit}
              >
                {submitLabel}
              </button>
            </div>
          </div>
        </>
      )}
    </aside>
  );
}

interface CessionPreviewBarProps {
  feedback?: string | null;
  detail: CessionProposalDetail;
  myFactionId: number;
  isLeader: boolean;
  isViceLeader: boolean;
  isPhaseLocked: boolean;
  factionMap: Map<number, FactionSummary>;
  busy: boolean;
  onFocusRange: () => void;
  onAcceptClick: () => void;
  onReject: () => void;
  onCancel: () => void;
  onBackToFaction: () => void;
  onClose: () => void;
}

/** 届いた・送信中の割譲提案をマップ上でグラフィカルに確認しながら応答する下部バー */
export function CessionPreviewBar({
  feedback,
  detail,
  myFactionId,
  isLeader,
  isViceLeader,
  isPhaseLocked,
  factionMap,
  busy,
  onFocusRange,
  onAcceptClick,
  onReject,
  onCancel,
  onBackToFaction,
  onClose,
}: CessionPreviewBarProps) {
  const fromFac = factionMap.get(detail.from_faction_id);
  const toFac = factionMap.get(detail.to_faction_id);
  const direction = normalizeCessionDirection(detail.direction);
  const isRequest = direction === 'request';
  const isIncoming = isIncomingCessionForFaction(detail, myFactionId);
  const isOutgoing = isOutgoingCessionForFaction(detail, myFactionId);
  const isAnnex = detail.mode === 'all';
  const wouldLoseAllCores = Boolean(detail.would_lose_all_cores_on_partial);
  const notAdjacentToTarget = Boolean(detail.not_adjacent_to_target);
  const hasAcceptPerm = canAcceptCession(
    { direction, mode: detail.mode },
    isLeader,
    isViceLeader
  );
  const canReject = !busy && !isPhaseLocked && isIncoming && (isLeader || isViceLeader);
  const canRespond = !busy && !isPhaseLocked && isIncoming && hasAcceptPerm && detail.active_cell_count > 0;
  const needsRecheck = detail.would_lose_all_on_partial || wouldLoseAllCores || notAdjacentToTarget;
  const canCancel =
    !busy &&
    !isPhaseLocked &&
    isOutgoing &&
    canManageOutgoingCession({ direction, mode: detail.mode }, isLeader, isViceLeader);

  return (
    <aside
      class="auto-paint-editor-bar cession-preview-bar"
      aria-label={isRequest ? '割譲要求マップ確認バー' : '割譲提案マップ確認バー'}
    >
      <div class="auto-paint-editor-header">
        <div style={{ display: 'flex', alignItems: 'center', gap: '8px', flexWrap: 'wrap' }}>
          <span
            class={`mini-badge ${isAnnex ? 'badge-annex' : isRequest ? 'badge-cession-request' : 'badge-cession'}`}
          >
            {isRequest
              ? isAnnex
                ? '⚠️ 併合要求（全領土）'
                : '割譲要求'
              : isAnnex
                ? '⚠️ 併合（全領土割譲）'
                : '部分割譲'}
          </span>
          <span style={{ fontSize: '13px', fontWeight: 700 }}>
            <span
              class="color-dot"
              style={{ background: PALETTE_HEX[(fromFac?.color_id ?? 0) & 0xff] }}
            />
            {fromFac?.name ?? `勢力 #${detail.from_faction_id}`}
            {' → '}
            <span
              class="color-dot"
              style={{ background: PALETTE_HEX[(toFac?.color_id ?? 0) & 0xff] }}
            />
            {toFac?.name ?? `勢力 #${detail.to_faction_id}`}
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

      <div class="auto-paint-meta-row">
        <div class="multi-select-chips">
          <span class="multi-select-chip chip-claim">
            対象 {detail.active_cell_count.toLocaleString()}マス
          </span>
          {detail.active_core_count > 0 && (
            <span
              class="multi-select-chip chip-war"
              title="中核マスは重ね塗り数を維持したまま、受取勢力の非中核マスになります"
            >
              うち中核 {detail.active_core_count.toLocaleString()}マス
            </span>
          )}
          {detail.lost_cell_count > 0 && (
            <span
              class="multi-select-chip chip-skip"
              title="提案・要求後に他勢力に奪われる等で失効したマス（グレー斜線表示）"
            >
              失効 {detail.lost_cell_count.toLocaleString()}マス
            </span>
          )}
          {isAnnex && (
            <span class="multi-select-chip chip-capture">
              {formatAnnexationMembers(detail)}
            </span>
          )}
        </div>
        <span style={{ fontSize: '11px', color: 'var(--text-muted)', marginLeft: 'auto' }}>
          斜線領域が{isRequest ? '割譲要求対象' : '割譲対象'} · オレンジ破線枠が非中核化される中核マス
        </span>
      </div>

      {busy && <div role="status">割譲を処理中…</div>}
      {feedback && <div role="alert">{feedback}</div>}
      {detail.active_cell_count === 0 && (
        <div class="cession-inline-alert">
          ※ 対象の領土が現在すべて失われているため承認できません。「失効として取消」で整理できます（クールダウンは発生しません）。
        </div>
      )}
      {detail.would_lose_all_on_partial && (
        <div class="cession-inline-alert">
          ※ {isRequest ? '要求' : '提案'}後に割譲元の他領土が減少したため、この部分割譲を承認すると全領土を失います。意図しない併合を防ぐため承認できません（併合は全領土割譲として再{isRequest ? '要求' : '提案'}してください）。
        </div>
      )}
      {wouldLoseAllCores && (
        <div class="cession-inline-alert">
          ※ {isRequest ? '要求' : '提案'}後に割譲元の中核マスが減少したため、この部分割譲を承認すると中核マスをすべて失います。承認できません（最低1マスの中核を残すか、全領土割譲として再{isRequest ? '要求' : '提案'}してください）。
        </div>
      )}
      {notAdjacentToTarget && (
        <div class="cession-inline-alert">
          ※ {isRequest ? '要求' : '提案'}後の戦況変化により、対象領土と受取勢力が隣接・海越え沿岸で接続されなくなったため承認できません。
        </div>
      )}

      <div class="auto-paint-editor-tools">
        <span style={{ fontSize: '11.5px', color: 'var(--text-muted)' }}>
          {isPhaseLocked
            ? '現在は開催中ではないため操作できません。'
            : isIncoming
              ? isRequest && isAnnex && !isLeader
                ? isViceLeader
                  ? '全領土の割譲（併合）要求の承認は勢力主のみ実行できます（却下は可能）。'
                  : '併合要求の承認は勢力主、却下は勢力主または副主のみ実行できます。'
                : isLeader || isViceLeader
                  ? isRequest
                    ? 'マップ上で要求範囲を確認し、割譲を承認または却下してください。'
                    : 'マップ上で対象範囲を確認し、承認または却下を選んでください。'
                  : '割譲の承認・却下は勢力主または副主のみ実行できます。'
              : isOutgoing
                ? isAnnex && !isRequest && !isLeader
                  ? '併合提案の取り下げは勢力主のみ実行できます。'
                  : '相手勢力の承認待ちです。'
                : '閲覧専用プレビューです。'}
        </span>

        <div style={{ display: 'flex', gap: '6px', flexWrap: 'wrap', alignItems: 'center' }}>
          {isIncoming && (
            <>
              <button
                type="button"
                class={`btn btn-sm ${isAnnex || isRequest ? 'btn-danger' : 'btn-primary'}`}
                disabled={!canRespond}
                title={
                  isRequest && isAnnex && !isLeader
                    ? '全領土の割譲（併合）要求を承認できるのは勢力主のみです'
                    : !isLeader && !isViceLeader
                      ? '勢力主または副主権限が必要です'
                      : undefined
                }
                onClick={onAcceptClick}
              >
                {needsRecheck ? '承認条件を再確認' : isRequest
                  ? isAnnex
                    ? '承認して併合を受け入れる'
                    : '承認して領土を割譲'
                  : isAnnex
                    ? '承認して併合する'
                    : '承認して割譲を受け取る'}
              </button>
              <button
                type="button"
                class="btn btn-sm"
                disabled={!canReject}
                onClick={onReject}
              >
                {detail.active_cell_count === 0 ? '失効として取消' : '却下'}
              </button>
            </>
          )}
          {isOutgoing && (
            <button
              type="button"
              class="btn btn-sm btn-danger"
              disabled={!canCancel}
              onClick={onCancel}
            >
              {isRequest ? '要求を取り下げ' : '提案を取り下げ'}
            </button>
          )}
        </div>
      </div>
    </aside>
  );
}

interface CessionConfirmModalProps {
  checking?: boolean;
  kind: 'propose' | 'accept' | 'reject';
  direction: CessionDirection;
  mode: CessionMode;
  fromFactionName: string;
  fromColorId: number;
  toFactionName: string;
  toColorId: number;
  cellCount: number;
  coreCount: number;
  annexationMembers: string | null;
  absorbedDebt?: number | null;
  pointUnit?: string;
  isExpired?: boolean;
  busy: boolean;
  onCancel: () => void;
  onConfirm: () => void;
}

/** 割譲提案・要求の送信・承認・却下時の誤操作防止確認ダイアログ */
export function CessionConfirmModal({
  checking,
  kind,
  direction,
  mode,
  fromFactionName,
  fromColorId,
  toFactionName,
  toColorId,
  cellCount,
  coreCount,
  annexationMembers,
  absorbedDebt = null,
  pointUnit = DEFAULT_POINT_UNIT,
  isExpired = false,
  busy,
  onCancel,
  onConfirm,
}: CessionConfirmModalProps) {
  const cardRef = useRef<HTMLDivElement>(null);
  useModalFocusTrap(cardRef);
  const isAnnex = mode === 'all';
  const isRequest = direction === 'request';
  const isReject = kind === 'reject';

  return (
    <div class="modal-backdrop" onClick={() => !busy && onCancel()}>
      <div
        ref={cardRef}
        class="modal-card"
        role="dialog"
        aria-modal="true"
        aria-labelledby="cession-confirm-modal-title"
        tabIndex={-1}
        style={{ maxWidth: '480px' }}
        onClick={(e) => e.stopPropagation()}
      >
        <div class="modal-header">
          <h2
            id="cession-confirm-modal-title"
            style={{
              color: isReject
                ? isExpired
                  ? '#93c5fd'
                  : '#fcd34d'
                : isAnnex || (kind === 'accept' && isRequest)
                  ? '#fca5a5'
                  : '#93c5fd',
            }}
          >
            {kind === 'propose'
              ? isRequest
                ? isAnnex
                  ? '全領土割譲（併合）の要求確認'
                  : '領土割譲の要求確認'
                : isAnnex
                  ? '全領土割譲（併合）の提案確認'
                  : '領土割譲の提案確認'
              : isReject
                ? isExpired
                  ? isRequest
                    ? '失効した割譲要求の取消確認'
                    : '失効した割譲提案の取消確認'
                  : isRequest
                    ? isAnnex
                      ? '併合要求（全領土割譲）の却下確認'
                      : '割譲要求の却下確認'
                    : isAnnex
                      ? '併合（全領土割譲）提案の却下確認'
                      : '領土割譲提案の却下確認'
                : isRequest
                  ? isAnnex
                    ? '併合要求（全領土割譲）の承認確認'
                    : '割譲要求の承認確認（自勢力領土の割譲）'
                  : isAnnex
                    ? '併合（全領土割譲）の承認確認'
                    : '領土割譲の承認確認'}
          </h2>
          <button type="button" class="btn btn-sm btn-exit" disabled={busy} onClick={onCancel}>
            閉じる
          </button>
        </div>

        <div style={{ fontSize: '13px', lineHeight: 1.7, marginBottom: '12px' }}>
          <div style={{ marginBottom: '8px' }}>
            <strong>
              <span class="color-dot" style={{ background: PALETTE_HEX[fromColorId & 0xff] }} />
              {fromFactionName}
            </strong>
            {' → '}
            <strong>
              <span class="color-dot" style={{ background: PALETTE_HEX[toColorId & 0xff] }} />
              {toFactionName}
            </strong>
          </div>
          {isReject && isExpired ? (
            <>
              <div>
                対象領土: <strong>0 マス</strong>（すべて失効済み）
              </div>
              <div style={{ fontSize: '12px', color: 'var(--text-muted)', marginTop: '4px' }}>
                ※ 対象の領土が現在すべて失われているため、失効として取り消します（クールダウンは発生しません）。
              </div>
            </>
          ) : (
            <>
              <div>
                対象領土: <strong>{cellCount.toLocaleString()} マス</strong>
                {coreCount > 0 && (
                  <span>
                    （うち中核 <strong style={{ color: '#fdba74' }}>{coreCount.toLocaleString()} マス</strong>）
                  </span>
                )}
              </div>
              {isReject ? (
                <div style={{ fontSize: '12px', color: 'var(--text-muted)', marginTop: '4px' }}>
                  {isRequest
                    ? `※ 「${toFactionName}」からの${isAnnex ? '併合（全領土割譲）' : '領土割譲'}要求を却下します。この操作は取り消せません。`
                    : `※ 「${fromFactionName}」からの${isAnnex ? '併合（全領土割譲）' : '領土割譲'}提案を却下します。この操作は取り消せません。`}
                </div>
              ) : (
                <div style={{ fontSize: '12px', color: 'var(--text-muted)', marginTop: '4px' }}>
                  ※ 各マスの重ね塗り数は承認時のまま維持されます。受取勢力（{toFactionName}）の代表色に変わり、
                  <strong>すべて非中核マス</strong>になります（第三勢力の有効な旧中核履歴のみ保持）。
                </div>
              )}
              {kind === 'accept' && isRequest && !isAnnex && (
                <div style={{ fontSize: '12px', color: '#fcd34d', marginTop: '6px', fontWeight: 600 }}>
                  ⚠️ 承認すると自勢力（{fromFactionName}）の上記領土が「{toFactionName}」へ譲渡されます。
                </div>
              )}
            </>
          )}
        </div>

        {isAnnex && !isReject && (
          <div class="cession-warning-box">
            <strong>
              ⚠️ {isRequest && kind === 'accept' ? '併合受け入れ（自勢力消滅）の重要注意' : '併合（全領土割譲）の重要注意'}
            </strong>
            <div><strong>{annexationMembers}</strong></div>
            {absorbedDebt !== null && absorbedDebt < 0 && (
              <div
                style={{
                  marginTop: '6px',
                  padding: '6px 8px',
                  borderRadius: '4px',
                  background: 'rgba(239, 68, 68, 0.16)',
                  border: '1px solid rgba(248, 113, 113, 0.5)',
                  color: '#fecaca',
                  fontWeight: 700,
                }}
              >
                ⚠️ 負債の引き継ぎ警告: 「{fromFactionName}」の勢力ポイント負債{' '}
                <strong>
                  {absorbedDebt.toLocaleString()} {pointUnit}
                </strong>{' '}
                も「{toFactionName}」がそのまま背負います（残高からマイナスされます）。
              </div>
            )}
            <div>人数と上限は確認時点の情報です。送信時・承認時にサーバーで再判定します。</div>
            <ul>
              <li>
                承認されると「{fromFactionName}」は<strong>消滅</strong>します（この操作は取り消せません）。
              </li>
              <li>
                「{fromFactionName}」の全メンバー
                が「{toFactionName}」の<strong>一般メンバー（権限なし）</strong>として移籍します。
              </li>
              <li>移籍メンバーの自動塗り設定は安全のため無効化・リセットされます。</li>
            </ul>
          </div>
        )}

        <div style={{ display: 'flex', justifyContent: 'flex-end', gap: '8px', marginTop: '14px' }}>
          <button type="button" class="btn" disabled={busy} onClick={onCancel}>
            キャンセル
          </button>
          <button
            type="button"
            class={`btn ${
              isReject
                ? isExpired
                  ? 'btn-primary'
                  : 'btn-danger'
                : isAnnex || (kind === 'accept' && isRequest)
                  ? 'btn-danger'
                  : 'btn-primary'
            }`}
            disabled={busy || checking}
            onClick={onConfirm}
          >
            {checking ? '領地を再確認中…' : busy
              ? '処理中...'
              : kind === 'propose'
                ? isRequest
                  ? isAnnex
                    ? '併合を要求する'
                    : '割譲を要求する'
                  : isAnnex
                    ? '併合を提案する'
                    : '割譲を提案する'
                : isReject
                  ? isExpired
                    ? '失効として取り消す'
                    : isRequest
                      ? isAnnex
                        ? '併合要求を却下する'
                        : '割譲要求を却下する'
                      : isAnnex
                        ? '併合提案を却下する'
                        : '割譲提案を却下する'
                  : isRequest
                    ? isAnnex
                      ? '承認して併合を受け入れる'
                      : '承認して領土を割譲する'
                    : isAnnex
                      ? absorbedDebt !== null && absorbedDebt < 0
                        ? '負債を承知して併合を実行'
                        : '承認して併合を実行'
                      : '承認して割譲を実行'}
          </button>
        </div>
      </div>
    </div>
  );
}
