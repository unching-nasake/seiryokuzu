/** ホイール／トラックパッド入力からカメラズーム倍率を算出する（水平スワイプ等は null） */
export function computeWheelZoomFactor(
  deltaY: number,
  deltaMode: number,
  ctrlKey: boolean
): number | null {
  if (!Number.isFinite(deltaY) || deltaY === 0) {
    return null;
  }
  const scale = deltaMode === 1 ? 16 : deltaMode === 2 ? 100 : 1;
  const normalized = deltaY * scale;
  const clamped = Math.max(-180, Math.min(180, normalized));
  // 通常のマウスホイール 1 ノッチ(±100px) ≒ 1.18 倍を維持しつつトラックパッドの微細入力とピンチを滑らかにする
  const sensitivity = ctrlKey ? 0.005 : 0.00165;
  return Math.exp(-clamped * sensitivity);
}
