import { useCallback, useEffect, useRef, useState } from 'preact/hooks';
import { api, ApiError } from '../shared/api';
import {
  AdminDebugAccount,
  PALETTE_HEX,
  SeasonPhase,
  UserProfile,
} from '../shared/protocol';
import { PHASE_LABELS } from './appHelpers';
import {
  buildManualTickConfirmMessage,
  matchesManualTickBoardGuard,
  runManualTickOperation,
  type PendingManualTickOp,
} from './admin/manualTick';

function createAdminApOperationId(): string {
  if (typeof globalThis.crypto?.randomUUID === 'function') {
    return globalThis.crypto.randomUUID();
  }
  return `ap-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 12)}`;
}

function isAmbiguousGrantApError(err: unknown): boolean {
  if (!(err instanceof ApiError)) return true;
  // ネットワーク断・タイムアウト(0)・5xx に加え、2xx 成功応答の解析失敗も適用結果が不明のため維持する
  return err.status === 0 || err.status >= 500 || (err.status >= 200 && err.status < 300);
}

function shouldKeepPendingGrantOpId(err: unknown, isRetrySameOp: boolean): boolean {
  if (isAmbiguousGrantApError(err)) return true;
  // 結果不明だった操作の再照合が 429 / 401 / 403 等で確定結果照合前に弾かれた場合は ID を破棄しない
  if (
    isRetrySameOp &&
    err instanceof ApiError &&
    (err.status === 429 || err.status === 401 || err.status === 403)
  ) {
    return true;
  }
  return false;
}

