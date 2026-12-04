//! Coordinate conversions into the standard frame.
//!
//! Standard frame: VRM 1.0 / glTF. Right-handed, +Y up, the character faces
//! +Z, so the character's left hand is on +X. Metres.
//!
//! Unity (where VMC and iFacialMocap values come from) is left-handed, +Y up,
//! and a humanoid there also faces +Z, but its right hand is on +X. The two
//! frames therefore differ only by flipping X, which is the same conversion
//! UniVRM uses for VRM 1.0 and the one Yugo uses before going to Blender:
//!
//! - position `(x, y, z)` becomes `(-x, y, z)`;
//! - quaternion `(x, y, z, w)` becomes `(x, -y, -z, w)`.
//!
//! A mirror across the character's own YZ plane is exactly the same operation,
//! so [`mirror_position`] and [`mirror_rotation`] share it.

use glam::{Quat, Vec3};

/// Smallest quaternion length accepted before normalising.
const MIN_QUAT_LENGTH: f32 = 1.0e-6;

/// Flip X of a position (Unity to standard, or a left/right mirror).
pub fn mirror_position(p: Vec3) -> Vec3 {
    Vec3::new(-p.x, p.y, p.z)
}

/// Reflect a rotation across the YZ plane (Unity to standard, or a mirror).
pub fn mirror_rotation(q: Quat) -> Quat {
    Quat::from_xyzw(q.x, -q.y, -q.z, q.w)
}

/// Unity position `[x, y, z]` to the standard frame.
pub fn unity_position(p: [f32; 3]) -> Option<Vec3> {
    let v = mirror_position(Vec3::from_array(p));
    v.is_finite().then_some(v)
}

/// Unity quaternion `[x, y, z, w]` to the standard frame, normalised.
///
/// `None` for non-finite or (near) zero-length input.
pub fn unity_rotation(q: [f32; 4]) -> Option<Quat> {
    normalized(mirror_rotation(Quat::from_array(q)))
}

/// Normalise `q`; `None` when it is not finite or too short to have a direction.
pub fn normalized(q: Quat) -> Option<Quat> {
    if !q.is_finite() {
        return None;
    }
    let length = q.length();
    if length < MIN_QUAT_LENGTH {
        return None;
    }
    Some(q / length)
}

/// Unity Euler angles in degrees, applied Z first, then X, then Y (Unity's
/// `Quaternion.Euler` order), still in Unity coordinates.
pub fn unity_euler_degrees(x: f32, y: f32, z: f32) -> Quat {
    Quat::from_rotation_y(y.to_radians())
        * Quat::from_rotation_x(x.to_radians())
        * Quat::from_rotation_z(z.to_radians())
}

/// Shortest-arc rotation vector (axis times angle, radians) of `q`.
///
/// `q` and `-q` are the same rotation; this always picks the turn of at most
/// half a revolution.
pub fn rotation_vector(q: Quat) -> Vec3 {
    let q = if q.w < 0.0 { -q } else { q };
    let axis = Vec3::new(q.x, q.y, q.z);
    let sine = axis.length();
    if sine < 1.0e-9 {
        return axis * 2.0;
    }
    let angle = 2.0 * sine.atan2(q.w);
    axis * (angle / sine)
}

/// Inverse of [`rotation_vector`].
pub fn from_rotation_vector(v: Vec3) -> Quat {
    let angle = v.length();
    if angle < 1.0e-9 {
        return Quat::from_xyzw(v.x * 0.5, v.y * 0.5, v.z * 0.5, 1.0).normalize();
    }
    Quat::from_axis_angle(v / angle, angle)
}

/// Rotation by `factor` of the way from `from` to `to` along the shortest arc.
pub fn slerp_shortest(from: Quat, to: Quat, factor: f32) -> Quat {
    if factor <= 0.0 {
        return from;
    }
    if factor >= 1.0 {
        return to;
    }
    let step = rotation_vector(from.conjugate() * to) * factor;
    (from * from_rotation_vector(step)).normalize()
}

/// Angle in radians between two orientations (0..=PI).
pub fn angle_between(a: Quat, b: Quat) -> f32 {
    rotation_vector(a.conjugate() * b).length()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::{FRAC_PI_2, PI};

    fn close(a: Vec3, b: Vec3) -> bool {
        (a - b).length() < 1.0e-5
    }

    #[test]
    fn conversion_commutes_with_rotating() {
        // Rotating in Unity and then converting must equal converting both the
        // rotation and the vector and rotating in the standard frame.
        let rotations = [
            Quat::from_xyzw(0.1, 0.7, -0.3, 0.6).normalize(),
            unity_euler_degrees(20.0, -35.0, 10.0),
            Quat::from_rotation_z(1.0),
        ];
        let vectors = [Vec3::X, Vec3::Y, Vec3::Z, Vec3::new(0.3, -1.2, 2.0)];
        for q in rotations {
            for v in vectors {
                let rotated_in_unity = mirror_position(q * v);
                let rotated_here = unity_rotation(q.to_array()).unwrap() * mirror_position(v);
                assert!(close(rotated_in_unity, rotated_here), "{q:?} {v:?}");
            }
        }
    }

    #[test]
    fn unity_turn_left_is_standard_turn_left() {
        // In Unity, +90 degrees about Y turns the character's forward (+Z)
        // towards Unity +X, the character's right. Here the character's right
        // is -X, so the converted rotation must take +Z to -X.
        let q = unity_rotation(Quat::from_rotation_y(FRAC_PI_2).to_array()).unwrap();
        assert!(close(q * Vec3::Z, -Vec3::X));
    }

    #[test]
    fn bad_quaternions_are_refused() {
        assert!(unity_rotation([0.0, 0.0, 0.0, 0.0]).is_none());
        assert!(unity_rotation([f32::NAN, 0.0, 0.0, 1.0]).is_none());
        assert!(unity_position([f32::INFINITY, 0.0, 0.0]).is_none());
        let q = unity_rotation([0.0, 0.0, 0.0, 2.0]).unwrap();
        assert!((q.length() - 1.0).abs() < 1.0e-6);
    }

    #[test]
    fn rotation_vector_takes_the_short_way() {
        let q = Quat::from_rotation_x(0.5);
        assert!(close(rotation_vector(q), Vec3::X * 0.5));
        assert!(close(rotation_vector(-q), Vec3::X * 0.5));
        let back = from_rotation_vector(rotation_vector(q));
        assert!(angle_between(back, q) < 1.0e-5);
        // 270 degrees one way is 90 degrees the other way.
        let long = Quat::from_rotation_y(1.5 * PI);
        assert!((rotation_vector(long).length() - FRAC_PI_2).abs() < 1.0e-5);
    }

    #[test]
    fn slerp_follows_the_short_arc() {
        let a = Quat::IDENTITY;
        let b = -Quat::from_rotation_z(0.8); // same rotation, opposite sign
        let half = slerp_shortest(a, b, 0.5);
        assert!(angle_between(half, Quat::from_rotation_z(0.4)) < 1.0e-5);
        assert_eq!(slerp_shortest(a, b, 0.0), a);
        assert_eq!(slerp_shortest(a, b, 1.0), b);
    }
}
