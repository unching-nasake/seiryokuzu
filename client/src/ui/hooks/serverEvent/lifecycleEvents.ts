import { DiplomacyState, SeasonStatus } from '../../../shared/protocol';
import { clearCellMetaCache } from '../../HudSubcomponents';
import { ServerEventDeps } from './types';

// eslint-disable-next-line @typescript-eslint/no-explicit-any
export function handleLifecycleNotificationServerEvent(e: any, deps: ServerEventDeps): boolean {
  if (e.type === 'notifications_read') {
    deps.onNotificationsRead(e);
    return true;
  }

  if (e.type === 'notifications_cleared') {
    deps.clearNotifications();
    deps.closeActiveBrowserNotifs();
    return true;
  }

  if (e.type === 'session_revoked') {
    if (deps.stateRef.current.user !== null) {
      deps.resetPrivateStateOnAuthLoss();
      deps.addToast('セッションが終了しました。必要に応じて再度ログインしてください', 'info');
    } else {
      // 本人未確定（初回 /me 飛行中など）でも、失効前の旧 /me と保留中の本人依存イベントを無効化し、
      // 公開情報の取得は維持したまま最新の /me を取り直す
      deps.userGenRef.current += 1;
      deps.pendingUserEventsRef.current = [];
      deps.scheduleUserRefresh();
    }
    return true;
  }

  if (e.type === 'resync_required' || e.type === 'metadata_resync_required') {
    deps.scheduleJitteredMetadataRefresh();
    deps.setFactionRefreshSeq((n) => n + 1);
    // 個別通知の欠落は通常のメタデータ更新では復元されない。
    if (e.type === 'metadata_resync_required') deps.scheduleNotifReconnectFetch();
    return true;
  }

  if (e.type === 'map_regenerated' || e.type === 'season_reset') {
    const fallbackW = deps.stateRef.current.boardWidth;
    const fallbackH = deps.stateRef.current.boardHeight;
    const nextW = Number(e.board_width || fallbackW);
    const nextH = Number(e.board_height || fallbackH);
    clearCellMetaCache();
    // 進行中の openTimelapse 取得やタイムラプス再生を無条件で中断・終了する
    deps.resetTimelapseOnLifecycleReset();
    deps.cancelPendingMetadataRefresh();
    deps.resetAutoPaintOnLifecycleReset();
    deps.clearSpawnPickAndDraft();
    deps.clearHoverAndSelectedCell();
    deps.setPendingWar(null);
    deps.setPendingJoinFactionId(null);
    deps.setFactions([]);
    const emptyDiplomacy: DiplomacyState = {
      wars: [],
      ceasefire_proposals: [],
      truces: [],
      cession_proposals: [],
    };
    deps.resetCessionState();
    deps.appliedDiplomacySeqRef.current = -1;
    if (deps.appliedUserSeqRef) {
      deps.appliedUserSeqRef.current = -1;
    }
    deps.stateRef.current = { ...deps.stateRef.current, factions: [], diplomacy: emptyDiplomacy };
    deps.setDiplomacy(emptyDiplomacy);
    deps.setPinnedFactionId(0);
    deps.clearHighlightedLogArea();
    if (
      typeof e.season_id === 'number' &&
      (e.phase === 'preparation' || e.phase === 'active' || e.phase === 'frozen')
    ) {
      deps.seasonInitializedRef.current = true;
      deps.knownPhaseRef.current = e.phase;
      deps.knownSeasonIdRef.current = e.season_id;
    } else {
      deps.knownPhaseRef.current = null;
      deps.knownSeasonIdRef.current = null;
    }
    if (typeof e.season_id === 'number') {
      deps.knownEndgameBoostRef.current = false;
      deps.knownEndgameSeasonIdRef.current = e.season_id;
      const nextSeasonState: SeasonStatus = {
        ...deps.stateRef.current.season,
        season_id: e.season_id,
        season_number: e.season_number ?? (e.type === 'map_regenerated' ? deps.stateRef.current.season.season_number : e.season_id),
        ...(typeof e.max_ticks === 'number' ? { max_ticks: e.max_ticks, season_start_unix: e.season_start_unix } : {}),
        tick_number: 0,
        board_width: nextW,
        board_height: nextH,
        endgame_boost_active: false,
        season_end_unix: undefined,
        next_season_start_unix: undefined,
        ...(e.phase ? { phase: e.phase } : {}),
      };
      deps.stateRef.current = { ...deps.stateRef.current, season: nextSeasonState };
      deps.setSeason((prev) => ({
        ...prev,
        season_id: e.season_id,
        season_number: e.season_number ?? (e.type === 'map_regenerated' ? deps.stateRef.current.season.season_number : e.season_id),
        ...(typeof e.max_ticks === 'number' ? { max_ticks: e.max_ticks, season_start_unix: e.season_start_unix } : {}),
        tick_number: 0,
        board_width: nextW,
        board_height: nextH,
        endgame_boost_active: false,
        season_end_unix: undefined,
        next_season_start_unix: undefined,
        ...(e.phase ? { phase: e.phase } : {}),
      }));
    } else {
      deps.knownEndgameBoostRef.current = null;
      deps.knownEndgameSeasonIdRef.current = null;
    }
    deps.pendingUserEventsRef.current = [];
    deps.clearToasts();
    deps.resetNotifOnMapRegenerated();
    // マップ再生成・シーズン切替時は全ユーザー・全セッションが削除されるため私的状態・キュー・WS認証をリセットする
    deps.authGenRef.current += 1;
    deps.apVersionRef.current += 1;
    if (deps.autoPaintVersionRef) {
      deps.autoPaintVersionRef.current += 1;
    }
    deps.rejectAllBatchWaiters('盤面またはシーズンがリセットされました');
    deps.exitMultiSelectMode();
    deps.sentActionQueueRef.current = [];
    deps.stateRef.current = { ...deps.stateRef.current, user: null };
    deps.setUser(null);
    deps.resetWsDisconnectState();
    deps.netWorkerPostMessage({
      type: 'reconnect',
      wsUrl: deps.buildWsUrl(),
      wsGen: ++deps.wsGenRef.current,
    });
    deps.addToast(
      e.type === 'map_regenerated'
        ? `管理者によりマップが再生成されました (${nextW}×${nextH})`
        : `新シーズン #${e.season_number ?? e.season_id} が開始されました！`,
      'success'
    );
    deps.reallocateForBoardSize(nextW, nextH);
    deps.scheduleJitteredMetadataRefresh();
    if (deps.modalRef.current === 'logs') {
      deps.setLogsResetSignal((n) => n + 1);
    }
    return true;
  }

  if (e.type === 'online_users') {
    const cnt = Number(e.count);
    if (Number.isFinite(cnt) && cnt >= 0) {
      deps.onlineCountFromWsRef.current = true;
      if (deps.onlineCountWsGenRef) {
        deps.onlineCountWsGenRef.current += 1;
      }
      deps.setOnlineUserCount(Math.floor(cnt));
    }
    return true;
  }

  return false;
}
