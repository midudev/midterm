//! Core Animation: constants and animations with arbitrary value types.

use objc2_foundation::{NSArray, NSNumber, NSString, NSValue};
use objc2_quartz_core::{kCAAnimationDiscrete, kCAGravityTopLeft, CAKeyframeAnimation};

/// `kCAGravityTopLeft`: pins content to the top-left corner without stretching.
pub fn gravity_top_left() -> &'static NSString {
    // SAFETY: immutable QuartzCore constant.
    unsafe { kCAGravityTopLeft }
}

/// `kCAAnimationDiscrete`: jumps from one value to the next without interpolation.
pub fn discrete() -> &'static NSString {
    // SAFETY: immutable QuartzCore constant.
    unsafe { kCAAnimationDiscrete }
}

/// Sets keyframe values for a numeric property animation (e.g. `opacity`).
pub fn set_numbers(animation: &CAKeyframeAnimation, values: &NSArray<NSNumber>) {
    // SAFETY: an `NSArray<NSNumber>` is an `NSArray` of objects, and numbers are what numeric
    // properties expect.
    unsafe { animation.setValues(Some(values.cast_unchecked())) };
}

/// Sets keyframe values for a rectangle property animation (e.g. `contentsRect`), passed as
/// `NSValue`-wrapped `CGRect`s.
pub fn set_rects(animation: &CAKeyframeAnimation, values: &NSArray<NSValue>) {
    // SAFETY: same as `set_numbers`, using `NSValue` for rect-typed properties.
    unsafe { animation.setValues(Some(values.cast_unchecked())) };
}

#[cfg(test)]
mod tests {
    use objc2_foundation::{NSPoint, NSRect, NSSize, NSValue};

    #[test]
    fn rect_values_are_what_core_animation_expects() {
        let rect = NSRect::new(NSPoint::new(0.25, 0.0), NSSize::new(0.25, 1.0));
        let ours = NSValue::new(rect);
        // SAFETY: pointer-free constructor.
        let theirs = unsafe { NSValue::valueWithRect(rect) };
        // SAFETY: `objCType` returns a C string valid for the lifetime of the value.
        let ty = |v: &NSValue| unsafe { std::ffi::CStr::from_ptr(v.objCType().as_ptr()) }.to_owned();
        assert_eq!(ty(&ours), ty(&theirs));
        assert_eq!(ours.get_rect(), Some(rect));
        assert_eq!(super::gravity_top_left().to_string(), "topLeft");
    }
}
