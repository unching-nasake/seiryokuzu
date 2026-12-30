import { describe, expect, it } from 'vitest';
import { FRAGMENT_SHADER_SRC, VERTEX_SHADER_SRC } from './shaders';

/** フラグメントシェーダーの fragToBoardPos と同一の数式で盤面座標を算出する */
function fragToBoardPos(
  fragX: number,
  fragY: number,
  cssW: number,
  cssH: number,
  dbW: number,
  dbH: number,
  camX: number,
  camY: number,
  zoom: number
): { x: number; y: number } {
  const uvX = fragX / dbW;
  const uvY = 1.0 - fragY / dbH;
  const screenX = uvX * cssW;
  const screenY = uvY * cssH;
  return {
    x: camX + (screenX - cssW * 0.5) / zoom,
    y: camY + (screenY - cssH * 0.5) / zoom,
  };
}

describe('ズーム時グリッド線シェーダー', () => {
  it('必要な uniform と描画条件が定義され、旧クランプ式や未使用 v_uv が残っていない', () => {
    expect(FRAGMENT_SHADER_SRC).toContain('uint relation = u_exportMap ? 0u : fmeta.r;');
    expect(FRAGMENT_SHADER_SRC).toContain('if (u_exportMap) pixel.y = u_drawingBufferSize.y - pixel.y;');
    expect(VERTEX_SHADER_SRC).not.toContain('v_uv');
    expect(FRAGMENT_SHADER_SRC).not.toContain('v_uv');
    expect(FRAGMENT_SHADER_SRC).not.toContain('clamp(1.0 / u_zoom, 0.02, 0.08)');

    expect(FRAGMENT_SHADER_SRC).toContain('uniform vec2 u_drawingBufferSize;');
    expect(FRAGMENT_SHADER_SRC).toContain('uniform int u_showGrid;');
    expect(FRAGMENT_SHADER_SRC).toContain('uniform int u_showBorders;');
    expect(FRAGMENT_SHADER_SRC).toContain('vec2 fragToBoardPos(vec2 fragCoord)');
    expect(FRAGMENT_SHADER_SRC).toContain(
      'if (u_showGrid == 1 && terrain == 1u && !(u_showBorders == 1 && onBorderEdge) && u_zoom >= 10.0)'
    );
    expect(FRAGMENT_SHADER_SRC).toContain('ivec2 leftCell = ivec2(floor(fragToBoardPos(pixel + vec2(-1.0, 0.0))));');
    expect(FRAGMENT_SHADER_SRC).toContain('ivec2 upCell   = ivec2(floor(fragToBoardPos(pixel + vec2( 0.0, 1.0))));');
  });

  it('多様なズーム倍率・DPR・端数カメラ位置で全セル境界にちょうど1物理ピクセルの線が引かれる', () => {
    const zooms = [10.0, 10.3, 12.5, 15.7, 24.0, 48.0];
    const dprs = [1.0, 1.25, 1.5, 2.0];
    const viewports = [
      { cssW: 1280, cssH: 720 },
      { cssW: 393, cssH: 852 },
    ];
    const camX = 123.37;
    const camY = 87.63;

    for (const { cssW, cssH } of viewports) {
      for (const dpr of dprs) {
        const dbW = Math.max(1, Math.floor(cssW * dpr));
        const dbH = Math.max(1, Math.floor(cssH * dpr));

        for (const zoom of zooms) {
          // X軸走査（左→右）: cellX が変化する全境界と X 方向グリッド線が 1:1 で一致すること
          const fixedFragY = Math.floor(dbH * 0.5) + 0.5;
          let prevCellX = Math.floor(
            fragToBoardPos(0.5, fixedFragY, cssW, cssH, dbW, dbH, camX, camY, zoom).x
          );
          for (let ix = 1; ix < dbW; ix++) {
            const fragX = ix + 0.5;
            const curCellX = Math.floor(
              fragToBoardPos(fragX, fixedFragY, cssW, cssH, dbW, dbH, camX, camY, zoom).x
            );
            const leftCellX = Math.floor(
              fragToBoardPos(fragX - 1.0, fixedFragY, cssW, cssH, dbW, dbH, camX, camY, zoom).x
            );
            const isGridEdgeX = leftCellX !== curCellX;
            const isBoundary = curCellX !== prevCellX;
            expect(isGridEdgeX).toBe(isBoundary);
            prevCellX = curCellX;
          }

          // Y軸走査（画面上端→下端、gl_FragCoord.y は上から下へ減少）:
          // cellY が変化する全境界と Y 方向グリッド線が 1:1 で一致すること
          const fixedFragX = Math.floor(dbW * 0.5) + 0.5;
          let prevCellY = Math.floor(
            fragToBoardPos(fixedFragX, dbH - 0.5, cssW, cssH, dbW, dbH, camX, camY, zoom).y
          );
          for (let iy = dbH - 2; iy >= 0; iy--) {
            const fragY = iy + 0.5;
            const curCellY = Math.floor(
              fragToBoardPos(fixedFragX, fragY, cssW, cssH, dbW, dbH, camX, camY, zoom).y
            );
            const upCellY = Math.floor(
              fragToBoardPos(fixedFragX, fragY + 1.0, cssW, cssH, dbW, dbH, camX, camY, zoom).y
            );
            const isGridEdgeY = upCellY !== curCellY;
            const isBoundary = curCellY !== prevCellY;
            expect(isGridEdgeY).toBe(isBoundary);
            prevCellY = curCellY;
          }
        }
      }
    }
  });
});

