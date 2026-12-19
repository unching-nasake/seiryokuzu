import { SaveNoticeContext } from './admin/SaveNotice';
import {
  checkAdminSession,
  clearIfUnauthorized,
  loadAdminAndPublic,
  runCommittedAdminMutation,
} from './admin/adminSession';
import {
  createEmptyOnlineSnapshot,
  useAdminLiveStatus,
  type AdminOnlineSnapshot,
} from './admin/useAdminLiveStatus';
import { usePlayerFilters, useAuditFilters } from './admin/useAdminFilters';
import { confirmMapReset } from './admin/confirmations';
import {
  buildManualTickConfirmMessage,
  matchesManualTickBoardGuard,
  runManualTickOperation,
  type PendingManualTickOp,
} from './admin/manualTick';
import { useCallback, useEffect, useRef, useState } from 'preact/hooks';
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
  FactionSummary,
  GameRulesConfig,
  MAX_GAME_TITLE_LEN,
} from '../shared/protocol';
import { type AdminNotice, createAdminRuleActions } from './admin/adminRuleActions';
import { useAdminMapPreview } from './admin/useAdminMapPreview';
import { AdminAccessTab } from './admin/AdminAccessTab';
import { AdminAuditLogsTab } from './admin/AdminAuditLogsTab';
import { AdminDebugTab } from './admin/AdminDebugTab';
import { AdminFactionsTab } from './admin/AdminFactionsTab';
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
  formatJstDateTime,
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
  const [landRatioPct, setLandRatioPct] = useState<number>(40);
  const [continentRatioPct, setContinentRatioPct] = useState<number>(80);
  const [maxIslandCount, setMaxIslandCount] = useState<number | null>(null);
  const [maxLakeCount, setMaxLakeCount] = useState<number | null>(null);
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
  const [listState, setListState] = useState<'loading' | 'ready' | 'failed'>('loading');
  const [factions, setFactions] = useState<FactionSummary[]>([]);
  const [renameInputs, setRenameInputs] = useState<Record<number, string>>({});

  const { filters: playerFilters, resetPlayerFilters } = usePlayerFilters();
  const { onChangeFactionFilter: setPlayerFactionFilter } = playerFilters;
  const { filters: auditFilters, resetAuditFilters } = useAuditFilters();

  const {
    previewCanvasRef,
    drawPreview,
    cancelPreview,
    clearPreview,
    actualLandPct,
    setActualLandPct,
    previewError,
    previewCleared,
  } = useAdminMapPreview();
  const mountedRef = useRef(true);
  const accountsSeqRef = useRef(0);
  const entityGenerationRef = useRef<string | null>(null);
  const entitySeasonIdRef = useRef<number | null>(null);
  const apBaseRef = useRef<ApConfig>(DEFAULT_AP_CONFIG);
  const costBaseRef = useRef<CostConfig>(DEFAULT_COST_CONFIG);
  const rulesBaseRef = useRef<GameRulesConfig>(DEFAULT_GAME_RULES);
  const latestOnlineSnapshotRef = useRef<AdminOnlineSnapshot>(createEmptyOnlineSnapshot());
  // 定期更新で別タブのセッションをログアウト対象に取り込まない。
  const logoutIdRef = useRef<string | null>(null);
  // フォームに読み込んだ時点のタイムラプス保持上限（15秒ポーリングでは上書きしない）
  const timelapseRetentionBaseRef = useRef<number>(DEFAULT_GAME_RULES.timelapse_retention);
  const statusGenRef = useRef(0);
  const backupsSeqRef = useRef(0);
  // タイムアウト等で結果不明になった手動Tickの操作IDと対象（管理者・シーズン・盤面世代）を分離保持し、
  // 401再認証後も同じ管理者・同じ対象と確認できた場合のみ再確認に使う
  const pendingManualTickOpRef = useRef<PendingManualTickOp | null>(null);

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
    setLandRatioPct(40);
    setContinentRatioPct(80);
    setMaxIslandCount(null);
    setMaxLakeCount(null);
    setMaxLakeAreaPct(5);
    setSeedInput('');
  }, []);

  const clearAdminSession = useCallback(() => {
    statusGenRef.current += 1;
    accountsSeqRef.current += 1;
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
    setOnlineUsersOpen(false);
    setNotice(null);
    setGeneratedPassword(null);
    setLoginErr('');
    setLoginId('');
    setLoginPass('');
    setDebugAccounts([]);
    setListState('loading');
    setFactions([]);
    entityGenerationRef.current = null;
    entitySeasonIdRef.current = null;
    apBaseRef.current = DEFAULT_AP_CONFIG;
    costBaseRef.current = DEFAULT_COST_CONFIG;
    rulesBaseRef.current = DEFAULT_GAME_RULES;
    latestOnlineSnapshotRef.current = createEmptyOnlineSnapshot();
    setRenameInputs({});
    setActualLandPct('--');
    applyDefaults();
    setSeedFactionCount(4);
    setSeedMembersPerFaction(1);
    setSeedInitialAp(100);
    setSeedPlaceCore(true);
    setApConfig(DEFAULT_AP_CONFIG);
    setCostConfig(DEFAULT_COST_CONFIG);
    setGameRules(DEFAULT_GAME_RULES);
    timelapseRetentionBaseRef.current = DEFAULT_GAME_RULES.timelapse_retention;
    setGameTitleInput(DEFAULT_GAME_TITLE);
    resetAuditFilters();
    resetPlayerFilters();
  }, [resetAuditFilters, resetPlayerFilters, cancelPreview, applyDefaults]);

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
    setListState('loading');
    const seq = ++accountsSeqRef.current;
    const session = logoutIdRef.current;
    const sseSeqBefore = latestOnlineSnapshotRef.current.seq;
    const current = () => mountedRef.current && session === logoutIdRef.current;
    const result = await loadAdminAndPublic(
      api.adminDebugListAccounts(), api.listFactions(), current, clearAdminSession
    );
    if (!current() || seq !== accountsSeqRef.current) return;
    setListState(result ? 'ready' : 'failed');
    if (result) {
      const [accRes, facRes] = result;
      const nextFactions = Array.isArray(accRes.factions) ? accRes.factions : facRes;
      const prevEntityGen = entityGenerationRef.current;
      const nextEntityGen =
        typeof accRes.entity_generation === 'string' && accRes.entity_generation.length > 0
          ? accRes.entity_generation
          : null;
      entityGenerationRef.current = nextEntityGen;
      entitySeasonIdRef.current =
        typeof accRes.season_id === 'number' ? accRes.season_id : null;
      if (prevEntityGen !== null && prevEntityGen !== nextEntityGen) {
        // 盤面世代が切り替わったら旧盤面の勢力改名下書きを失効させる
        setRenameInputs({});
      }
      const latestSnap = latestOnlineSnapshotRef.current;
      const nextAccounts =
        latestSnap.seq > sseSeqBefore
          ? applyOnlineUserIdsToAccounts(
              accRes.accounts,
              latestSnap.onlineIds,
              latestSnap.receivedAtUnix
            ).accounts
          : accRes.accounts;
      setDebugAccounts(nextAccounts);
      setStatus((prev) =>
        prev
          ? {
              ...prev,
              user_count: nextAccounts.length,
              ...(latestSnap.seq > sseSeqBefore
                ? { online_user_count: latestSnap.onlineCount }
                : {}),
            }
          : prev
      );
      setFactions(nextFactions);
      setPlayerFactionFilter((prev) =>
        typeof prev === 'number' && !nextFactions.some((f) => f.id === prev) ? 'all' : prev
      );
      setNowUnix(Math.floor(Date.now() / 1000));
    }
  }, [clearAdminSession]);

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
      if (typeof me.game_title === 'string' && me.game_title.trim().length > 0) {
        setGameTitleInput(me.game_title);
      } else {
        setGameTitleInput(DEFAULT_GAME_TITLE);
      }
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
        timelapseRetentionBaseRef.current = me.game_rules.timelapse_retention;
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

  useEffect(() => {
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
    if (entityGenerationRef.current !== null && entityGenerationRef.current !== entityGen) {
      setRenameInputs({});
    }
  }, [status?.admin_id, status?.season_id, status?.entity_generation]);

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
    onlineUsersOpen,
    debugAccounts,
    mountedRef,
    busyRef,
    statusGenRef,
    latestOnlineSnapshotRef,
    matchesSession,
    setStatus,
    setDebugAccounts,
    setOnlineUsersLiveSignal,
    setNowUnix,
    loadDebugAccounts,
    clearAdminSession,
  });

  // プレイヤータブ表示中は一覧を最新化し、相対オフライン時刻の表示鮮度を保つため 30 秒ごとに現在時刻を更新する
  useEffect(() => {
    if (!isAuthed || activeTab !== 'players') return;
    void loadDebugAccounts();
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
          accountsSeqRef.current += 1;
          entityGenerationRef.current = null;
          setDebugAccounts([]);
          setListState('failed');
          setFactions([]);
          setPlayerFactionFilter('all');
          setRenameInputs({});
          clearPreview();
          setStatus((prev) =>
            prev
              ? {
                  ...prev,
                  board_width: resW,
                  board_height: resH,
                  map_params: res.map_params,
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
          const previewResult = await drawPreview();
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
        onCommitError: async (err) => {
          if (!isCurrent(generation) || clearIfUnauthorized(err, clearAdminSession)) return;
          setNotice({ text: (err as Error).message, kind: 'err' });
          // 確認スキップ時に直前の新規登録と競合 (409) した場合は最新のアカウント件数へ同期する
          if (err instanceof ApiError && err.status === 409) {
            try {
              const me = await api.adminMe();
              if (!isCurrent(generation) || !matchesSession(me)) return;
              if (mountedRef.current) setStatus(me);
            } catch (syncErr) {
              if (!isCurrent(generation) || clearIfUnauthorized(syncErr, clearAdminSession)) return;
            }
            await loadDebugAccounts();
          }
        },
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
    const confirmMessage =
      phase === 'preparation'
        ? '準備に切り替えますか？（開幕スケジュールで指定した時刻になると自動で「開催フェーズ」へ移行します）'
        : phase === 'active'
          ? '開催に固定しますか？（最大 Tick 到達または手動解除まで自動終了しません）'
          : phase === 'frozen'
            ? '凍結に固定しますか？（「日程どおりに戻す」または「準備に切替」を選ぶまで自動開幕しません）'
            : '日程どおりに戻しますか？（設定された開幕スケジュールに沿って自動遷移します）';
    if (!window.confirm(confirmMessage)) return;
    if (!beginBusy()) return;
    const generation = statusGenRef.current;
    setNotice(null);
    try {
      let okMsg = '';
      await runCommittedAdminMutation({
        commit: () => api.adminSetPhase(phase),
        onCommitted: (res) => {
          if (!isCurrent(generation)) return;
          okMsg =
            phase === 'preparation' && res.prep_auto_start_at
              ? `準備フェーズへ変更しました（${formatJstDateTime(res.prep_auto_start_at)} に自動開幕予定）`
              : `シーズンフェーズを「${PHASE_LABELS[res.phase] ?? res.phase}」へ変更しました`;
          setStatus((prev) =>
            prev
              ? {
                  ...prev,
                  phase: res.phase,
                  phase_override: res.phase_override ?? null,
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
        onCommitError: (err) => {
          if (!isCurrent(generation) || clearIfUnauthorized(err, clearAdminSession)) return;
          setNotice({ text: (err as Error).message, kind: 'err' });
        },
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

  const handleTick = async () => {
    if (busyRef.current) return;
    const expectedSeasonId = status?.season_id;
    const entityGeneration = status?.entity_generation;
    if (!status?.admin_id || typeof expectedSeasonId !== 'number' || !entityGeneration) {
      setNotice({
        text: '盤面の世代情報を取得できていないため手動Tickを中止しました。画面を再取得して状態を確認してください。',
        kind: 'err',
      });
      void loadAdminStatus();
      return;
    }
    const boardGuard = { adminId: status.admin_id, expectedSeasonId, entityGeneration };
    const maxTicks = status?.game_rules?.max_ticks ?? gameRules.max_ticks;
    if (
      !window.confirm(
        buildManualTickConfirmMessage(
          status?.tick_number,
          maxTicks,
          matchesManualTickBoardGuard(pendingManualTickOpRef.current, boardGuard)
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
        boardGuard,
        triggerTick: (opId, guard) =>
          api.adminTriggerTick(opId, {
            expected_season_id: guard.expectedSeasonId,
            entity_generation: guard.entityGeneration,
          }),
        isCurrent: () => isCurrent(generation),
        refreshAfterTick: async () => {
          const me = await api.adminMe();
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
          await loadAdminStatus();
        }
        return;
      }
      const { result: res, refreshError } = outcome;
      if (refreshError) {
        if (clearIfUnauthorized(refreshError, clearAdminSession)) return;
        setNotice({
          text: `Tickを実行しました（Tick #${res.tick_number} / 中核昇格 ${res.promoted_cores}）※画面の再取得に失敗しました: ${(refreshError as Error).message}`,
          kind: 'ok',
        });
      } else {
        setNotice({
          text: `Tickを実行しました（Tick #${res.tick_number} / 中核昇格 ${res.promoted_cores}）`,
          kind: 'ok',
        });
      }
    } finally {
      endBusy();
    }
  };

  const handleCaptureTimelapse = async () => {
    if (!beginBusy()) return;
    const generation = statusGenRef.current;
    setNotice(null);
    try {
      const res = await api.adminCaptureTimelapse();
      if (!isCurrent(generation)) return;
      setNotice({
        text: `タイムラプスフレームを記録しました (Tick #${res.tick_number})`,
        kind: 'ok',
      });
    } catch (err) {
      if (!isCurrent(generation) || clearIfUnauthorized(err, clearAdminSession)) return;
      setNotice({ text: (err as Error).message, kind: 'err' });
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
    if (!beginBusy()) return;
    const generation = statusGenRef.current;
    setNotice(null);
    try {
      const res = await api.adminDebugSeedFactions({
        faction_count: seedFactionCount,
        members_per_faction: seedMembersPerFaction,
        initial_ap: Math.min(seedInitialAp, savedMaxAp),
        place_initial_core: seedPlaceCore,
      });
      if (!isCurrent(generation)) return;
      // 生成パスワードは汎用通知バナーではなく、明示的に閉じられる専用一時表示へ格納する
      setGeneratedPassword(res.generated_password ?? null);
      setNotice({
        text: `デバッグ用勢力を ${res.created_count} 勢力生成しました（初期中核配置: ${res.placed_cores}）`,
        kind: 'ok',
      });
      await loadDebugAccounts();
      if (!isCurrent(generation)) return;
      await drawPreview();
    } catch (err) {
      if (!isCurrent(generation) || clearIfUnauthorized(err, clearAdminSession)) return;
      setNotice({ text: (err as Error).message, kind: 'err' });
    } finally {
      endBusy();
    }
  };

  const savedMaxAp = status?.effective_max_ap ?? status?.ap_config?.max_ap ?? 10000;

  const handleGrantAllAp = async () => {
    if (busyRef.current) return;
    if (
      !window.confirm(
        `全プレイヤー（${debugAccounts.length}人）の AP を ${savedMaxAp} に上書き設定します。よろしいですか？`
      )
    ) {
      return;
    }
    if (!beginBusy()) return;
    const generation = statusGenRef.current;
    setNotice(null);
    try {
      const res = await api.adminDebugGrantAp({
        user_id: null,
        amount: savedMaxAp,
        mode: 'set',
      });
      if (!isCurrent(generation)) return;
      setNotice({
        text: `全プレイヤー（${res.updated_count}人）のAPを ${res.ap ?? savedMaxAp} に設定しました`,
        kind: 'ok',
      });
      await loadDebugAccounts();
    } catch (err) {
      if (!isCurrent(generation) || clearIfUnauthorized(err, clearAdminSession)) return;
      setNotice({ text: (err as Error).message, kind: 'err' });
    } finally {
      endBusy();
    }
  };

  const handleRenameFaction = async (fid: number, expectedName: string) => {
    if (busyRef.current) return;
    const nextName = (renameInputs[fid] ?? '').trim();
    if (!nextName) return;
    const entityGeneration = entityGenerationRef.current;
    const expectedSeasonId = entitySeasonIdRef.current ?? status?.season_id;
    if (!entityGeneration || typeof expectedSeasonId !== 'number') {
      setNotice({
        text: '一覧の世代情報を取得できていないため勢力名変更を中止しました。一覧を再取得して対象を再確認してください。',
        kind: 'err',
      });
      void loadDebugAccounts();
      return;
    }
    if (!beginBusy()) return;
    const generation = statusGenRef.current;
    setNotice(null);
    try {
      await api.adminRenameFaction(fid, nextName, {
        expected_season_id: expectedSeasonId,
        entity_generation: entityGeneration,
        expected_name: expectedName,
      });
      if (!isCurrent(generation)) return;
      setNotice({ text: `勢力 #${fid} の名称を「${nextName}」に変更しました`, kind: 'ok' });
      setRenameInputs((prev) => ({ ...prev, [fid]: '' }));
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
        text: `勢力「${name}」を解散しました（返還マス: ${res.cleared_cells}）`,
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
          text: `勢力主「${acc.username}」を削除し、勢力「${res.dissolved_faction_name}」を解散しました（返還マス: ${res.cleared_cells ?? 0}）`,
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
      `実行後は両アカウントがログアウトされ、ユーザー名「${target.username}」＋「${source.username}」のパスワードで再ログインできます。`;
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
  const currentGameTitle = status.game_title?.trim() || DEFAULT_GAME_TITLE;

  const handleSaveGameTitle = async (e: Event) => {
    e.preventDefault();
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
    if (!beginBusy()) return;
    const generation = statusGenRef.current;
    setNotice(null);
    try {
      const res = await api.adminUpdateGameTitle(trimmed);
      if (!isCurrent(generation)) return;
      setGameTitleInput(res.game_title);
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
          />
        )}

        {/* 勢力タブ */}
        {activeTab === 'factions' && listState === 'ready' && (
          <AdminFactionsTab
            factions={factions}
            factionNameMaxLen={status.faction_name_max_len ?? 16}
            renameInputs={renameInputs}
            busy={busy}
            onChangeRenameInput={(factionId, value) =>
              setRenameInputs((prev) => ({ ...prev, [factionId]: value }))
            }
            onRenameFaction={handleRenameFaction}
            onDeleteFaction={handleDeleteFaction}
          />
        )}

        {activeTab === 'access' && <AdminAccessTab clearAdminSession={clearAdminSession} />}
        {activeTab === 'logs' && (
          <AdminAuditLogsTab
            clearAdminSession={clearAdminSession}
            seasonId={status.season_id}
            factions={factions}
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
