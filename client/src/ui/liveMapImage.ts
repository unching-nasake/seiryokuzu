import type { MapDevelopment } from '../renderer/mapDevelopment';
import type { BoardGLRenderer } from '../renderer/glRenderer';
import { renderFactionLabels2d } from '../shared/factionLabels';
import { downloadBlob } from '../shared/logExport';
import type { FactionClusterAnchor, FactionSummary, ProtectorateRelation } from '../shared/protocol';
import { renderProtectorateLines2d } from '../shared/timelapseWarLines';

export async function saveLiveMapImage(
  renderer: BoardGLRenderer,
  anchors: readonly FactionClusterAnchor[],
  factions: ReadonlyMap<number, FactionSummary>,
  protectorates: readonly ProtectorateRelation[],
  showFactionNames: boolean,
  development?: MapDevelopment,
): Promise<void> {
  const filename = `seiryokuzu-${new Date().toISOString().replace(/[:.]/g, '-')}.png`;
  const { image, cam, overlayMode } = renderer.captureNeutralMap(development);
  const canvas = document.createElement('canvas');
  canvas.width = image.width;
  canvas.height = image.height;
  const ctx = canvas.getContext('2d');
  if (!ctx) throw new Error('画像を作成できません');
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
  downloadBlob(filename, blob);
}
