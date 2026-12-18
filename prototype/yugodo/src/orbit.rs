//! Moving the view with the mouse: rotate, zoom, pan.
//!
//! Plain arithmetic on a [`View`], so it is tested without opening a window
//! and works the same on every platform. The rule throughout is that the
//! model follows the pointer.

use crate::camera::{self, Camera, Preset, View};
use crate::light::Lighting;

/// Degrees of rotation per logical pixel of drag.
pub const DEGREES_PER_PIXEL: f32 = 0.4;
/// One notch of the wheel multiplies the distance by this.
pub const ZOOM_PER_NOTCH: f32 = 0.9;

/// Rotate around the model. `dx`, `dy` are the pointer movement in logical
/// pixels, right and down positive.
///
/// Dragging right turns the model's front to the right, which means the
/// camera moves towards the model's right (yaw decreases). Dragging down tips
/// the top of the model towards the viewer, which means the camera rises.
pub fn rotate(view: &mut View, dx: f32, dy: f32) {
    if !(dx.is_finite() && dy.is_finite()) {
        return;
    }
    // A fixed camera turns around the point it looks at, and stays fixed.
    if let Preset::Fixed(fixed) = view.preset {
        view.preset = Preset::Fixed(fixed.orbited(-dx * DEGREES_PER_PIXEL, dy * DEGREES_PER_PIXEL));
        return;
    }
    view.yaw_degrees = (view.yaw_degrees - dx * DEGREES_PER_PIXEL).rem_euclid(360.0);
    view.pitch_degrees = (view.pitch_degrees + dy * DEGREES_PER_PIXEL)
        .clamp(-camera::MAX_PITCH, camera::MAX_PITCH);
}

/// Zoom by wheel notches. Rolling the wheel away from the user (positive)
/// moves the camera closer.
pub fn zoom(view: &mut View, notches: f32) {
    if !notches.is_finite() {
        return;
    }
    let factor = ZOOM_PER_NOTCH.powf(notches.clamp(-50.0, 50.0));
    if let Preset::Fixed(fixed) = view.preset {
        view.preset = Preset::Fixed(fixed.zoomed(factor));
        return;
    }
    view.distance = (view.distance * factor).clamp(camera::MIN_DISTANCE, camera::MAX_DISTANCE);
}

/// Slide the picture. `dx`, `dy` are the pointer movement in physical pixels
/// of a picture `height` pixels tall, and `camera` is the camera of the frame
/// on screen.
///
/// The point under the pointer stays under it: the target moves the opposite
/// way by the distance the pointer covered at the target's depth.
pub fn pan(view: &mut View, camera: &Camera, dx: f32, dy: f32, height: u32) {
    if !(dx.is_finite() && dy.is_finite()) {
        return;
    }
    let step = camera.metres_per_pixel(height);
    // A fixed camera slides with what it looks at.
    if let Preset::Fixed(fixed) = view.preset {
        view.preset = Preset::Fixed(fixed.moved((camera.up * dy - camera.right * dx) * step));
        return;
    }
    let moved = view.pan + (camera.up * dy - camera.right * dx) * step;
    // Keep the stored value inside the limit, so dragging back responds at once.
    view.pan = moved.clamp_length_max(camera.pan_limit);
}

/// Move the light with the pointer. `dx`, `dy` are logical pixels, right and
/// down positive.
///
/// Dragging right carries the light around the model towards the right of
/// the picture (for a light in front of the model, which is the usual case);
/// dragging up raises it.
pub fn turn_light(light: &mut Lighting, dx: f32, dy: f32) {
    if !(dx.is_finite() && dy.is_finite()) {
        return;
    }
    *light = light.turned(dx * DEGREES_PER_PIXEL, -dy * DEGREES_PER_PIXEL);
}

/// Back to the default view of the current preset. A fixed camera goes
/// back to following the characters (whole body).
pub fn reset(view: &mut View) {
    *view = View::start(if view.preset.fixed().is_some() { Preset::Body } else { view.preset });
}

