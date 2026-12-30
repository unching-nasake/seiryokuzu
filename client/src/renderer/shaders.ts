import {
  DEV_HEATMAP_COLORS,
  HEATMAP_GRAY_RGB,
  type HeatmapRgb,
  LAYER_HEATMAP_STOPS,
} from '../shared/layerHeatmap';

function glslVec3(rgb: HeatmapRgb): string {
  return `vec3(${rgb[0].toFixed(2)}, ${rgb[1].toFixed(2)}, ${rgb[2].toFixed(2)})`;
}

// WebGL2 バーテックスシェーダー（フルスクリーンクワッド）
export const VERTEX_SHADER_SRC = `#version 300 es
precision highp float;

const vec2 POS[4] = vec2[4](
  vec2(-1.0, -1.0),
  vec2( 1.0, -1.0),
  vec2(-1.0,  1.0),
  vec2( 1.0,  1.0)
);

void main() {
  gl_Position = vec4(POS[gl_VertexID], 0.0, 1.0);
}
`;

// WebGL2 フラグメントシェーダー（可変長方形マップサイズ対応）
// 国境線強調・戦争中勢力点滅・オーバーレイ切替・ズーム時グリッド線・ホバー枠をすべてGPU並列描画
export const FRAGMENT_SHADER_SRC = `#version 300 es
precision highp float;
precision highp usampler2D;
precision highp sampler2D;

out vec4 fragColor;

uniform usampler2D u_boardTex;    // boardWidth x boardHeight RGBA8UI (R: colorId, G: layers|state4<<4, BA: factionId / 0xFFFF=海)
uniform usampler2D u_factionTex;  // 256x256 RGBA8UI (R: relation 0=他/1=自/2=戦争/3=同盟/4=停戦, G: 勢力色, B: 同盟色, A: 加盟フラグ)
uniform sampler2D u_paletteTex;   // 256x1 RGBA8 パレット
uniform usampler2D u_devTex;      // boardWidth x boardHeight R8UI (開発度 0..255。タイムラプス単体版は1x1ダミー0)

uniform vec2 u_resolution;        // キャンバス解像度 (CSS px)
uniform vec2 u_drawingBufferSize; // 描画バックバッファ解像度 (物理 px)
uniform vec2 u_camOffset;         // カメラ中心の盤面座標 (0..boardSize)
uniform float u_zoom;             // 1盤面セルあたりの画面ピクセル数
uniform float u_time;             // 経過秒数（点滅アニメーション用）
uniform int u_overlayMode;        // 0:通常, 1:勢力カラー, 2:層数ヒートマップ, 3:中核/同化/旧中核, 4:同盟, 5:外交, 6:保護国, 7:開発度ヒートマップ
uniform int u_showCoreMarker;     // 1: 中核マスの右上印を表示, 0: 非表示
uniform int u_showBorders;        // 1: 国境色・敵対点滅を表示, 0: 非表示
uniform bool u_exportMap; // 保存用は中立視点で上端から読み出す
uniform int u_showGrid;           // 1: ズーム時に陸マスグリッド線を表示, 0: 非表示
uniform ivec2 u_hoverCell;        // ホバー中セル座標（範囲外は -1,-1）
uniform ivec2 u_selectedCell;     // 選択中セル座標（範囲外は -1,-1）
uniform vec3 u_territoryWave;
uniform uint u_highlightFaction;  // 点滅ハイライト中の勢力ID（0は無効）
uniform vec3 u_hoverAccent;       // ホバー・選択マスの強調アクセント色
uniform ivec2 u_boardSize;        // 盤面サイズ (width, height)
uniform int u_maxLayers;          // 重ね塗り最大層数
uniform int u_maxDevelopment;     // マス開発度の最大値
uniform int u_assimilationReq;    // 自然中核化に必要なTick数

const vec3 SEA_COLOR = vec3(0.0706, 0.1373, 0.2196);       // #122338
const vec3 SEA_DEEP  = vec3(0.0550, 0.1100, 0.1800);
const vec3 LAND_BASE = vec3(0.8200, 0.7960, 0.7350);       // 和紙・枯山水砂色
const vec3 LAND_ALT  = vec3(0.7950, 0.7700, 0.7100);

const uint SEA_FACTION_ID = 65535u;

vec3 samplePalette(uint cid) {
  return texelFetch(u_paletteTex, ivec2(int(cid & 255u), 0), 0).rgb;
}

uvec4 sampleBoard(ivec2 p) {
  if (p.x < 0 || p.y < 0 || p.x >= u_boardSize.x || p.y >= u_boardSize.y) {
    // 盤面外は海センチネル (factionId = 0xFFFF)
    return uvec4(0u, 0u, 255u, 255u);
  }
  return texelFetch(u_boardTex, p, 0);
}

uint extractFaction(uvec4 c) {
  return c.b | (c.a << 8u);
}

uvec4 sampleFactionMeta(uint fid) {
  ivec2 coord = ivec2(int(fid & 255u), int((fid >> 8u) & 255u));
  return texelFetch(u_factionTex, coord, 0);
}

vec3 layerHeatmap(uint layers) {
  if (layers <= 1u) {
    return ${glslVec3(HEATMAP_GRAY_RGB)};
  }
  // 16層以上の設定時は packCellToRgba8ui 側で 1層=1, 2層以上=2..15 へ量子化されているため、2..min(15.0, u_maxLayers) で割合を復元する
  float t = clamp(float(layers - 1u) / max(1.0, min(15.0, float(u_maxLayers)) - 1.0), 0.0, 1.0);
  if (t < 0.33) {
    return mix(${glslVec3(LAYER_HEATMAP_STOPS.low)}, ${glslVec3(LAYER_HEATMAP_STOPS.midLow)}, t / 0.33);
  } else if (t < 0.66) {
    return mix(${glslVec3(LAYER_HEATMAP_STOPS.midLow)}, ${glslVec3(LAYER_HEATMAP_STOPS.midHigh)}, (t - 0.33) / 0.33);
  } else {
    return mix(${glslVec3(LAYER_HEATMAP_STOPS.midHigh)}, ${glslVec3(LAYER_HEATMAP_STOPS.high)}, (t - 0.66) / 0.34);
  }
}

uint sampleDev(ivec2 p) {
  ivec2 sz = textureSize(u_devTex, 0);
  if (sz.x <= 1 && sz.y <= 1) {
    return 0u;
  }
  if (p.x < 0 || p.y < 0 || p.x >= sz.x || p.y >= sz.y) {
    return 0u;
  }
  return texelFetch(u_devTex, p, 0).r;
}

vec3 devHeatmap(uint dev) {
  if (dev <= 1u) {
    return ${glslVec3(DEV_HEATMAP_COLORS[1])};
  }
  if (dev == 2u) {
    return ${glslVec3(DEV_HEATMAP_COLORS[2])};
  }
  if (dev == 3u) {
    return ${glslVec3(DEV_HEATMAP_COLORS[3])};
  }
  if (dev == 4u) {
    return ${glslVec3(DEV_HEATMAP_COLORS[4])};
  }
  return ${glslVec3(DEV_HEATMAP_COLORS[5])};
}

vec2 fragToBoardPos(vec2 fragCoord) {
  vec2 uv = vec2(
    fragCoord.x / u_drawingBufferSize.x,
    1.0 - fragCoord.y / u_drawingBufferSize.y
  );
  vec2 screenPx = uv * u_resolution;
  return u_camOffset + (screenPx - u_resolution * 0.5) / u_zoom;
}

void main() {
  vec2 fBoardSize = vec2(u_boardSize);
  vec2 pixel = gl_FragCoord.xy;
  if (u_exportMap) pixel.y = u_drawingBufferSize.y - pixel.y;
  vec2 boardPos = fragToBoardPos(pixel);

  // 盤面外は深い海色
  if (boardPos.x < 0.0 || boardPos.y < 0.0 || boardPos.x >= fBoardSize.x || boardPos.y >= fBoardSize.y) {
    fragColor = vec4(SEA_DEEP, 1.0);
    return;
  }

  ivec2 cellCoord = ivec2(floor(boardPos));
  vec2 sub = fract(boardPos);

  uvec4 cell = sampleBoard(cellCoord);
  uint rawFid = extractFaction(cell);
  uint terrain = rawFid == SEA_FACTION_ID ? 0u : 1u;
  uint fid = terrain == 1u ? rawFid : 0u;
  uint colorId = cell.r;
  uint layers = cell.g & 15u;
  // state4: 0=通常, 1..6=同化進行, 7=旧中核, 8..13=旧中核+同化進行, 14=中核, 15=中核+旧中核
  uint state4 = (cell.g >> 4u) & 15u;
  uint isCore = state4 >= 14u ? 1u : 0u;
  uint hasOldCore = ((state4 >= 7u && state4 <= 13u) || state4 == 15u) ? 1u : 0u;
  uint assimilation = state4 <= 6u ? state4 : (state4 <= 13u ? state4 - 7u : 0u);

  // 陸マス判定や国境線・グリッド線・選択枠の描画で共有する状態
  vec3 color;
  bool onBorderEdge = false;

  if (terrain == 0u) {
    // 海マス描画（沿岸シェーディング付き）
    uint nearLand =
      (extractFaction(sampleBoard(cellCoord + ivec2(-1, 0))) != SEA_FACTION_ID ? 1u : 0u) |
      (extractFaction(sampleBoard(cellCoord + ivec2( 1, 0))) != SEA_FACTION_ID ? 1u : 0u) |
      (extractFaction(sampleBoard(cellCoord + ivec2( 0,-1))) != SEA_FACTION_ID ? 1u : 0u) |
      (extractFaction(sampleBoard(cellCoord + ivec2( 0, 1))) != SEA_FACTION_ID ? 1u : 0u);
    // 静かな波紋は世界座標に固定し、遠景のちらつきを抑える。
    float ripple = sin(boardPos.y * 1.3 + sin(boardPos.x * 0.37 + boardPos.y * 0.2));
    color = mix(SEA_COLOR, vec3(0.11, 0.22, 0.34), float(nearLand) * 0.45);
    color += vec3(0.009, 0.016, 0.020) * smoothstep(0.88, 1.0, ripple) * smoothstep(0.9, 3.0, u_zoom);
  } else {
    uvec4 fmeta = fid > 0u ? sampleFactionMeta(fid) : uvec4(0u);
    uint relation = u_exportMap ? 0u : fmeta.r;
    uint factionColorId = fmeta.g;

    if (fid == 0u) {
      float checker = float((cellCoord.x + cellCoord.y) & 1);
      color = mix(LAND_BASE, LAND_ALT, checker * 0.45);
      vec2 grain = floor(boardPos * vec2(2.0, 5.0));
      float fiber = fract(52.982 * fract(dot(grain, vec2(0.06711, 0.00584))));
      color += (fiber - 0.5) * 0.026 * smoothstep(3.0, 8.0, u_zoom);
    } else {
      if (u_overlayMode == 0) {
        color = samplePalette(colorId);
      } else if (u_overlayMode == 1) {
        color = samplePalette(factionColorId);
      } else if (u_overlayMode == 2) {
        color = layerHeatmap(layers);
      } else if (u_overlayMode == 3) {
        vec3 base = samplePalette(factionColorId) * 0.45 + vec3(0.12);
        if (isCore == 1u) {
          color = mix(samplePalette(factionColorId), vec3(1.0, 0.88, 0.30), 0.48);
        } else if (assimilation > 0u) {
          // 7Tick以上の設定時は packCellToRgba8ui 側で 1..6 へ量子化されているため、min(6.0, u_assimilationReq) で割合を復元する
          float p = clamp(float(assimilation) / max(1.0, min(6.0, float(u_assimilationReq))), 0.0, 1.0);
          color = mix(base, vec3(0.35, 0.90, 1.0), 0.25 + 0.55 * p);
        } else {
          color = base;
        }
      } else if (u_overlayMode == 4) {
        color = (fmeta.a & 1u) != 0u ? samplePalette(fmeta.b) : vec3(0.42, 0.48, 0.58);
      } else if (u_overlayMode == 6) {
        bool isSuzerain = (fmeta.a & 2u) != 0u;
        bool isProtectorate = (fmeta.a & 4u) != 0u;
        if (isProtectorate) {
          vec3 suzCol = samplePalette(fmeta.b);
          vec3 ownCol = samplePalette(factionColorId);
          int stripe = (cellCoord.x + cellCoord.y) & 3;
          color = stripe < 2 ? suzCol : mix(suzCol * 0.42, ownCol, 0.45);
        } else if (isSuzerain) {
          color = samplePalette(factionColorId);
        } else {
          // 同盟モード・外交モードの「その他」と同じ灰色単色にする
          color = vec3(0.42, 0.48, 0.58);
        }
      } else if (u_overlayMode == -1) {
        // 開発度正本の再取得中は全レベルと区別して無彩色にする。
        color = vec3(0.48);
      } else if (u_overlayMode == 7) {
        // 領有マスの開発度は仕様上1以上。未受信・遅延時の0も初期値1として描画する
        color = devHeatmap(max(1u, sampleDev(cellCoord)));
      } else {
        if (relation == 1u) {
          color = vec3(0.16, 0.78, 0.52);
        } else if (relation == 2u) {
          color = vec3(0.92, 0.18, 0.24);
        } else if (relation == 3u) {
          color = vec3(0.23, 0.55, 1.0);
        } else if (relation == 4u) {
          color = vec3(0.92, 0.72, 0.18);
        } else if (relation == 5u) {
          color = vec3(0.66, 0.36, 0.96);
        } else if (relation == 6u) {
          color = vec3(0.12, 0.80, 0.88);
        } else {
          color = vec3(0.42, 0.48, 0.58);
        }
      }
    }

    // 旧中核地履歴は中立化された空き地にも残るため fid == 0u の外側でハイライトする
    if (u_overlayMode == 3 && hasOldCore == 1u) {
      float pulse = 0.5 + 0.5 * sin(u_time * 4.0);
      color = mix(color, vec3(0.85, 0.30, 1.0), 0.35 + 0.25 * pulse);
    }

    // 国境線判定（上下左右4近傍の factionId 比較）
    if (fid > 0u) {
      uint fLeft  = extractFaction(sampleBoard(cellCoord + ivec2(-1, 0)));
      uint fRight = extractFaction(sampleBoard(cellCoord + ivec2( 1, 0)));
      uint fUp    = extractFaction(sampleBoard(cellCoord + ivec2( 0,-1)));
      uint fDown  = extractFaction(sampleBoard(cellCoord + ivec2( 0, 1)));

      bool isBorderCell = (fLeft != fid) || (fRight != fid) || (fUp != fid) || (fDown != fid);
      float warPulse = (u_showBorders == 1 && relation == 2u) ? (0.5 + 0.5 * sin(u_time * 6.0)) : 0.0;

      // 重ね塗り・同盟・保護国・開発度モードでは色分けを見やすく保つためセル内部の戦争点滅を行わない
      if (u_showBorders == 1 && relation == 2u && u_overlayMode != 2 && u_overlayMode != 4 && u_overlayMode != 6 && u_overlayMode != 7) {
        float redness = clamp(color.r - max(color.g, color.b), 0.0, 1.0);
        float redAdaptive = max(u_overlayMode == 5 ? 1.0 : 0.0, smoothstep(0.25, 0.65, redness));
        vec3 warDark = vec3(0.36, 0.02, 0.06);
        vec3 warBright = vec3(1.0, 0.48, 0.40);
        vec3 warSwing = mix(warDark, warBright, warPulse);
        float redStrength = isBorderCell ? 0.72 : 0.46;
        float baseStrength = isBorderCell ? (0.35 + 0.45 * warPulse) : (0.08 + 0.14 * warPulse);
        vec3 warNormalCol = mix(color, vec3(1.0, 0.12, 0.16), baseStrength);
        vec3 warRedCol = mix(color, warSwing, redStrength);
        color = mix(warNormalCol, warRedCol, redAdaptive);
      }

      // ズームアウト時のエイリアシング・黒潰れ対策として国境線強度を滑らかに減衰
      float borderZoomFade = smoothstep(0.55, 2.0, u_zoom);
      float edgeThickness = clamp(1.35 / max(u_zoom, 0.5), 0.10, 0.38);
      onBorderEdge =
        (fLeft  != fid && sub.x < edgeThickness) ||
        (fRight != fid && sub.x > 1.0 - edgeThickness) ||
        (fUp    != fid && sub.y < edgeThickness) ||
        (fDown  != fid && sub.y > 1.0 - edgeThickness);

      if (u_showBorders == 1) {
        // 重ね塗り・開発度モードでは国境線のすぐ内側に勢力カラーの細帯を描画し、所属勢力を識別可能にする
        if ((u_overlayMode == 2 || u_overlayMode == 7) && isBorderCell && !onBorderEdge && borderZoomFade > 0.001) {
          float innerBandEnd = min(0.46, edgeThickness + clamp(1.7 / max(u_zoom, 0.5), 0.08, 0.18));
          bool onInnerFactionBand =
            (fLeft  != fid && sub.x < innerBandEnd) ||
            (fRight != fid && sub.x > 1.0 - innerBandEnd) ||
            (fUp    != fid && sub.y < innerBandEnd) ||
            (fDown  != fid && sub.y > 1.0 - innerBandEnd);
          if (onInnerFactionBand) {
            vec3 factionCol = samplePalette(factionColorId);
            color = mix(color, factionCol, 0.82 * borderZoomFade);
          }
        }

        if ((u_overlayMode == 2 || u_overlayMode == 7) && relation == 2u) {
          if (isBorderCell) {
            vec3 warBorderCol = mix(vec3(0.75, 0.08, 0.12), vec3(1.0, 0.52, 0.42), warPulse);
            // 高ズームの辺強調と低ズーム俯瞰時の境界セル補完を最大値で滑らかに合成
            float warEdgeAlpha = onBorderEdge ? (0.78 + 0.18 * warPulse) * borderZoomFade : 0.0;
            float warLowZoomAlpha = (0.30 + 0.25 * warPulse) * (1.0 - borderZoomFade);
            float warBorderAlpha = max(warEdgeAlpha, warLowZoomAlpha);
            if (warBorderAlpha > 0.001) {
              color = mix(color, warBorderCol, warBorderAlpha);
            }
          }
        } else if (onBorderEdge && borderZoomFade > 0.001) {
          vec3 borderCol = relation == 2u
            ? vec3(1.0, 0.25, 0.20)
            : (relation == 1u ? vec3(0.98, 0.96, 0.72) : vec3(0.08, 0.10, 0.14));
          color = mix(color, borderCol, 0.78 * borderZoomFade);
        }

        // セルが画素より小さくても、隣の画面上の点と所有者が異なる場所に輪郭を残す。
        if (borderZoomFade < 1.0 && u_overlayMode <= 1) {
          float stepSize = 1.0 / u_zoom;
          uint east = extractFaction(sampleBoard(ivec2(floor(boardPos + vec2(stepSize, 0.0)))));
          uint south = extractFaction(sampleBoard(ivec2(floor(boardPos + vec2(0.0, stepSize)))));
          bool frontier = (east != fid && east != SEA_FACTION_ID) || (south != fid && south != SEA_FACTION_ID);
          if (frontier) {
            vec3 ink = relation == 1u ? vec3(1.0, 0.88, 0.45)
              : relation == 2u ? vec3(1.0, 0.40, 0.20) : vec3(0.05, 0.08, 0.14);
            float weight = relation == 2u ? 0.62 + 0.25 * warPulse : (relation == 1u ? 0.72 : 0.46);
            color = mix(color, ink, weight * (1.0 - borderZoomFade));
          }
        }
      }

      // 注目勢力（ホバー・タップ対象）の点滅ハイライト
      if (u_territoryWave.x > 0.0) {
        uint a = uint(u_territoryWave.x);
        uint b = uint(u_territoryWave.y);
        uint other = fid == a ? b : a;
        bool sharedEdge = fLeft == other || fRight == other || fUp == other || fDown == other;
        if ((b == 0u && fid == a) || (b != 0u && (fid == a || fid == b) && sharedEdge)) {
          float phase = dot(vec2(cellCoord) / fBoardSize, vec2(0.5)) * 3.0 - u_territoryWave.z * 4.0;
          float light = (0.5 + 0.5 * cos(phase * 6.283185)) * sin(u_territoryWave.z * 3.14159);
          color = mix(color, b == 0u ? vec3(1.0,0.88,0.36) : vec3(1.0), light * 0.88);
        }
      }
      if (u_highlightFaction > 0u && fid == u_highlightFaction) {
        float hlPulse = 0.5 + 0.5 * sin(u_time * 7.5);
        float hlLuma = dot(color, vec3(0.2126, 0.7152, 0.0722));
        float brightFactor = smoothstep(0.45, 0.78, hlLuma);
        // 高輝度背景（重ね塗りヒートマップの黄・緑、中核の金など）でも点滅が埋もれないよう暗転ベースを混ぜる
        vec3 hlBase = mix(color, color * 0.58, brightFactor);
        float hlBoost = mix(0.16 + 0.38 * hlPulse, 0.08 + 0.58 * hlPulse, brightFactor);
        color = mix(hlBase, vec3(1.0, 0.99, 0.90), hlBoost);

        if (isBorderCell) {
          vec3 hlBorderCol = mix(vec3(0.08, 0.11, 0.18), vec3(1.0, 0.99, 0.74), 0.25 + 0.75 * hlPulse);
          // 高ズームの辺強調と低ズーム（全体俯瞰）の境界セル全体強調を最大値で滑らかに合成
          float edgeWeight = onBorderEdge ? (0.72 + 0.24 * hlPulse) * borderZoomFade : 0.0;
          float lowZoomWeight = (0.42 + 0.36 * hlPulse) * (1.0 - borderZoomFade);
          float hlBorderWeight = max(edgeWeight, lowZoomWeight);
          if (hlBorderWeight > 0.001) {
            color = mix(color, hlBorderCol, hlBorderWeight);
          }
        }
      }

      if (u_showCoreMarker == 1 && isCore == 1u && u_zoom >= 8.0) {
        bool cornerDot = (sub.x > 0.72 && sub.y < 0.28);
        if (cornerDot) {
          color = mix(color, vec3(1.0, 0.92, 0.45), 0.75);
        }
      }
    }
  }

  // ズーム時のセルグリッド線描画（陸マスのみ・国境線表示中の国境線上は除外・隣接物理ピクセル境界で厳密に1px描画）
  if (u_showGrid == 1 && terrain == 1u && !(u_showBorders == 1 && onBorderEdge) && u_zoom >= 10.0) {
    ivec2 leftCell = ivec2(floor(fragToBoardPos(pixel + vec2(-1.0, 0.0))));
    ivec2 upCell   = ivec2(floor(fragToBoardPos(pixel + vec2( 0.0, 1.0))));
    if (leftCell.x != cellCoord.x || upCell.y != cellCoord.y) {
      float fade = smoothstep(10.0, 22.0, u_zoom);
      float luma = dot(color, vec3(0.2126, 0.7152, 0.0722));
      bool isDarkCell = luma < 0.35;
      vec3 gridCol = isDarkCell ? vec3(0.92, 0.95, 1.0) : vec3(0.05, 0.08, 0.12);
      float alpha = fade * (isDarkCell ? 0.16 : 0.18);
      color = mix(color, gridCol, alpha);
    }
  }

  // 選択中セルの強調点滅ハイライト（スマホタップ選択・確認対象、海マスは非表示）
  bool isSelectedHighlight = terrain == 1u && cellCoord == u_selectedCell;
  if (isSelectedHighlight) {
    float selPulse = 0.5 + 0.5 * sin(u_time * 9.0);
    float selLuma = dot(color, vec3(0.2126, 0.7152, 0.0722));
    float sfw = clamp(2.5 / max(u_zoom, 0.8), 0.14, 0.34);
    vec3 selDark = mix(u_hoverAccent * 0.42, vec3(0.06, 0.09, 0.15), 0.45);
    vec3 selBright = mix(u_hoverAccent, vec3(1.0, 0.99, 0.92), 0.65);
    vec3 selEdge = mix(selDark, selBright, 0.25 + 0.75 * selPulse);
    if (sub.x < sfw || sub.x > 1.0 - sfw || sub.y < sfw || sub.y > 1.0 - sfw) {
      color = selEdge;
    } else {
      vec3 selFillBase = mix(color, color * 0.68, smoothstep(0.45, 0.78, selLuma));
      color = mix(selFillBase, u_hoverAccent, 0.20 + 0.28 * selPulse);
    }
  }

  // ホバーセルハイライト枠（操作種別カラー・静止強調枠）
  if (cellCoord == u_hoverCell && !isSelectedHighlight) {
    float fw = clamp(2.2 / max(u_zoom, 1.0), 0.10, 0.28);
    vec3 hovEdge = mix(u_hoverAccent, vec3(1.0, 0.99, 0.92), 0.60);
    if (sub.x < fw || sub.x > 1.0 - fw || sub.y < fw || sub.y > 1.0 - fw) {
      color = hovEdge;
    } else {
      color = mix(color, u_hoverAccent, 0.20);
    }
  }

  fragColor = vec4(color, 1.0);
}
`;
