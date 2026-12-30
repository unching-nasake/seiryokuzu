import { mapDevelopmentToken, type MapDevelopment } from '../renderer/mapDevelopment';
import { needsFactionColors, type BoardGLRenderer } from '../renderer/glRenderer';
import { renderFactionLabels2d } from '../shared/factionLabels';
import { downloadBlob } from '../shared/logExport';
import type { DiplomacyState, FactionClusterAnchor, FactionDisplay, ProtectorateRelation } from '../shared/protocol';
import { renderProtectorateLines2d } from '../shared/timelapseWarLines';

// 全量受信（同寸法の世代交代を含む）と領有差分で boardLabelVersion が単調増加する。
export function mapAnchorsReady(
  showNames: boolean, mode: number, relationCount: number,
  boardLabelVersion: number, acceptedVersion: number | null,
): boolean {
  return (!showNames && !(mode === 6 && relationCount > 0)) || acceptedVersion === boardLabelVersion;
}

export function mapDisplayReady(
  mode: number, names: boolean, confirmed: boolean, rows: ReadonlyMap<number, FactionDisplay>,
  renderer: Pick<BoardGLRenderer, 'hasAppliedFactionColors'>,
  showBorders = true,
) {
  // ヒートマップは国境表示時のみ内側の細帯に代表色を使用する。
  const colors = needsFactionColors(mode, showBorders);
  return (!names && !colors) || (confirmed && (!colors || renderer.hasAppliedFactionColors(rows)));
}

export function mapDiplomacyReady(
  mode: number, diplomacy: DiplomacyState, board: string | null | undefined,
  accepted: number, requested: number, factions: readonly FactionDisplay[],
  renderer: Pick<BoardGLRenderer, 'hasAppliedDiplomacy'>,
): boolean {
  if (mode !== 4 && mode !== 6) return true;
  const relations = mode === 4 ? diplomacy.alliances : diplomacy.protectorates;
  return accepted === requested && accepted >= 0 && Array.isArray(relations) &&
    diplomacy.season_id != null && diplomacy.map_generation != null &&
    board === `${diplomacy.season_id}:${diplomacy.map_generation}` &&
    renderer.hasAppliedDiplomacy(mode, factions, relations);
}

export async function saveLiveMapImage(
  renderer: BoardGLRenderer,
  anchors: readonly FactionClusterAnchor[],
  factions: ReadonlyMap<number, FactionDisplay>,
  protectorates: readonly ProtectorateRelation[],
  showFactionNames: boolean,
  isCurrent: () => boolean,
  development?: MapDevelopment,
): Promise<void> {
  const revision = renderer.boardRevision;
  const mode = renderer.overlayMode;
  const token = mode === 7 && development ? mapDevelopmentToken(development) : undefined;
  const devRevision = renderer.developmentRevision;
  const filename = `seiryokuzu-${new Date().toISOString().replace(/[:.]/g, '-')}.png`;
  const { image, cam, overlayMode } = renderer.captureNeutralMap(development);
  const canvas = document.createElement('canvas');
  canvas.width = image.width;
  canvas.height = image.height;
  const ctx = canvas.getContext('2d');
  if (!ctx) throw new Error('画像用の2Dキャンバスを確保できません');
  ctx.putImageData(image, 0, 0);

  // ライブの選択・作戦表示や自勢力への優先配置は持ち込まない。
  const view = { cam, cssW: image.width, cssH: image.height, anchors };
  if (overlayMode === 6 && protectorates.length) {
    const factionColorById = new Map<number, number>();
    for (const [id, faction] of factions) factionColorById.set(id, faction.color_id);
    renderProtectorateLines2d(ctx, { ...view, protectorates, factionColorById });
  }
  if (showFactionNames) {
    const names = renderer.activeAllianceLabels;
    renderFactionLabels2d({
      ...view, ctx, overlayMode, labelWidthCache: new Map(),
      resolveFactionName: id => names?.get(id) ?? factions.get(id)?.name,
    });
  }
  const blob = await new Promise<Blob | null>(resolve => canvas.toBlob(resolve, 'image/png'));
  if (!blob) throw new Error('PNGに変換できません');
  if (!isCurrent() || renderer.boardRevision !== revision || renderer.overlayMode !== mode ||
      renderer.hasPendingBoardUpload || (mode === 7 &&
        (!development || !token || token !== mapDevelopmentToken(development) ||
         renderer.hasPendingDevelopmentUpload || renderer.developmentRevision !== devRevision))) {
    throw new Error('保存中に盤面が変わりました');
  }
  downloadBlob(filename, blob);
}