/// Switch between whole body and face. The viewing direction is kept; the
/// distance and the pan belong to the old framing and are cleared.
pub fn set_preset(view: &mut View, preset: Preset) {
    *view = View {
        preset,
        yaw_degrees: view.yaw_degrees,
        pitch_degrees: view.pitch_degrees,
        ..View::start(preset)
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::camera::Subject;
    use glam::Vec3;

    /// The mouse on a fixed camera: it turns around its target, zooms along
    /// its line of sight and slides with the pointer, and stays fixed until
    /// the view is reset.
    #[test]
    fn the_mouse_moves_a_fixed_camera_around_its_target() {
        let fixed = camera::Fixed::new(Vec3::new(0.5, 1.6, 6.0), Vec3::new(0.0, 1.0, 1.0), 30.0).expect("fixed");
        let start = View { preset: Preset::Fixed(fixed), ..View::default() };
        let grabbed = fixed.target + Vec3::new(0.0, 0.0, 0.3);
        let before = pixel(&camera_of(&start), grabbed);

        // Dragging right: the point in front of the target follows the pointer.
        let mut view = start;
        rotate(&mut view, 50.0, 0.0);
        let now = view.preset.fixed().expect("still fixed");
        assert_eq!(now.target, fixed.target);
        assert!((now.distance() - fixed.distance()).abs() < 1e-4);
        assert!(pixel(&camera_of(&view), grabbed).0 > before.0 + 1.0);
        // The unused angles of the following view are left alone.
        assert_eq!((view.yaw_degrees, view.pitch_degrees), (0.0, 0.0));

        let mut view = start;
        zoom(&mut view, 1.0);
        let now = view.preset.fixed().expect("still fixed");
        assert!((now.distance() - fixed.distance() * ZOOM_PER_NOTCH).abs() < 1e-4);
        assert_eq!(view.distance, 1.0);

        // Panning keeps the grabbed point under the pointer.
        let mut view = start;
        let camera = camera_of(&view);
        let at = pixel(&camera, fixed.target);
        pan(&mut view, &camera, 37.0, -21.0, HEIGHT);
        let after = pixel(&camera_of(&view), fixed.target);
        assert!((after.0 - at.0 - 37.0).abs() < 0.5 && (after.1 - at.1 + 21.0).abs() < 0.5, "{at:?} -> {after:?}");
        assert_eq!(view.pan, Vec3::ZERO);

        // Reset: back to following the characters.
        reset(&mut view);
        assert_eq!(view.preset, Preset::Body);
        let mut view = start;
        set_preset(&mut view, Preset::Face);
        assert_eq!(view.preset, Preset::Face);
    }

    fn figure() -> Subject {
        Subject {
            min: Vec3::new(-0.8, 0.0, -0.15),
            max: Vec3::new(0.8, 1.6, 0.15),
            head: Some(Vec3::new(0.0, 1.4, 0.0)),
            eyes: None,
        }
    }

    const WIDTH: u32 = 800;
    const HEIGHT: u32 = 600;

    fn camera_of(view: &View) -> Camera {
        camera::camera(&figure(), view, WIDTH, HEIGHT).expect("camera")
    }

    /// Where a world point lands in the picture, in pixels from the top left.
    fn pixel(camera: &Camera, point: Vec3) -> (f32, f32) {
        let ndc = camera.view_proj.project_point3(point);
        (
            (ndc.x * 0.5 + 0.5) * WIDTH as f32,
            (0.5 - ndc.y * 0.5) * HEIGHT as f32,
        )
    }

    #[test]
    fn the_model_follows_the_pointer_when_rotating() {
        // A point on the model's front, at the middle of the picture.
        let front = camera_of(&View::default()).target + Vec3::new(0.0, 0.0, 0.1);
        let mut view = View::default();
        let before = pixel(&camera_of(&view), front);

        rotate(&mut view, 50.0, 0.0);
        let after = pixel(&camera_of(&view), front);
        assert!(after.0 > before.0 + 1.0, "{before:?} -> {after:?}");
        assert!(view.yaw_degrees > 300.0, "yaw wraps into 0..360");

        let mut view = View::default();
        rotate(&mut view, 0.0, 50.0);
        let after = pixel(&camera_of(&view), front);
        assert!(after.1 > before.1 + 1.0, "{before:?} -> {after:?}");
        assert!(view.pitch_degrees > 0.0);

        // Pitch stops before the pole, however far the drag goes.
        rotate(&mut view, 0.0, 1e6);
        assert_eq!(view.pitch_degrees, camera::MAX_PITCH);
        rotate(&mut view, f32::NAN, 1.0);
        assert_eq!(view.pitch_degrees, camera::MAX_PITCH);
    }

    #[test]
    fn panning_keeps_the_point_under_the_pointer() {
        for yaw in [0.0, 40.0, 135.0] {
            let mut view = View {
                yaw_degrees: yaw,
                pitch_degrees: 15.0,
                ..View::default()
            };
            let camera = camera_of(&view);
            // The target sits at the centre of the picture.
            let grabbed = camera.target;
            let before = pixel(&camera, grabbed);
            pan(&mut view, &camera, 120.0, -45.0, HEIGHT);
            let after = pixel(&camera_of(&view), grabbed);
            assert!(
                (after.0 - before.0 - 120.0).abs() < 0.5,
                "yaw {yaw}: {before:?} -> {after:?}"
            );
            assert!(
                (after.1 - before.1 + 45.0).abs() < 0.5,
                "yaw {yaw}: {before:?} -> {after:?}"
            );
        }
    }

    #[test]
    fn panning_stops_at_the_limit_and_comes_back_at_once() {
        let mut view = View::default();
        let camera = camera_of(&view);
        pan(&mut view, &camera, 1e7, 0.0, HEIGHT);
        assert!((view.pan.length() - camera.pan_limit).abs() < 1e-3);
        let at_limit = view.pan;
        // One pixel back moves the stored value: there is no dead zone.
        let camera = camera_of(&view);
        pan(&mut view, &camera, -1.0, 0.0, HEIGHT);
        assert!(view.pan.length() < at_limit.length());
    }

    #[test]
    fn zoom_moves_closer_on_positive_notches_and_stays_in_range() {
        let mut view = View::default();
        zoom(&mut view, 1.0);
        assert!((view.distance - ZOOM_PER_NOTCH).abs() < 1e-6);
        zoom(&mut view, -1.0);
        assert!((view.distance - 1.0).abs() < 1e-6);
        zoom(&mut view, 1e9);
        assert_eq!(view.distance, camera::MIN_DISTANCE);
        zoom(&mut view, -1e9);
        assert_eq!(view.distance, camera::MAX_DISTANCE);
        zoom(&mut view, f32::NAN);
        assert_eq!(view.distance, camera::MAX_DISTANCE);
    }

    #[test]
    fn dragging_the_light_moves_it_with_the_pointer() {
        let camera = camera_of(&View::default());
        let start = Lighting::from_angles(0.0, 20.0);
        // Where the light sits, as seen from the default camera: a point one
        // metre from the target in the light's direction.
        let seen = |light: &Lighting| pixel(&camera, camera.target + light.direction());

        let mut light = start;
        turn_light(&mut light, 50.0, 0.0);
        assert!((light.azimuth_degrees() - 20.0).abs() < 1e-3);
        assert!(seen(&light).0 > seen(&start).0 + 1.0, "drag right: light goes right");

        let mut light = start;
        turn_light(&mut light, 0.0, -50.0);
        assert!((light.elevation_degrees() - 40.0).abs() < 1e-3);
        assert!(seen(&light).1 < seen(&start).1 - 1.0, "drag up: light goes up");

        // Never past the pole, never a broken value.
        turn_light(&mut light, 0.0, -1e6);
        assert!((light.elevation_degrees() - crate::light::MAX_ELEVATION).abs() < 1e-3);
        turn_light(&mut light, f32::NAN, 1.0);
        assert!(light.direction().is_finite());
    }

    #[test]
    fn reset_and_preset_changes() {
        let mut view = View {
            preset: Preset::Face,
            yaw_degrees: 30.0,
            pitch_degrees: 10.0,
            distance: 2.0,
            pan: Vec3::new(0.3, 0.0, 0.0),
        };
        set_preset(&mut view, Preset::Body);
        assert_eq!(view.preset, Preset::Body);
        assert_eq!((view.yaw_degrees, view.pitch_degrees), (30.0, 10.0));
        // The whole body: the studio framing (View::studio).
        assert_eq!((view.distance, view.pan), (camera::STUDIO_DISTANCE, View::studio().pan));

        view.distance = 3.0;
        reset(&mut view);
        assert_eq!(view.preset, Preset::Body);
        assert_eq!((view.yaw_degrees, view.pitch_degrees), (0.0, camera::STUDIO_PITCH_DEGREES));
        assert_eq!(view.distance, camera::STUDIO_DISTANCE);
        // The face keeps the plain framing.
        set_preset(&mut view, Preset::Face);
        assert_eq!((view.distance, view.pan), (1.0, Vec3::ZERO));
    }
}