interface DebugPanelProps {
  currentUser: UserProfile | null;
  currentPhase: SeasonPhase;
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
  currentPhase,
  devMode,
  maxAp,
  wsConnected,
  onSwitchUser,
  onRefresh,
  onOpenAdmin,
  onToast,
}: DebugPanelProps) {
  const [collapsed, setCollapsed] = useState(false);
  const [accounts, setAccounts] = useState<AdminDebugAccount[]>([]);
  const [busy, setBusy] = useState(false);
  const [loadingAccounts, setLoadingAccounts] = useState(true);
  const [access, setAccess] = useState<'unknown' | 'login' | 'ready'>('unknown');

  // 非同期操作の同期的な多重実行防止とアンマウント後状態更新・リクエスト世代競合を防止する
  const busyRef = useRef(false);
  const mountedRef = useRef(true);
  const accountsSeqRef = useRef(0);
  const entityGenerationRef = useRef<string | null>(null);
  const seasonIdRef = useRef<number | null>(null);
  const pendingManualTickOpRef = useRef<PendingManualTickOp | null>(null);
  const pendingUnknownGrantRef = useRef<{
    operationId: string;
    userId: number | null;
    amount: number;
    mode: 'set' | 'add';
  } | null>(null);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const loadAccounts = useCallback(async () => {
    const seq = ++accountsSeqRef.current;
    if (mountedRef.current) {
      setLoadingAccounts(true);
    }
    try {
      const res = await api.adminDebugListAccounts();
      if (!mountedRef.current || seq !== accountsSeqRef.current) return;
      entityGenerationRef.current =
        typeof res.entity_generation === 'string' && res.entity_generation.length > 0
          ? res.entity_generation
          : null;
      seasonIdRef.current = typeof res.season_id === 'number' ? res.season_id : null;
      if (
        pendingManualTickOpRef.current &&
        (seasonIdRef.current === null ||
          entityGenerationRef.current === null ||
          !matchesManualTickBoardGuard(pendingManualTickOpRef.current, {
            expectedSeasonId: seasonIdRef.current,
            entityGeneration: entityGenerationRef.current,
          }))
      ) {
        pendingManualTickOpRef.current = null;
      }
      setAccounts(res.accounts);
      setAccess('ready');
    } catch (err) {
      if (!mountedRef.current || seq !== accountsSeqRef.current) return;
      setAccounts([]);
      if (err instanceof ApiError && err.status === 401) {
        setAccess('login');
      } else {
        setAccess('unknown');
      }
    } finally {
      if (mountedRef.current && seq === accountsSeqRef.current) {
        setLoadingAccounts(false);
      }
    }
  }, []);

  useEffect(() => {
    // 初回・パネル展開時・ユーザー/勢力切替時のみアカウント一覧を取得（AP変化ごとの再取得を抑制）
    if (!collapsed) {
      void loadAccounts();
    }
  }, [loadAccounts, collapsed, currentUser?.id, currentUser?.faction_id]);

  const handleImpersonate = async (account: AdminDebugAccount) => {
    if (devMode === false || busyRef.current) return;
    busyRef.current = true;
    setBusy(true);
    try {
      const res = await api.adminDebugImpersonate(account.id);
      const switchedUserOrFaction =
        currentUser?.id !== res.user.id ||
        currentUser?.faction_id !== res.user.faction_id;
      // パネルがアンマウント済みでも、Cookie切替済みの認証状態を親側へ必ず同期する
      onSwitchUser(res.user);
      onToast(`操作アカウントを「${res.user.username}」に切り替えました`, 'success');
      // ユーザーまたは勢力が変化した場合は useEffect 側で一覧が再取得されるため二重送信を避ける
      if (mountedRef.current && !switchedUserOrFaction) {
        await loadAccounts();
      }
    } catch (err) {
      if (mountedRef.current && err instanceof ApiError && err.status === 401) {
        setAccess('login');
      }
      onToast((err as Error).message, 'error');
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
    if (userId === null) {
      const desc =
        mode === 'add'
          ? `全プレイヤーへ +${amount} AP を加算`
          : `全プレイヤーの AP を ${amount} に上書き設定`;
      if (!window.confirm(`${desc}します。よろしいですか？`)) return;
    }
    busyRef.current = true;
    setBusy(true);
    const pending = pendingUnknownGrantRef.current;
    const isRetrySameOp =
      pending !== null &&
      pending.userId === userId &&
      pending.amount === amount &&
      pending.mode === mode;
    const operationId = isRetrySameOp ? pending.operationId : createAdminApOperationId();
    if (!isRetrySameOp) {
      pendingUnknownGrantRef.current = null;
    }
    try {
      let res: { ok: boolean; updated_count: number; ap?: number; delta?: number; replayed?: boolean };
      try {
        res = await api.adminDebugGrantAp({
          user_id: userId,
          amount,
          mode,
          operation_id: operationId,
        });
        pendingUnknownGrantRef.current = null;
      } catch (err) {
        if (mountedRef.current && err instanceof ApiError && err.status === 401) {
          setAccess('login');
        }
        if (shouldKeepPendingGrantOpId(err, isRetrySameOp)) {
          pendingUnknownGrantRef.current = { operationId, userId, amount, mode };
          onToast(
            `${(err as Error).message}（結果不明のため、同じ操作を再実行すると同じ操作IDで二重適用を防ぎます）`,
            'error'
          );
        } else {
          pendingUnknownGrantRef.current = null;
          onToast((err as Error).message, 'error');
        }
        return;
      }
      // WS 接続中かつ対象が自分に含まれる場合は ap_granted イベント側でトーストが出るため重複を防ぐ（再送応答時は WS が飛ばないため表示する）
      const willReceiveWsToast =
        !res.replayed &&
        wsConnected !== false &&
        currentUser !== null &&
        (userId === null || userId === currentUser.id);
      if (!willReceiveWsToast) {
        if (userId === null) {
          const deltaText = res.delta ?? amount;
          onToast(
            mode === 'add'
              ? `全プレイヤー (${res.updated_count}人) に +${deltaText} AP を追加しました`
              : `全プレイヤー (${res.updated_count}人) のAPを ${res.ap ?? amount} に設定しました`,
            'success'
          );
        } else {
          onToast(
            mode === 'add'
              ? `+${amount} AP を追加しました（現在 ${res.ap ?? '?'} AP）`
              : `APを ${res.ap ?? amount} に更新しました`,
            'success'
          );
        }
      }
      try {
        await onRefresh();
        if (mountedRef.current) {
          await loadAccounts();
        }
      } catch (refreshErr) {
        if (mountedRef.current && refreshErr instanceof ApiError && refreshErr.status === 401) {
          setAccess('login');
        }
        const msg =
          refreshErr instanceof Error ? refreshErr.message : '画面の再読み込みに失敗しました';
        onToast(`AP更新は確定しましたが、画面の再取得に失敗しました: ${msg}`, 'error');
      }
    } finally {
      busyRef.current = false;
      if (mountedRef.current) {
        setBusy(false);
      }
    }
  };

  const effectiveMaxAp = currentUser?.max_ap ?? maxAp ?? 10000;

  const handleQuickSeed = async () => {
    if (devMode === false) return;
    if (busyRef.current) return;
    busyRef.current = true;
    setBusy(true);
    try {
      const res = await api.adminDebugSeedFactions({
        faction_count: 2,
        members_per_faction: 1,
        initial_ap: effectiveMaxAp,
        place_initial_core: true,
      });
      onToast(
        `${res.created_count} 勢力を追加しました（初期中核 ${res.placed_cores} 配置）`,
        'success'
      );
      await onRefresh();
      if (mountedRef.current) {
        await loadAccounts();
      }
    } catch (err) {
      if (mountedRef.current && err instanceof ApiError && err.status === 401) {
        setAccess('login');
      }
      onToast((err as Error).message, 'error');
    } finally {
      busyRef.current = false;
      if (mountedRef.current) {
        setBusy(false);
      }
    }
  };

  const handleSetPhase = async (phase: 'preparation' | 'active' | 'frozen') => {
    if (busyRef.current) return;
    const phaseLabel =
      phase === 'preparation' ? '準備フェーズ' : phase === 'active' ? '開催フェーズ' : '凍結フェーズ';
    if (!window.confirm(`シーズンフェーズを「${phaseLabel}」に変更しますか？`)) return;
    busyRef.current = true;
    setBusy(true);
    try {
      await api.adminSetPhase(phase);
      if (currentPhase === phase) {
        onToast(`フェーズは既に「${phaseLabel}」です`, 'info');
      }
      await onRefresh();
    } catch (err) {
      if (mountedRef.current && err instanceof ApiError && err.status === 401) {
        setAccess('login');
      }
      onToast((err as Error).message, 'error');
    } finally {
      busyRef.current = false;
      if (mountedRef.current) {
        setBusy(false);
      }
    }
  };

  const handleTick = async () => {
    if (busyRef.current) return;
    const expectedSeasonId = seasonIdRef.current;
    const entityGeneration = entityGenerationRef.current;
    if (typeof expectedSeasonId !== 'number' || !entityGeneration) {
      onToast(
        '盤面の世代情報を取得できていないため手動Tickを中止しました。一覧を再取得して状態を確認してください。',
        'error'
      );
      void loadAccounts();
      return;
    }
    const boardGuard = { expectedSeasonId, entityGeneration };
    if (
      !window.confirm(
        buildManualTickConfirmMessage(
          undefined,
          undefined,
          matchesManualTickBoardGuard(pendingManualTickOpRef.current, boardGuard)
        )
      )
    ) {
      return;
    }
    busyRef.current = true;
    setBusy(true);
    try {
      const outcome = await runManualTickOperation({
        pendingOpRef: pendingManualTickOpRef,
        boardGuard,
        triggerTick: (opId, guard) =>
          api.adminTriggerTick(opId, {
            expected_season_id: guard.expectedSeasonId,
            entity_generation: guard.entityGeneration,
          }),
        isCurrent: () => mountedRef.current,
        refreshAfterTick: async () => {
          await onRefresh();
          if (mountedRef.current) {
            await loadAccounts();
          }
        },
      });
      if (outcome.kind === 'error') {
        if (mountedRef.current && outcome.error instanceof ApiError && outcome.error.status === 401) {
          setAccess('login');
        }
        const msg = (outcome.error as Error).message;
        onToast(
          outcome.uncertain
            ? `${msg}（結果不明のため、同一盤面での再実行時は同じ操作IDで重複確定を防ぎます）`
            : msg,
          'error'
        );
        if (mountedRef.current && outcome.error instanceof ApiError && outcome.error.status === 409) {
          await onRefresh();
          if (mountedRef.current) {
            await loadAccounts();
          }
        }
        return;
      }
      const { result: res, refreshError } = outcome;
      if (wsConnected === false || refreshError) {
        onToast(
          refreshError
            ? `手動Tick実行 (#${res.tick_number}): 中核昇格 ${res.promoted_cores}（画面の再取得に失敗: ${(refreshError as Error).message}）`
            : `手動Tick実行 (#${res.tick_number}): 中核昇格 ${res.promoted_cores}`,
          'success'
        );
      }
    } finally {
      busyRef.current = false;
      if (mountedRef.current) {
        setBusy(false);
      }
    }
  };

  if (collapsed) {
    return (
      <aside class="debug-panel debug-panel-collapsed">
        <span class="debug-badge">デバッグ</span>
        <span class="debug-player-summary">
          {currentUser ? `${currentUser.username} (AP:${currentUser.ap})` : '未ログイン'}
        </span>
        <button class="btn btn-sm" onClick={() => setCollapsed(false)}>
          展開
        </button>
      </aside>
    );
  }

  return (
    <aside class="debug-panel">
      <div class="debug-panel-header">
        <div style={{ display: 'flex', alignItems: 'center', gap: '6px' }}>
          <span class="debug-badge">管理者デバッグ</span>
          <span style={{ fontSize: '11px', color: 'var(--text-muted)' }}>
            {access === 'ready' && `${accounts.length}人`}
          </span>
        </div>
        <div style={{ display: 'flex', gap: '4px' }}>
          <button
            class="btn btn-sm"
            disabled={busy || loadingAccounts}
            onClick={() => void loadAccounts()}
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
      ) : (
        <>
          {/* 現在のプレイヤーとAP操作 */}
          <div class="debug-section">
            <div class="debug-label">
              操作中:{' '}
              <strong>
                {currentUser ? `${currentUser.username} (AP ${currentUser.ap}/${currentUser.max_ap})` : '観戦（未ログイン）'}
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
                disabled={busy || currentPhase !== 'active'}
                title={currentPhase !== 'active' ? '開催フェーズ中のみ実行できます' : undefined}
                onClick={() => void handleTick()}
              >
                Tick実行
              </button>
            </div>
          </div>
        </>
      )}
    </aside>
  );
}
