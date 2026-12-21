import { SaveNoticeContext } from './admin/SaveNotice';
import {
  checkAdminSession,
  clearIfUnauthorized,
  isUncertainAdminOperation,
  loadAccountsWithFactions,
  runCommittedAdminMutation,
} from './admin/adminSession';
import {
  createEmptyOnlineSnapshot,
  useAdminLiveStatus,
  type AdminOnlineSnapshot,
} from './admin/useAdminLiveStatus';
import { usePlayerFilters, useAuditFilters } from './admin/useAdminFilters';
import { confirmMapReset, MERGE_SESSION_EFFECTS, phaseConfirmation, phaseResult } from './admin/confirmations';
import { matchesPendingApGrant, runAdminApGrant } from './admin/adminApGrant';
import { usePendingAdminOperations } from './admin/pendingAdminOperations';
import {
  buildManualTickConfirmMessage,
  manualTickPayload,
  matchesManualTickBoardGuard,
  runManualTickOperation,
} from './admin/manualTick';
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'preact/hooks';
import {
  api,
  ApiError,
  DbBackupsResponse,
  setActiveAdminSessionId,
} from '../shared/api';
import {
  AdminDebugAccount,
  AdminStatus,
  ApConfig,
  CostConfig,
  DEFAULT_GAME_TITLE,
  DEFAULT_POINT_UNIT,
  FactionSummary,
  GameRulesConfig,
  MAX_GAME_TITLE_LEN,
  MAX_POINT_UNIT_LEN,
} from '../shared/protocol';
import { type AdminNotice, createAdminRuleActions } from './admin/adminRuleActions';
import { useAdminMapPreview } from './admin/useAdminMapPreview';
import { AdminAccessTab } from './admin/AdminAccessTab';
import { AdminAuditLogsTab } from './admin/AdminAuditLogsTab';
import { AdminDebugTab } from './admin/AdminDebugTab';
import { AdminFactionsTab, type FactionRenameDraft } from './admin/AdminFactionsTab';
import { AdminLoginView } from './admin/AdminLoginView';
import { AdminMapTab } from './admin/AdminMapTab';
import { AdminPlayersTab } from './admin/AdminPlayersTab';
import { AdminRulesTab } from './admin/AdminRulesTab';
import { LazyOnlineUsersModal } from './modals/lazyModals';
import { PHASE_LABELS, syncDocumentTitle } from './appHelpers';
import {
  AdminTab,
  applyOnlineUserIdsToAccounts,
  DEFAULT_AP_CONFIG,
  DEFAULT_COST_CONFIG,
  DEFAULT_GAME_RULES,
  FALLBACK_LIMITS,
  fallbackNum,
  formatFactionDissolution,
  formatLakeAreaSetting,
  formatPhaseControlSummary,
} from './admin/adminConfig';

interface AdminPageProps {
  onBackToMap: () => void;
}

