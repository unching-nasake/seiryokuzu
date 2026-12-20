/// 2D ハッシュ関数（決定論的グラデーションノイズ用）
#[inline]
fn hash2(x: i32, y: i32, seed: u64) -> u64 {
    let mut h = (x as i64 as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ (y as i64 as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9)
        ^ seed.wrapping_mul(0x94D0_49BB_1331_11EB);
    h ^= h >> 30;
    h = h.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    h ^= h >> 27;
    h = h.wrapping_mul(0x94D0_49BB_1331_11EB);
    h ^ (h >> 31)
}

#[inline]
fn fade(t: f64) -> f64 {
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

#[inline]
pub(super) fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

#[inline]
fn grad(hash: u64, dx: f64, dy: f64) -> f64 {
    match hash & 7 {
        0 => dx + dy,
        1 => -dx + dy,
        2 => dx - dy,
        3 => -dx - dy,
        4 => dx,
        5 => -dx,
        6 => dy,
        _ => -dy,
    }
}

/// 2D パーリンノイズ (-1.0..1.0 付近)
pub(super) fn perlin2d(x: f64, y: f64, seed: u64) -> f64 {
    let x0 = x.floor() as i32;
    let y0 = y.floor() as i32;
    let xf = x - x0 as f64;
    let yf = y - y0 as f64;

    let u = fade(xf);
    let v = fade(yf);

    let aa = grad(hash2(x0, y0, seed), xf, yf);
    let ba = grad(hash2(x0 + 1, y0, seed), xf - 1.0, yf);
    let ab = grad(hash2(x0, y0 + 1, seed), xf, yf - 1.0);
    let bb = grad(hash2(x0 + 1, y0 + 1, seed), xf - 1.0, yf - 1.0);

    let x1 = lerp(aa, ba, u);
    let x2 = lerp(ab, bb, u);
    lerp(x1, x2, v)
}

/// 帯域制限付きフラクタルブラウン運動 (fBm)
/// ナイキスト限界を超える高周波オクターブを抑制し、小サイズ盤面でのエイリアシングを防ぐ
pub(super) fn fbm_bandlimited(
    x: f64,
    y: f64,
    base_freq: f64,
    seed: u64,
    max_octaves: u32,
    max_freq: f64,
) -> f64 {
    let mut sum = 0.0;
    let mut amp = 0.5;
    let mut freq = 1.0;
    let mut norm = 0.0;
    for i in 0..max_octaves {
        let cur_freq = base_freq * freq;
        if i > 0 && cur_freq > max_freq {
            break;
        }
        sum += perlin2d(
            x * cur_freq,
            y * cur_freq,
            seed.wrapping_add(i as u64 * 1013),
        ) * amp;
        norm += amp;
        amp *= 0.5;
        freq *= 2.03;
    }
    if norm > 0.0 {
        sum / norm
    } else {
        0.0
    }
}

/// 滑らかな最大値合成 (smooth-max)
#[inline]
pub(super) fn smooth_max(a: f64, b: f64, k: f64) -> f64 {
    let h = (k - (a - b).abs()).max(0.0) / k;
    a.max(b) + h * h * k * 0.25
}

/// 滑らかなエルミート補間 (smoothstep)
#[inline]
pub(super) fn smoothstep(edge0: f64, edge1: f64, x: f64) -> f64 {
    let denom = edge1 - edge0;
    if denom.abs() <= 1e-12 {
        return if x >= edge1 { 1.0 } else { 0.0 };
    }
    let t = ((x - edge0) / denom).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}
