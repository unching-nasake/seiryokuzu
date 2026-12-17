import { describe, expect, it } from 'vitest';
import {
  decideMetadataRefresh,
  decideTrailingRefreshAfterComplete,
  METADATA_REFRESH_THROTTLE_MS,
} from './metadataThrottle';

describe('metadataThrottle', () => {
  it('force=true の場合はスロットル時間内かつ通信中でも即時実行を返す', () => {
    expect(
      decideMetadataRefresh({
        force: true,
        nowMs: 1050,
        lastRefreshAtMs: 1000,
        hasInFlight: true,
        hasPending: true,
        hasTimer: true,
      })
    ).toEqual({ kind: 'run_now', forceMe: true });
  });

  it('前回更新から 300ms 以上経過し通信中でなければ通常即時実行を返す', () => {
    expect(
      decideMetadataRefresh({
        force: false,
        nowMs: 1000 + METADATA_REFRESH_THROTTLE_MS,
        lastRefreshAtMs: 1000,
        hasInFlight: false,
        hasPending: false,
        hasTimer: false,
      })
    ).toEqual({ kind: 'run_now', forceMe: false });
  });

  it('スロットル期間内の要求は残り時間で 1 回予約し、後続要求は既存 pending を共有する', () => {
    expect(
      decideMetadataRefresh({
        force: false,
        nowMs: 1120,
        lastRefreshAtMs: 1000,
        hasInFlight: false,
        hasPending: false,
        hasTimer: false,
      })
    ).toEqual({ kind: 'queue_pending', scheduleDelayMs: 180 });

    expect(
      decideMetadataRefresh({
        force: false,
        nowMs: 1150,
        lastRefreshAtMs: 1000,
        hasInFlight: false,
        hasPending: true,
        hasTimer: true,
      })
    ).toEqual({ kind: 'reuse_pending' });
  });

  it('通信中の非強制要求はタイマーを立てずに pending 予約し、完了時に trailing 実行を判断する', () => {
    expect(
      decideMetadataRefresh({
        force: false,
        nowMs: 2000,
        lastRefreshAtMs: 1000,
        hasInFlight: true,
        hasPending: false,
        hasTimer: false,
      })
    ).toEqual({ kind: 'queue_pending', scheduleDelayMs: null });

    expect(
      decideTrailingRefreshAfterComplete({
        isLatestInFlight: false,
        hasPending: true,
        hasTimer: false,
        nowMs: 2000,
        lastRefreshAtMs: 1000,
      })
    ).toEqual({ kind: 'ignore' });

    expect(
      decideTrailingRefreshAfterComplete({
        isLatestInFlight: true,
        hasPending: true,
        hasTimer: false,
        nowMs: 1400,
        lastRefreshAtMs: 1000,
      })
    ).toEqual({ kind: 'run_now' });

    expect(
      decideTrailingRefreshAfterComplete({
        isLatestInFlight: true,
        hasPending: true,
        hasTimer: false,
        nowMs: 1210,
        lastRefreshAtMs: 1000,
      })
    ).toEqual({ kind: 'schedule', delayMs: 90 });

    expect(
      decideTrailingRefreshAfterComplete({
        isLatestInFlight: true,
        hasPending: false,
        hasTimer: false,
        nowMs: 1210,
        lastRefreshAtMs: 1000,
      })
    ).toEqual({ kind: 'idle' });
  });
});