describe('256色パレット・方式3Aデコードシェーダー', () => {
  it('パレットはテクスチャ参照で、海は factionId=0xFFFF センチネル、盤面外も海として扱う', () => {
    expect(FRAGMENT_SHADER_SRC).not.toContain('u_palette[');
    expect(FRAGMENT_SHADER_SRC).toContain('uniform sampler2D u_paletteTex;');
    expect(FRAGMENT_SHADER_SRC).toContain('const uint SEA_FACTION_ID = 65535u;');
    expect(FRAGMENT_SHADER_SRC).toContain('return uvec4(0u, 0u, 255u, 255u);');
    expect(FRAGMENT_SHADER_SRC).toContain('uint colorId = cell.r;');
    expect(FRAGMENT_SHADER_SRC).toContain('uint state4 = (cell.g >> 4u) & 15u;');
    expect(FRAGMENT_SHADER_SRC).toContain('uint isCore = state4 >= 14u ? 1u : 0u;');
    expect(FRAGMENT_SHADER_SRC).toContain('uint factionColorId = fmeta.g;');
  });
});

describe('セル選択ハイライトシェーダー', () => {
  it('陸マスのみを選択ハイライトし、海マスでは選択ハイライトとホバー抑止を行わない', () => {
    expect(FRAGMENT_SHADER_SRC).toContain(
      'bool isSelectedHighlight = terrain == 1u && cellCoord == u_selectedCell;'
    );
    expect(FRAGMENT_SHADER_SRC).toContain('if (isSelectedHighlight)');
    expect(FRAGMENT_SHADER_SRC).toContain('if (cellCoord == u_hoverCell && !isSelectedHighlight)');
    expect(FRAGMENT_SHADER_SRC).not.toContain('if (cellCoord == u_selectedCell)');
  });
});

