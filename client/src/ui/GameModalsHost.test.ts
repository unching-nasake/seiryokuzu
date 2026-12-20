import { describe, expect, it, vi } from 'vitest';
import { cleanupAfterFactionCreate } from './GameModalsHost';

describe('cleanupAfterFactionCreate', () => {
  it('Aで設立送信後にBを選択してから成功応答が来た場合はBと調査情報を残す', () => {
    const setFactionSpawnCell = vi.fn();
    const setFactionCreateDraft = vi.fn();
    const factionSpawnPickActiveRef = { current: true };
    const setFactionSpawnPickActive = vi.fn();
    const setSelectedCell = vi.fn();
    const selectedInfoRef = { current: { x: 20, y: 20, label: 'B' } as unknown };
    const notifyInspectListeners = vi.fn();

    const cleared = cleanupAfterFactionCreate({
      snapshot: { epoch: 1, selectedCell: { x: 10, y: 10 } },
      currentEpoch: 2,
      currentSelectedCell: { x: 20, y: 20 },
      setFactionSpawnCell,
      setFactionCreateDraft,
      factionSpawnPickActiveRef,
      setFactionSpawnPickActive,
      setSelectedCell,
      selectedInfoRef,
      notifyInspectListeners,
    });

    expect(cleared).toBe(false);
    expect(setFactionSpawnCell).toHaveBeenCalledWith(null);
    expect(setFactionCreateDraft).toHaveBeenCalledWith(null);
    expect(factionSpawnPickActiveRef.current).toBe(false);
    expect(setFactionSpawnPickActive).toHaveBeenCalledWith(false);
    expect(setSelectedCell).not.toHaveBeenCalled();
    expect(selectedInfoRef.current).toEqual({ x: 20, y: 20, label: 'B' });
    expect(notifyInspectListeners).not.toHaveBeenCalled();
  });

  it('Aを表示したまま成功応答が来た場合は従来どおり選択セルと調査情報を解除する', () => {
    const setFactionSpawnCell = vi.fn();
    const setFactionCreateDraft = vi.fn();
    const factionSpawnPickActiveRef = { current: true };
    const setFactionSpawnPickActive = vi.fn();
    const setSelectedCell = vi.fn();
    const selectedInfoRef = { current: { x: 10, y: 10, label: 'A' } as unknown };
    const notifyInspectListeners = vi.fn();

    const cleared = cleanupAfterFactionCreate({
      snapshot: { epoch: 1, selectedCell: { x: 10, y: 10 } },
      currentEpoch: 1,
      currentSelectedCell: { x: 10, y: 10 },
      setFactionSpawnCell,
      setFactionCreateDraft,
      factionSpawnPickActiveRef,
      setFactionSpawnPickActive,
      setSelectedCell,
      selectedInfoRef,
      notifyInspectListeners,
    });

    expect(cleared).toBe(true);
    expect(setSelectedCell).toHaveBeenCalledWith(null);
    expect(selectedInfoRef.current).toBeNull();
    expect(notifyInspectListeners).toHaveBeenCalledTimes(1);
  });

  it('同一座標へ選び直して世代が進んでいた場合は解除しない', () => {
    const setSelectedCell = vi.fn();
    const selectedInfoRef = { current: { x: 10, y: 10, label: 'A2' } as unknown };
    const notifyInspectListeners = vi.fn();

    const cleared = cleanupAfterFactionCreate({
      snapshot: { epoch: 1, selectedCell: { x: 10, y: 10 } },
      currentEpoch: 3,
      currentSelectedCell: { x: 10, y: 10 },
      setFactionSpawnCell: vi.fn(),
      setFactionCreateDraft: vi.fn(),
      factionSpawnPickActiveRef: { current: true },
      setFactionSpawnPickActive: vi.fn(),
      setSelectedCell,
      selectedInfoRef,
      notifyInspectListeners,
    });

    expect(cleared).toBe(false);
    expect(setSelectedCell).not.toHaveBeenCalled();
    expect(selectedInfoRef.current).toEqual({ x: 10, y: 10, label: 'A2' });
    expect(notifyInspectListeners).not.toHaveBeenCalled();
  });
});
