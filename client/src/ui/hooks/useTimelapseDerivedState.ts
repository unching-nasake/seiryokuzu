import { useCallback, useMemo } from 'preact/hooks';
import type { Dispatch, StateUpdater } from 'preact/hooks';
import type { DiplomacyState } from '../../shared/protocol';
import {
  buildTimelapseEventFrameIdMap,
  buildTimelapseSeekbarEventMarkers,
  findFrameIndexForEvent,
  resolveTimelapseAlliancesForFrame,
  resolveTimelapseDiplomacyState,
  resolveTimelapseFrameEvents,
  resolveTimelapseRankingAlliances,
} from '../../shared/timelapse';
import type { useTimelapseController } from './useTimelapseController';

type TimelapseControllerResult = ReturnType<typeof useTimelapseController>;

interface UseTimelapseDerivedStateParams {
  timelapseMode: TimelapseControllerResult['timelapseMode'];
  timelapseFrames: TimelapseControllerResult['timelapseFrames'];
  timelapseFactions: TimelapseControllerResult['timelapseFactions'];
  timelapseAllianceHistory: TimelapseControllerResult['timelapseAllianceHistory'];
  timelapseDiplomacySnapshots: TimelapseControllerResult['timelapseDiplomacySnapshots'];
  timelapseEvents: TimelapseControllerResult['timelapseEvents'];
  timelapseDisplayedIndex: TimelapseControllerResult['timelapseDisplayedIndex'];
  timelapseControls: TimelapseControllerResult['timelapseControls'];
  diplomacyAlliances: DiplomacyState['alliances'];
  setShowTimelapseWarLines: Dispatch<StateUpdater<boolean>>;
}

export function useTimelapseDerivedState({
  timelapseMode,
  timelapseFrames,
  timelapseFactions,
  timelapseAllianceHistory,
  timelapseDiplomacySnapshots,
  timelapseEvents,
  timelapseDisplayedIndex,
  timelapseControls,
  diplomacyAlliances,
  setShowTimelapseWarLines,
}: UseTimelapseDerivedStateParams) {
  const timelapseFactionMap = useMemo(
    () => new Map(timelapseFactions.map((f) => [f.id, f])),
    [timelapseFactions]
  );
  const timelapseDisplayedFrameId = timelapseFrames[timelapseDisplayedIndex]?.id ?? null;
  const effectiveTopBannerAlliances = useMemo(
    () =>
      timelapseMode
        ? resolveTimelapseAlliancesForFrame(
            timelapseAllianceHistory,
            timelapseDisplayedFrameId,
            timelapseDiplomacySnapshots
          )
        : diplomacyAlliances,
    [
      timelapseMode,
      timelapseAllianceHistory,
      timelapseDiplomacySnapshots,
      timelapseDisplayedFrameId,
      diplomacyAlliances,
    ]
  );
  const hasTimelapseDiplomacyData =
    timelapseDiplomacySnapshots.length > 0 || timelapseEvents.length > 0;
  const hasTimelapseAllianceData = useMemo(
    () =>
      timelapseAllianceHistory.length > 0 ||
      timelapseDiplomacySnapshots.some((s) => (s.state.alliances?.length ?? 0) > 0),
    [timelapseAllianceHistory, timelapseDiplomacySnapshots]
  );
  const hasTimelapseEvents = timelapseEvents.length > 0;
  const currentTimelapseDiplomacySnapshot = useMemo(
    () => resolveTimelapseDiplomacyState(timelapseDiplomacySnapshots, timelapseDisplayedFrameId),
    [timelapseDiplomacySnapshots, timelapseDisplayedFrameId]
  );
  const prevTimelapseFrameId =
    timelapseDisplayedIndex > 0 ? timelapseFrames[timelapseDisplayedIndex - 1]?.id ?? null : null;
  const currentTimelapseRankingAlliances = useMemo(
    () =>
      timelapseMode
        ? resolveTimelapseRankingAlliances(
            timelapseAllianceHistory,
            timelapseDiplomacySnapshots,
            timelapseDisplayedFrameId
          )
        : null,
    [timelapseMode, timelapseAllianceHistory, timelapseDiplomacySnapshots, timelapseDisplayedFrameId]
  );
  const prevTimelapseRankingAlliances = useMemo(
    () =>
      timelapseMode && prevTimelapseFrameId !== null
        ? resolveTimelapseRankingAlliances(
            timelapseAllianceHistory,
            timelapseDiplomacySnapshots,
            prevTimelapseFrameId
          )
        : null,
    [timelapseMode, timelapseAllianceHistory, timelapseDiplomacySnapshots, prevTimelapseFrameId]
  );
  const currentTimelapseWars = currentTimelapseDiplomacySnapshot?.wars ?? [];
  const currentTimelapseProtectorates = useMemo(
    () =>
      (currentTimelapseDiplomacySnapshot?.protectorates ?? []).map((p) => ({
        suzerain_faction_id: p.suzerain,
        protectorate_faction_id: p.protectorate,
      })),
    [currentTimelapseDiplomacySnapshot]
  );
  const { frameEvents: timelapseFrameEvents, cumulativeEvents: timelapseCumulativeEvents } =
    useMemo(
      () => resolveTimelapseFrameEvents(timelapseEvents, timelapseFrames, timelapseDisplayedIndex),
      [timelapseEvents, timelapseFrames, timelapseDisplayedIndex]
    );
  const timelapseEventMarkers = useMemo(
    () => buildTimelapseSeekbarEventMarkers(timelapseEvents, timelapseFrames),
    [timelapseEvents, timelapseFrames]
  );
  const timelapseEventFrameIdMap = useMemo(
    () => buildTimelapseEventFrameIdMap(timelapseEvents, timelapseFrames),
    [timelapseEvents, timelapseFrames]
  );
  const toggleTimelapseWarLines = useCallback(() => {
    if (!hasTimelapseDiplomacyData) return;
    setShowTimelapseWarLines((v) => !v);
  }, [hasTimelapseDiplomacyData, setShowTimelapseWarLines]);
  const handleSeekToTimelapseEvent = useCallback(
    (eventId: number) => {
      const targetIdx = findFrameIndexForEvent(timelapseFrames, eventId);
      if (targetIdx !== null) {
        timelapseControls.bar.onSeekIndex(targetIdx);
      }
    },
    [timelapseFrames, timelapseControls]
  );

  return {
    timelapseFactionMap,
    timelapseDisplayedFrameId,
    effectiveTopBannerAlliances,
    hasTimelapseDiplomacyData,
    hasTimelapseAllianceData,
    hasTimelapseEvents,
    currentTimelapseDiplomacySnapshot,
    currentTimelapseRankingAlliances,
    prevTimelapseRankingAlliances,
    currentTimelapseWars,
    currentTimelapseProtectorates,
    timelapseFrameEvents,
    timelapseCumulativeEvents,
    timelapseEventMarkers,
    timelapseEventFrameIdMap,
    toggleTimelapseWarLines,
    handleSeekToTimelapseEvent,
  };
}
