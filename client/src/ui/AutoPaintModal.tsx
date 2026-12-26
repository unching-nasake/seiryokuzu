import { AllianceSupportCheckbox } from './AllianceSupportCheckbox';
import { useManualTargets } from './modals/autoPaint/useManualTargets';
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'preact/hooks';
import { useModalFocusTrap } from './useModalFocusTrap';
import { TargetLayerPickerPanel } from './TargetLayerPicker';
import { AutoPaintApSection } from './modals/autoPaint/AutoPaintApSection';
import { AutoPaintStrategySection } from './modals/autoPaint/AutoPaintStrategySection';
import {
  AutoPaintTargetsSection,
  ColorPickerTarget,
} from './modals/autoPaint/AutoPaintTargetsSection';
import { api, ApiError, AutoPaintConfigResponse } from '../shared/api';
import { hasSupportRelation } from '../shared/diplomacy';
import type { AutoPaintSyncExpectation } from './hooks/useMetadataSync';
import {
  areAutoPaintDraftsEqual,
  areAutoPaintTargetsEqual,
  AutoPaintTargetsSummary,
  buildAutoPaintDraftFromUser,
  resumeAutoPaintDraft,
  autoPaintPatchVersions,
  cloneAutoPaintTargets,
  formatAutoPaintApSummary,
  normalizeAutoPaintPct,
  normalizeAutoPaintReserveAp,
  resolveAutoPaintStrategy,
} from '../shared/autoPaint';
import {
  AutoPaintApMode,
  AutoPaintDraft,
  AutoPaintMode,
  AutoPaintPctStep,
  AutoPaintRect,
  AutoPaintStrategy,
  AutoPaintTargets,
  DiplomacyState,
  FactionSummary,
  PALETTE_HEX,
  SeasonPhase,
  UserProfile,
} from '../shared/protocol';

export interface AutoPaintClearDraftOptions {
  expectedDraft?: AutoPaintDraft | null;
  expectedDraftRev?: number;
  expectedSaveId?: number;
}

type AutoPaintFieldKey =
  | 'enabled'
  | 'pct'
  | 'ap_mode'
  | 'reserve_ap'
  | 'mode'
  | 'target_layers'
  | 'targets'
  | 'strategy'
  | 'strategy_faction_id';

function isAutoPaintFieldEqual(a: AutoPaintDraft, b: AutoPaintDraft, key: AutoPaintFieldKey): boolean {
  if (key === 'targets') {
    return areAutoPaintTargetsEqual(a.targets, b.targets);
  }
  return a[key] === b[key];
}

function describeSettings(draft: AutoPaintDraft) {
  const strategy = { default: 'デフォルト', invade: '侵攻', defend: '防衛' }[draft.strategy];
  const mode = draft.mode === 'all' ? `通常 / ${strategy} ${draft.strategy_faction_id ? '#' + draft.strategy_faction_id : ''}` : '範囲';
  const ap = formatAutoPaintApSummary(draft.ap_mode, draft.pct, draft.reserve_ap);
  const color = (id?: number | null) => id == null ? '' : ` 色#${id}`;
  const coords = [
    ...draft.targets.rects.map(r => `(${r.x1},${r.y1})〜(${r.x2},${r.y2})${color(r.color_id)}`),
    ...draft.targets.cells.map(c => `(${c.x},${c.y})${color(c.color_id)}`),
  ].join('、');
  return `${draft.enabled ? 'ON' : 'OFF'} / ${mode} / ${ap} / ${draft.target_layers || '上限'}層 / 支援${draft.targets.alliance_support === false ? 'OFF' : 'ON'} / ${coords || '対象なし'}`;
}

export interface AutoPaintModalProps {
  user: UserProfile | null;
  myFaction: FactionSummary | null;
  factions: FactionSummary[];
  diplomacy: DiplomacyState;
  diplomacyLoaded?: boolean;
  phase: SeasonPhase;
  timelapseMode?: boolean;
  boardWidth: number;
  boardHeight: number;
  maxLayers: number;
  showAutoPaintTargets: boolean;
  onToggleShowAutoPaintTargets: (show: boolean) => void;
  draftAutoPaint?: AutoPaintDraft | null;
  autoPaintDraftRevRef?: { current: number };
  autoPaintModalSaveIdRef?: { current: number };
  autoPaintModalTargetsRef?: { current: AutoPaintTargets | null };
  onClearDraftAutoPaint?: (opts?: AutoPaintClearDraftOptions) => void;
  onSyncDraftAutoPaint?: (draft: AutoPaintDraft) => void;
  onStartMapSelectAutoPaint?: (
    draft: AutoPaintDraft,
    initialTool?: 'rect' | 'cell' | 'capture'
  ) => void;
  onFocusAutoPaintRect?: (rect: AutoPaintRect, index?: number) => void;
  onFocusAutoPaintCell?: (cell: { x: number; y: number }) => void;
  recentColors?: number[];
  onRecordRecentColor?: (colorId: number) => void;
  subscribeSummary?: import('./hooks/useLiveSignal').SubscribeLive;
  summarizeTargets?: (
    targets: AutoPaintTargets,
    targetLayers: number
  ) => AutoPaintTargetsSummary;
  onOpenAuth?: () => void;
  onOpenFaction?: () => void;
  onClose: () => void;
  closeHandlerRef?: { current: (() => void) | null };
  clientInstanceId?: string;
  authGenRef?: { current: number };
  modalDirtyRef?: { current: boolean };
  isAutoPaintSessionCurrent?: (expected: AutoPaintSyncExpectation) => boolean;
  onAutoPaintSaved?: (res: AutoPaintConfigResponse, expected?: AutoPaintSyncExpectation) => void;
  onRefresh: () => Promise<void>;
  onToast: (msg: string, kind?: 'info' | 'success' | 'error' | 'war') => void;
}

