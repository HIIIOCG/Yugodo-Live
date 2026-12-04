//! Minimal quaternion / matrix helpers. Quaternions are `[x, y, z, w]` like
//! glTF; matrices are column-major `[f32; 16]` like glTF `node.matrix`.

pub type Quat = [f32; 4];
pub type Vec3 = [f32; 3];
pub type Mat4 = [f32; 16];

pub const IDENTITY: Quat = [0.0, 0.0, 0.0, 1.0];
pub const MAT_IDENTITY: Mat4 = [
    1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
];

pub fn mul(a: Quat, b: Quat) -> Quat {
    let [ax, ay, az, aw] = a;
    let [bx, by, bz, bw] = b;
    [
        aw * bx + ax * bw + ay * bz - az * by,
        aw * by - ax * bz + ay * bw + az * bx,
        aw * bz + ax * by - ay * bx + az * bw,
        aw * bw - ax * bx - ay * by - az * bz,
    ]
}

/// Inverse of a unit quaternion.
pub fn conj(q: Quat) -> Quat {
    [-q[0], -q[1], -q[2], q[3]]
}

pub fn dot(a: Quat, b: Quat) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2] + a[3] * b[3]
}

/// Unit length; a zero or non-finite input becomes the identity.
pub fn normalize(q: Quat) -> Quat {
    let len = dot(q, q).sqrt();
    if !(len.is_finite() && len > 1e-12) {
        return IDENTITY;
    }
    [q[0] / len, q[1] / len, q[2] / len, q[3] / len]
}

/// Spherical interpolation along the shorter arc.
pub fn slerp(a: Quat, b: Quat, t: f32) -> Quat {
    let mut cos = dot(a, b);
    let mut b = b;
    if cos < 0.0 {
        cos = -cos;
        b = [-b[0], -b[1], -b[2], -b[3]];
    }
    if cos > 0.9995 {
        // Nearly parallel: normalised lerp avoids dividing by sin(~0).
        return normalize([
            a[0] + (b[0] - a[0]) * t,
            a[1] + (b[1] - a[1]) * t,
            a[2] + (b[2] - a[2]) * t,
            a[3] + (b[3] - a[3]) * t,
        ]);
    }
    let theta = cos.clamp(-1.0, 1.0).acos();
    let sin = theta.sin();
    let wa = ((1.0 - t) * theta).sin() / sin;
    let wb = (t * theta).sin() / sin;
    [
        a[0] * wa + b[0] * wb,
        a[1] * wa + b[1] * wb,
        a[2] * wa + b[2] * wb,
        a[3] * wa + b[3] * wb,
    ]
}

/// Angle in radians between two rotations (0 for equal rotations, also for q and -q).
pub fn angle_between(a: Quat, b: Quat) -> f32 {
    2.0 * dot(normalize(a), normalize(b)).abs().min(1.0).acos()
}

/// Column-major matrix from translation, rotation, scale (glTF TRS order).
pub fn trs(t: Vec3, r: Quat, s: Vec3) -> Mat4 {
    let [x, y, z, w] = r;
    let (x2, y2, z2) = (x + x, y + y, z + z);
    let (xx, xy, xz) = (x * x2, x * y2, x * z2);
    let (yy, yz, zz) = (y * y2, y * z2, z * z2);
    let (wx, wy, wz) = (w * x2, w * y2, w * z2);
    [
        (1.0 - (yy + zz)) * s[0],
        (xy + wz) * s[0],
        (xz - wy) * s[0],
        0.0,
        (xy - wz) * s[1],
        (1.0 - (xx + zz)) * s[1],
        (yz + wx) * s[1],
        0.0,
        (xz + wy) * s[2],
        (yz - wx) * s[2],
        (1.0 - (xx + yy)) * s[2],
        0.0,
        t[0],
        t[1],
        t[2],
        1.0,
    ]
}

pub fn mat_mul(a: &Mat4, b: &Mat4) -> Mat4 {
    let mut out = [0.0; 16];
    for c in 0..4 {
        for r in 0..4 {
            out[c * 4 + r] = (0..4).map(|k| a[k * 4 + r] * b[c * 4 + k]).sum();
        }
    }
    out
}

/// Rotation part of a column-major matrix that may contain scale.
/// Columns are normalised first, so positive (also non-uniform) scale is removed.
pub fn mat_rotation(m: &Mat4) -> Quat {
    let col = |c: usize| {
        let v = [m[c * 4], m[c * 4 + 1], m[c * 4 + 2]];
        let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
        if len > 1e-12 { [v[0] / len, v[1] / len, v[2] / len] } else { v }
    };
    let (c0, c1, c2) = (col(0), col(1), col(2));
    // m00 = c0[0], m10 = c0[1], m20 = c0[2], m01 = c1[0], ...
    let (m00, m10, m20) = (c0[0], c0[1], c0[2]);
    let (m01, m11, m21) = (c1[0], c1[1], c1[2]);
    let (m02, m12, m22) = (c2[0], c2[1], c2[2]);
    let trace = m00 + m11 + m22;
    let q = if trace > 0.0 {
        let s = 0.5 / (trace + 1.0).sqrt();
        [(m21 - m12) * s, (m02 - m20) * s, (m10 - m01) * s, 0.25 / s]
    } else if m00 > m11 && m00 > m22 {
        let s = 2.0 * (1.0 + m00 - m11 - m22).sqrt();
        [0.25 * s, (m01 + m10) / s, (m02 + m20) / s, (m21 - m12) / s]
    } else if m11 > m22 {
        let s = 2.0 * (1.0 + m11 - m00 - m22).sqrt();
        [(m01 + m10) / s, 0.25 * s, (m12 + m21) / s, (m02 - m20) / s]
    } else {
        let s = 2.0 * (1.0 + m22 - m00 - m11).sqrt();
        [(m02 + m20) / s, (m12 + m21) / s, 0.25 * s, (m10 - m01) / s]
    };
    normalize(q)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: Quat, b: Quat) -> bool {
        angle_between(a, b) < 1e-4
    }

    #[test]
    fn slerp_halfway_is_half_angle() {
        let a = IDENTITY;
        let half = std::f32::consts::FRAC_1_SQRT_2;
        let b = [0.0, 0.0, half, half]; // 90 degrees about Z
        let m = slerp(a, b, 0.5);
        let s = (std::f32::consts::PI / 8.0).sin();
        let c = (std::f32::consts::PI / 8.0).cos();
        assert!(close(m, [0.0, 0.0, s, c]));
        // Shorter arc is taken even when the second key is stored negated.
        let neg = [-b[0], -b[1], -b[2], -b[3]];
        assert!(close(slerp(a, neg, 0.5), [0.0, 0.0, s, c]));
    }

    #[test]
    fn matrix_rotation_round_trip_with_scale() {
        let q = normalize([0.3, -0.2, 0.5, 0.8]);
        let m = trs([1.0, 2.0, 3.0], q, [0.01, 0.01, 0.01]);
        assert!(close(mat_rotation(&m), q));
    }
}
