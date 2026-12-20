use super::noise::{lerp, smoothstep};
use super::MIN_LAND_BODY_EFF_R;
use rand::{rngs::StdRng, seq::SliceRandom, Rng};
use std::f64::consts::TAU;

/// 大陸・島それぞれの有機的ボディ定義（正規化座標 0..1）
#[derive(Clone, Debug)]
pub(super) struct LandBody {
    cx: f64,
    cy: f64,
    pub(super) radius: f64,
    /// 面積保存のための軸スケール (scale_x * scale_y == 1.0)
    pub(super) scale_x: f64,
    pub(super) scale_y: f64,
    cos_rot: f64,
    sin_rot: f64,
    /// 角度方向の有機的輪郭歪み（半島・入り江を形成）
    harmonics: [(f64, f64, f64); 3], // (freq, amp, phase)
    weight: f64,
}

impl LandBody {
    /// 陸塊パラメータと面積保存スケールを事前計算して構築する
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        cx: f64,
        cy: f64,
        radius: f64,
        aspect: f64,
        angle: f64,
        harmonics: [(f64, f64, f64); 3],
        weight: f64,
    ) -> Self {
        let scale_y = aspect.sqrt();
        let scale_x = 1.0 / scale_y;
        Self {
            cx,
            cy,
            radius,
            scale_x,
            scale_y,
            cos_rot: angle.cos(),
            sin_rot: angle.sin(),
            harmonics,
            weight,
        }
    }

    /// 遠方でも定数プラトーにならず C1 連続で単調減衰するフォールオフ関数
    #[inline]
    fn falloff(d: f64) -> f64 {
        if d <= 1.2 {
            1.0 - d * d
        } else {
            -0.44 - 2.4 * (d - 1.2)
        }
    }

    /// 指定座標におけるこの陸塊からの寄与値（厳密評価）
    #[inline]
    pub(super) fn evaluate(&self, nx: f64, ny: f64) -> f64 {
        let dx = nx - self.cx;
        let dy = ny - self.cy;
        let rx = (dx * self.cos_rot + dy * self.sin_rot) * self.scale_x;
        let ry = (-dx * self.sin_rot + dy * self.cos_rot) * self.scale_y;
        let dist = (rx * rx + ry * ry).sqrt();
        let angle = ry.atan2(rx);

        let mut rad_mod = 1.0;
        for &(freq, amp, phase) in &self.harmonics {
            rad_mod += amp * (angle * freq + phase).sin();
        }
        let eff_r = (self.radius * rad_mod.clamp(0.55, 1.50)).max(MIN_LAND_BODY_EFF_R);
        let d = dist / eff_r;
        self.weight * Self::falloff(d)
    }

    /// 指定ワールド角度方向における海岸線の概算半径を返す
    pub(super) fn radius_at_world_angle(&self, theta: f64) -> f64 {
        let ux = theta.cos();
        let uy = theta.sin();
        let lx = (ux * self.cos_rot + uy * self.sin_rot) * self.scale_x;
        let ly = (-ux * self.sin_rot + uy * self.cos_rot) * self.scale_y;
        let local_scale = (lx * lx + ly * ly).sqrt().max(1e-6);
        let local_angle = ly.atan2(lx);
        let mut rad_mod = 1.0;
        for &(freq, amp, phase) in &self.harmonics {
            rad_mod += amp * (local_angle * freq + phase).sin();
        }
        (self.radius * rad_mod.clamp(0.55, 1.50)) / local_scale
    }
}

/// 2次ベジェ曲線を 5点（4線分）に事前サンプリングした曲線ポリライン
#[derive(Clone, Debug)]
pub(super) struct CurvePolyline {
    /// 各線分: (ax, ay, vx, vy, inv_len_sq, seg_len, cum_len)
    segs: [(f64, f64, f64, f64, f64, f64, f64); 4],
    total_len: f64,
    min_x: f64,
    max_x: f64,
    min_y: f64,
    max_y: f64,
}

impl CurvePolyline {
    fn from_quadratic(p0: (f64, f64), p1: (f64, f64), p2: (f64, f64)) -> Self {
        let mut pts = [(0.0_f64, 0.0_f64); 5];
        let mut min_x = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_y = f64::NEG_INFINITY;

        for (i, pt) in pts.iter_mut().enumerate() {
            let u = i as f64 * 0.25;
            let omp = 1.0 - u;
            let x = omp * omp * p0.0 + 2.0 * omp * u * p1.0 + u * u * p2.0;
            let y = omp * omp * p0.1 + 2.0 * omp * u * p1.1 + u * u * p2.1;
            *pt = (x, y);
            min_x = min_x.min(x);
            max_x = max_x.max(x);
            min_y = min_y.min(y);
            max_y = max_y.max(y);
        }

        let mut segs = [(0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0); 4];
        let mut cum_len = 0.0_f64;
        for i in 0..4 {
            let (ax, ay) = pts[i];
            let (bx, by) = pts[i + 1];
            let vx = bx - ax;
            let vy = by - ay;
            let len_sq = vx * vx + vy * vy;
            let (inv_len_sq, seg_len) = if len_sq <= 1e-12 {
                (0.0, 0.0)
            } else {
                (1.0 / len_sq, len_sq.sqrt())
            };
            segs[i] = (ax, ay, vx, vy, inv_len_sq, seg_len, cum_len);
            cum_len += seg_len;
        }

        Self {
            segs,
            total_len: cum_len.max(1e-9),
            min_x,
            max_x,
            min_y,
            max_y,
        }
    }

