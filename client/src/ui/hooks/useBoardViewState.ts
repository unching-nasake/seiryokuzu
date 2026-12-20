import { useEffect, useRef, useState } from 'preact/hooks';
import type { BoardGLRenderer } from '../../renderer/glRenderer';
import type { EncirclementActiveMap, EncirclementTicksMap } from '../../shared/encirclement';
import { DEFAULT_BOARD_SIZE, type FactionClusterAnchor, type HoverInfo, type SeasonStatus } from '../../shared/protocol';
import type { SharedBoardBuffers } from '../../shared/sab';
import { syncDocumentTitle } from '../appHelpers';
import type { ClickFxItem } from '../overlayRenderer';
import type { SiegeFxItem } from '../siegeEffects';

export function useBoardViewState() {
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const labelCanvasRef = useRef<HTMLCanvasElement | null>(null);
  const labelCtxRef = useRef<CanvasRenderingContext2D | null>(null);
  const rendererRef = useRef<BoardGLRenderer | null>(null);
  const buffersRef = useRef<SharedBoardBuffers | null>(null);
  const encirclementTicksMapRef = useRef<EncirclementTicksMap>(new Map());
  const encirclementActiveMapRef = useRef<EncirclementActiveMap>(new Map());
  const encirclementVersionRef = useRef(0);
  const netWorkerRef = useRef<Worker | null>(null);
  const logicWorkerRef = useRef<Worker | null>(null);
  const nextInspectReqIdRef = useRef(0);
  const hoverInspectReqIdRef = useRef(0);
  const hoverInspectFailedRef = useRef(false);
  const selectInspectReqIdRef = useRef(0);
  const pendingWarInspectReqIdRef = useRef(0);
  const nextActionIdRef = useRef(0);
  const bufferGenRef = useRef(0);
  const labelGenRef = useRef(0);
  const refreshActiveInspectRef = useRef<(slot?: 'hover' | 'selected' | 'pendingWar') => void>(() => {});
  const refreshHoverFromLastMouseRef = useRef<() => void>(() => {});
  const factionLabelsRef = useRef<FactionClusterAnchor[]>([]);
  const labelDirtyRef = useRef(true);
  const boardLabelVersionRef = useRef(0);
  const labelRecomputeInFlightRef = useRef(false);
  const pendingFocusFactionRef = useRef<number | null>(null);
  const focusFactionAnchorRef = useRef<(fid: number) => void>(() => {});
  const labelFailRetryCountRef = useRef(0);
  const fxListRef = useRef<ClickFxItem[]>([]);
  const siegeFxListRef = useRef<SiegeFxItem[]>([]);
  const hoverInfoRef = useRef<HoverInfo | null>(null);
  const selectedInfoRef = useRef<HoverInfo | null>(null);

  const [season, setSeason] = useState<SeasonStatus>({
    season_id: 1,
    phase: 'active',
    tick_number: 0,
    max_ticks: 100,
    next_tick_unix: Math.floor(Date.now() / 1000) + 3600,
    online_count: 1,
    dev_mode: false,
    board_width: DEFAULT_BOARD_SIZE, board_height: DEFAULT_BOARD_SIZE,
    map_params: {
      width: DEFAULT_BOARD_SIZE, height: DEFAULT_BOARD_SIZE,
      land_ratio_pct: 40,
      continent_ratio_pct: 80,
      max_island_count: null,
      max_lake_count: null,
      seed: 0,
    },
    size_limits: [],
  });

  useEffect(() => {
    if (season.game_title !== undefined) {
      syncDocumentTitle(season.game_title);
    }
  }, [season.game_title]);
  const [boardWidth, setBoardWidth] = useState<number>(DEFAULT_BOARD_SIZE);
  const [boardHeight, setBoardHeight] = useState<number>(DEFAULT_BOARD_SIZE);

  return {
    canvasRef, labelCanvasRef, labelCtxRef, rendererRef, buffersRef,
    encirclementTicksMapRef, encirclementActiveMapRef, encirclementVersionRef, netWorkerRef, logicWorkerRef, nextInspectReqIdRef,
    hoverInspectReqIdRef, hoverInspectFailedRef, selectInspectReqIdRef, pendingWarInspectReqIdRef,
    nextActionIdRef, bufferGenRef, labelGenRef, refreshActiveInspectRef,
    refreshHoverFromLastMouseRef, factionLabelsRef, labelDirtyRef, boardLabelVersionRef,
    labelRecomputeInFlightRef, pendingFocusFactionRef, focusFactionAnchorRef,
    labelFailRetryCountRef, fxListRef, siegeFxListRef, hoverInfoRef, selectedInfoRef, season, setSeason,
    boardWidth, setBoardWidth, boardHeight, setBoardHeight,
  };
}
