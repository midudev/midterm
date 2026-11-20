//! Core Animation: constantes y animaciones con valores de cualquier tipo.

use objc2_foundation::{NSArray, NSNumber, NSString, NSValue};
use objc2_quartz_core::{kCAAnimationDiscrete, kCAGravityTopLeft, CAKeyframeAnimation};

/// `kCAGravityTopLeft`: el contenido, pegado arriba a la izquierda y sin estirar.
pub fn gravity_top_left() -> &'static NSString {
    // SAFETY: una constante de QuartzCore que no cambia.
    unsafe { kCAGravityTopLeft }
}

/// `kCAAnimationDiscrete`: de un valor al siguiente sin pasos intermedios.
pub fn discrete() -> &'static NSString {
    // SAFETY: una constante de QuartzCore que no cambia.
    unsafe { kCAAnimationDiscrete }
}

/// Los valores de una animación de una propiedad numérica (`opacity`…).
pub fn set_numbers(animation: &CAKeyframeAnimation, values: &NSArray<NSNumber>) {
    // SAFETY: un NSArray de NSNumber es un NSArray de objetos, y números es lo que piden las
    // propiedades numéricas.
    unsafe { animation.setValues(Some(values.cast_unchecked())) };
}

/// Los valores de una animación de una propiedad que es un rectángulo (`contentsRect`…), como
/// `NSValue` de `CGRect`.
pub fn set_rects(animation: &CAKeyframeAnimation, values: &NSArray<NSValue>) {
    // SAFETY: como en `set_numbers`, con NSValue para las de tipo rectángulo.
    unsafe { animation.setValues(Some(values.cast_unchecked())) };
}

#[cfg(test)]
mod tests {
    use objc2_foundation::{NSPoint, NSRect, NSSize, NSValue};

    #[test]
    fn rect_values_are_what_core_animation_expects() {
        let rect = NSRect::new(NSPoint::new(0.25, 0.0), NSSize::new(0.25, 1.0));
        let ours = NSValue::new(rect);
        // SAFETY: un constructor sin punteros.
        let theirs = unsafe { NSValue::valueWithRect(rect) };
        // SAFETY: `objCType` es una cadena de C que vive lo que el valor.
        let ty = |v: &NSValue| unsafe { std::ffi::CStr::from_ptr(v.objCType().as_ptr()) }.to_owned();
        assert_eq!(ty(&ours), ty(&theirs));
        assert_eq!(ours.get_rect(), Some(rect));
        assert_eq!(super::gravity_top_left().to_string(), "topLeft");
    }
}