    /// 曲線上の最近接距離と正規化弧長パラメータ t (0..1) を返す
    #[inline]
    fn closest_dist_and_t(&self, px: f64, py: f64) -> (f64, f64) {
        let mut best_d_sq = f64::INFINITY;
        let mut best_arc = 0.0_f64;

        for &(ax, ay, vx, vy, inv_len_sq, seg_len, cum_len) in &self.segs {
            let (d_sq, u) = if inv_len_sq == 0.0 {
                let dx = px - ax;
                let dy = py - ay;
                (dx * dx + dy * dy, 0.0)
            } else {
                let u = (((px - ax) * vx + (py - ay) * vy) * inv_len_sq).clamp(0.0, 1.0);
                let dx = px - (ax + vx * u);
                let dy = py - (ay + vy * u);
                (dx * dx + dy * dy, u)
            };
            if d_sq < best_d_sq {
                best_d_sq = d_sq;
                best_arc = cum_len + u * seg_len;
            }
        }

        (best_d_sq.sqrt(), (best_arc / self.total_len).clamp(0.0, 1.0))
    }
}

/// 大陸から伸びる半島フィーチャ定義
#[derive(Clone, Debug)]
pub(super) struct PeninsulaFeature {
    curve: CurvePolyline,
    width_base: f64,
    width_mid: f64,
    width_tip: f64,
    weight_base: f64,
    weight_tip: f64,
    min_x: f64,
    max_x: f64,
    min_y: f64,
    max_y: f64,
}

impl PeninsulaFeature {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        p0: (f64, f64),
        p1: (f64, f64),
        p2: (f64, f64),
        width_base: f64,
        width_mid: f64,
        width_tip: f64,
        weight_base: f64,
        weight_tip: f64,
    ) -> Self {
        let curve = CurvePolyline::from_quadratic(p0, p1, p2);
        let pad = width_base.max(width_mid).max(width_tip) * 2.8;
        let min_x = curve.min_x - pad;
        let max_x = curve.max_x + pad;
        let min_y = curve.min_y - pad;
        let max_y = curve.max_y + pad;
        Self {
            curve,
            width_base,
            width_mid,
            width_tip,
            weight_base,
            weight_tip,
            min_x,
            max_x,
            min_y,
            max_y,
        }
    }

    #[inline]
    pub(super) fn evaluate(&self, nx: f64, ny: f64) -> Option<f64> {
        if nx < self.min_x || nx > self.max_x || ny < self.min_y || ny > self.max_y {
            return None;
        }
        let (dist, t) = self.curve.closest_dist_and_t(nx, ny);
        let w = if t < 0.5 {
            lerp(self.width_base, self.width_mid, smoothstep(0.0, 0.5, t))
        } else {
            lerp(self.width_mid, self.width_tip, smoothstep(0.5, 1.0, t))
        }
        .max(0.010);
        let weight = lerp(self.weight_base, self.weight_tip, smoothstep(0.0, 1.0, t));
        let d = dist / w;
        Some(weight * LandBody::falloff(d))
    }
}

/// 大陸外縁から内陸へ切れ込む湾フィーチャ定義
#[derive(Clone, Debug)]
pub(super) struct BayFeature {
    curve: CurvePolyline,
    width_mouth: f64,
    width_mid: f64,
    width_inner: f64,
    depth: f64,
    min_x: f64,
    max_x: f64,
    min_y: f64,
    max_y: f64,
}

impl BayFeature {
    pub(super) fn new(
        p0: (f64, f64),
        p1: (f64, f64),
        p2: (f64, f64),
        width_mouth: f64,
        width_mid: f64,
        width_inner: f64,
        depth: f64,
    ) -> Self {
        let curve = CurvePolyline::from_quadratic(p0, p1, p2);
        let pad = width_mouth.max(width_mid).max(width_inner) * 1.45;
        let min_x = curve.min_x - pad;
        let max_x = curve.max_x + pad;
        let min_y = curve.min_y - pad;
        let max_y = curve.max_y + pad;
        Self {
            curve,
            width_mouth,
            width_mid,
            width_inner,
            depth,
            min_x,
            max_x,
            min_y,
            max_y,
        }
    }

