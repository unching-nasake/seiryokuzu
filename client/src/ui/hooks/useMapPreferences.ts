import { useCallback, useState } from 'preact/hooks';
import { loadBoolPref, saveBoolPref } from '../appHelpers';

const MULTI_SUPPORT_KEY = 'seiryokuzu_multi_support';

export function useMapPreferences() {
  const [multiSupport, setMultiSupport] = useState(() => loadBoolPref(MULTI_SUPPORT_KEY, true));
  const handleToggleMultiSupport = useCallback((checked: boolean) => {
    setMultiSupport(checked);
    saveBoolPref(MULTI_SUPPORT_KEY, checked);
  }, []);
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
      typeof window !== 'undefined' ? window.innerWidth > 768 : true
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
  return {
    multiSupport, handleToggleMultiSupport,
    confirmTapMode, setConfirmTapMode, showMinimap, handleToggleShowMinimap,
    showTimelapseLeaderboard, handleToggleTimelapseLeaderboard, toggleTimelapseLeaderboard,
  };
}
