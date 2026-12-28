import { useCallback, useEffect, useRef, useState } from 'preact/hooks';
import { api, ApiError, getActiveAdminSessionId, setActiveAdminSessionId } from '../shared/api';
import { isAdminSessionError, isUncertainAdminOperation } from './admin/adminSession';
import { matchesPendingApGrant, runAdminApGrant } from './admin/adminApGrant';
import { seedOperationKey, usePendingAdminOperations } from './admin/pendingAdminOperations';
import {
  AdminDebugAccount,
  PALETTE_HEX,
  SeasonPhase,
  UserProfile,
} from '../shared/protocol';
import { PHASE_LABELS } from './appHelpers';
import { phaseConfirmation, phaseResult } from './admin/confirmations';
import {
  describeDebugManualTickAction,
  manualTickPayload,
  matchesManualTickBoardGuard,
  runManualTickOperation,
} from './admin/manualTick';

export interface DebugPanelProps {
  currentUser: UserProfile | null;
  seasonId: number;
  currentPhase: SeasonPhase;
  tickNumber?: number;
  maxTicks?: number;
  devMode?: boolean;
  maxAp?: number;
  wsConnected?: boolean;
  onSwitchUser: (nextUser: UserProfile) => void;
  onRefresh: () => Promise<void>;
  onOpenAdmin: () => void;
  onToast: (msg: string, kind?: 'info' | 'success' | 'error' | 'war') => void;
}