describe('非標準表示モードでの点滅・ハイライト視認性シェーダー', () => {
  type Vec3 = [number, number, number];
  const clamp = (v: number, lo: number, hi: number): number => Math.min(hi, Math.max(lo, v));
  const smoothstep = (e0: number, e1: number, x: number): number => {
    const t = clamp((x - e0) / (e1 - e0), 0, 1);
    return t * t * (3 - 2 * t);
  };
  const mixScalar = (a: number, b: number, t: number): number => a + (b - a) * t;
  const mixVec3 = (a: Vec3, b: Vec3, t: number): Vec3 => [
    mixScalar(a[0], b[0], t),
    mixScalar(a[1], b[1], t),
    mixScalar(a[2], b[2], t),
  ];
  const luma = (c: Vec3): number => 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
  const colorDist = (a: Vec3, b: Vec3): number =>
    Math.hypot(a[0] - b[0], a[1] - b[1], a[2] - b[2]);

  /** シェーダーの注目勢力ハイライト内部色計算と同一の数式 */
  function evalFactionHighlight(color: Vec3, hlPulse: number): Vec3 {
    const hlLuma = luma(color);
    const brightFactor = smoothstep(0.45, 0.78, hlLuma);
    const hlBase = mixVec3(color, [color[0] * 0.58, color[1] * 0.58, color[2] * 0.58], brightFactor);
    const hlBoost = mixScalar(0.16 + 0.38 * hlPulse, 0.08 + 0.58 * hlPulse, brightFactor);
    return mixVec3(hlBase, [1.0, 0.99, 0.9], hlBoost);
  }

  /** シェーダーの戦争中勢力点滅色計算と同一の数式 */
  function evalWarPulse(
    color: Vec3,
    warPulse: number,
    overlayMode: number,
    isBorderCell: boolean
  ): Vec3 {
    const redness = clamp(color[0] - Math.max(color[1], color[2]), 0, 1);
    const redAdaptive = Math.max(overlayMode === 5 ? 1.0 : 0.0, smoothstep(0.25, 0.65, redness));
    const warSwing = mixVec3([0.36, 0.02, 0.06], [1.0, 0.48, 0.4], warPulse);
    const redStrength = isBorderCell ? 0.72 : 0.46;
    const baseStrength = isBorderCell ? 0.35 + 0.45 * warPulse : 0.08 + 0.14 * warPulse;
    const warNormalCol = mixVec3(color, [1.0, 0.12, 0.16], baseStrength);
    const warRedCol = mixVec3(color, warSwing, redStrength);
    return mixVec3(warNormalCol, warRedCol, redAdaptive);
  }

  it('輝度適応型ハイライト・低ズーム境界強調・赤系適応戦争点滅・選択セル点滅がシェーダーに定義されている', () => {
    expect(FRAGMENT_SHADER_SRC).toContain('float brightFactor = smoothstep(0.45, 0.78, hlLuma);');
    expect(FRAGMENT_SHADER_SRC).toContain('vec3 hlBase = mix(color, color * 0.58, brightFactor);');
    expect(FRAGMENT_SHADER_SRC).toContain(
      'float hlBoost = mix(0.16 + 0.38 * hlPulse, 0.08 + 0.58 * hlPulse, brightFactor);'
    );
    expect(FRAGMENT_SHADER_SRC).toContain(
      'float edgeWeight = onBorderEdge ? (0.72 + 0.24 * hlPulse) * borderZoomFade : 0.0;'
    );
    expect(FRAGMENT_SHADER_SRC).toContain(
      'float lowZoomWeight = (0.42 + 0.36 * hlPulse) * (1.0 - borderZoomFade);'
    );
    expect(FRAGMENT_SHADER_SRC).toContain('float hlBorderWeight = max(edgeWeight, lowZoomWeight);');
    expect(FRAGMENT_SHADER_SRC).toContain('(fmeta.a & 1u) != 0u ? samplePalette(fmeta.b) : vec3(0.42, 0.48, 0.58)');
    expect(FRAGMENT_SHADER_SRC).toContain('else if (u_overlayMode == 6)');
    expect(FRAGMENT_SHADER_SRC).toContain(
      '} else {\n          // 同盟モード・外交モードの「その他」と同じ灰色単色にする\n          color = vec3(0.42, 0.48, 0.58);\n        }'
    );
    expect(FRAGMENT_SHADER_SRC).toContain('else if (relation == 5u)');
    expect(FRAGMENT_SHADER_SRC).toContain('else if (relation == 6u)');
    expect(FRAGMENT_SHADER_SRC).toContain('else if (relation == 3u)');
    expect(FRAGMENT_SHADER_SRC).toContain('else if (u_overlayMode == 7)');
    expect(FRAGMENT_SHADER_SRC).toContain('if (u_showBorders == 1 && relation == 2u && u_overlayMode != 2 && u_overlayMode != 4 && u_overlayMode != 6 && u_overlayMode != 7)');
    expect(FRAGMENT_SHADER_SRC).toContain('else if (relation == 4u) {');
    expect(FRAGMENT_SHADER_SRC).toContain('color = vec3(0.92, 0.72, 0.18);');
    expect(FRAGMENT_SHADER_SRC).toContain('bool onInnerFactionBand =');
    expect(FRAGMENT_SHADER_SRC).toContain(
      'vec3 warBorderCol = mix(vec3(0.75, 0.08, 0.12), vec3(1.0, 0.52, 0.42), warPulse);'
    );
    expect(FRAGMENT_SHADER_SRC).toContain('float warBorderAlpha = max(warEdgeAlpha, warLowZoomAlpha);');
    expect(FRAGMENT_SHADER_SRC).toContain('float redness = clamp(color.r - max(color.g, color.b), 0.0, 1.0);');
    expect(FRAGMENT_SHADER_SRC).toContain(
      'float redAdaptive = max(u_overlayMode == 5 ? 1.0 : 0.0, smoothstep(0.25, 0.65, redness));'
    );
    expect(FRAGMENT_SHADER_SRC).toContain('vec3 warDark = vec3(0.36, 0.02, 0.06);');
    expect(FRAGMENT_SHADER_SRC).toContain('vec3 warBright = vec3(1.0, 0.48, 0.40);');
    expect(FRAGMENT_SHADER_SRC).toContain('float redStrength = isBorderCell ? 0.72 : 0.46;');
    expect(FRAGMENT_SHADER_SRC).toContain('vec3 selDark = mix(u_hoverAccent * 0.42, vec3(0.06, 0.09, 0.15), 0.45);');
    expect(FRAGMENT_SHADER_SRC).toContain('vec3 selBright = mix(u_hoverAccent, vec3(1.0, 0.99, 0.92), 0.65);');
    expect(FRAGMENT_SHADER_SRC).toContain(
      'vec3 selFillBase = mix(color, color * 0.68, smoothstep(0.45, 0.78, selLuma));'
    );
    expect(FRAGMENT_SHADER_SRC).toContain('color = mix(selFillBase, u_hoverAccent, 0.20 + 0.28 * selPulse);');
  });

  it('低〜中ズーム帯でも注目勢力の境界辺ハイライト重みが急落・逆転せず連続遷移する', () => {
    const evalBorderWeight = (zoom: number, hlPulse: number, onBorderEdge: boolean): number => {
      const borderZoomFade = smoothstep(0.55, 2.0, zoom);
      const edgeWeight = onBorderEdge ? (0.72 + 0.24 * hlPulse) * borderZoomFade : 0.0;
      const lowZoomWeight = (0.42 + 0.36 * hlPulse) * (1.0 - borderZoomFade);
      return Math.max(edgeWeight, lowZoomWeight);
    };

    for (const zoom of [0.55, 0.6, 0.8, 1.2, 1.6, 2.0]) {
      const edgeW = evalBorderWeight(zoom, 1, true);
      const innerW = evalBorderWeight(zoom, 1, false);
      expect(edgeW, `zoom=${zoom} で辺の重みが内側を下回らない`).toBeGreaterThanOrEqual(innerW);
      expect(edgeW, `zoom=${zoom} で辺の強調が急落しない`).toBeGreaterThanOrEqual(0.42);
    }
  });

  it('重ね塗り層数・開発度・中核/同化・外交・明色/暗色の全代表色で勢力ハイライトの点滅振幅が十分確保される', () => {
    const samples: Array<{ name: string; color: Vec3 }> = [
      { name: '重ね塗り1層(灰)', color: [0.42, 0.48, 0.58] },
      { name: '重ね塗り2層(緑)', color: [0.2, 0.72, 0.48] },
      { name: '重ね塗り中間(黄)', color: [0.96, 0.84, 0.2] },
      { name: '重ね塗り高層(橙)', color: [0.96, 0.4, 0.12] },
      { name: '重ね塗り最大(紅)', color: [0.9, 0.08, 0.36] },
      { name: '開発度1(灰)', color: [0.42, 0.48, 0.58] },
      { name: '開発度2(水色)', color: [0.18, 0.68, 0.96] },
      { name: '開発度3(緑)', color: [0.22, 0.78, 0.46] },
      { name: '開発度4(黄)', color: [0.98, 0.8, 0.18] },
      { name: '開発度5(赤橙)', color: [0.98, 0.32, 0.16] },
      { name: '中核(金)', color: [0.95, 0.86, 0.35] },
      { name: '同化中(水)', color: [0.35, 0.9, 1.0] },
      { name: '外交・自勢力(緑)', color: [0.16, 0.78, 0.52] },
      { name: '外交・同盟国(青)', color: [0.23, 0.55, 1.0] },
      { name: '外交・停戦中(黄)', color: [0.92, 0.72, 0.18] },
      { name: '外交・戦争中(赤)', color: [0.92, 0.18, 0.24] },
      { name: '外交・その他(灰)', color: [0.42, 0.48, 0.58] },
      { name: '標準・暗色', color: [0.1, 0.15, 0.25] },
      { name: '標準・白系', color: [0.95, 0.95, 0.95] },
    ];

    for (const s of samples) {
      const low = evalFactionHighlight(s.color, 0);
      const high = evalFactionHighlight(s.color, 1);
      const lumaDiff = Math.abs(luma(high) - luma(low));
      expect(lumaDiff, `${s.name} の点滅輝度振幅`).toBeGreaterThanOrEqual(0.19);
    }
  });

  it('シェーダーが開発度1〜5の離散色・0フォールバック・1層灰色と2層以上分離の定義を持つ', () => {
    expect(FRAGMENT_SHADER_SRC).toContain('if (layers <= 1u)');
    expect(FRAGMENT_SHADER_SRC).toContain('if (dev <= 1u)');
    expect(FRAGMENT_SHADER_SRC).toContain('if (dev == 2u)');
    expect(FRAGMENT_SHADER_SRC).toContain('if (dev == 3u)');
    expect(FRAGMENT_SHADER_SRC).toContain('if (dev == 4u)');
    expect(FRAGMENT_SHADER_SRC).toContain('return vec3(0.42, 0.48, 0.58);');
    expect(FRAGMENT_SHADER_SRC).toContain('return vec3(0.18, 0.68, 0.96);');
    expect(FRAGMENT_SHADER_SRC).toContain('return vec3(0.22, 0.78, 0.46);');
    expect(FRAGMENT_SHADER_SRC).toContain('return vec3(0.98, 0.80, 0.18);');
    expect(FRAGMENT_SHADER_SRC).toContain('return vec3(0.98, 0.32, 0.16);');
  });

  it('外交モード・通常赤系セルでは戦争点滅の振幅が確保され、重ね塗りモードでは国境線点滅で振幅が確保される', () => {
    const diplomacyWarLow = evalWarPulse([0.92, 0.18, 0.24], 0, 5, false);
    const diplomacyWarHigh = evalWarPulse([0.92, 0.18, 0.24], 1, 5, false);
    expect(colorDist(diplomacyWarLow, diplomacyWarHigh)).toBeGreaterThanOrEqual(0.35);

    const normalRedLow = evalWarPulse([0.9, 0.08, 0.36], 0, 0, false);
    const normalRedHigh = evalWarPulse([0.9, 0.08, 0.36], 1, 0, false);
    expect(colorDist(normalRedLow, normalRedHigh)).toBeGreaterThanOrEqual(0.3);

    // 重ね塗りモードでは国境線自体の脈動色（暗赤↔明赤）で戦争中を表現する
    const warBorderLow = mixVec3([0.75, 0.08, 0.12], [1.0, 0.52, 0.42], 0);
    const warBorderHigh = mixVec3([0.75, 0.08, 0.12], [1.0, 0.52, 0.42], 1);
    expect(colorDist(warBorderLow, warBorderHigh)).toBeGreaterThanOrEqual(0.5);
  });

  it('低〜中ズーム帯でも重ね塗りモードの戦争国境線重みが急落・逆転せず連続遷移する', () => {
    const evalWarBorderAlpha = (zoom: number, warPulse: number, onBorderEdge: boolean): number => {
      const borderZoomFade = smoothstep(0.55, 2.0, zoom);
      const warEdgeAlpha = onBorderEdge ? (0.78 + 0.18 * warPulse) * borderZoomFade : 0.0;
      const warLowZoomAlpha = (0.30 + 0.25 * warPulse) * (1.0 - borderZoomFade);
      return Math.max(warEdgeAlpha, warLowZoomAlpha);
    };

    for (const zoom of [0.55, 0.58, 0.8, 1.2, 1.6, 2.0]) {
      const edgeW = evalWarBorderAlpha(zoom, 1, true);
      const innerW = evalWarBorderAlpha(zoom, 1, false);
      expect(edgeW, `zoom=${zoom} で辺の重みが内側を下回らない`).toBeGreaterThanOrEqual(innerW);
      expect(edgeW, `zoom=${zoom} で辺の戦争強調が急落しない`).toBeGreaterThanOrEqual(0.34);
    }
  });
});

