import { useCallback, useState } from 'preact/hooks';
import { resolveInitialActiveCompactPanel, type TimelapseCompactPanel } from '../../shared/timelapse';
import { loadBoolPref, saveBoolPref } from '../appHelpers';

const COMPACT_PANEL_STORAGE_KEY = 'seiryokuzu_timelapse_compact_panel';

export function loadCompactTimelapsePanelPref(): TimelapseCompactPanel {
  try {
    const raw = localStorage.getItem(COMPACT_PANEL_STORAGE_KEY);
    if (raw === null) return 'leaderboard';
    if (raw === 'none') return null;
    return resolveInitialActiveCompactPanel(raw);
  } catch {
    return 'leaderboard';
  }
}

export function saveCompactTimelapsePanelPref(panel: TimelapseCompactPanel): void {
  try {
    localStorage.setItem(COMPACT_PANEL_STORAGE_KEY, panel === null ? 'none' : panel);
  } catch {
    // プライベートブラウズ等で保存不可でも動作を継続する
  }
}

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
  const [showTimelapseEventLog, setShowTimelapseEventLog] = useState<boolean>(() =>
    loadBoolPref(
      'seiryokuzu_timelapse_event_log',
      typeof window !== 'undefined' ? window.innerWidth > 768 : true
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
  const [activeCompactTimelapsePanel, setActiveCompactTimelapsePanelState] =
    useState<TimelapseCompactPanel>(loadCompactTimelapsePanelPref);
  const setActiveCompactTimelapsePanel = useCallback((panel: TimelapseCompactPanel) => {
    setActiveCompactTimelapsePanelState(panel);
    saveCompactTimelapsePanelPref(panel);
  }, []);
  return {
    confirmTapMode, setConfirmTapMode, showMinimap, handleToggleShowMinimap,
    showTimelapseLeaderboard, handleToggleTimelapseLeaderboard, toggleTimelapseLeaderboard,
    showTimelapseEventLog, handleToggleTimelapseEventLog, toggleTimelapseEventLog,
    activeCompactTimelapsePanel, setActiveCompactTimelapsePanel,
  };
}