export function AdminPage({ onBackToMap }: AdminPageProps) {
  const [activeTab, setActiveTab] = useState<AdminTab>('map');
  const [nowUnix, setNowUnix] = useState<number>(() => Math.floor(Date.now() / 1000));
  const [status, setStatus] = useState<AdminStatus | null>(null);
  const [checking, setChecking] = useState(true);
  const [onlineUsersOpen, setOnlineUsersOpen] = useState(false);
  const [onlineUsersLiveSignal, setOnlineUsersLiveSignal] = useState(0);

  // ログインフォーム
  const [loginId, setLoginId] = useState('');
  const [loginPass, setLoginPass] = useState('');
  const [loginErr, setLoginErr] = useState('');

  // マップ生成フォーム
  const [boardWidth, setBoardWidth] = useState<number>(250);
  const [boardHeight, setBoardHeight] = useState<number>(250);
  const [landRatioPct, setLandRatioPct] = useState<number>(35);
  const [continentRatioPct, setContinentRatioPct] = useState<number>(95);
  const [maxIslandCount, setMaxIslandCount] = useState<number | null>(20);
  const [maxLakeCount, setMaxLakeCount] = useState<number | null>(10);
  const [maxLakeAreaPct, setMaxLakeAreaPct] = useState(5);
  const [seedInput, setSeedInput] = useState<string>('');

  const [busy, setBusy] = useState(false);
  const busyRef = useRef(false);
  const [notice, setNotice] = useState<AdminNotice | null>(null);
  // デバッグ勢力生成時の一時パスワード表示用（汎用通知バナーとは分離してログアウト時に確実に消去）
  const [generatedPassword, setGeneratedPassword] = useState<string | null>(null);

  const [dbBackupsInfo, setDbBackupsInfo] = useState<DbBackupsResponse | null>(null);
  const [dbBackupsLoading, setDbBackupsLoading] = useState(false);
  const [dbBackupsError, setDbBackupsError] = useState<string | null>(null);
  const [dbBackupRotationWarning, setDbBackupRotationWarning] = useState<string | null>(null);
  const [dbBackupCanRetryRotation, setDbBackupCanRetryRotation] = useState<boolean>(false);

  // デバッグ用の複数勢力生成
  const [seedFactionCount, setSeedFactionCount] = useState<number>(4);
  const [seedMembersPerFaction, setSeedMembersPerFaction] = useState<number>(1);
  const [seedInitialAp, setSeedInitialAp] = useState<number>(100);
  const [seedPlaceCore, setSeedPlaceCore] = useState<boolean>(true);
  const [debugAccounts, setDebugAccounts] = useState<AdminDebugAccount[]>([]);

  // AP・補充スケジュール設定
  const [apConfig, setApConfig] = useState<ApConfig>(DEFAULT_AP_CONFIG);
  const [costConfig, setCostConfig] = useState<CostConfig>(DEFAULT_COST_CONFIG);
  const [gameRules, setGameRules] = useState<GameRulesConfig>(DEFAULT_GAME_RULES);
  const [gameTitleInput, setGameTitleInput] = useState<string>(DEFAULT_GAME_TITLE);
  const [pointUnitInput, setPointUnitInput] = useState<string>(DEFAULT_POINT_UNIT);
  const [listState, setListState] = useState<'loading' | 'ready' | 'failed'>('loading');
  const [factions, setFactions] = useState<FactionSummary[]>([]);
  const [renameInputs, setRenameInputs] = useState<Record<number, FactionRenameDraft>>({});

  const { filters: playerFilters, resetPlayerFilters } = usePlayerFilters();
  const { onChangeFactionFilter: setPlayerFactionFilter } = playerFilters;
  const { filters: auditFilters, resetAuditFilters } = useAuditFilters();
  const { onChangeFactionId: setAuditFactionId } = auditFilters;

  const {
    previewCanvasRef,
    drawPreview,
    cancelPreview,
    clearPreview,
    actualLandPct,
    setActualLandPct,
    previewError,
    previewCleared,
  } = useAdminMapPreview(status?.entity_generation);
  const mountedRef = useRef(true);
  const accountsSeqRef = useRef(0);
  const entityGenerationRef = useRef<string | null>(null);
  const entitySeasonIdRef = useRef<number | null>(null);
  const statusBoardRef = useRef<string | null>(null);
  const apBaseRef = useRef<ApConfig>(DEFAULT_AP_CONFIG);
  const costBaseRef = useRef<CostConfig>(DEFAULT_COST_CONFIG);
  const rulesBaseRef = useRef<GameRulesConfig>(DEFAULT_GAME_RULES);
  const gameTitleBaseRef = useRef<string>(DEFAULT_GAME_TITLE);
  const pointUnitBaseRef = useRef<string>(DEFAULT_POINT_UNIT);
  const latestOnlineSnapshotRef = useRef<AdminOnlineSnapshot>(createEmptyOnlineSnapshot());
  // 定期更新で別タブのセッションをログアウト対象に取り込まない。
  const logoutIdRef = useRef<string | null>(null);
  const statusGenRef = useRef(0);
  const pendingSeedOpRef = useRef<{ key: string; operationId: string } | null>(null);
  const pendingCaptureOpRef = useRef<{ entityGeneration: string; operationId: string } | null>(null);
  const backupsSeqRef = useRef(0);
  // タイムアウト等で結果不明になった手動Tickの操作IDと対象（管理者・シーズン・盤面世代）を分離保持し、
  // 401再認証後も同じ管理者・同じ対象と確認できた場合のみ再確認に使う
  const { pendingManualTickOpRef, pendingApGrants } = usePendingAdminOperations();

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      setActiveAdminSessionId(null);
    };
  }, []);

  useEffect(() => {
    syncDocumentTitle(status?.game_title || DEFAULT_GAME_TITLE, '管理者コンソール');
  }, [status?.game_title]);

  const beginBusy = useCallback((): boolean => {
    if (busyRef.current) return false;
    statusGenRef.current += 1;
    busyRef.current = true;
    setBusy(true);
    return true;
  }, []);

  const endBusy = useCallback(() => {
    if (!mountedRef.current) return;
    busyRef.current = false;
    setBusy(false);
  }, []);

  const sizeLimits = status?.size_limits?.length ? status.size_limits : FALLBACK_LIMITS;
  const activeLimit =
    sizeLimits.find(
      (l) => (l.width) === boardWidth && (l.height) === boardHeight
    ) ??
    sizeLimits[0] ??
    FALLBACK_LIMITS[0];

  const applyDefaults = useCallback(() => {
    setBoardWidth(250);
    setBoardHeight(250);
    setLandRatioPct(35);
    setContinentRatioPct(95);
    setMaxIslandCount(20);
    setMaxLakeCount(10);
    setMaxLakeAreaPct(5);
    setSeedInput('');
  }, []);

  const clearBoardSelections = useCallback(() => {
    setGeneratedPassword(null);
    setOnlineUsersOpen(false);
    latestOnlineSnapshotRef.current = createEmptyOnlineSnapshot();
    setRenameInputs({});
    setPlayerFactionFilter('all');
    setAuditFactionId(0);
  }, [setPlayerFactionFilter, setAuditFactionId]);

  const resetAccountSnapshot = useCallback(() => {
    entityGenerationRef.current = null;
    entitySeasonIdRef.current = null;
    setDebugAccounts([]);
    setFactions([]);
  }, []);

  const invalidateAccounts = useCallback(() => {
    accountsSeqRef.current += 1;
    resetAccountSnapshot();
    setListState('failed');
  }, [resetAccountSnapshot]);

  const clearAdminSession = useCallback(() => {
    statusGenRef.current += 1;
    statusBoardRef.current = null;
    invalidateAccounts();
    clearBoardSelections();
    backupsSeqRef.current += 1;
    cancelPreview();
    setDbBackupsInfo(null);
    setDbBackupsError(null);
    setDbBackupRotationWarning(null);
    setDbBackupCanRetryRotation(false);
    setDbBackupsLoading(false);
    logoutIdRef.current = null;
    setActiveAdminSessionId(null);
    setStatus(null);
    setNotice(null);
    setLoginErr('');
    setLoginId('');
    setLoginPass('');
    apBaseRef.current = DEFAULT_AP_CONFIG;
    costBaseRef.current = DEFAULT_COST_CONFIG;
    rulesBaseRef.current = DEFAULT_GAME_RULES;
    gameTitleBaseRef.current = DEFAULT_GAME_TITLE;
    pointUnitBaseRef.current = DEFAULT_POINT_UNIT;
    setActualLandPct('--');
    applyDefaults();
    setSeedFactionCount(4);
    setSeedMembersPerFaction(1);
    setSeedInitialAp(100);
    setSeedPlaceCore(true);
    setApConfig(DEFAULT_AP_CONFIG);
    setCostConfig(DEFAULT_COST_CONFIG);
    setGameRules(DEFAULT_GAME_RULES);
    setGameTitleInput(DEFAULT_GAME_TITLE);
    resetAuditFilters();
    resetPlayerFilters();
  }, [resetAuditFilters, resetPlayerFilters, cancelPreview, applyDefaults, invalidateAccounts, clearBoardSelections]);

  const requireSessionCheck = useCallback(() => {
    clearAdminSession();
    setChecking(false);
    setNotice({ kind: 'err', text: '管理セッションが切り替わりました。認証状態を再確認してください。' });
  }, [clearAdminSession]);

  const matchesSession = useCallback((me: AdminStatus) =>
    checkAdminSession(logoutIdRef.current, me.logout_id, requireSessionCheck), [requireSessionCheck]);

  const loadDbBackups = useCallback(async () => {
    const seq = ++backupsSeqRef.current;
    setDbBackupsLoading(true);
    setDbBackupsError(null);
    try {
      const res = await api.adminListDbBackups();
      if (!mountedRef.current || seq !== backupsSeqRef.current) return;
      setDbBackupsInfo(res);
    } catch (err) {
      if (!mountedRef.current || seq !== backupsSeqRef.current) return;
      if (clearIfUnauthorized(err, clearAdminSession)) return;
      setDbBackupsError(
        err instanceof Error ? err.message : 'バックアップ一覧の取得に失敗しました'
      );
    } finally {
      if (mountedRef.current && seq === backupsSeqRef.current) {
        setDbBackupsLoading(false);
      }
    }
  }, [clearAdminSession]);

  const loadDebugAccounts = useCallback(async () => {
    // 同じ盤面の再取得中は詳細・引き継ぎ候補・表示件数を保持する。
    setListState(prev => prev === 'ready' ? prev : 'loading');
    const seq = ++accountsSeqRef.current;
    const session = logoutIdRef.current;
    const sseSeqBefore = latestOnlineSnapshotRef.current.seq;
    const current = () => mountedRef.current && session === logoutIdRef.current && seq === accountsSeqRef.current;
    const accRes = await loadAccountsWithFactions(
      api.adminDebugListAccounts(), api.listFactions, current, clearAdminSession
    );
    if (!current()) return;
    if (!accRes) {
      setListState('failed');
    } else {
      if (accRes.logout_id && !checkAdminSession(session, accRes.logout_id, requireSessionCheck)) return;
      const nextFactions = accRes.factions;
      const prevEntityGen = entityGenerationRef.current;
      const nextEntityGen =
        typeof accRes.entity_generation === 'string' && accRes.entity_generation.length > 0
          ? accRes.entity_generation
          : null;
      // 定期取得より先に別の盤面を検出した場合、見出しと一覧を同じ世代で公開する。
      if (nextEntityGen && statusBoardRef.current && nextEntityGen !== statusBoardRef.current) {
        resetAccountSnapshot();
        clearBoardSelections();
        setListState('loading');
        const gen = statusGenRef.current;
        try {
          const me = await api.adminMe();
          if (!current()) return;
          if (gen !== statusGenRef.current) {
            setListState('failed');
            return;
          }
          if (!matchesSession(me)) return;
          setStatus(me);
          if (me.entity_generation !== nextEntityGen) {
            setListState('failed');
            return;
          }
        } catch (err) {
          if (!current() || (gen === statusGenRef.current && clearIfUnauthorized(err, clearAdminSession))) return;
          setListState('failed');
          return;
        }
      } else if (prevEntityGen !== null && prevEntityGen !== nextEntityGen) {
        clearBoardSelections();
      }
      setListState('ready');
      entityGenerationRef.current = nextEntityGen;
      entitySeasonIdRef.current =
        typeof accRes.season_id === 'number' ? accRes.season_id : null;
      const latestSnap = latestOnlineSnapshotRef.current;
      // 通知の世代が一覧の世代と一致する場合のみ行単位のオンライン状態を上書きする
      const snapMatchesList =
        latestSnap.seq > sseSeqBefore &&
        (latestSnap.entityGeneration === undefined ||
          !nextEntityGen ||
          latestSnap.entityGeneration === nextEntityGen);
      const nextAccounts = snapMatchesList
        ? applyOnlineUserIdsToAccounts(
            accRes.accounts,
            latestSnap.onlineIds,
            latestSnap.receivedAtUnix
          ).accounts
        : accRes.accounts;
      setDebugAccounts(nextAccounts);
      setStatus((prev) =>
        prev && (!nextEntityGen || !prev.entity_generation || nextEntityGen === prev.entity_generation)
          ? {
              ...prev,
              user_count: nextAccounts.length,
              ...(snapMatchesList ? { online_user_count: latestSnap.onlineCount } : {}),
            }
          : prev
      );
      setFactions(nextFactions);
      setPlayerFactionFilter((prev) =>
        typeof prev === 'number' && !nextFactions.some((f) => f.id === prev) ? 'all' : prev
      );
      setNowUnix(Math.floor(Date.now() / 1000));
    }
  }, [
    clearAdminSession, clearBoardSelections, matchesSession, requireSessionCheck, resetAccountSnapshot,
    setPlayerFactionFilter,
  ]);

  const loadAdminStatus = useCallback(async () => {
    const gen = ++statusGenRef.current;
    try {
      const me = await api.adminMe();
      if (!mountedRef.current || gen !== statusGenRef.current) return;
      if (logoutIdRef.current !== null && !matchesSession(me)) return;
      logoutIdRef.current = me.logout_id;
      setActiveAdminSessionId(me.logout_id);
      setStatus(me);
      setNotice(null);
      setBoardWidth(me.map_params.width);
      setBoardHeight(me.map_params.height);
      setLandRatioPct(me.map_params.land_ratio_pct);
      setContinentRatioPct(me.map_params.continent_ratio_pct);
      setMaxIslandCount(me.map_params.max_island_count ?? null);
      setMaxLakeCount(me.map_params.max_lake_count ?? null);
      setMaxLakeAreaPct(me.map_params.max_lake_area_pct ?? 5);
      gameTitleBaseRef.current = me.game_title || DEFAULT_GAME_TITLE;
      setGameTitleInput(gameTitleBaseRef.current);
      pointUnitBaseRef.current = me.point_unit || DEFAULT_POINT_UNIT;
      setPointUnitInput(pointUnitBaseRef.current);
      if (me.ap_config) {
        apBaseRef.current = me.ap_config;
        setApConfig(me.ap_config);
        setSeedInitialAp((prev) => Math.min(prev, me.effective_max_ap ?? me.ap_config!.max_ap));
      }
      if (me.cost_config) {
        costBaseRef.current = me.cost_config;
        setCostConfig(me.cost_config);
      }
      if (me.game_rules) {
        rulesBaseRef.current = me.game_rules;
        setGameRules(me.game_rules);
      }
      setChecking(false);
      void loadDebugAccounts();
    } catch (err) {
      if (!mountedRef.current || gen !== statusGenRef.current) return;
      // 401 認証エラーのみ未ログイン状態として扱い、429 等の一時エラーではエラー表示に留める
      if (!clearIfUnauthorized(err, clearAdminSession)) {
        setNotice({
          text: err instanceof Error ? err.message : '管理者情報の取得に失敗しました',
          kind: 'err',
        });
      }
      setChecking(false);
    }
  }, [loadDebugAccounts, clearAdminSession, matchesSession]);

  useEffect(() => {
    void loadAdminStatus();
  }, [loadAdminStatus]);

  const isAuthed = Boolean(status);
  const isDevMode = status?.dev_mode === true;

  useLayoutEffect(() => {
    const seasonId = status?.season_id;
    const entityGen = status?.entity_generation;
    if (typeof seasonId !== 'number' || !entityGen) return;
    if (
      pendingManualTickOpRef.current &&
      !matchesManualTickBoardGuard(pendingManualTickOpRef.current, {
        adminId: status?.admin_id,
        expectedSeasonId: seasonId,
        entityGeneration: entityGen,
      })
    ) {
      pendingManualTickOpRef.current = null;
    }
    const previous = statusBoardRef.current;
    statusBoardRef.current = entityGen;
    if (previous !== null && previous !== entityGen) {
      clearBoardSelections();
      if (entityGenerationRef.current !== entityGen) {
        invalidateAccounts();
        void loadDebugAccounts();
      }
    }
  }, [status?.admin_id, status?.season_id, status?.entity_generation, clearBoardSelections, invalidateAccounts, loadDebugAccounts]);

  useEffect(() => {
    if (status && status.dev_mode === false) {
      if (activeTab === 'debug') {
        setActiveTab('map');
      }
    }
  }, [status, activeTab]);

  useAdminLiveStatus({
    activeTab,
    isAuthed,
    sessionId: status?.logout_id,
    onlineUsersOpen,
    debugAccounts,
    mountedRef,
    busyRef,
    statusGenRef,
    statusBoardRef,
    latestOnlineSnapshotRef,
    matchesSession,
    setStatus,
    setDebugAccounts,
    setOnlineUsersLiveSignal,
    setNowUnix,
    loadDebugAccounts,
    clearAdminSession,
  });

  // 一覧表示時に最新化し、プレイヤーの相対オフライン時刻は30秒ごとに更新する。
  useEffect(() => {
    if (!isAuthed || (activeTab !== 'players' && activeTab !== 'factions' && activeTab !== 'logs')) return;
    void loadDebugAccounts();
    if (activeTab !== 'players') return;
    const timer = window.setInterval(() => {
      setNowUnix(Math.floor(Date.now() / 1000));
    }, 30_000);
    return () => window.clearInterval(timer);
  }, [isAuthed, activeTab, loadDebugAccounts]);

  // 管理者コンソールがマウントされた後、またはマップタブへ戻った際にプレビューを描画し、離脱時に中断する
  useEffect(() => {
    if (isAuthed && activeTab === 'map') {
      void drawPreview();
      void loadDbBackups();
    }
    return () => {
      cancelPreview();
    };
  }, [isAuthed, activeTab, drawPreview, loadDbBackups, cancelPreview]);

  // マップサイズ変更時に破綻しない範囲へ自動クランプ
  const handleSelectSize = (nextWidth: number, nextHeight: number) => {
    setBoardWidth(nextWidth);
    setBoardHeight(nextHeight);
    const lim = sizeLimits.find(
      (l) => (l.width) === nextWidth && (l.height) === nextHeight
    );
    if (!lim) return;
    setLandRatioPct((prev) =>
      Math.max(lim.min_land_ratio_pct, Math.min(prev, lim.max_land_ratio_pct))
    );
    setContinentRatioPct((prev) =>
      Math.max(lim.min_continent_ratio_pct, Math.min(prev, lim.max_continent_ratio_pct))
    );
    setMaxIslandCount((prev) =>
      prev === null
        ? null
        : Math.max(lim.min_island_count_limit, Math.min(prev, lim.max_island_count_limit))
    );
    setMaxLakeCount((prev) =>
      prev === null ? null : Math.min(prev, lim.max_lake_count_limit ?? 30)
    );
  };

  const isCurrent = (generation: number) =>
    mountedRef.current && statusGenRef.current === generation;

  const handleLogin = async (e: Event) => {
    e.preventDefault();
    if (!beginBusy()) return;
    const generation = statusGenRef.current;
    setLoginErr('');
    try {
      await api.adminLogin(loginId, loginPass);
      if (!isCurrent(generation)) return;
      setLoginPass('');
      await loadAdminStatus();
    } catch (err) {
      if (!isCurrent(generation)) return;
      setLoginErr((err as Error).message);
    } finally {
      endBusy();
    }
  };

  const handleLogout = async () => {
    if (!beginBusy()) return;
    const generation = statusGenRef.current;
    try {
      if (!logoutIdRef.current) {
        await loadAdminStatus();
        return;
      }
      await api.adminLogout(logoutIdRef.current);
      if (!isCurrent(generation)) return;
      clearAdminSession();
    } catch (err) {
      if (!isCurrent(generation) || clearIfUnauthorized(err, clearAdminSession)) return;
      if (err instanceof ApiError && err.status === 409) {
        requireSessionCheck();
        return;
      }
      setNotice({
        text: `ログアウトに失敗しました（セッションが残留している可能性があります）: ${err instanceof Error ? err.message : String(err)}`,
        kind: 'err',
      });
    } finally {
      endBusy();
    }
  };

  const getBoardGeneration = () => {
    const generation = status?.entity_generation;
    if (!generation) {
      setNotice({ text: '盤面の世代情報がありません。画面を再読み込みしてから操作してください。', kind: 'err' });
    }
    return generation;
  };

  const refreshBoardStatus = async (generation: number) => {
    try {
      const me = await api.adminMe();
      if (!isCurrent(generation) || !matchesSession(me)) return;
      setStatus(me);
    } catch (syncErr) {
      if (!isCurrent(generation) || clearIfUnauthorized(syncErr, clearAdminSession)) return;
    }
    await loadDebugAccounts();
  };

  const handleBoardCommitError = async (err: unknown, generation: number) => {
    if (!isCurrent(generation) || clearIfUnauthorized(err, clearAdminSession)) return;
    setNotice({ text: (err as Error).message, kind: 'err' });
    // 盤面の切替や新規登録と競合した場合は、再確認用の最新情報を取得する。
    if (err instanceof ApiError && err.status === 409) await refreshBoardStatus(generation);
  };

  const handleRegenerate = async (e: Event) => {
    e.preventDefault();
    if (busyRef.current) return;
    const trimmedSeed = seedInput.trim();
    const parsedSeed = trimmedSeed !== '' ? Number(trimmedSeed) : null;
    if (parsedSeed !== null && (!Number.isSafeInteger(parsedSeed) || parsedSeed < 0)) {
      setNotice({
        text: 'シード値は0以上の安全な整数、または空欄（ランダム）にしてください',
        kind: 'err',
      });
      return;
    }
    const entityGeneration = getBoardGeneration();
    if (!entityGeneration) return;
    const confirmation = confirmMapReset(status?.user_count);
    if (!confirmation) return;
    if (!beginBusy()) return;
    const generation = statusGenRef.current;
    setNotice(null);
    try {
      const effectiveMaxIslandCount = continentRatioPct >= 100 ? null : maxIslandCount;
      let committedSummary = '';
      await runCommittedAdminMutation({
        commit: () =>
          api.adminRegenerateMap({
            entity_generation: entityGeneration,
            width: boardWidth,
            height: boardHeight,
            land_ratio_pct: landRatioPct,
            continent_ratio_pct: continentRatioPct,
            max_island_count: effectiveMaxIslandCount,
            max_lake_count: maxLakeCount,
            max_lake_area_pct: maxLakeAreaPct,
            seed: parsedSeed,
            ...confirmation,
          }),
        onCommitted: (res) => {
          if (!isCurrent(generation)) return;
          const resW = res.board_width;
          const resH = res.board_height;
          const islandNotice =
            res.map_params.continent_ratio_pct >= 100
              ? ''
              : res.map_params.max_island_count != null
                ? ` / 島上限 ${res.map_params.max_island_count}個`
                : ' / 島数制限なし';
          const lakeNotice =
            res.map_params.max_lake_count == null
              ? '湖数制限なし'
              : `湖上限 ${res.map_params.max_lake_count}個`;
          committedSummary = `マップを再生成しました（${resW}×${resH} / 陸地 ${res.map_params.land_ratio_pct}% / 大陸割合 ${res.map_params.continent_ratio_pct}%${islandNotice} / ${lakeNotice} / ${formatLakeAreaSetting(res.map_params.max_lake_area_pct)} / Seed ${res.map_params.seed}）`;
          // 確定直後に旧一覧・選択・プレビューを失効し、再取得失敗時に旧情報が残るのを防ぐ
          statusBoardRef.current = null;
          invalidateAccounts();
          clearBoardSelections();
          clearPreview();
          setStatus((prev) =>
            prev
              ? {
                  ...prev,
                  board_width: resW,
                  board_height: resH,
                  map_params: res.map_params,
                  entity_generation: undefined,
                  user_count: 0,
                }
              : prev
          );
          setNotice({ text: committedSummary, kind: 'ok' });
        },
        refresh: async () => {
          if (!isCurrent(generation)) return;
          const me = await api.adminMe();
          if (!isCurrent(generation) || !matchesSession(me)) return;
          setStatus(me);
          const previewResult = await drawPreview(me.entity_generation);
          if (!isCurrent(generation)) return;
          await loadDebugAccounts();
          if (!isCurrent(generation)) return;
          if (previewResult === 'failed') {
            setNotice({
              text: `${committedSummary}。ただしプレビューの取得に失敗しました（再生成は完了しているため再実行せず、プレビューを再取得してください）。`,
              kind: 'ok',
            });
          }
        },
        onCommitError: (err) => handleBoardCommitError(err, generation),
        onRefreshError: (_res, err) => {
          if (!isCurrent(generation) || clearIfUnauthorized(err, clearAdminSession)) return;
          setNotice({
            text: `${committedSummary}。ただし最新状態の再取得に失敗しました（再生成は完了しているため再実行せず、画面を再読み込みして確認してください）。`,
            kind: 'ok',
          });
        },
      });
    } finally {
      endBusy();
    }
  };

  const handlePhase = async (phase: 'preparation' | 'active' | 'frozen' | 'auto') => {
    if (busyRef.current) return;
    const entityGeneration = getBoardGeneration();
    if (!entityGeneration) return;
    if (!window.confirm(phaseConfirmation(phase))) return;
    if (!beginBusy()) return;
    const generation = statusGenRef.current;
    setNotice(null);
    try {
      let okMsg = '';
      await runCommittedAdminMutation({
        commit: () => api.adminSetPhase(phase, entityGeneration),
        onCommitted: (res) => {
          if (!isCurrent(generation)) return;
          okMsg = phaseResult(phase, res);
          setStatus((prev) =>
            prev
              ? {
                  ...prev,
                  phase: res.phase,
                  phase_override: res.phase_override === undefined ? (phase === 'auto' ? null : phase) : res.phase_override,
                  ...(res.prep_auto_start_at !== undefined
                    ? { prep_auto_start_at: res.prep_auto_start_at }
                    : {}),
                }
              : prev
          );
          setNotice({ text: okMsg, kind: 'ok' });
        },
        refresh: async () => {
          if (!isCurrent(generation)) return;
          const me = await api.adminMe();
          if (!isCurrent(generation) || !matchesSession(me)) return;
          setStatus(me);
        },
        onCommitError: (err) => handleBoardCommitError(err, generation),
        onRefreshError: (_res, err) => {
          if (!isCurrent(generation) || clearIfUnauthorized(err, clearAdminSession)) return;
          setNotice({
            text: `${okMsg}。ただし最新状態の再取得に失敗しました（フェーズ変更は完了しているため再実行せず、画面を再読み込みして確認してください）。`,
            kind: 'ok',
          });
        },
      });
    } finally {
      endBusy();
    }
  };

  const tickGuard = status?.admin_id && typeof status.season_id === 'number' && status.entity_generation
    ? {
        adminId: status.admin_id, expectedSeasonId: status.season_id, entityGeneration: status.entity_generation,
        expectedTickNumber: status.tick_number, expectedMaxTicks: status.game_rules?.max_ticks,
      }
    : null;
  const retryingTick = matchesManualTickBoardGuard(pendingManualTickOpRef.current, tickGuard);
  const lookupOnly = status?.phase !== 'active' && retryingTick;

  const handleTick = async () => {
    if (busyRef.current) return;
    if (!tickGuard) {
      setNotice({
        text: '盤面の世代情報を取得できていないため手動Tickを中止しました。画面を再取得して状態を確認してください。',
        kind: 'err',
      });
      await refreshBoardStatus(statusGenRef.current);
      return;
    }
    if (
      !window.confirm(
        buildManualTickConfirmMessage(
          tickGuard.expectedTickNumber, tickGuard.expectedMaxTicks, retryingTick, lookupOnly
        )
      )
    ) {
      return;
    }
    if (!beginBusy()) return;
    const generation = statusGenRef.current;
    setNotice(null);
    try {
      const outcome = await runManualTickOperation({
        pendingOpRef: pendingManualTickOpRef,
        boardGuard: tickGuard,
        triggerTick: (opId, guard) => api.adminTriggerTick(opId, manualTickPayload(guard, lookupOnly)),
        isCurrent: () => isCurrent(generation),
        refreshAfterTick: async () => {
          const me = await api.adminMe().catch(err => {
            if (isCurrent(generation)) clearIfUnauthorized(err, clearAdminSession);
            throw err;
          });
          if (!isCurrent(generation) || !matchesSession(me)) return;
          setStatus(me);
          await loadDebugAccounts();
        },
      });
      if (!isCurrent(generation)) return;
      if (outcome.kind === 'error') {
        if (clearIfUnauthorized(outcome.error, clearAdminSession)) return;
        const msg = (outcome.error as Error).message;
        setNotice({
          text: outcome.uncertain
            ? `${msg}（結果不明のため、同一盤面での再実行時は同じ操作IDで重複確定を防ぎます）`
            : msg,
          kind: 'err',
        });
        if (outcome.error instanceof ApiError && outcome.error.status === 409) {
          await refreshBoardStatus(generation);
        }
        return;
      }
      const { result: res, refreshError } = outcome;
      const action = res.replayed ? '実行済みのTickを確認しました' : 'Tickを実行しました';
      const warning = refreshError ? `※画面の再取得に失敗しました: ${(refreshError as Error).message}` : '';
      setNotice({
        text: `${action}（Tick #${res.tick_number} / 中核昇格 ${res.promoted_cores}）${warning}`,
        kind: 'ok',
      });
    } finally {
      endBusy();
    }
  };

  const handleCaptureTimelapse = async () => {
    const entityGeneration = getBoardGeneration();
    if (!entityGeneration || !beginBusy()) return;
    const generation = statusGenRef.current;
    const prevOp = pendingCaptureOpRef.current;
    const op =
      prevOp && prevOp.entityGeneration === entityGeneration
        ? prevOp
        : {
            entityGeneration,
            operationId:
              typeof globalThis.crypto?.randomUUID === 'function'
                ? globalThis.crypto.randomUUID()
                : `tl-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 12)}`,
          };
    pendingCaptureOpRef.current = op;
    setNotice(null);
    try {
      const res = await api.adminCaptureTimelapse(entityGeneration, op.operationId);
      if (pendingCaptureOpRef.current === op) pendingCaptureOpRef.current = null;
      if (!isCurrent(generation)) return;
      setNotice({
        text: res.replayed
          ? `前回のタイムラプス撮影は既に記録済みです (Tick #${res.tick_number})`
          : `タイムラプスフレームを記録しました (Tick #${res.tick_number})`,
        kind: 'ok',
      });
    } catch (err) {
      if (!isUncertainAdminOperation(err, prevOp !== null && prevOp.entityGeneration === entityGeneration)) {
        if (pendingCaptureOpRef.current === op) pendingCaptureOpRef.current = null;
      }
      await handleBoardCommitError(err, generation);
    } finally {
      endBusy();
    }
  };

  const handleCreateDbBackup = async () => {
    if (!beginBusy()) return;
    const generation = statusGenRef.current;
    setNotice(null);
    try {
      const res = await api.adminCreateDbBackup();
      if (!isCurrent(generation)) return;
      const sizeKb = (res.backup.size_bytes / 1024).toFixed(1);
      if (res.partial || res.warning) {
        const canRetry =
          res.can_retry_rotation ??
          res.partial_reason !== 'protection_commit_failed';
        const summary = canRetry
          ? 'コピーは確定しましたが、古い世代の整理に失敗しました。'
          : 'コピーは未確定です。古い世代は削除していません。';
        const warning = summary + (res.warning ?? (canRetry ? '' : '保存先と保護情報を確認してください。'));
        setDbBackupRotationWarning(warning);
        setDbBackupCanRetryRotation(canRetry);
        setNotice({
          text: `${res.backup.filename} (${sizeKb} KB) / ${warning}`,
          kind: 'warn',
        });
      } else {
        setDbBackupRotationWarning(null);
        setDbBackupCanRetryRotation(false);
        const skipped = res.auto_prune_applied === false || res.auto_prune_skipped_reason;
        const reason = res.auto_prune_skipped_reason ?? '自動整理を見送りました。旧世代は手動で整理してください。';
        setNotice({
          text: `オンライン DB バックアップを作成しました: ${res.backup.filename} (${sizeKb} KB)${skipped ? ' / ' + reason : ''}`,
          kind: 'ok',
        });
      }
      await loadDbBackups();
    } catch (err) {
      if (!isCurrent(generation) || clearIfUnauthorized(err, clearAdminSession)) return;
      setNotice({ text: (err as Error).message, kind: 'err' });
      if (err instanceof ApiError && err.code === 'backup_post_publish_failed') {
        setDbBackupRotationWarning(err.message);
        setDbBackupCanRetryRotation(false);
        await loadDbBackups();
      }
    } finally {
      endBusy();
    }
  };

  const handleRotateDbBackups = async () => {
    if (!beginBusy()) return;
    const generation = statusGenRef.current;
    setNotice(null);
    try {
      const res = await api.adminRotateDbBackups();
      if (!isCurrent(generation)) return;
      setDbBackupRotationWarning(null);
      setDbBackupCanRetryRotation(false);
      setNotice({
        text: `古いバックアップの世代整理を再試行しました（削除: ${res.deleted} 件）`,
        kind: 'ok',
      });
      await loadDbBackups();
    } catch (err) {
      if (!isCurrent(generation) || clearIfUnauthorized(err, clearAdminSession)) return;
      setNotice({ text: (err as Error).message, kind: 'err' });
    } finally {
      endBusy();
    }
  };

  const handleSeedFactions = async (e: Event) => {
    e.preventDefault();
    if (status?.dev_mode === false) return;
    const entityGeneration = getBoardGeneration();
    if (!entityGeneration || !beginBusy()) return;
    const generation = statusGenRef.current;
    const payloadBase = {
      entity_generation: entityGeneration,
      expected_max_ap: savedMaxAp,
      faction_count: seedFactionCount,
      members_per_faction: seedMembersPerFaction,
      initial_ap: Math.min(seedInitialAp, savedMaxAp),
      place_initial_core: seedPlaceCore,
    };
    const key = JSON.stringify(payloadBase);
    const prevOp = pendingSeedOpRef.current;
    const op =
      prevOp && prevOp.key === key
        ? prevOp
        : {
            key,
            operationId:
              typeof globalThis.crypto?.randomUUID === 'function'
                ? globalThis.crypto.randomUUID()
                : `seed-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 12)}`,
          };
    pendingSeedOpRef.current = op;
    setNotice(null);
    try {
      const res = await api.adminDebugSeedFactions({
        ...payloadBase,
        operation_id: op.operationId,
      });
      if (pendingSeedOpRef.current === op) pendingSeedOpRef.current = null;
      if (!isCurrent(generation)) return;
      // 生成パスワードは汎用通知バナーではなく、明示的に閉じられる専用一時表示へ格納する
      setGeneratedPassword(res.replayed ? null : (res.generated_password ?? null));
      setNotice({
        text: res.replayed
          ? `前回のデバッグ用勢力生成（${res.created_count} 勢力・初期中核配置: ${res.placed_cores}）は既に完了済みです。パスワードは保存していないため再表示できません。`
          : `デバッグ用勢力を ${res.created_count} 勢力生成しました（初期中核配置: ${res.placed_cores}）`,
        kind: 'ok',
      });
      await loadDebugAccounts();
      if (!isCurrent(generation)) return;
      await drawPreview();
    } catch (err) {
      if (!isUncertainAdminOperation(err, prevOp !== null && prevOp.key === key)) {
        if (pendingSeedOpRef.current === op) pendingSeedOpRef.current = null;
      }
      await handleBoardCommitError(err, generation);
    } finally {
      endBusy();
    }
  };

  const savedMaxAp = status?.effective_max_ap ?? status?.ap_config?.max_ap ?? 10000;

  const handleGrantAllAp = async () => {
    if (busyRef.current) return;
    const entityGeneration = getBoardGeneration();
    if (!entityGeneration) return;
    if (listState !== 'ready' || entityGenerationRef.current !== entityGeneration) {
      setNotice({ text: '対象を確認できません。一覧を再取得してから操作してください。', kind: 'err' });
      await refreshBoardStatus(statusGenRef.current);
      return;
    }
    const grant = {
      adminId: status?.admin_id, entityGeneration, userId: null, mode: 'set' as const, amount: savedMaxAp,
    };
    const retry = matchesPendingApGrant(pendingApGrants, grant);
    const prefix = retry ? '前回の結果を照合し、未実行の場合だけ設定します。\n' : '';
    if (!window.confirm(
      `${prefix}全プレイヤー（${debugAccounts.length}人）の AP を ${savedMaxAp} に上書き設定します。よろしいですか？`
    )) return;
    if (!beginBusy()) return;
    const generation = statusGenRef.current;
    setNotice(null);
    try {
      const outcome = await runAdminApGrant(pendingApGrants, grant, debugAccounts.length, () => isCurrent(generation));
      if (!isCurrent(generation)) return;
      if (outcome.kind === 'error') {
        if (outcome.uncertain) {
          if (clearIfUnauthorized(outcome.error, clearAdminSession)) return;
          setNotice({
            text: `${(outcome.error as Error).message}（前回の結果が不明です。同じ設定で再試行すると実行結果を照合します）`,
            kind: 'err',
          });
        } else {
          await handleBoardCommitError(outcome.error, generation);
        }
        return;
      }
      const res = outcome.result;
      setNotice({
        text: res.replayed
          ? `前回のAP設定（${res.updated_count}人・${res.ap ?? savedMaxAp} AP）を確認しました。再設定はしていません。`
          : `全プレイヤー（${res.updated_count}人）のAPを ${res.ap ?? savedMaxAp} に設定しました`,
        kind: 'ok',
      });
      await loadDebugAccounts();
    } finally {
      endBusy();
    }
  };

  const handleRenameFaction = async (fid: number, expectedName: string) => {
    if (busyRef.current) return;
    const draft = renameInputs[fid];
    const nextName = (draft?.value ?? '').trim();
    if (!nextName) return;
    // HTML の maxlength は UTF-16 単位なので、サーバーと同じ文字数で判定する。
    const nameLimit = status?.faction_name_max_len ?? 16;
    if (Array.from(nextName).length > nameLimit) {
      setNotice({ text: `勢力名は${nameLimit}文字以内で入力してください`, kind: 'err' });
      return;
    }
    const entityGeneration = draft?.entityGeneration || entityGenerationRef.current;
    const expectedSeasonId = draft?.seasonId ?? entitySeasonIdRef.current ?? status?.season_id;
    const pinnedExpectedName = draft?.expectedName ?? expectedName;
    if (!entityGeneration || typeof expectedSeasonId !== 'number') {
      setNotice({
        text: '一覧の世代情報を取得できていないため勢力名変更を中止しました。一覧を再取得して対象を再確認してください。',
        kind: 'err',
      });
      void loadDebugAccounts();
      return;
    }
    const currentFaction = factions.find((f) => f.id === fid);
    if (currentFaction && currentFaction.name !== pinnedExpectedName) {
      setNotice({
        text: `勢力名が編集開始時の「${pinnedExpectedName}」から「${currentFaction.name}」へ変更されています。「現在の名前で再確認」してから保存してください。`,
        kind: 'err',
      });
      return;
    }
    if (!beginBusy()) return;
    const generation = statusGenRef.current;
    setNotice(null);
    try {
      await api.adminRenameFaction(fid, nextName, {
        expected_season_id: expectedSeasonId,
        entity_generation: entityGeneration,
        expected_name: pinnedExpectedName,
      });
      if (!isCurrent(generation)) return;
      setNotice({ text: `勢力 #${fid} の名称を「${nextName}」に変更しました`, kind: 'ok' });
      setRenameInputs((prev) => {
        const cur = prev[fid];
        if (!cur || cur.value !== draft?.value || cur.expectedName !== pinnedExpectedName) {
          return prev;
        }
        const next = { ...prev };
        delete next[fid];
        return next;
      });
      await loadDebugAccounts();
    } catch (err) {
      if (!isCurrent(generation) || clearIfUnauthorized(err, clearAdminSession)) return;
      setNotice({ text: (err as Error).message, kind: 'err' });
      if (err instanceof ApiError && err.status === 409) {
        await loadDebugAccounts();
      }
    } finally {
      endBusy();
    }
  };

  const handleDeleteFaction = async (fid: number, name: string) => {
    if (busyRef.current) return;
    const entityGeneration = entityGenerationRef.current;
    if (!entityGeneration) {
      setNotice({
        text: '一覧の世代情報を取得できていないため勢力削除を中止しました。一覧を再取得して対象を再確認してください。',
        kind: 'err',
      });
      void loadDebugAccounts();
      return;
    }
    if (!window.confirm(`勢力「${name}」を解散し、領土をすべて無所属に戻しますか？`)) {
      return;
    }
    if (!beginBusy()) return;
    const generation = statusGenRef.current;
    setNotice(null);
    try {
      const res = await api.adminDeleteFaction(fid, {
        entity_generation: entityGeneration,
        expected_name: name,
      });
      if (!isCurrent(generation)) return;
      setNotice({
        text: formatFactionDissolution(name, res.cleared_cells),
        kind: 'ok',
      });
      await loadDebugAccounts();
      if (!isCurrent(generation)) return;
      await drawPreview();
    } catch (err) {
      if (!isCurrent(generation) || clearIfUnauthorized(err, clearAdminSession)) return;
      setNotice({ text: (err as Error).message, kind: 'err' });
      if (err instanceof ApiError && err.status === 409) {
        await loadDebugAccounts();
      }
    } finally {
      endBusy();
    }
  };

  const handleDeleteUser = async (acc: AdminDebugAccount) => {
    if (busyRef.current) return;
    const entityGeneration = entityGenerationRef.current;
    if (!entityGeneration) {
      setNotice({
        text: '一覧の世代情報を取得できていないためユーザー削除を中止しました。一覧を再取得して対象を再確認してください。',
        kind: 'err',
      });
      void loadDebugAccounts();
      return;
    }
    let confirmMsg = `プレイヤー「${acc.username}」を削除しますか？`;
    let expectedOutcome: 'user_only' | 'transfer_leader' | 'dissolve_faction' = 'user_only';
    if (acc.is_leader && acc.faction_id > 0) {
      const hasOtherMembers = debugAccounts.some(
        (other) => other.id !== acc.id && other.faction_id === acc.faction_id
      );
      expectedOutcome = hasOtherMembers ? 'transfer_leader' : 'dissolve_faction';
      confirmMsg = hasOtherMembers
        ? `勢力「${acc.faction_name}」の勢力主「${acc.username}」を削除しますか？\n勢力主は自動的に他のメンバー（副主優先・参加順）へ引き継がれます。`
        : `勢力「${acc.faction_name}」の勢力主「${acc.username}」を削除しますか？\n他にメンバーがいないため、勢力「${acc.faction_name}」も同時に解散され領土がすべて無所属に戻ります。`;
    }
    if (!window.confirm(confirmMsg)) {
      return;
    }
    if (!beginBusy()) return;
    const generation = statusGenRef.current;
    setNotice(null);
    try {
      const res = await api.adminDeleteUser(acc.id, {
        entity_generation: entityGeneration,
        expected_username: acc.username,
        expected_faction_id: acc.faction_id,
        expected_outcome: expectedOutcome,
      });
      if (!isCurrent(generation)) return;
      if (res.new_leader_username) {
        setNotice({
          text: `プレイヤー「${acc.username}」を削除し、勢力主を「${res.new_leader_username}」へ引き継ぎました`,
          kind: 'ok',
        });
      } else if (res.dissolved_faction_name) {
        setNotice({
          text: `勢力主「${acc.username}」を削除し、${formatFactionDissolution(res.dissolved_faction_name, res.cleared_cells)}`,
          kind: 'ok',
        });
      } else {
        setNotice({ text: `プレイヤー「${acc.username}」を削除しました`, kind: 'ok' });
      }
      await loadDebugAccounts();
      if (!isCurrent(generation)) return;
      if (res.dissolved_faction_id || acc.is_online) {
        try {
          const me = await api.adminMe();
          if (!isCurrent(generation) || !matchesSession(me)) return;
          setStatus(me);
        } catch (err) {
          if (!isCurrent(generation) || clearIfUnauthorized(err, clearAdminSession)) return;
          // ステータス再同期失敗時は通知のみ維持
        }
      }
      if (res.dissolved_faction_id) {
        void drawPreview();
      }
    } catch (err) {
      if (!isCurrent(generation) || clearIfUnauthorized(err, clearAdminSession)) return;
      setNotice({ text: (err as Error).message, kind: 'err' });
      if (err instanceof ApiError && err.status === 409) {
        await loadDebugAccounts();
      }
    } finally {
      endBusy();
    }
  };

  const handleMergeUser = async (
    target: AdminDebugAccount,
    source: AdminDebugAccount
  ): Promise<boolean> => {
    if (busyRef.current) return false;
    const entityGeneration = entityGenerationRef.current;
    if (!entityGeneration) {
      setNotice({
        text: '一覧の世代情報を取得できていないためアカウント引き継ぎを中止しました。一覧を再取得して対象を再確認してください。',
        kind: 'err',
      });
      void loadDebugAccounts();
      return false;
    }
    const confirmMsg =
      `アカウント引き継ぎを実行しますか？\n\n` +
      `・残すアカウント（元）: ${target.username} (ID: ${target.id})\n` +
      `・削除されるアカウント（新）: ${source.username} (ID: ${source.id})\n\n` +
      `「${source.username}」のパスワードのみを「${target.username}」へ引き継ぎ、「${source.username}」は削除されます（AP・ユーザー名は元アカウントのまま維持）。\n` +
      `${MERGE_SESSION_EFFECTS}\n` +
      `ユーザー名「${target.username}」＋「${source.username}」のパスワードで再ログインできます。`;
    if (!window.confirm(confirmMsg)) {
      return false;
    }
    if (!beginBusy()) return false;
    const generation = statusGenRef.current;
    setNotice(null);
    try {
      const res = await api.adminMergeUser(target.id, source.id, {
        entity_generation: entityGeneration,
        expected_target_username: target.username,
        expected_source_username: source.username,
      });
      if (!isCurrent(generation)) return false;
      setNotice({
        text: `「${res.source_username}」のログイン情報を「${res.target_username}」へ引き継ぎました（ユーザー名「${res.target_username}」＋新パスワードで再ログインできます）`,
        kind: 'ok',
      });
      await loadDebugAccounts();
      if (!isCurrent(generation)) return false;
      if (target.is_online || source.is_online) {
        try {
          const me = await api.adminMe();
          if (!isCurrent(generation) || !matchesSession(me)) return false;
          setStatus(me);
        } catch (err) {
          if (!isCurrent(generation) || clearIfUnauthorized(err, clearAdminSession)) return false;
          // ステータス再同期失敗時は通知のみ維持
        }
      }
      return true;
    } catch (err) {
      if (!isCurrent(generation) || clearIfUnauthorized(err, clearAdminSession)) return false;
      setNotice({ text: (err as Error).message, kind: 'err' });
      if (err instanceof ApiError && err.status === 409) {
        await loadDebugAccounts();
      }
      return false;
    } finally {
      endBusy();
    }
  };

  const { handleSaveApConfig, handleSaveCostConfig, handleSaveRulesConfig, handleSaveAllRules } =
    createAdminRuleActions({
      apConfig, costConfig, gameRules, apBaseRef, costBaseRef, rulesBaseRef, busyRef, statusGenRef, isCurrent, clearAdminSession, matchesSession,
      beginBusy, endBusy, setApConfig, setCostConfig, setGameRules, setStatus,
      setNotice, setSeedInitialAp, loadDebugAccounts,
    });

  if (checking || !status) {
    return (
      <AdminLoginView
        checking={checking}
        onRetry={() => { setChecking(true); void loadAdminStatus(); }}
        loginId={loginId}
        loginPass={loginPass}
        busy={busy}
        notice={notice}
        loginErr={loginErr}
        onBackToMap={onBackToMap}
        onChangeLoginId={setLoginId}
        onChangeLoginPass={setLoginPass}
        onSubmit={handleLogin}
      />
    );
  }

  const phaseControl = formatPhaseControlSummary(status);
  const currentGameTitle = status.game_title || DEFAULT_GAME_TITLE;

  const handleSaveGameTitle = async (e: Event) => {
    e.preventDefault();
    if (busyRef.current) return;
    const trimmed = gameTitleInput.trim();
    if (!trimmed) {
      setNotice({ target: 'title', fields: ['game_title'], text: 'ゲームタイトルを入力してください', kind: 'err' });
      return;
    }
    if (Array.from(trimmed).length > MAX_GAME_TITLE_LEN) {
      setNotice({
        target: 'title',
        fields: ['game_title'],
        text: `ゲームタイトルは ${MAX_GAME_TITLE_LEN} 文字以内で入力してください`,
        kind: 'err',
      });
      return;
    }
    if (currentGameTitle !== gameTitleBaseRef.current && currentGameTitle !== trimmed &&
        !window.confirm(`別画面でゲームタイトルが「${currentGameTitle}」に変更されました。「${trimmed}」に上書きしますか？`)) {
      return;
    }
    if (!beginBusy()) return;
    const generation = statusGenRef.current;
    setNotice(null);
    try {
      const res = await api.adminUpdateGameTitle(trimmed, currentGameTitle);
      if (!isCurrent(generation)) return;
      gameTitleBaseRef.current = res.game_title;
      setGameTitleInput((prev) => prev === gameTitleInput ? res.game_title : prev);
      setStatus((prev) => (prev ? { ...prev, game_title: res.game_title } : prev));
      setNotice({
        target: 'title',
        text: `ゲームタイトルを「${res.game_title}」に更新しました。`,
        kind: 'ok',
      });
    } catch (err) {
      if (!isCurrent(generation) || clearIfUnauthorized(err, clearAdminSession)) return;
      setNotice({
        target: 'title',
        text: err instanceof Error ? err.message : 'ゲームタイトルの更新に失敗しました',
        kind: 'err',
      });
      if (err instanceof ApiError && err.status === 409) await refreshBoardStatus(generation);
    } finally {
      endBusy();
    }
  };

  const currentPointUnit = status.point_unit || DEFAULT_POINT_UNIT;

  const handleSavePointUnit = async (e: Event) => {
    e.preventDefault();
    if (busyRef.current) return;
    const trimmed = pointUnitInput.trim();
    if (!trimmed) {
      setNotice({ target: 'point_unit', fields: ['point_unit'], text: '勢力ポイントの単位を入力してください', kind: 'err' });
      return;
    }
    if (Array.from(trimmed).length > MAX_POINT_UNIT_LEN) {
      setNotice({
        target: 'point_unit',
        fields: ['point_unit'],
        text: `勢力ポイントの単位は ${MAX_POINT_UNIT_LEN} 文字以内で入力してください`,
        kind: 'err',
      });
      return;
    }
    if (!beginBusy()) return;
    const generation = statusGenRef.current;
    setNotice(null);
    try {
      const res = await api.adminUpdatePointUnit(trimmed, currentPointUnit);
      if (!isCurrent(generation)) return;
      pointUnitBaseRef.current = res.point_unit;
      setPointUnitInput(res.point_unit);
      setStatus((prev) => (prev ? { ...prev, point_unit: res.point_unit } : prev));
      setNotice({
        target: 'point_unit',
        text: `勢力ポイント単位を「${res.point_unit}」に更新しました。`,
        kind: 'ok',
      });
    } catch (err) {
      if (!isCurrent(generation) || clearIfUnauthorized(err, clearAdminSession)) return;
      setNotice({
        target: 'point_unit',
        text: err instanceof Error ? err.message : '勢力ポイント単位の更新に失敗しました',
        kind: 'err',
      });
      if (err instanceof ApiError && err.status === 409) await refreshBoardStatus(generation);
    } finally {
      endBusy();
    }
  };

  const localNotice = notice?.target &&
    activeTab === (notice.target === 'schedule' || notice.target === 'title' ? 'map' : 'rules')
    ? notice : null;

  return (
    <div class="admin-shell" onInput={() => { if (localNotice) setNotice(null); }}>
      <SaveNoticeContext.Provider value={localNotice}>
      <div class="admin-container">
        <header class="admin-header">
          <div>
            <h1>{currentGameTitle} — 管理者コンソール</h1>
            <div class="admin-sub">
              ログイン中: <strong>{status.admin_id}</strong> / シーズン #{status.season_number ?? status.season_id} /
              現在のフェーズ: <strong>{PHASE_LABELS[status.phase] ?? status.phase}</strong> / 制御方法: {phaseControl.shortLabel} / Tick{' '}
              {status.tick_number}/
              {status.game_rules?.max_ticks ?? fallbackNum(gameRules.max_ticks, 100)} /{' '}
              <button
                type="button"
                class="admin-online-btn"
                title="クリックでログイン中のプレイヤー一覧を表示（未ログイン閲覧者は除外）"
                onClick={() => setOnlineUsersOpen(true)}
              >
                <span class="online-users-dot online" />
                接続中 {status.online_user_count ?? status.online_count} 人
              </button>
            </div>
          </div>
          <div style={{ display: 'flex', gap: '8px', flexWrap: 'wrap' }}>
            <button class="btn btn-primary" onClick={onBackToMap}>
              ゲームマップへ戻る
            </button>
            <button class="btn" disabled={busy} onClick={() => void handleLogout()}>
              ログアウト
            </button>
          </div>
        </header>

        {notice && !localNotice && (
          <div
            role={notice.kind === 'err' ? 'alert' : 'status'}
            class={`admin-alert ${
              notice.kind === 'ok'
                ? 'admin-alert-ok'
                : notice.kind === 'warn'
                  ? 'admin-alert-warn'
                  : 'admin-alert-err'
            }`}
          >
            {notice.text}
          </div>
        )}

        {generatedPassword && (
          <div
            class="admin-alert admin-alert-ok"
            style={{
              display: 'flex',
              justifyContent: 'space-between',
              alignItems: 'center',
              gap: '12px',
            }}
          >
            <span>
              デバッグ用アカウントの一時生成パスワード: <code>{generatedPassword}</code>
              （確認後、このバナーを閉じてください）
            </span>
            <button
              type="button"
              class="btn btn-sm"
              onClick={() => setGeneratedPassword(null)}
            >
              閉じる
            </button>
          </div>
        )}

        <nav class="admin-tabs">
          <button
            type="button"
            class={`admin-tab ${activeTab === 'map' ? 'active' : ''}`}
            onClick={() => setActiveTab('map')}
          >
            マップ・進行
          </button>
          <button
            type="button"
            class={`admin-tab ${activeTab === 'rules' ? 'active' : ''}`}
            onClick={() => setActiveTab('rules')}
          >
            ルール・バランス
          </button>
          <button
            type="button"
            class={`admin-tab ${activeTab === 'factions' ? 'active' : ''}`}
            onClick={() => setActiveTab('factions')}
          >
            勢力 {listState === 'ready' && (<>({factions.length})</>)}
          </button>
          <button
            type="button"
            class={`admin-tab ${activeTab === 'players' ? 'active' : ''}`}
            onClick={() => setActiveTab('players')}
          >
            プレイヤー {listState === 'ready' && (<>({debugAccounts.length})</>)}
          </button>
          <button
            type="button"
            class={`admin-tab ${activeTab === 'access' ? 'active' : ''}`}
            onClick={() => setActiveTab('access')}
          >
            アクセス統計
          </button>
          <button
            type="button"
            class={`admin-tab ${activeTab === 'logs' ? 'active' : ''}`}
            onClick={() => setActiveTab('logs')}
          >
            行動ログ（監査）
          </button>
          {isDevMode && (
            <button
              type="button"
              class={`admin-tab ${activeTab === 'debug' ? 'active' : ''}`}
              onClick={() => setActiveTab('debug')}
            >
              デバッグ
            </button>
          )}
        </nav>

        {activeTab === 'map' && (
          <AdminMapTab
            status={status}
            busy={busy}
            boardWidth={boardWidth}
            boardHeight={boardHeight}
            sizeLimits={sizeLimits}
            activeLimit={activeLimit}
            landRatioPct={landRatioPct}
            continentRatioPct={continentRatioPct}
            maxIslandCount={maxIslandCount}
            maxLakeCount={maxLakeCount}
            maxLakeAreaPct={maxLakeAreaPct}
            onChangeMaxLakeAreaPct={setMaxLakeAreaPct}
            seedInput={seedInput}
            previewCanvasRef={previewCanvasRef}
            actualLandPct={actualLandPct}
            previewError={previewError}
            previewCleared={previewCleared}
            onReloadPreview={() => {
              void drawPreview();
            }}
            phaseControl={phaseControl}
            gameRules={gameRules}
            setGameRules={setGameRules}
            gameTitleInput={gameTitleInput}
            onChangeGameTitleInput={setGameTitleInput}
            onSaveGameTitle={handleSaveGameTitle}
            dbBackupsInfo={dbBackupsInfo}
            dbBackupsLoading={dbBackupsLoading}
            dbBackupsError={dbBackupsError}
            dbBackupRotationWarning={dbBackupRotationWarning}
            dbBackupCanRetryRotation={dbBackupCanRetryRotation}
            onApplyDefaults={applyDefaults}
            onSelectSize={handleSelectSize}
            onChangeLandRatioPct={setLandRatioPct}
            onChangeContinentRatioPct={setContinentRatioPct}
            onChangeMaxIslandCount={setMaxIslandCount}
            onChangeMaxLakeCount={setMaxLakeCount}
            onChangeSeedInput={setSeedInput}
            onRegenerate={handleRegenerate}
            onPhase={handlePhase}
            onTick={handleTick}
            tickLookupOnly={lookupOnly}
            onCaptureTimelapse={handleCaptureTimelapse}
            onSaveScheduleRules={(e) => handleSaveRulesConfig(e, 'schedule')}
            onLoadDbBackups={loadDbBackups}
            onCreateDbBackup={handleCreateDbBackup}
            onRotateDbBackups={handleRotateDbBackups}
          />
        )}

        {/* デバッグタブ */}
        {activeTab === 'debug' && isDevMode && (
          <AdminDebugTab
            devMode={status.dev_mode !== false}
            seedFactionCount={seedFactionCount}
            seedMembersPerFaction={seedMembersPerFaction}
            seedInitialAp={seedInitialAp}
            savedMaxAp={savedMaxAp}
            seedPlaceCore={seedPlaceCore}
            busy={busy}
            onChangeSeedFactionCount={setSeedFactionCount}
            onChangeSeedMembersPerFaction={setSeedMembersPerFaction}
            onChangeSeedInitialAp={setSeedInitialAp}
            onChangeSeedPlaceCore={setSeedPlaceCore}
            onSeedFactions={handleSeedFactions}
            onGrantAllAp={handleGrantAllAp}
          />
        )}

        {/* プレイヤータブ */}
        {(activeTab === 'players' || activeTab === 'factions') && listState !== 'ready' && (
          <section class="admin-card" role="status">
            {listState === 'loading' ? '一覧を読み込み中…' : (
              <>
                一覧の取得に失敗しました。再試行してください。{' '}
                <button type="button" class="btn btn-sm" onClick={() => void loadDebugAccounts()}>
                  再試行
                </button>
              </>
            )}
          </section>
        )}
        {activeTab === 'players' && listState === 'ready' && (
          <AdminPlayersTab
            key={entityGenerationRef.current ?? 'legacy'}
            clearAdminSession={clearAdminSession}
            debugAccounts={debugAccounts}
            factions={factions}
            nowUnix={nowUnix}
            busy={busy}
            {...playerFilters}
            onRefresh={loadDebugAccounts}
            onDeleteUser={handleDeleteUser}
            onMergeUser={handleMergeUser}
          />
        )}

        {/* ルール・バランスタブ */}
        {activeTab === 'rules' && (
          <AdminRulesTab
            status={status}
            busy={busy}
            apConfig={apConfig}
            setApConfig={setApConfig}
            costConfig={costConfig}
            setCostConfig={setCostConfig}
            gameRules={gameRules}
            setGameRules={setGameRules}
            onSaveAllRules={handleSaveAllRules}
            onSaveApConfig={handleSaveApConfig}
            onSaveCostConfig={handleSaveCostConfig}
            onSaveRulesConfig={handleSaveRulesConfig}
            pointUnitInput={pointUnitInput}
            setPointUnitInput={setPointUnitInput}
            onSavePointUnit={handleSavePointUnit}
          />
        )}

        {/* 勢力タブ */}
        {activeTab === 'factions' && listState === 'ready' && (
          <AdminFactionsTab
            factions={factions}
            factionNameMaxLen={status.faction_name_max_len ?? 16}
            renameInputs={renameInputs}
            busy={busy}
            onChangeRenameInput={(factionId, value, currentName) =>
              setRenameInputs((prev) => {
                if (value === '') {
                  if (!(factionId in prev)) return prev;
                  const next = { ...prev };
                  delete next[factionId];
                  return next;
                }
                const curGen = entityGenerationRef.current ?? '';
                const curSeasonId = entitySeasonIdRef.current ?? status.season_id ?? null;
                const existing = prev[factionId];
                // 同一世代の下書き編集中は比較元を固定し、一覧再取得で差し替えない
                const draft: FactionRenameDraft =
                  existing &&
                  existing.entityGeneration === curGen &&
                  existing.seasonId === curSeasonId
                    ? { ...existing, value }
                    : {
                        value,
                        expectedName: currentName,
                        entityGeneration: curGen,
                        seasonId: curSeasonId,
                      };
                return { ...prev, [factionId]: draft };
              })
            }
            onConfirmRenameBase={(factionId, currentName) =>
              setRenameInputs((prev) => {
                const existing = prev[factionId];
                if (!existing) return prev;
                return {
                  ...prev,
                  [factionId]: {
                    ...existing,
                    expectedName: currentName,
                    entityGeneration: entityGenerationRef.current ?? '',
                    seasonId: entitySeasonIdRef.current ?? status.season_id ?? null,
                  },
                };
              })
            }
            onRenameFaction={handleRenameFaction}
            onDeleteFaction={handleDeleteFaction}
          />
        )}

        {activeTab === 'access' && <AdminAccessTab clearAdminSession={clearAdminSession} />}
        {activeTab === 'logs' && (
          <AdminAuditLogsTab
            key={status.entity_generation}
            clearAdminSession={clearAdminSession}
            seasonId={status.season_id}
            factions={factions}
            onRefreshFactions={() => void loadDebugAccounts()}
            {...auditFilters}
          />
        )}
      </div>
      </SaveNoticeContext.Provider>
      {onlineUsersOpen && (
        <LazyOnlineUsersModal
          liveCount={status.online_user_count ?? status.online_count}
          liveSignal={onlineUsersLiveSignal}
          onSyncedCount={(cnt) =>
            setStatus((prev) => (prev ? { ...prev, online_user_count: cnt } : prev))
          }
          onClose={() => setOnlineUsersOpen(false)}
        />
      )}
    </div>
  );
}