/** プレイヤー個人の自動塗り設定・範囲指定モーダル */
export function AutoPaintModal({
  user,
  myFaction,
  factions,
  diplomacy,
  diplomacyLoaded = true,
  phase,
  timelapseMode = false,
  boardWidth: propBoardWidth,
  boardHeight: propBoardHeight,
  maxLayers,
  showAutoPaintTargets,
  onToggleShowAutoPaintTargets,
  draftAutoPaint,
  autoPaintDraftRevRef,
  autoPaintModalSaveIdRef,
  autoPaintModalTargetsRef,
  onClearDraftAutoPaint,
  onSyncDraftAutoPaint,
  onStartMapSelectAutoPaint,
  onFocusAutoPaintRect,
  onFocusAutoPaintCell,
  recentColors = [],
  onRecordRecentColor,
  subscribeSummary,
  summarizeTargets,
  onOpenAuth,
  onOpenFaction,
  onClose,
  closeHandlerRef,
  clientInstanceId,
  authGenRef,
  modalDirtyRef,
  isAutoPaintSessionCurrent,
  onAutoPaintSaved,
  onRefresh,
  onToast,
}: AutoPaintModalProps) {
  const resumed = useMemo(
    () => draftAutoPaint && resumeAutoPaintDraft(draftAutoPaint, buildAutoPaintDraftFromUser(user), user?.auto_paint_version),
    [draftAutoPaint, user]
  );
  const [autoPaintEnabled, setAutoPaintEnabled] = useState<boolean>(
    resumed?.enabled ?? user?.auto_paint_enabled ?? false
  );
  const [autoPaintPct, setAutoPaintPct] = useState<AutoPaintPctStep>(() =>
    normalizeAutoPaintPct(resumed?.pct ?? user?.auto_paint_pct)
  );
  const [autoPaintApMode, setAutoPaintApMode] = useState<AutoPaintApMode>(() =>
    (resumed?.ap_mode ?? user?.auto_paint_ap_mode) === 'reserve' ? 'reserve' : 'ratio'
  );
  const [autoPaintReserveAp, setAutoPaintReserveAp] = useState<number | ''>(() =>
    normalizeAutoPaintReserveAp(resumed?.reserve_ap ?? user?.auto_paint_reserve_ap)
  );
  const [autoPaintMode, setAutoPaintMode] = useState<AutoPaintMode>(
    resumed?.mode ?? user?.auto_paint_mode ?? 'all'
  );
  const [autoPaintTargetLayers, setAutoPaintTargetLayers] = useState<number>(
    resumed?.target_layers ?? user?.auto_paint_target_layers ?? 0
  );
  const [layerPickerOpen, setLayerPickerOpen] = useState<boolean>(false);
  const [autoPaintTargets, setAutoPaintTargets] = useState<AutoPaintTargets>(() =>
    cloneAutoPaintTargets(resumed?.targets ?? user?.auto_paint_targets)
  );
  const [autoPaintStrategy, setAutoPaintStrategy] = useState<AutoPaintStrategy>(
    resumed?.strategy ?? user?.auto_paint_strategy ?? 'default'
  );
  const [autoPaintStrategyFactionId, setAutoPaintStrategyFactionId] = useState<number>(
    resumed?.strategy_faction_id ?? user?.auto_paint_strategy_faction_id ?? 0
  );
  // Escape 閉じ優先順位（layerPickerOpen → colorPickerTarget → 下書き保護付きモーダルクローズ）のため親で保持
  const [colorPickerTarget, setColorPickerTarget] = useState<ColorPickerTarget | null>(null);
  const [conflictVersion, setConflictVersion] = useState(resumed?.conflictVersion);
  const [busy, setBusy] = useState(false);
  // Preact state の非同期反映による連打・重複送信を防ぐための同期排他フラグ
  const busyRef = useRef(false);
  const mountedRef = useRef(true);
  const latestUserVersionRef = useRef<number | undefined>(user?.auto_paint_version);
  latestUserVersionRef.current = user?.auto_paint_version;
  const editBaseVersionRef = useRef<number | undefined>(resumed?.baseVersion ?? user?.auto_paint_version);
  const fieldVersionsRef = useRef({ ...resumed?.fieldVersions });
  const dirtyFieldsRef = useRef<Set<AutoPaintFieldKey>>(new Set());
  const cardRef = useRef<HTMLDivElement>(null);
  const latestUserRef = useRef<UserProfile | null>(user);
  latestUserRef.current = user;
  useModalFocusTrap(cardRef);
  const [undo, setUndo] = useState<{ before: AutoPaintTargets; after: AutoPaintTargets } | null>(null);
  const [result, setResult] = useState<'success' | 'failure' | null>(null);
  const [prompt, setPrompt] = useState<'保存' | '閉じる' | '通常に切替' | null>(null);
  const manual = useManualTargets(autoPaintTargets, propBoardWidth, propBoardHeight, next => {
    setColorPickerTarget(null);
    setAutoPaintTargets(next);
  }, onToast);
  const pending = manual.pendingRect || manual.pendingCell;
  const clearFeedback = () => {
    setResult(null);
    setPrompt(null);
  };
  const returnButtonRef = useRef<HTMLButtonElement>(null);
  useLayoutEffect(() => {
    if (prompt) returnButtonRef.current?.focus?.();
  }, [prompt]);
  // サーバー同期で入力中の座標欄が閉じないようにする。
  const pendingRef = useRef(pending);
  pendingRef.current = pending;
  if (autoPaintModalTargetsRef) {
    autoPaintModalTargetsRef.current = autoPaintTargets;
  }
  useEffect(() => {
    if (!autoPaintModalTargetsRef) return;
    return () => {
      autoPaintModalTargetsRef.current = null;
    };
  }, [autoPaintModalTargetsRef]);

  useEffect(() => {
    // 対象編集は配列を直接変更しないので、削除直後の参照に限って復元できる。
    if (undo && undo.after !== autoPaintTargets) setUndo(null);
  }, [undo, autoPaintTargets]);

  useEffect(() => {
    const viewport = window.visualViewport;
    const backdrop = cardRef.current?.parentElement;
    if (!viewport || !backdrop) return;
    const adjust = () => {
      backdrop.style.top = viewport.offsetTop + 'px';
      backdrop.style.height = viewport.height + 'px';
      const active = document.activeElement;
      if (active && backdrop.contains(active)) active.scrollIntoView({ block: 'nearest' });
    };
    adjust();
    viewport.addEventListener('resize', adjust);
    viewport.addEventListener('scroll', adjust);
    return () => {
      viewport.removeEventListener('resize', adjust);
      viewport.removeEventListener('scroll', adjust);
    };
  }, []);

  const myFactionId = user?.faction_id ?? 0;
  const factionColorId = myFaction?.color_id ?? 0;
  const allowAutoPaint = user?.faction_allow_auto_paint !== false;
  const canEditPerms = Boolean(
    user && (user.permissions.is_leader || user.permissions.is_vice_leader)
  );
  const isFrozen = phase === 'frozen';
  const isPreparation = phase === 'preparation';
  const isPhaseLocked = isFrozen || isPreparation;

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const savedBaseline = useMemo(
    () => buildAutoPaintDraftFromUser(user),
    [
      user?.auto_paint_version,
      user?.auto_paint_enabled,
      user?.auto_paint_pct,
      user?.auto_paint_ap_mode,
      user?.auto_paint_reserve_ap,
      user?.auto_paint_mode,
      user?.auto_paint_target_layers,
      user?.auto_paint_targets,
      user?.auto_paint_strategy,
      user?.auto_paint_strategy_faction_id,
    ]
  );

  const effectiveReserveAp =
    autoPaintReserveAp === ''
      ? savedBaseline.reserve_ap
      : normalizeAutoPaintReserveAp(autoPaintReserveAp);

  const effectiveDraftStrategy =
    autoPaintMode === 'targeted' ? savedBaseline.strategy : autoPaintStrategy;
  const effectiveDraftStrategyFactionId =
    autoPaintMode === 'targeted' ? savedBaseline.strategy_faction_id : autoPaintStrategyFactionId;

  const currentDraft: AutoPaintDraft = useMemo(
    () => ({
      enabled: autoPaintEnabled,
      pct: autoPaintPct,
      ap_mode: autoPaintApMode,
      reserve_ap: effectiveReserveAp,
      mode: autoPaintMode,
      target_layers: autoPaintTargetLayers,
      targets: autoPaintTargets,
      strategy: effectiveDraftStrategy,
      strategy_faction_id: effectiveDraftStrategyFactionId,
    }),
    [
      autoPaintEnabled,
      autoPaintPct,
      autoPaintApMode,
      effectiveReserveAp,
      autoPaintMode,
      autoPaintTargetLayers,
      autoPaintTargets,
      effectiveDraftStrategy,
      effectiveDraftStrategyFactionId,
    ]
  );

  const editBaseRef = useRef<AutoPaintDraft>(resumed?.editBase ?? savedBaseline);
  const prevSavedBaselineRef = useRef<AutoPaintDraft>(savedBaseline);
  const currentDraftRef = useRef<AutoPaintDraft>(currentDraft);
  currentDraftRef.current = currentDraft;
  const autoPaintReserveApRef = useRef<number | ''>(autoPaintReserveAp);
  autoPaintReserveApRef.current = autoPaintReserveAp;
  const prevDraftAutoPaintRef = useRef<AutoPaintDraft | null | undefined>(draftAutoPaint);

  useEffect(() => {
    if (resumed && prevDraftAutoPaintRef.current !== draftAutoPaint) {
      editBaseRef.current = resumed.editBase ?? savedBaseline;
      fieldVersionsRef.current = { ...resumed.fieldVersions };
      editBaseVersionRef.current = resumed.baseVersion ?? user?.auto_paint_version;
      setAutoPaintEnabled(resumed.enabled);
      setAutoPaintPct(normalizeAutoPaintPct(resumed.pct));
      setAutoPaintApMode(resumed.ap_mode === 'reserve' ? 'reserve' : 'ratio');
      setAutoPaintReserveAp(normalizeAutoPaintReserveAp(resumed.reserve_ap));
      setAutoPaintMode(resumed.mode);
      setAutoPaintTargetLayers(resumed.target_layers);
      setAutoPaintTargets(cloneAutoPaintTargets(resumed.targets));
      setAutoPaintStrategy(resumed.strategy);
      setAutoPaintStrategyFactionId(resumed.strategy_faction_id);
      const nextDirty = new Set<AutoPaintFieldKey>();
      const allKeys: AutoPaintFieldKey[] = [
        'enabled',
        'pct',
        'ap_mode',
        'reserve_ap',
        'mode',
        'target_layers',
        'targets',
        'strategy',
        'strategy_faction_id',
      ];
      for (const k of allKeys) {
        if (!isAutoPaintFieldEqual(resumed, savedBaseline, k)) {
          nextDirty.add(k);
        }
      }
      dirtyFieldsRef.current = nextDirty;
      prevDraftAutoPaintRef.current = draftAutoPaint;
      prevSavedBaselineRef.current = savedBaseline;
      return;
    }

    const draftJustCleared = !draftAutoPaint && prevDraftAutoPaintRef.current != null;
    const prevBase = prevSavedBaselineRef.current;
    const curForm = currentDraftRef.current;

    // 下書き解除直後は全項目を同期し、それ以外は未編集の項目だけサーバー最新設定へ追従させて編集中入力を保護する
    if (draftJustCleared) {
      setAutoPaintEnabled(savedBaseline.enabled);
      setAutoPaintPct(savedBaseline.pct);
      setAutoPaintApMode(savedBaseline.ap_mode);
      setAutoPaintReserveAp(savedBaseline.reserve_ap);
      setAutoPaintMode(savedBaseline.mode);
      setAutoPaintTargetLayers(savedBaseline.target_layers);
      setAutoPaintTargets(cloneAutoPaintTargets(savedBaseline.targets));
      setAutoPaintStrategy(savedBaseline.strategy);
      setAutoPaintStrategyFactionId(savedBaseline.strategy_faction_id);
      dirtyFieldsRef.current.clear();
      editBaseRef.current = savedBaseline;
      editBaseVersionRef.current = latestUserVersionRef.current;
    } else {
      if (curForm.enabled === prevBase.enabled && !dirtyFieldsRef.current.has('enabled')) {
        setAutoPaintEnabled(savedBaseline.enabled);
      }
      if (curForm.pct === prevBase.pct && !dirtyFieldsRef.current.has('pct')) {
        setAutoPaintPct(savedBaseline.pct);
      }
      if (curForm.ap_mode === prevBase.ap_mode && !dirtyFieldsRef.current.has('ap_mode')) {
        setAutoPaintApMode(savedBaseline.ap_mode);
      }
      if (
        autoPaintReserveApRef.current !== '' &&
        curForm.reserve_ap === prevBase.reserve_ap &&
        !dirtyFieldsRef.current.has('reserve_ap')
      ) {
        setAutoPaintReserveAp(savedBaseline.reserve_ap);
      }
      // 全域の方針を編集中なら、競合後の再取得でもその解釈に必要なモードを保持する。
      const editingStrategy = dirtyFieldsRef.current.has('strategy') || dirtyFieldsRef.current.has('strategy_faction_id');
      if (!pendingRef.current && !editingStrategy && curForm.mode === prevBase.mode && !dirtyFieldsRef.current.has('mode')) {
        setAutoPaintMode(savedBaseline.mode);
      }
      if (
        curForm.target_layers === prevBase.target_layers &&
        !dirtyFieldsRef.current.has('target_layers')
      ) {
        setAutoPaintTargetLayers(savedBaseline.target_layers);
      }
      if (
        areAutoPaintTargetsEqual(curForm.targets, prevBase.targets) &&
        !dirtyFieldsRef.current.has('targets')
      ) {
        setAutoPaintTargets(cloneAutoPaintTargets(savedBaseline.targets));
      }
      if (curForm.strategy === prevBase.strategy && !editingStrategy) {
        setAutoPaintStrategy(savedBaseline.strategy);
      }
      if (
        curForm.strategy_faction_id === prevBase.strategy_faction_id &&
        !editingStrategy
      ) {
        setAutoPaintStrategyFactionId(savedBaseline.strategy_faction_id);
      }
      if (dirtyFieldsRef.current.size === 0 && areAutoPaintDraftsEqual(curForm, prevBase)) {
        editBaseRef.current = savedBaseline;
        editBaseVersionRef.current = latestUserVersionRef.current;
      }
    }

    prevDraftAutoPaintRef.current = draftAutoPaint;
    prevSavedBaselineRef.current = savedBaseline;
  }, [draftAutoPaint, savedBaseline]);

  useEffect(() => {
    const allKeys: AutoPaintFieldKey[] = [
      'enabled',
      'pct',
      'ap_mode',
      'reserve_ap',
      'mode',
      'target_layers',
      'targets',
      'strategy',
      'strategy_faction_id',
    ];
    const editBase = { ...editBaseRef.current };
    for (const k of allKeys) {
      if (isAutoPaintFieldEqual(currentDraft, savedBaseline, k)) {
        dirtyFieldsRef.current.delete(k);
        const strategyGroup = k === 'strategy' || k === 'strategy_faction_id';
        if (!strategyGroup || (currentDraft.strategy === savedBaseline.strategy &&
            currentDraft.strategy_faction_id === savedBaseline.strategy_faction_id)) {
          fieldVersionsRef.current[k] = latestUserVersionRef.current;
        }
        Object.assign(editBase, { [k]: savedBaseline[k] });
      } else {
        dirtyFieldsRef.current.add(k);
      }
    }
    editBaseRef.current = editBase;
    if (dirtyFieldsRef.current.size === 0) {
      editBaseRef.current = savedBaseline;
      editBaseVersionRef.current = latestUserVersionRef.current;
    }
  }, [currentDraft, savedBaseline]);

  const warOpponentIds = useMemo(() => {
    const ids = new Set<number>();
    if (myFactionId <= 0) return ids;
    for (const w of diplomacy.wars) {
      if (w.faction_a === myFactionId) ids.add(w.faction_b);
      else if (w.faction_b === myFactionId) ids.add(w.faction_a);
    }
    return ids;
  }, [diplomacy.wars, myFactionId]);

  const warOpponents = useMemo(
    () =>
      factions
        .filter((f) => warOpponentIds.has(f.id))
        .sort((a, b) => b.territory_count - a.territory_count || a.id - b.id),
    [factions, warOpponentIds]
  );

  const existingFactionIds = useMemo(
    () => new Set([...factions.map((f) => f.id), savedBaseline.strategy_faction_id]),
    [factions, savedBaseline.strategy_faction_id]
  );

  const otherFactions = useMemo(
    () =>
      factions
        .filter((f) => f.id > 0 && f.id !== myFactionId)
        .sort((a, b) => {
          const aWar = warOpponentIds.has(a.id) ? 0 : 1;
          const bWar = warOpponentIds.has(b.id) ? 0 : 1;
          if (aWar !== bWar) return aWar - bWar;
          return b.territory_count - a.territory_count || a.id - b.id;
        }),
    [factions, myFactionId, warOpponentIds]
  );

  // 戦争終了や勢力消滅に合わせて選択肢状態を自動整合させる（外交情報未取得時は誤リセットしない）
  useEffect(() => {
    if (autoPaintStrategy === 'invade') {
      if (!diplomacyLoaded) {
        return;
      }
      if (warOpponentIds.size === 0) {
        setAutoPaintStrategy('default');
        setAutoPaintStrategyFactionId(0);
        return;
      }
      if (warOpponentIds.size === 1 && autoPaintStrategyFactionId !== 0) {
        setAutoPaintStrategyFactionId(0);
        return;
      }
      if (
        warOpponentIds.size >= 2 &&
        autoPaintStrategyFactionId > 0 &&
        !warOpponentIds.has(autoPaintStrategyFactionId)
      ) {
        setAutoPaintStrategyFactionId(0);
      }
      return;
    }
    // 勢力一覧と /me は別々に届く。消滅時の解除はサーバーの正規化結果に従う。
    if (autoPaintStrategy === 'defend') return;
    if (autoPaintStrategyFactionId !== 0) {
      setAutoPaintStrategyFactionId(0);
    }
  }, [
    autoPaintStrategy,
    autoPaintStrategyFactionId,
    diplomacyLoaded,
    factions.length,
    warOpponentIds,
    otherFactions,
  ]);

  const hasUnsavedChanges = useMemo(
    () => !areAutoPaintDraftsEqual(savedBaseline, currentDraft),
    [savedBaseline, currentDraft]
  );

  useEffect(() => {
    if (!modalDirtyRef) return;
    modalDirtyRef.current = pending || hasUnsavedChanges || autoPaintReserveAp === '';
  }, [modalDirtyRef, pending, hasUnsavedChanges, autoPaintReserveAp]);

  useEffect(() => {
    return () => {
      if (modalDirtyRef) {
        modalDirtyRef.current = false;
      }
    };
  }, [modalDirtyRef]);

  const snapshotDraft = (targets = currentDraft.targets): AutoPaintDraft => ({
    ...currentDraft,
    editBase: editBaseRef.current,
    baseVersion: editBaseVersionRef.current,
    fieldVersions: { ...fieldVersionsRef.current },
    conflictVersion,
    targets: cloneAutoPaintTargets(targets),
  });

  const syncDraftIfDirty = () => {
    if (user && myFactionId > 0 && !isPhaseLocked && allowAutoPaint && hasUnsavedChanges) {
      onSyncDraftAutoPaint?.(snapshotDraft());
    } else if (!hasUnsavedChanges && draftAutoPaint) {
      onClearDraftAutoPaint?.();
    }
  };

  const closeWithTargets = (targets: AutoPaintTargets) => {
    if (busyRef.current || busy) {
      onToast('保存中です。完了するまで閉じられません', 'info');
      return;
    }
    if (user && myFactionId > 0 && !isPhaseLocked && allowAutoPaint && (hasUnsavedChanges || targets !== autoPaintTargets)) {
      onSyncDraftAutoPaint?.(snapshotDraft(targets));
      onToast('未保存の自動塗り設定を下書きとして保持しました', 'info');
    } else if (!hasUnsavedChanges && draftAutoPaint) {
      onClearDraftAutoPaint?.();
    }
    onClose();
  };

  const handleCloseWithDraftProtection = () => {
    if (busyRef.current || busy) {
      onToast('保存中です。完了するまで閉じられません', 'info');
      return;
    }
    if (pending) setPrompt('閉じる');
    else closeWithTargets(autoPaintTargets);
  };

  const returnToInput = () => {
    setPrompt(null);
    const key = manual.focusKey();
    cardRef.current?.querySelector?.<HTMLInputElement>('input[placeholder="' + key + '"]')?.focus();
  };

  const latestEscapeHandlerRef = useRef<() => void>(() => {});
  latestEscapeHandlerRef.current = () => {
    if (prompt && pending) {
      returnToInput();
      return;
    }
    if (layerPickerOpen) {
      setLayerPickerOpen(false);
      return;
    }
    if (colorPickerTarget !== null) {
      setColorPickerTarget(null);
      return;
    }
    handleCloseWithDraftProtection();
  };

  useEffect(() => {
    if (!closeHandlerRef) return;
    closeHandlerRef.current = () => latestEscapeHandlerRef.current();
    return () => {
      closeHandlerRef.current = null;
    };
  }, [closeHandlerRef]);

  const acceptBaseline = () => {
    editBaseRef.current = savedBaseline;
    editBaseVersionRef.current = user?.auto_paint_version;
    fieldVersionsRef.current = {};
    setConflictVersion(undefined);
    setResult(null);
  };

  const handleDiscardChanges = () => {
    acceptBaseline();
    manual.clear();
    manual.setCellColor(null);
    manual.setRectColor(null);
    setUndo(null);
    setAutoPaintEnabled(savedBaseline.enabled);
    setAutoPaintPct(savedBaseline.pct);
    setAutoPaintApMode(savedBaseline.ap_mode);
    setAutoPaintReserveAp(savedBaseline.reserve_ap);
    setAutoPaintMode(savedBaseline.mode);
    setAutoPaintTargetLayers(savedBaseline.target_layers);
    setAutoPaintTargets(cloneAutoPaintTargets(savedBaseline.targets));
    setAutoPaintStrategy(savedBaseline.strategy);
    setAutoPaintStrategyFactionId(savedBaseline.strategy_faction_id);
    setLayerPickerOpen(false);
    setColorPickerTarget(null);
    onClearDraftAutoPaint?.();
    onToast('未保存の変更を破棄しました', 'info');
  };

  const handleSaveAutoPaint = async (
    enabled: boolean,
    pct: AutoPaintPctStep,
    apMode: AutoPaintApMode = autoPaintApMode,
    reserveAp: number = effectiveReserveAp,
    mode: AutoPaintMode = autoPaintMode,
    targetLayers: number = autoPaintTargetLayers,
    targets: AutoPaintTargets = autoPaintTargets,
    strategy: AutoPaintStrategy = autoPaintStrategy,
    strategyFactionId: number = autoPaintStrategyFactionId,
    saveOptions?: { offOnly?: boolean }
  ) => {
    if (busyRef.current || isPhaseLocked || (conflictVersion !== undefined && !saveOptions?.offOnly)) return;
    const offOnly = Boolean(saveOptions?.offOnly);
    if (
      !offOnly &&
      enabled &&
      mode === 'targeted' &&
      targets.rects.length === 0 &&
      targets.cells.length === 0
    ) {
      setResult('failure');
      onToast(
        '範囲モードで自動塗りを有効にするには、対象の範囲またはマスを1つ以上指定してください',
        'error'
      );
      return;
    }
    const normalizedPct = normalizeAutoPaintPct(pct);
    const normalizedReserve = normalizeAutoPaintReserveAp(reserveAp);
    const patchPayload: Parameters<typeof api.updateAutoPaint>[0] = {
      expected_faction_id: user?.faction_id ?? 0,
    };
    if (offOnly) {
      patchPayload.enabled = false;
    } else {
      const dirty = dirtyFieldsRef.current;
      if (dirty.has('enabled') || enabled !== savedBaseline.enabled) {
        patchPayload.enabled = enabled;
      }
      if (dirty.has('pct') || normalizedPct !== savedBaseline.pct) {
        patchPayload.pct = normalizedPct;
      }
      if (dirty.has('ap_mode') || apMode !== savedBaseline.ap_mode) {
        patchPayload.ap_mode = apMode;
      }
      if (dirty.has('reserve_ap') || normalizedReserve !== savedBaseline.reserve_ap) {
        patchPayload.reserve_ap = normalizedReserve;
      }
      if (dirty.has('mode') || mode !== savedBaseline.mode) {
        patchPayload.mode = mode;
      }
      if (dirty.has('target_layers') || targetLayers !== savedBaseline.target_layers) {
        patchPayload.target_layers = targetLayers;
      }
      if (dirty.has('targets') || !areAutoPaintTargetsEqual(targets, savedBaseline.targets)) {
        patchPayload.targets = targets;
      }
      const strategyEdited =
        dirty.has('strategy') ||
        dirty.has('strategy_faction_id') ||
        strategy !== savedBaseline.strategy ||
        strategyFactionId !== savedBaseline.strategy_faction_id;
      if (mode === 'all' && strategyEdited) {
        const { strategy: resolvedStrategy, strategyFactionId: resolvedStrategyFactionId } =
          resolveAutoPaintStrategy({
            strategy,
            strategyFactionId,
            myFactionId,
            warFactionIds: warOpponentIds,
            existingFactionIds,
          });
        patchPayload.strategy = resolvedStrategy;
        patchPayload.strategy_faction_id = resolvedStrategyFactionId;
      }
    }
    Object.assign(patchPayload, autoPaintPatchVersions(patchPayload, {
      ...currentDraft, baseVersion: editBaseVersionRef.current, fieldVersions: fieldVersionsRef.current,
    }));
    if (!user) return;
    const draftAtSaveStart = draftAutoPaint ?? null;
    const draftRevAtSaveStart = autoPaintDraftRevRef?.current;
    const saveId = autoPaintModalSaveIdRef ? ++autoPaintModalSaveIdRef.current : undefined;
    const saveExpectation: AutoPaintSyncExpectation = {
      userId: user.id,
      ...(user.logout_id !== undefined ? { logoutId: user.logout_id } : {}),
      factionId: myFactionId,
      ...(authGenRef ? { authGen: authGenRef.current } : {}),
    };
    const isSameSaveSession = (maxSettingsVersion?: number): boolean => {
      if (isAutoPaintSessionCurrent) {
        return isAutoPaintSessionCurrent(maxSettingsVersion === undefined
          ? saveExpectation
          : { ...saveExpectation, maxSettingsVersion });
      }
      if (authGenRef && authGenRef.current !== saveExpectation.authGen) {
        return false;
      }
      if (!mountedRef.current) {
        return true;
      }
      const cur = latestUserRef.current;
      if (!cur) return false;
      if (cur.id !== saveExpectation.userId || cur.faction_id !== saveExpectation.factionId) {
        return false;
      }
      if (saveExpectation.logoutId !== undefined && cur.logout_id !== saveExpectation.logoutId) {
        return false;
      }
      return true;
    };
    busyRef.current = true;
    setUndo(null);
    setResult(null);
    setBusy(true);
    try {
      const res = await api.updateAutoPaint(patchPayload, { actor: user, clientId: clientInstanceId });
      if (!isSameSaveSession()) {
        return;
      }
      const latestVer = latestUserVersionRef.current;
      const resVer =
        typeof res.auto_paint_version === 'number' && Number.isFinite(res.auto_paint_version)
          ? res.auto_paint_version
          : undefined;
      const isStaleResponse =
        latestVer !== undefined && resVer !== undefined && resVer < latestVer;
      const isLatestModalSave =
        saveId === undefined ||
        !autoPaintModalSaveIdRef ||
        autoPaintModalSaveIdRef.current === saveId;
      if (mountedRef.current && isLatestModalSave && !isStaleResponse) {
        setResult('success');
        setAutoPaintEnabled(res.auto_paint_enabled);
        setAutoPaintPct(normalizeAutoPaintPct(res.auto_paint_pct));
        setAutoPaintApMode(res.auto_paint_ap_mode === 'reserve' ? 'reserve' : 'ratio');
        setAutoPaintReserveAp(normalizeAutoPaintReserveAp(res.auto_paint_reserve_ap));
        setAutoPaintMode(res.auto_paint_mode);
        setAutoPaintTargetLayers(res.auto_paint_target_layers);
        setAutoPaintTargets(cloneAutoPaintTargets(res.auto_paint_targets));
        setAutoPaintStrategy(res.auto_paint_strategy ?? 'default');
        setAutoPaintStrategyFactionId(res.auto_paint_strategy_faction_id ?? 0);
        dirtyFieldsRef.current.clear();
        if (resVer !== undefined) {
          fieldVersionsRef.current = {};
          editBaseVersionRef.current = resVer;
        }
      }
      onAutoPaintSaved?.(res, saveExpectation);
      onClearDraftAutoPaint?.({
        expectedDraft: draftAtSaveStart,
        ...(draftRevAtSaveStart !== undefined ? { expectedDraftRev: draftRevAtSaveStart } : {}),
        ...(saveId !== undefined ? { expectedSaveId: saveId } : {}),
      });
      try {
        await onRefresh();
      } catch {
        // 設定自体は保存済みのため、メタデータ再取得失敗時は保存成功フローを妨げない
      }
      // 再取得中の本人切替・後続保存・他端末の新しい確定を通知直前にも照合する。
      if (!isSameSaveSession(resVer) ||
          (saveId !== undefined && autoPaintModalSaveIdRef?.current !== saveId) ||
          (resVer !== undefined && (latestUserVersionRef.current ?? 0) > resVer)) return;
      const modeLabel = res.auto_paint_mode === 'targeted' ? '範囲' : '通常';
      const strategyLabel =
        res.auto_paint_strategy === 'invade'
          ? '侵攻'
          : res.auto_paint_strategy === 'defend'
            ? '防衛'
            : 'デフォルト';
      const effSavedLayers =
        res.auto_paint_target_layers === 0
          ? maxLayers
          : Math.min(res.auto_paint_target_layers, maxLayers);
      const layerLabel =
        res.auto_paint_target_layers === 0
          ? `上限(${maxLayers}層)`
          : effSavedLayers <= 1
            ? '重ね塗りなし'
            : `${effSavedLayers}層まで`;
      const apLabel = formatAutoPaintApSummary(
        res.auto_paint_ap_mode === 'reserve' ? 'reserve' : 'ratio',
        res.auto_paint_pct,
        res.auto_paint_reserve_ap
      );
      const modeAndStrategyLabel =
        res.auto_paint_mode === 'all' ? `${modeLabel} / ${strategyLabel}` : modeLabel;
      onToast(
        res.auto_paint_enabled
          ? `自動塗りを ON（${modeAndStrategyLabel} / ${apLabel} / ${layerLabel}）に設定しました`
          : savedBaseline.enabled && patchPayload.enabled === false
            ? '自動塗りを OFF にしました'
            : '設定を保存しました（自動塗りはOFF）',
        'success'
      );
    } catch (err) {
      if (!isSameSaveSession()) {
        return;
      }
      if (mountedRef.current) setResult('failure');
      if (err instanceof ApiError && err.status === 409) {
        if (mountedRef.current) setConflictVersion(patchPayload.base_version ?? 0);
        void onRefresh().catch(() => {});
      }
      onToast((err as Error).message, 'error');
    } finally {
      busyRef.current = false;
      if (mountedRef.current) setBusy(false);
    }
  };

  const save = (targets: AutoPaintTargets) => {
    void handleSaveAutoPaint(autoPaintEnabled, autoPaintPct, autoPaintApMode,
      effectiveReserveAp, autoPaintMode, autoPaintTargetLayers, targets);
  };
  const editable = Boolean(user && myFactionId > 0 && allowAutoPaint && !isPhaseLocked && !busy);
  const switchToAll = () => {
    setColorPickerTarget(null);
    manual.setRectColor(null);
    manual.setCellColor(null);
    setAutoPaintMode('all');
  };
  const resolvePrompt = (add: boolean) => {
    if (!editable && (add || prompt !== '閉じる')) return;
    const targets = add ? manual.add('both') : autoPaintTargets;
    if (!targets) {
      returnToInput();
      return;
    }
    if (!add) manual.clear();
    setPrompt(null);
    if (prompt === '保存') save(targets);
    if (prompt === '閉じる') closeWithTargets(targets);
    if (prompt === '通常に切替') switchToAll();
  };

  return (
    <div class="modal-backdrop auto-paint-backdrop" onClick={handleCloseWithDraftProtection}>
      <div
        ref={cardRef}
        class="modal-card auto-paint-card"
        role="dialog"
        aria-modal="true"
        aria-labelledby="auto-paint-modal-title"
        tabIndex={-1}
        onClick={(e) => e.stopPropagation()}
      >
        <div class="modal-header">
          <h2 id="auto-paint-modal-title">自動塗り設定</h2>
          <button type="button" class="btn btn-sm btn-exit" onClick={handleCloseWithDraftProtection}>
            閉じる
          </button>
        </div>

        <div class="auto-paint-scroll" onInput={clearFeedback} onClick={() => setResult(null)}>
        {isPhaseLocked && (
          <div
            style={{
              padding: '8px 12px',
              marginBottom: '10px',
              borderRadius: '8px',
              background: isFrozen ? 'rgba(239,68,68,0.14)' : 'rgba(245,158,11,0.14)',
              border: isFrozen
                ? '1px solid rgba(239,68,68,0.35)'
                : '1px solid rgba(245,158,11,0.35)',
              color: isFrozen ? '#fca5a5' : '#fcd34d',
              fontSize: '12px',
            }}
          >
            {isFrozen
              ? '現在は凍結（結果発表）フェーズのため、自動塗りの設定変更はできません。'
              : '現在は準備フェーズのため、自動塗りの設定変更はできません（開催開始後に利用できます）。'}
          </div>
        )}

        {!user && (
          <div style={{ display: 'flex', flexDirection: 'column', gap: '10px', alignItems: 'flex-start' }}>
            <p style={{ margin: 0, color: 'var(--text-muted)', fontSize: '13px' }}>
              自動塗りを利用するにはログインが必要です。
            </p>
            {onOpenAuth && (
              <button type="button" class="btn btn-primary btn-sm" onClick={onOpenAuth}>
                ログイン / 登録
              </button>
            )}
          </div>
        )}

        {user && myFactionId <= 0 && (
          <div style={{ display: 'flex', flexDirection: 'column', gap: '10px', alignItems: 'flex-start' }}>
            <p style={{ margin: 0, color: 'var(--text-muted)', fontSize: '13px' }}>
              自動塗りを利用するには勢力への参加または設立が必要です。
            </p>
            {onOpenFaction && (
              <button type="button" class="btn btn-primary btn-sm" onClick={onOpenFaction}>
                勢力を選ぶ / 設立
              </button>
            )}
          </div>
        )}

        {user && myFactionId > 0 && (
          <>
            <div
              style={{
                display: 'flex',
                justifyContent: 'space-between',
                alignItems: 'center',
                flexWrap: 'wrap',
                gap: '8px',
                padding: '8px 12px',
                marginBottom: '10px',
                background: 'rgba(15,23,42,0.7)',
                borderRadius: '10px',
                border: '1px solid var(--border-glass)',
              }}
            >
              <div style={{ display: 'flex', alignItems: 'center', gap: '6px', fontSize: '13px', fontWeight: 700 }}>
                <span class="color-dot" style={{ background: PALETTE_HEX[factionColorId], marginRight: 0 }} />
                <span>{myFaction?.name ?? `勢力 #${myFactionId}`}</span>
              </div>
              <span style={{ fontSize: '11.5px', color: 'var(--text-muted)' }}>
                Tickごとに自動で領土拡大・重ね塗り
              </span>
            </div>

            <div
              style={{
                padding: '10px 12px',
                borderRadius: '10px',
                background: 'rgba(15,23,42,0.55)',
                border: '1px solid var(--border-glass)',
              }}
            >
              {!allowAutoPaint ? (
                <div style={{ display: 'flex', flexDirection: 'column', gap: '8px' }}>
                  <div style={{ fontSize: '12px', color: '#fca5a5' }}>
                    現在、勢力方針により自動塗り機能は無効化されています。
                  </div>
                  {(user.auto_paint_enabled || autoPaintEnabled) && (
                    <div style={{ display: 'flex', flexWrap: 'wrap', gap: '8px', alignItems: 'center' }}>
                      <span style={{ fontSize: '12px', color: 'var(--text-muted)' }}>
                        個人の自動塗り設定が ON のまま残っています（勢力方針が許可へ戻ると再開されます）。
                      </span>
                      <button
                        type="button"
                        class="btn btn-sm"
                        disabled={busy || isPhaseLocked}
                        onClick={() => {
                          void handleSaveAutoPaint(
                            false,
                            autoPaintPct,
                            autoPaintApMode,
                            effectiveReserveAp,
                            autoPaintMode,
                            autoPaintTargetLayers,
                            autoPaintTargets,
                            autoPaintStrategy,
                            autoPaintStrategyFactionId,
                            { offOnly: true }
                          );
                        }}
                      >
                        個人設定を OFF にする
                      </button>
                    </div>
                  )}
                  {canEditPerms && onOpenFaction && (
                    <div>
                      <button type="button" class="btn btn-sm" onClick={onOpenFaction}>
                        勢力方針を開く
                      </button>
                    </div>
                  )}
                </div>
              ) : (
                <div style={{ display: 'flex', flexDirection: 'column', gap: '10px' }}>
                  {hasSupportRelation(diplomacy, myFactionId) && (
                    <AllianceSupportCheckbox
                      checked={autoPaintTargets.alliance_support !== false}
                      disabled={busy || isPhaseLocked}
                      onChange={(enabled) => setAutoPaintTargets(prev => ({ ...prev, alliance_support: enabled }))}
                    />
                  )}
                  <button
                    type="button"
                    role="switch"
                    aria-checked={autoPaintEnabled}
                    class={`auto-paint-enable-card ${autoPaintEnabled ? 'is-on' : ''}`}
                    disabled={busy || isPhaseLocked}
                    onClick={() => setAutoPaintEnabled((prev) => !prev)}
                  >
                    <span class="auto-paint-enable-card-text">
                      <span class="auto-paint-enable-card-title">
                        <span>自動塗り</span>
                        <span class={`auto-paint-enable-pill ${autoPaintEnabled ? 'is-on' : 'is-off'}`}>
                          {autoPaintEnabled !== savedBaseline.enabled && '保存後 '}{autoPaintEnabled ? 'ON' : 'OFF'}
                        </span>
                      </span>
                      <span class="auto-paint-enable-card-desc">
                        {autoPaintEnabled !== savedBaseline.enabled
                          ? autoPaintEnabled
                            ? '有効にします（下の「設定保存」を押すと反映されます）'
                            : '停止します（下の「設定保存」を押すと反映されます）'
                          : autoPaintEnabled
                            ? '毎Tickで自動的に塗りを実行します（クリックで OFF）'
                            : '現在は停止中です（クリックで ON に切り替え）'}
                      </span>
                    </span>
                    <span class={`auto-paint-switch-track ${autoPaintEnabled ? 'is-on' : ''}`} aria-hidden="true">
                      <span class="auto-paint-switch-thumb" />
                    </span>
                  </button>

                  <div style={{ display: 'flex', alignItems: 'center', gap: '6px', fontSize: '12px', flexWrap: 'wrap' }}>
                    <span>重ね塗り上限:</span>
                    <button
                      type="button"
                      class={`btn btn-sm ${layerPickerOpen ? 'ms-toggle-active' : ''}`}
                      disabled={busy || isPhaseLocked}
                      aria-expanded={layerPickerOpen}
                      onClick={() => setLayerPickerOpen((prev) => !prev)}
                    >
                      {autoPaintTargetLayers === 0
                        ? `ルール上限まで (${maxLayers}層) ${layerPickerOpen ? '▴' : '▾'}`
                        : autoPaintTargetLayers === 1
                          ? `1層まで（重ね塗りなし） ${layerPickerOpen ? '▴' : '▾'}`
                          : autoPaintTargetLayers > maxLayers
                            ? `現在の設定 (${autoPaintTargetLayers}層 / ルール上限 ${maxLayers}層適用) ${layerPickerOpen ? '▴' : '▾'}`
                            : `${autoPaintTargetLayers}層まで ${layerPickerOpen ? '▴' : '▾'}`}
                    </button>
                  </div>
                  {layerPickerOpen && !busy && !isPhaseLocked && (
                    <TargetLayerPickerPanel
                      value={autoPaintTargetLayers}
                      maxLayers={maxLayers}
                      zeroMode="rule_max"
                      zeroLabel={`ルール上限まで (${maxLayers}層)`}
                      title="重ね塗り上限を選択"
                      disabled={busy || isPhaseLocked}
                      onChange={setAutoPaintTargetLayers}
                      onClose={() => setLayerPickerOpen(false)}
                    />
                  )}

                  {/* AP消費方式 */}
                  <AutoPaintApSection
                    autoPaintApMode={autoPaintApMode}
                    autoPaintPct={autoPaintPct}
                    autoPaintReserveAp={autoPaintReserveAp}
                    effectiveReserveAp={effectiveReserveAp}
                    savedBaselineReserveAp={savedBaseline.reserve_ap}
                    maxAp={user.max_ap}
                    busy={busy}
                    isPhaseLocked={isPhaseLocked}
                    onChangeApMode={setAutoPaintApMode}
                    onChangePct={setAutoPaintPct}
                    onChangeReserveAp={setAutoPaintReserveAp}
                  />

                  {/* 対象モード切替 */}
                  <div style={{ display: 'flex', flexWrap: 'wrap', gap: '8px', alignItems: 'center' }}>
                    <span style={{ fontSize: '12px', color: 'var(--text-muted)' }}>対象モード:</span>
                    <div class="auto-paint-mode-switch">
                      <button
                        type="button"
                        class={`btn btn-sm ${autoPaintMode === 'all' ? 'btn-primary' : ''}`}
                        disabled={busy || isPhaseLocked}
                        onClick={() => pending ? setPrompt('通常に切替') : switchToAll()}
                      >
                        通常
                      </button>
                      <button
                        type="button"
                        class={`btn btn-sm ${autoPaintMode === 'targeted' ? 'btn-primary' : ''}`}
                        disabled={busy || isPhaseLocked}
                        onClick={() => setAutoPaintMode('targeted')}
                      >
                        指定範囲・マスだけ
                      </button>
                    </div>
                  </div>

                  {/* 方針切替（通常モード時のみ表示・設定可能） */}
                  {autoPaintMode === 'all' && (
                    <AutoPaintStrategySection
                      autoPaintStrategy={autoPaintStrategy}
                      autoPaintStrategyFactionId={autoPaintStrategyFactionId}
                      autoPaintTargetLayers={autoPaintTargetLayers}
                      maxLayers={maxLayers}
                      warOpponents={warOpponents}
                      warOpponentIds={warOpponentIds}
                      otherFactions={otherFactions}
                      busy={busy}
                      isPhaseLocked={isPhaseLocked}
                      onChangeStrategy={setAutoPaintStrategy}
                      onChangeStrategyFactionId={setAutoPaintStrategyFactionId}
                      onChangeTargetLayers={setAutoPaintTargetLayers}
                    />
                  )}

                  {/* 範囲・マス指定エリア管理 */}
                  {autoPaintMode === 'targeted' && (
                    <AutoPaintTargetsSection
                      autoPaintTargets={autoPaintTargets}
                      setAutoPaintTargets={setAutoPaintTargets}
                      colorPickerTarget={colorPickerTarget}
                      setColorPickerTarget={setColorPickerTarget}
                      currentDraft={currentDraft}
                      autoPaintTargetLayers={autoPaintTargetLayers}
                      factionColorId={factionColorId}
                      canRecolor={Boolean(user.permissions.can_recolor)}
                      manual={manual}
                      onBulkDelete={after => {
                        setUndo({ before: autoPaintTargets, after });
                        setAutoPaintTargets(after);
                      }}
                      recentColors={recentColors}
                      busy={busy}
                      isPhaseLocked={isPhaseLocked}
                      subscribeSummary={subscribeSummary}
                      summarizeTargets={summarizeTargets}
                      onRecordRecentColor={onRecordRecentColor}
                      onStartMapSelectAutoPaint={conflictVersion !== undefined ? undefined : onStartMapSelectAutoPaint && ((draft, tool) =>
                        onStartMapSelectAutoPaint({ ...snapshotDraft(), ...draft }, tool)
                      )}
                      timelapseMode={timelapseMode}
                      onFocusAutoPaintRect={onFocusAutoPaintRect}
                      onFocusAutoPaintCell={onFocusAutoPaintCell}
                      onSyncDraftIfDirty={syncDraftIfDirty}
                    />
                  )}

                  <div
                    style={{
                      display: 'flex',
                      justifyContent: 'space-between',
                      flexWrap: 'wrap',
                      gap: '8px',
                      alignItems: 'center',
                    }}
                  >
                    {autoPaintMode === 'targeted' && (
                      <label
                        style={{
                          display: 'flex',
                          alignItems: 'center',
                          gap: '6px',
                          fontSize: '12px',
                          color: 'var(--text-muted)',
                          cursor: 'pointer',
                        }}
                      >
                        <input
                          type="checkbox"
                          checked={showAutoPaintTargets}
                          onChange={(e) =>
                            onToggleShowAutoPaintTargets((e.target as HTMLInputElement).checked)
                          }
                        />
                        <span>マップ上に自動塗り範囲を表示</span>
                      </label>
                    )}
                  </div>
                </div>
              )}
            </div>
          </>
        )}
        </div>
        {conflictVersion !== undefined ? (
          <div class="auto-paint-footer" role="alert">
            <span>保存失敗。他の端末で設定が変更されました。下書きは保持しています。</span>
            {user?.auto_paint_version !== undefined && user.auto_paint_version > conflictVersion ? (
              <>
                <details style={{ maxHeight: '25vh', overflow: 'auto', width: '100%' }}>
                  <summary>最新設定（版 {user.auto_paint_version}）と下書きを比較</summary>
                  <div style={{ overflowWrap: 'anywhere' }}>
                    <strong>最新設定</strong> {describeSettings(savedBaseline)}
                    <br /><strong>下書き</strong> {describeSettings(currentDraft)}
                  </div>
                </details>
                <button type="button" class="btn btn-sm" disabled={busy} onClick={handleDiscardChanges}>
                  最新設定を採用
                </button>
                <button type="button" class="btn btn-primary btn-sm" disabled={!editable} onClick={acceptBaseline}>
                  下書きを最新の版に適用
                </button>
                <span>適用後に「設定保存」で確定します。範囲は一覧全体が置き換わります。</span>
              </>
            ) : (
              <button type="button" class="btn btn-sm" onClick={() => void onRefresh().catch(() => {})}>
                最新設定を再取得
              </button>
            )}
          </div>
        ) : prompt && pending ? (
          <div class="auto-paint-footer" role="group" aria-label="未追加の座標">
            <span role="alert">未追加の座標があります（{prompt}）</span>
            <button type="button" class="btn btn-primary btn-sm" disabled={!editable}
              onClick={() => resolvePrompt(true)}>追加して{prompt}</button>
            <button type="button" class="btn btn-sm" ref={returnButtonRef} onClick={returnToInput}>入力に戻る</button>
            <button type="button" class="btn btn-sm" disabled={!editable && prompt !== '閉じる'}
              onClick={() => resolvePrompt(false)}>座標を破棄して{prompt}</button>
          </div>
        ) : user && myFactionId > 0 && allowAutoPaint && (
          <div class="auto-paint-footer">
            <span role="status">
              {busy ? '保存中…' : result === 'failure' ? '保存失敗' : pending ? '座標が未追加です'
                : result === 'success' ? '保存しました'
                : hasUnsavedChanges || autoPaintReserveAp === '' ? '未保存の変更があります' : '保存済み'}
            </span>
            <button type="button" class="btn btn-primary btn-sm" disabled={!editable}
              onClick={() => pending ? setPrompt('保存') : save(autoPaintTargets)}>
              設定保存
            </button>
            {undo && undo.after === autoPaintTargets && (
              <button type="button" class="btn btn-sm" disabled={!editable} onClick={() => {
                setColorPickerTarget(null);
                setAutoPaintTargets(undo.before);
                setUndo(null);
                setResult(null);
              }}>一括削除を元に戻す</button>
            )}
            {hasUnsavedChanges && !pending && (
              <button type="button" class="btn btn-sm" disabled={busy} onClick={handleDiscardChanges}>
                変更を破棄
              </button>
            )}
          </div>
        )}
      </div>
    </div>
  );
}