    #[inline]
    pub(super) fn carve(&self, nx: f64, ny: f64) -> f64 {
        if nx < self.min_x || nx > self.max_x || ny < self.min_y || ny > self.max_y {
            return 0.0;
        }
        let (dist, t) = self.curve.closest_dist_and_t(nx, ny);
        let w = if t < 0.5 {
            lerp(self.width_mouth, self.width_mid, smoothstep(0.0, 0.5, t))
        } else {
            lerp(self.width_mid, self.width_inner, smoothstep(0.5, 1.0, t))
        }
        .max(0.010);
        let reach = w * 1.4;
        if dist >= reach {
            0.0
        } else {
            let ratio = dist / reach;
            let u = (1.0 - ratio * ratio).max(0.0);
            let t_fade = 1.0 - 0.25 * smoothstep(0.65, 1.0, t);
            self.depth * t_fade * u.powf(1.45)
        }
    }
}

/// 湾・半島のスケール階層（ランダムサイズ配分用）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FeatureScale {
    Small,
    Medium,
    Large,
}

/// 湾・半島・湖の候補数を1〜4個で抽選する
pub(super) fn sample_feature_count(rng: &mut StdRng) -> usize {
    match rng.gen_range(0..100) {
        0..=34 => 1,
        35..=72 => 2,
        73..=92 => 3,
        _ => 4,
    }
}

/// 個数分のサイズ階層リストを生成する（Large は最大 1 つ、残りは Small/Medium）
pub(super) fn sample_feature_scales(rng: &mut StdRng, count: usize) -> Vec<FeatureScale> {
    let mut scales = Vec::with_capacity(count);
    let has_large = rng.gen_bool(0.28);
    if has_large {
        scales.push(FeatureScale::Large);
    }
    while scales.len() < count {
        if rng.gen_bool(0.55) {
            scales.push(FeatureScale::Small);
        } else {
            scales.push(FeatureScale::Medium);
        }
    }
    scales.shuffle(rng);
    scales
}

/// 中心 (cx, cy) から方向 (ux, uy) へ進んだとき、安全内枠 [pad, 1.0 - pad] までに取れる最大距離
#[inline]
pub(super) fn ray_room_to_margin(cx: f64, cy: f64, ux: f64, uy: f64, pad: f64) -> f64 {
    let tx = if ux > 1e-6 {
        (1.0 - pad - cx) / ux
    } else if ux < -1e-6 {
        (cx - pad) / (-ux)
    } else {
        f64::INFINITY
    };
    let ty = if uy > 1e-6 {
        (1.0 - pad - cy) / uy
    } else if uy < -1e-6 {
        (cy - pad) / (-uy)
    } else {
        f64::INFINITY
    };
    tx.min(ty).max(0.0)
}

/// 2つの角度の最小円周差 (0..=PI)
#[inline]
pub(super) fn angle_diff(a: f64, b: f64) -> f64 {
    let d = (a - b).abs().rem_euclid(TAU);
    d.min(TAU - d)
}

/// 既存角度と最小クリアランスを保ちつつ有機的なランダム角度を選定する
/// `prefer_room`: true の場合は外周までの余白が広い方向を優先する（半島向け）
pub(super) fn pick_organic_angle(
    rng: &mut StdRng,
    used: &[(f64, FeatureScale)],
    scale: FeatureScale,
    cx: f64,
    cy: f64,
    continent: &LandBody,
    prefer_room: bool,
) -> f64 {
    let mut best_theta = rng.gen_range(0.0..TAU);
    let mut best_score = f64::NEG_INFINITY;

    for _ in 0..40 {
        let theta = rng.gen_range(0.0..TAU);
        let mut min_clearance_ratio = f64::INFINITY;
        for &(prev_theta, prev_scale) in used {
            let req = if scale == FeatureScale::Large || prev_scale == FeatureScale::Large {
                0.65
            } else {
                0.48
            };
            let ratio = angle_diff(theta, prev_theta) / req;
            if ratio < min_clearance_ratio {
                min_clearance_ratio = ratio;
            }
        }
        let room_bonus = if prefer_room {
            let ux = theta.cos();
            let uy = theta.sin();
            let r_dir = continent.radius_at_world_angle(theta);
            let avail = ray_room_to_margin(cx, cy, ux, uy, 0.09) - r_dir;
            avail.clamp(-0.05, 0.25) * 4.0
        } else {
            0.0
        };

        if min_clearance_ratio >= 1.0 && (!prefer_room || room_bonus > 0.16) {
            return theta;
        }
        let score = min_clearance_ratio.min(1.3) + room_bonus * 0.6;
        if score > best_score {
            best_score = score;
            best_theta = theta;
        }
    }
    best_theta
}
