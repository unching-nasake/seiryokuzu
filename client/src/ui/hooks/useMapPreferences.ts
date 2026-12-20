import { useCallback, useState } from 'preact/hooks';
import { loadBoolPref, saveBoolPref } from '../appHelpers';

export function useMapPreferences() {
  const [confirmTapMode, setConfirmTapMode] = useState<boolean>(() =>
    loadBoolPref('seiryokuzu_confirm_tap_mode', true)
  );
  const [showMinimap, setShowMinimap] = useState<boolean>(() =>
    loadBoolPref('seiryokuzu_show_minimap', true)
  );
  const handleToggleShowMinimap = useCallback((checked: boolean) => {
    setShowMinimap(checked);
    saveBoolPref('seiryokuzu_show_minimap', checked);
  }, []);
  const [showTimelapseLeaderboard, setShowTimelapseLeaderboard] = useState<boolean>(() =>
    loadBoolPref(
      'seiryokuzu_timelapse_leaderboard',
      typeof window !== 'undefined' ? window.innerWidth > 640 : true
    )
  );
  const handleToggleTimelapseLeaderboard = useCallback((checked: boolean) => {
    setShowTimelapseLeaderboard(checked);
    saveBoolPref('seiryokuzu_timelapse_leaderboard', checked);
  }, []);
  const toggleTimelapseLeaderboard = useCallback(() => {
    setShowTimelapseLeaderboard((prev) => {
      const next = !prev;
      saveBoolPref('seiryokuzu_timelapse_leaderboard', next);
      return next;
    });
  }, []);
  const [showTimelapseEventLog, setShowTimelapseEventLog] = useState<boolean>(() =>
    loadBoolPref(
      'seiryokuzu_timelapse_event_log',
      typeof window !== 'undefined' ? window.innerWidth > 640 : true
    )
  );
  const handleToggleTimelapseEventLog = useCallback((checked: boolean) => {
    setShowTimelapseEventLog(checked);
    saveBoolPref('seiryokuzu_timelapse_event_log', checked);
  }, []);
  const toggleTimelapseEventLog = useCallback(() => {
    setShowTimelapseEventLog((prev) => {
      const next = !prev;
      saveBoolPref('seiryokuzu_timelapse_event_log', next);
      return next;
    });
  }, []);
  return {
    confirmTapMode, setConfirmTapMode, showMinimap, handleToggleShowMinimap,
    showTimelapseLeaderboard, handleToggleTimelapseLeaderboard, toggleTimelapseLeaderboard,
    showTimelapseEventLog, handleToggleTimelapseEventLog, toggleTimelapseEventLog,
  };
}