it('標準・勢力色の遠景では画面上の隣接点を比較して国境を補完する', () => {
  expect(FRAGMENT_SHADER_SRC).toContain('borderZoomFade < 1.0 && u_overlayMode <= 1');
  expect(FRAGMENT_SHADER_SRC).toContain('float stepSize = 1.0 / u_zoom');
  expect(FRAGMENT_SHADER_SRC).toContain('east != fid && east != SEA_FACTION_ID');
  expect(FRAGMENT_SHADER_SRC).toContain('south != fid && south != SEA_FACTION_ID');
});

/** GLSLソースから指定キーワード直後の { ... } ブロックを波括弧のネストを考慮して抽出する */
function extractBracedBlock(src: string, marker: string): string {
  const start = src.indexOf(marker);
  if (start < 0) throw new Error(`marker not found: ${marker}`);
  const open = src.indexOf('{', start);
  if (open < 0) throw new Error(`opening brace not found after: ${marker}`);
  let depth = 0;
  for (let i = open; i < src.length; i++) {
    if (src[i] === '{') depth++;
    else if (src[i] === '}') {
      depth--;
      if (depth === 0) return src.slice(open, i + 1);
    }
  }
  throw new Error(`closing brace not found for: ${marker}`);
}

it('u_showBorders == 0 で通常・遠景・ヒートマップの国境色と敵対点滅を抑止し、別系統の演出は維持する', () => {
  expect(FRAGMENT_SHADER_SRC).toContain('uniform int u_showBorders;');
  expect(FRAGMENT_SHADER_SRC).toContain(
    'float warPulse = (u_showBorders == 1 && relation == 2u) ? (0.5 + 0.5 * sin(u_time * 6.0)) : 0.0;'
  );
  expect(FRAGMENT_SHADER_SRC).toContain(
    'if (u_showBorders == 1 && relation == 2u && u_overlayMode != 2 && u_overlayMode != 4 && u_overlayMode != 6 && u_overlayMode != 7)'
  );

  // 波括弧対応でガードブロック全体を抽出し、4つの国境描画経路がすべて内側にあることを確認する
  const borderGuard = extractBracedBlock(FRAGMENT_SHADER_SRC, 'if (u_showBorders == 1) {');
  expect(borderGuard).toContain('bool onInnerFactionBand =');
  expect(borderGuard).toContain('vec3 warBorderCol =');
  expect(borderGuard).toContain('vec3 borderCol =');
  expect(borderGuard).toContain('if (borderZoomFade < 1.0 && u_overlayMode <= 1)');
  expect(borderGuard).toContain('bool frontier =');
  expect(borderGuard).toContain('vec3 ink =');

  // 領土波紋・勢力注目点滅・選択セル点滅・中核印は国境ガードの外側で維持される
  expect(borderGuard).not.toContain('u_territoryWave');
  expect(borderGuard).not.toContain('u_highlightFaction');
  expect(borderGuard).not.toContain('isSelectedHighlight');
  expect(borderGuard).not.toContain('u_showCoreMarker');
  expect(FRAGMENT_SHADER_SRC).toContain('if (u_territoryWave.x > 0.0)');
  expect(FRAGMENT_SHADER_SRC).toContain('if (u_highlightFaction > 0u && fid == u_highlightFaction)');
  expect(FRAGMENT_SHADER_SRC).toContain('bool isSelectedHighlight = terrain == 1u && cellCoord == u_selectedCell;');
});
