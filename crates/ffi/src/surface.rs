//! IOSurface: imágenes en memoria que comparten midterm y el compositor, y que una capa de Core
//! Animation enseña sin copiarlas.

use std::ffi::c_void;
use std::ptr::NonNull;

use core_foundation::base::{CFType, CFTypeRef, TCFType};
use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
use core_foundation::number::CFNumber;
use core_foundation::string::{CFString, CFStringRef};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2_metal::{MTLDevice, MTLPixelFormat, MTLStorageMode, MTLTexture, MTLTextureDescriptor, MTLTextureUsage};
use objc2_quartz_core::CALayer;

#[link(name = "IOSurface", kind = "framework")]
extern "C" {
    static kIOSurfaceWidth: CFStringRef;
    static kIOSurfaceHeight: CFStringRef;
    static kIOSurfaceBytesPerElement: CFStringRef;
    static kIOSurfacePixelFormat: CFStringRef;
    static kIOSurfaceColorSpace: CFStringRef;
    fn IOSurfaceCreate(properties: CFDictionaryRef) -> *mut c_void;
    fn IOSurfaceLock(s: *mut c_void, options: u32, seed: *mut u32) -> i32;
    fn IOSurfaceUnlock(s: *mut c_void, options: u32, seed: *mut u32) -> i32;
    fn IOSurfaceGetBaseAddress(s: *mut c_void) -> *mut c_void;
    fn IOSurfaceGetBytesPerRow(s: *mut c_void) -> usize;
    fn IOSurfaceGetAllocSize(s: *mut c_void) -> usize;
    fn IOSurfaceIsInUse(s: *mut c_void) -> u8;
    fn IOSurfaceSetPurgeable(s: *mut c_void, new: u32, old: *mut u32) -> i32;
    fn IOSurfaceSetValue(s: *mut c_void, key: CFStringRef, value: CFTypeRef);
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGColorSpaceCopyICCData(space: CFTypeRef) -> CFTypeRef;
    fn CGColorSpaceCopyPropertyList(space: CFTypeRef) -> CFTypeRef;
    fn CGColorSpaceCreateWithName(name: CFStringRef) -> CFTypeRef;
    static kCGColorSpaceSRGB: CFStringRef;
}

/// Una imagen BGRA (4 bytes por píxel) de `w`×`h`.
pub struct Surface {
    /// Una IOSurface con una referencia nuestra.
    raw: NonNull<c_void>,
    w: usize,
    h: usize,
}

impl Drop for Surface {
    fn drop(&mut self) {
        // SAFETY: soltamos nuestra referencia.
        unsafe { core_foundation::base::CFRelease(self.raw.as_ptr().cast_const()) };
    }
}

/// Estado de una superficie volátil (`IOSurfaceSetPurgeable`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purgeable {
    /// No volátil: la memoria es nuestra.
    Kept,
    /// Volátil: el sistema puede quedársela si le hace falta.
    Volatile,
    /// El sistema se la quedó: el contenido se ha perdido.
    Emptied,
}

impl Surface {
    /// Una superficie BGRA en sRGB, el espacio de color de los drawables de una capa de Metal.
    pub fn new(w: usize, h: usize) -> Option<Surface> {
        if w == 0 || h == 0 {
            return None;
        }
        let num = |v: usize| CFNumber::from(v as i64).as_CFType();
        // SAFETY: las claves son constantes de IOSurface.framework.
        let key = |k: CFStringRef| unsafe { CFString::wrap_under_get_rule(k) };
        // SAFETY: lee las constantes (estáticos de C que no cambian).
        let props: CFDictionary<CFString, CFType> = unsafe {
            CFDictionary::from_CFType_pairs(&[
                (key(kIOSurfaceWidth), num(w)),
                (key(kIOSurfaceHeight), num(h)),
                (key(kIOSurfaceBytesPerElement), num(4)),
                (key(kIOSurfacePixelFormat), num(u32::from_be_bytes(*b"BGRA") as usize)),
            ])
        };
        // SAFETY: el diccionario vive durante la llamada; devuelve una referencia nuestra o nulo.
        let raw = NonNull::new(unsafe { IOSurfaceCreate(props.as_concrete_TypeRef()) })?;
        let surface = Surface { raw, w, h };
        // Con el nombre del espacio de color, Core Animation lo tiene al momento cada vez que la
        // superficie pasa a ser el contenido de la capa; con el perfil ICC lo interpretaba entero
        // en cada frame.
        // SAFETY: `raw` es una IOSurface viva; el espacio y lo que se saca de él son nuestros
        // hasta soltarlos.
        unsafe {
            let space = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
            if !space.is_null() {
                let mut tag = CGColorSpaceCopyPropertyList(space);
                if tag.is_null() {
                    tag = CGColorSpaceCopyICCData(space);
                }
                if !tag.is_null() {
                    IOSurfaceSetValue(raw.as_ptr(), kIOSurfaceColorSpace, tag);
                    core_foundation::base::CFRelease(tag);
                }
                core_foundation::base::CFRelease(space);
            }
        }
        // Las filas de los píxeles tienen que caber en la memoria de la superficie.
        // SAFETY: `raw` es una IOSurface viva.
        let (stride, size) = unsafe { (IOSurfaceGetBytesPerRow(raw.as_ptr()), IOSurfaceGetAllocSize(raw.as_ptr())) };
        (stride >= w * 4 && stride.checked_mul(h).is_some_and(|n| n <= size)).then_some(surface)
    }