export function DebugPanel({
  currentUser,
  seasonId,
  currentPhase,
  tickNumber,
  maxTicks,
  devMode,
  maxAp,
  wsConnected,
  onSwitchUser,
  onRefresh,
  onOpenAdmin,
  onToast,
}: DebugPanelProps) {
  const [collapsed, setCollapsed] = useState(false);
  // クリックした一覧と同じ応答の世代・管理者IDを使う。
  const [snapshot, setSnapshot] = useState<Awaited<ReturnType<typeof api.adminDebugListAccounts>> | null>(null);
  const accounts = snapshot?.accounts ?? [];
  const [busy, setBusy] = useState(false);
  const [loadingAccounts, setLoadingAccounts] = useState(true);
  const [access, setAccess] = useState<'unknown' | 'login' | 'ready'>('unknown');
  // ref 更新だけの結果不明遷移（再試行・照会ラベル切替）を確実に再描画する。
  const [, setManualTickRevision] = useState(0);

  // 非同期操作の同期的な多重実行防止とアンマウント後状態更新・リクエスト世代競合を防止する
  const busyRef = useRef(false);
  const mountedRef = useRef(true);
  const accountsSeqRef = useRef(0);
  const { pendingManualTickOpRef, pendingSeedOps, pendingApGrants } = usePendingAdminOperations();

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      setActiveAdminSessionId(null);
    };
  }, []);

  const clearSessionOnError = useCallback((err: unknown) => {
    if (!isAdminSessionError(err)) return false;
    if (mountedRef.current) {
      accountsSeqRef.current++;
      setActiveAdminSessionId(null);
      setSnapshot(null);
      setLoadingAccounts(false);
      setAccess('login');
    }
    return true;
  }, []);

  const loadAccounts = useCallback(async () => {
    const seq = ++accountsSeqRef.current;
    if (mountedRef.current) {
      setLoadingAccounts(true);
    }
    try {
      const res = await api.adminDebugListAccounts();
      if (!mountedRef.current || seq !== accountsSeqRef.current) return;
      setActiveAdminSessionId(res.logout_id ?? null);
      if (
        pendingManualTickOpRef.current &&
        (typeof res.season_id !== 'number' ||
          !res.entity_generation ||
          !matchesManualTickBoardGuard(pendingManualTickOpRef.current, {
            adminId: res.admin_id,
            expectedSeasonId: res.season_id,
            entityGeneration: res.entity_generation,
          }))
      ) {
        pendingManualTickOpRef.current = null;
      }
      setSnapshot(res);
      setAccess('ready');
    } catch (err) {
      if (!mountedRef.current || seq !== accountsSeqRef.current || clearSessionOnError(err)) return;
      setSnapshot(null);
      setAccess('unknown');
    } finally {
      if (mountedRef.current && seq === accountsSeqRef.current) {
        setLoadingAccounts(false);
      }
    }
  }, [clearSessionOnError]);

  useEffect(() => {
    // 盤面・ユーザー・勢力が切り替わったときに一覧を更新し、AP変化ごとの取得は避ける。
    if (!collapsed) {
      void loadAccounts();
    }
  }, [loadAccounts, collapsed, seasonId, currentUser?.id, currentUser?.username, currentUser?.faction_id]);

  // 操作中でもパネル再展開やプレイヤー変更で認証が切り替わることがある。
  const isCurrentSession = () =>
    mountedRef.current && (snapshot?.logout_id ?? null) === getActiveAdminSessionId();

  const getBoardGeneration = () => {
    if (!isCurrentSession()) return;
    if (!snapshot?.entity_generation) {
      onToast('盤面の世代情報がありません。一覧を再取得してから操作してください。', 'error');
      void loadAccounts();
    }
    return snapshot?.entity_generation;
  };

  // プレイヤー側の再取得が失敗しても管理者一覧を更新する。両者の認証状態は独立している。
  const refreshDebugData = async () => {
    try {
      await onRefresh();
    } finally {
      if (isCurrentSession()) await loadAccounts();
    }
  };

  const refreshAndReport = async (committedAction?: string) => {
    try {
      await refreshDebugData();
    } catch (err) {
      if (!isCurrentSession()) return;
      const prefix = committedAction ? `${committedAction}は確定しましたが、` : '';
      const detail = err instanceof Error ? `（${err.message}）` : '';
      onToast(`${prefix}画面の再取得に失敗しました${detail}`, 'error');
    }
  };

  const handleDebugError = async (err: unknown, message = (err as Error).message) => {
    if (!isCurrentSession()) return;
    onToast(message, 'error');
    if (!clearSessionOnError(err) && err instanceof ApiError && err.status === 409) {
      await refreshAndReport();
    }
  };

  const handleImpersonate = async (account: AdminDebugAccount) => {
    if (devMode === false || busyRef.current) return;
    const entityGeneration = getBoardGeneration();
    if (!entityGeneration) return;
    busyRef.current = true;
    setBusy(true);
    try {
      const res = await api.adminDebugImpersonate(account.id, entityGeneration);
      const switchedUserOrFaction =
        currentUser?.id !== res.user.id ||
        currentUser?.faction_id !== res.user.faction_id;
      // パネルがアンマウント済みでも、Cookie切替済みの認証状態を親側へ必ず同期する
      onSwitchUser(res.user);
      if (!isCurrentSession()) return;
      onToast(`操作アカウントを「${res.user.username}」に切り替えました`, 'success');
      // ユーザーまたは勢力が変化した場合は useEffect 側で一覧が再取得されるため二重送信を避ける
      if (!switchedUserOrFaction) {
        await loadAccounts();
      }
    } catch (err) {
      await handleDebugError(err);
    } finally {
      busyRef.current = false;
      if (mountedRef.current) {
        setBusy(false);
      }
    }
  };

  const handleGrantAp = async (
    userId: number | null,
    amount: number,
    mode: 'set' | 'add' = 'set'
  ) => {
    if (busyRef.current) return;
    const entityGeneration = getBoardGeneration();
    if (!entityGeneration) return;
    if (userId !== null && !accounts.some(acc => acc.id === userId && acc.username === currentUser?.username)) {
      onToast('操作中のプレイヤーを確認できません。アカウントを再確認してください。', 'error');
      void loadAccounts();
      return;
    }
    const grant = { adminId: snapshot?.admin_id, entityGeneration, userId, amount, mode };
    if (userId === null) {
      const prefix = matchesPendingApGrant(pendingApGrants, grant)
        ? '前回の結果を照合し、未実行の場合だけ設定します。\n' : '';
      const desc =
        mode === 'add'
          ? `全プレイヤーへ +${amount} AP を加算`
          : `全プレイヤーの AP を ${amount} に上書き設定`;
      if (!window.confirm(`${prefix}${desc}します。対象は${accounts.length}人です。よろしいですか？`)) return;
    }
    busyRef.current = true;
    setBusy(true);
    try {
      const outcome = await runAdminApGrant(pendingApGrants, grant, accounts.length, isCurrentSession);
      if (!isCurrentSession()) return;
      if (outcome.kind === 'error') {
        const msg = (outcome.error as Error).message;
        await handleDebugError(outcome.error, outcome.uncertain
          ? `${msg}（結果不明のため、同じ操作を再実行すると同じ操作IDで二重適用を防ぎます）` : msg);
        return;
      }
      const res = outcome.result;
      // WS 接続中かつ対象が自分に含まれる場合は ap_granted イベント側でトーストが出るため重複を防ぐ（再送応答時は WS が飛ばないため表示する）
      const willReceiveWsToast =
        !res.replayed &&
        wsConnected !== false &&
        currentUser !== null &&
        (userId === null || userId === currentUser.id);
      if (!willReceiveWsToast) {
        if (res.replayed) {
          onToast(`前回のAP更新（${res.updated_count}人）を確認しました。再実行はしていません。`, 'success');
        } else if (userId === null) {
          const deltaText = res.delta ?? amount;
          onToast(
            mode === 'add'
              ? `全プレイヤー (${res.updated_count}人) のAPを残高・上限の範囲で ${deltaText >= 0 ? '+' : ''}${deltaText} 調整しました`
              : `全プレイヤー (${res.updated_count}人) のAPを ${res.ap ?? amount} に設定しました`,
            'success'
          );
        } else if (mode === 'set') {
          onToast(`APを ${res.ap ?? amount} に更新しました`, 'success');
        } else {
          // 旧サーバーの応答には実際の増減がないため、残高だけを表示する。
          const balance = `現在 ${res.ap ?? '?'} AP`;
          const delta = res.applied_delta;
          const message = delta == null ? balance
            : delta === 0 ? `APの増減はありません（${balance}）`
            : delta > 0 ? `+${delta} AP を追加しました（${balance}）`
            : `${-delta} AP を減算しました（${balance}）`;
          onToast(message, 'success');
        }
      }
      await refreshAndReport('AP更新');
    } finally {
      busyRef.current = false;
      if (mountedRef.current) {
        setBusy(false);
      }
    }
  };

  const effectiveMaxAp = accounts[0]?.max_ap ?? currentUser?.max_ap ?? maxAp ?? 10000;

  const handleQuickSeed = async () => {
    if (devMode === false) return;
    if (busyRef.current) return;
    const entityGeneration = getBoardGeneration();
    if (!entityGeneration) return;
    const payloadBase = {
      entity_generation: entityGeneration,
      expected_max_ap: effectiveMaxAp,
      faction_count: 2,
      members_per_faction: 1,
      initial_ap: effectiveMaxAp,
      place_initial_core: true,
    };
    const adminId = snapshot?.admin_id ?? '';
    const key = seedOperationKey(payloadBase);
    const scopeKey = `${adminId}:${key}`;
    const prevOp = pendingSeedOps.get(scopeKey) ?? null;
    const op =
      prevOp && prevOp.adminId === adminId && prevOp.key === key
        ? { ...prevOp }
        : {
            adminId,
            entityGeneration,
            expectedMaxAp: payloadBase.expected_max_ap,
            key,
            operationId:
              typeof globalThis.crypto?.randomUUID === 'function'
                ? globalThis.crypto.randomUUID()
                : `seed-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 12)}`,
          };
    pendingSeedOps.set(scopeKey, op);
    busyRef.current = true;
    setBusy(true);
    try {
      const res = await api.adminDebugSeedFactions({
        ...payloadBase,
        expected_max_ap: op.expectedMaxAp,
        entity_generation: op.entityGeneration,
        ...(prevOp ? { lookup_only: true } : {}),
        operation_id: op.operationId,
      });
      if (!isCurrentSession() || pendingSeedOps.get(scopeKey) !== op) return;
      pendingSeedOps.delete(scopeKey);
      onToast(
        res.replayed
          ? `前回の勢力生成（${res.created_count} 勢力・初期中核 ${res.placed_cores} 配置）は既に完了済みです（パスワード再表示不可）`
          : `${res.created_count} 勢力を追加しました（初期中核 ${res.placed_cores} 配置）`,
        'success'
      );
      await refreshAndReport('勢力生成');
    } catch (err) {
      if (!isCurrentSession() || pendingSeedOps.get(scopeKey) !== op) return;
      if (!isUncertainAdminOperation(err, prevOp !== null && prevOp.key === key)) {
        if (pendingSeedOps.get(scopeKey) === op) pendingSeedOps.delete(scopeKey);
      }
      await handleDebugError(err);
    } finally {
      busyRef.current = false;
      if (mountedRef.current) {
        setBusy(false);
      }
    }
  };

  const handleSetPhase = async (phase: 'preparation' | 'active' | 'frozen') => {
    if (busyRef.current) return;
    const entityGeneration = getBoardGeneration();
    if (!entityGeneration) return;
    if (!window.confirm(phaseConfirmation(phase))) return;
    busyRef.current = true;
    setBusy(true);
    try {
      const result = await api.adminSetPhase(phase, entityGeneration);
      if (!isCurrentSession()) return;
      onToast(phaseResult(phase, result), 'success');
      await refreshAndReport('フェーズ変更');
    } catch (err) {
      await handleDebugError(err);
    } finally {
      busyRef.current = false;
      if (mountedRef.current) {
        setBusy(false);
      }
    }
  };

  const tickGuard = typeof snapshot?.season_id === 'number' && snapshot.entity_generation
    ? {
        adminId: snapshot.admin_id, expectedSeasonId: snapshot.season_id, entityGeneration: snapshot.entity_generation,
        expectedTickNumber: tickNumber, expectedMaxTicks: maxTicks,
      }
    : null;
  const retryingTick = matchesManualTickBoardGuard(pendingManualTickOpRef.current, tickGuard);
  const lookupOnly = currentPhase !== 'active' && retryingTick;
  const tickAction = describeDebugManualTickAction({
    tickNumber: retryingTick ? pendingManualTickOpRef.current?.expectedTickNumber : tickNumber,
    maxTicks: retryingTick ? pendingManualTickOpRef.current?.expectedMaxTicks : maxTicks,
    retryingUncertain: retryingTick,
    lookupOnly,
    phaseActive: currentPhase === 'active',
  });

  const handleTick = async () => {
    if (busyRef.current || !isCurrentSession()) return;
    if (!tickGuard) {
      onToast(
        '盤面の世代情報を取得できていないため手動Tickを中止しました。一覧を再取得して状態を確認してください。',
        'error'
      );
      void loadAccounts();
      return;
    }
    busyRef.current = true;
    setBusy(true);
    try {
      const outcome = await runManualTickOperation({
        pendingOpRef: pendingManualTickOpRef,
        boardGuard: tickGuard,
        triggerTick: (opId, guard) => api.adminTriggerTick(opId, manualTickPayload(guard, lookupOnly)),
        isCurrent: isCurrentSession,
        refreshAfterTick: refreshDebugData,
      });
      if (!isCurrentSession()) return;
      if (outcome.kind === 'error') {
        const msg = (outcome.error as Error).message;
        await handleDebugError(outcome.error, outcome.uncertain
          ? `${msg}（結果不明のため、同一盤面での再実行時は同じ操作IDで重複確定を防ぎます）` : msg);
        return;
      }
      const { result: res, refreshError } = outcome;
      if (wsConnected === false || res.replayed || refreshError) {
        const action = res.replayed ? '手動Tickの確定結果を確認' : '手動Tick実行';
        onToast(
          `${action} (#${res.tick_number}): 中核昇格 ${res.promoted_cores}` +
            (refreshError ? `（画面の再取得に失敗: ${(refreshError as Error).message}）` : ''),
          'success'
        );
      }
    } finally {
      busyRef.current = false;
      if (mountedRef.current) {
        setBusy(false);
        setManualTickRevision(v => v + 1);
      }
    }
  };

  if (collapsed) {
    return (
      <aside class="debug-panel debug-panel-collapsed">
        <button
          type="button"
          class="btn btn-sm"
          onClick={() => setCollapsed(false)}
          aria-label="デバッグパネルを展開"
        >
          展開
        </button>
      </aside>
    );
  }

  const seasonMismatch = snapshot?.season_id !== undefined && snapshot.season_id !== seasonId;
  return (
    <aside class="debug-panel">
      <div class="debug-panel-header">
        <div style={{ display: 'flex', alignItems: 'center', gap: '6px' }}>
          <span class="debug-badge">管理者デバッグ</span>
          <span style={{ fontSize: '11px', color: 'var(--text-muted)' }}>
            {access === 'ready' && !seasonMismatch && `${accounts.length}人`}
          </span>
        </div>
        <div style={{ display: 'flex', gap: '4px' }}>
          <button
            class="btn btn-sm"
            disabled={busy || loadingAccounts}
            onClick={() => void (seasonMismatch ? refreshAndReport() : loadAccounts())}
            title="一覧を再読み込み"
          >
            更新
          </button>
          <button class="btn btn-sm" onClick={() => setCollapsed(true)}>
            最小化
          </button>
        </div>
      </div>

      {access === 'unknown' ? (
        <p>{loadingAccounts ? '管理者ログインを確認中…' : '一覧を取得できませんでした。更新してください。'}</p>
      ) : access === 'login' ? (
        <div style={{ fontSize: '12px', color: '#fca5a5', padding: '6px 0' }}>
          <p style={{ marginBottom: '8px' }}>デバッグ操作には管理者ログインが必要です。</p>
          <button class="btn btn-primary btn-sm" onClick={onOpenAdmin}>
            管理画面でログイン
          </button>
        </div>
      ) : seasonMismatch ? (
        <p>地図と管理一覧のシーズンが異なります。更新してから操作してください。</p>
      ) : (
        <>
          {/* 現在のプレイヤーとAP操作 */}
          <div class="debug-section">
            <div class="debug-label">
              操作中:{' '}
              <strong>
                {currentUser ? `${currentUser.username} (AP ${currentUser.ap}/${effectiveMaxAp})` : '観戦（未ログイン）'}
              </strong>
            </div>
            <div class="debug-btn-row">
              {currentUser && (
                <>
                  <button
                    class="btn btn-sm"
                    disabled={busy}
                    onClick={() => void handleGrantAp(currentUser.id, 10, 'add')}
                  >
                    +10 AP
                  </button>
                  <button
                    class="btn btn-sm"
                    disabled={busy}
                    onClick={() => void handleGrantAp(currentUser.id, 30, 'add')}
                  >
                    +30 AP
                  </button>
                  <button
                    class="btn btn-primary btn-sm"
                    disabled={busy}
                    onClick={() => void handleGrantAp(currentUser.id, effectiveMaxAp, 'set')}
                  >
                    MAX({effectiveMaxAp})
                  </button>
                </>
              )}
              <button
                class="btn btn-gold btn-sm"
                disabled={busy || accounts.length === 0}
                onClick={() => void handleGrantAp(null, effectiveMaxAp, 'set')}
                title={`全プレイヤーのAPを${effectiveMaxAp}にします`}
              >
                全員MAX
              </button>
            </div>
          </div>

          {/* プレイヤー切替リスト */}
          <div class="debug-section">
            <div class="debug-label">アカウント切替（クリックで即切替）</div>
            {accounts.length === 0 ? (
              <div style={{ fontSize: '11px', color: 'var(--text-muted)', padding: '4px 0' }}>
                プレイヤーがいません。「+2勢力生成」または管理者コンソールから作成してください。
              </div>
            ) : (
              <div class="debug-account-list">
                {accounts.map((acc) => {
                  const isCurrent = currentUser?.id === acc.id;
                  return (
                    <button
                      key={acc.id}
                      type="button"
                      disabled={busy || devMode === false}
                      title={devMode === false ? '本番モード (dev_mode: false) ではアカウント切替は無効です' : undefined}
                      class={`debug-account-item ${isCurrent ? 'active' : ''}`}
                      onClick={() => void handleImpersonate(acc)}
                    >
                      <span class="debug-account-main">
                        {acc.faction_id > 0 ? (
                          <span
                            class="color-dot"
                            style={{ background: PALETTE_HEX[acc.faction_color_id] }}
                          />
                        ) : (
                          <span class="color-dot" style={{ background: '#64748b' }} />
                        )}
                        <span class="debug-account-name">{acc.username}</span>
                        {acc.is_leader && <span class="debug-role-tag">主</span>}
                      </span>
                      <span class="debug-account-meta">
                        <span>{acc.faction_id > 0 ? acc.faction_name : '無所属'}</span>
                        <span class="debug-ap-tag">AP {acc.ap}</span>
                      </span>
                    </button>
                  );
                })}
              </div>
            )}
          </div>

          {/* クイック操作 */}
          <div class="debug-section" style={{ borderBottom: 'none', paddingBottom: 0 }}>
            <div class="debug-label">クイック操作（フェーズ: {PHASE_LABELS[currentPhase] ?? currentPhase}）</div>
            <div class="debug-btn-row">
              <button
                class="btn btn-sm"
                disabled={busy || devMode === false}
                title={devMode === false ? '本番モード (dev_mode: false) では無効です' : undefined}
                onClick={() => void handleQuickSeed()}
              >
                +2勢力生成
              </button>
              <button
                class={`btn btn-sm ${currentPhase === 'preparation' ? 'btn-primary' : ''}`}
                disabled={busy}
                onClick={() => void handleSetPhase('preparation')}
              >
                準備
              </button>
              <button
                class={`btn btn-sm ${currentPhase === 'active' ? 'btn-primary' : ''}`}
                disabled={busy}
                onClick={() => void handleSetPhase('active')}
              >
                開催
              </button>
              <button
                class={`btn btn-sm ${currentPhase === 'frozen' ? 'btn-gold' : ''}`}
                disabled={busy}
                onClick={() => void handleSetPhase('frozen')}
              >
                凍結
              </button>
              <button
                class="btn btn-sm"
                disabled={busy || (!lookupOnly && currentPhase !== 'active')}
                title={tickAction.title}
                onClick={() => void handleTick()}
              >
                {tickAction.label}
              </button>
            </div>
            {tickAction.note && (
              <div style={{ fontSize: '11px', color: 'var(--text-muted)', marginTop: '4px' }}>
                {tickAction.note}
              </div>
            )}
          </div>
        </>
      )}
    </aside>
  );
}
