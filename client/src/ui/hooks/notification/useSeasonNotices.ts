import { useCallback, useRef } from 'preact/hooks';
import type { SeasonPhase, SeasonStatus } from '../../../shared/protocol';
import {
  PushNotificationFn, RefBox, resolveEndgameBoostNotice, resolvePhaseTransitionNotice,
} from './notificationHelpers';

export function useSeasonNotices(
  stateRef: RefBox<{ season: SeasonStatus }>,
  pushNotification: PushNotificationFn
) {
  const knownPhaseRef = useRef<SeasonPhase | null>(null);
  const knownSeasonIdRef = useRef<number | null>(null);
  const knownEndgameBoostRef = useRef<boolean | null>(null);
  const knownEndgameSeasonIdRef = useRef<number | null>(null);

  const syncPhaseAndNotify = useCallback(
    (nextPhase: SeasonPhase, nextSeasonId: number) => {
      const res = resolvePhaseTransitionNotice(
        knownPhaseRef.current,
        knownSeasonIdRef.current,
        nextPhase,
        nextSeasonId
      );
      knownPhaseRef.current = res.nextKnownPhase;
      knownSeasonIdRef.current = res.nextKnownSeasonId;
      if (res.notice) {
        pushNotification('info', res.notice.title, res.notice.message, res.notice.toastKind, {
          localOnly: true,
        });
      }
    },
    [pushNotification]
  );

  const syncEndgameBoostAndNotify = useCallback(
    (nextBoost: boolean | undefined, nextSeasonId: number, nextMultiplier?: number) => {
      const mult = nextMultiplier ?? stateRef.current.season.ap_config?.endgame_ap_multiplier ?? 2;
      const res = resolveEndgameBoostNotice(
        knownEndgameBoostRef.current,
        knownEndgameSeasonIdRef.current,
        nextBoost,
        nextSeasonId,
        mult
      );
      knownEndgameBoostRef.current = res.nextKnownBoost;
      knownEndgameSeasonIdRef.current = res.nextKnownSeasonId;
      if (res.notice) {
        pushNotification('info', res.notice.title, res.notice.message, res.notice.toastKind, {
          localOnly: true,
        });
      }
    },
    [pushNotification, stateRef]
  );

  return {
    knownPhaseRef, knownSeasonIdRef, knownEndgameBoostRef, knownEndgameSeasonIdRef,
    syncPhaseAndNotify, syncEndgameBoostAndNotify,
  };
}