    pub fn width(&self) -> usize {
        self.w
    }

    pub fn height(&self) -> usize {
        self.h
    }

    /// ¿La está leyendo aún el compositor? (Sigue en pantalla o acaba de salir de ella.)
    pub fn in_use(&self) -> bool {
        // SAFETY: `raw` es una IOSurface viva.
        unsafe { IOSurfaceIsInUse(self.raw.as_ptr()) != 0 }
    }

    /// La hace volátil o no; devuelve en qué estado estaba (`None` si falla).
    pub fn set_purgeable(&self, volatile: bool) -> Option<Purgeable> {
        let mut old = 0u32;
        // SAFETY: `raw` es una IOSurface viva. 0: no volátil, 1: volátil, 2: vaciada.
        if unsafe { IOSurfaceSetPurgeable(self.raw.as_ptr(), volatile as u32, &mut old) } != 0 {
            return None;
        }
        Some(match old {
            0 => Purgeable::Kept,
            1 => Purgeable::Volatile,
            _ => Purgeable::Emptied,
        })
    }

    /// Da acceso a los píxeles mientras dura `f`: `h` filas de `stride` bytes (el segundo
    /// argumento), de las que se usan los primeros `w * 4`. Si no se puede, `f` no se llama.
    pub fn with_pixels(&mut self, f: impl FnOnce(&mut [u8], usize)) {
        let raw = self.raw.as_ptr();
        // SAFETY: entre Lock y Unlock la memoria de la superficie es nuestra; `new` comprueba que
        // las `h` filas de `stride` bytes caben en ella, y `&mut self` impide otro acceso a la vez.
        unsafe {
            if IOSurfaceLock(raw, 0, std::ptr::null_mut()) != 0 {
                return;
            }
            let stride = IOSurfaceGetBytesPerRow(raw);
            let base = IOSurfaceGetBaseAddress(raw).cast::<u8>();
            if !base.is_null() {
                f(std::slice::from_raw_parts_mut(base, stride * self.h), stride);
            }
            IOSurfaceUnlock(raw, 0, std::ptr::null_mut());
        }
    }

    /// Una textura de Metal cuya memoria es la de la superficie: lo que pinte en ella la GPU es
    /// lo que enseña la capa que la tenga de contenido (hay que esperar a que acabe antes de
    /// ponérsela). La textura retiene la superficie.
    pub fn texture(&self, device: &ProtocolObject<dyn MTLDevice>) -> Option<Retained<ProtocolObject<dyn MTLTexture>>> {
        // SAFETY: un constructor sin punteros; Metal valida el formato y el tamaño al crear la textura.
        let desc = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                MTLPixelFormat::BGRA8Unorm,
                self.w,
                self.h,
                false,
            )
        };
        desc.setUsage(MTLTextureUsage::RenderTarget);
        desc.setStorageMode(MTLStorageMode::Shared);
        // SAFETY: `raw` es una IOSurface viva (un `IOSurfaceRef` es ese mismo puntero), BGRA de
        // `w`×`h` como dice el descriptor; la referencia no sobrevive a `self`.
        let surface = unsafe { &*self.raw.as_ptr().cast::<objc2_io_surface::IOSurfaceRef>() };
        device.newTextureWithDescriptor_iosurface_plane(&desc, surface, 0)
    }

    /// La pone como contenido de `layer`.
    pub fn show_in(&self, layer: &CALayer) {
        // SAFETY: una IOSurface es un objeto (la clase IOSurface) que vale como contenido de una
        // capa.
        unsafe { layer.setContents(Some(&*self.raw.as_ptr().cast::<AnyObject>())) };
    }
}

/// Quita el contenido de la capa.
pub fn clear_contents(layer: &CALayer) {
    // SAFETY: sin contenido.
    unsafe { layer.setContents(None) };
}
