//! IOSurface: shared-memory images between midterm and the window compositor, displayed by a
//! Core Animation layer without copying.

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

/// A `w`×`h` BGRA image (4 bytes per pixel).
pub struct Surface {
    /// Owned reference to an IOSurface.
    raw: NonNull<c_void>,
    w: usize,
    h: usize,
}

impl Drop for Surface {
    fn drop(&mut self) {
        // SAFETY: releases our owned reference.
        unsafe { core_foundation::base::CFRelease(self.raw.as_ptr().cast_const()) };
    }
}

/// Purgeable state of a surface (`IOSurfaceSetPurgeable`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purgeable {
    /// Non-volatile: backing memory is retained.
    Kept,
    /// Volatile: the OS may reclaim backing memory under pressure.
    Volatile,
    /// Reclaimed by the OS: contents were discarded.
    Emptied,
}

impl Surface {
    /// Creates an sRGB BGRA surface matching the color space of Metal layer drawables.
    pub fn new(w: usize, h: usize) -> Option<Surface> {
        if w == 0 || h == 0 {
            return None;
        }
        let num = |v: usize| CFNumber::from(v as i64).as_CFType();
        // SAFETY: keys are constants from `IOSurface.framework`.
        let key = |k: CFStringRef| unsafe { CFString::wrap_under_get_rule(k) };
        // SAFETY: reads immutable C static constants.
        let props: CFDictionary<CFString, CFType> = unsafe {
            CFDictionary::from_CFType_pairs(&[
                (key(kIOSurfaceWidth), num(w)),
                (key(kIOSurfaceHeight), num(h)),
                (key(kIOSurfaceBytesPerElement), num(4)),
                (key(kIOSurfacePixelFormat), num(u32::from_be_bytes(*b"BGRA") as usize)),
            ])
        };
        // SAFETY: dictionary stays alive for the call; returns an owned reference or null.
        let raw = NonNull::new(unsafe { IOSurfaceCreate(props.as_concrete_TypeRef()) })?;
        let surface = Surface { raw, w, h };
        // Tagging by color space name lets Core Animation recognize it immediately whenever the
        // surface becomes layer contents; an ICC profile forced full parsing on every frame.
        // SAFETY: `raw` is a live IOSurface; the color space and derived tag are owned until
        // released.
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
        // Pixel rows must fit within the surface's allocated memory.
        // SAFETY: `raw` is a live IOSurface.
        let (stride, size) = unsafe { (IOSurfaceGetBytesPerRow(raw.as_ptr()), IOSurfaceGetAllocSize(raw.as_ptr())) };
        (stride >= w * 4 && stride.checked_mul(h).is_some_and(|n| n <= size)).then_some(surface)
    }

    pub fn width(&self) -> usize {
        self.w
    }

    pub fn height(&self) -> usize {
        self.h
    }

    /// Whether the compositor is still reading this surface (on screen or just retired).
    pub fn in_use(&self) -> bool {
        // SAFETY: `raw` is a live IOSurface.
        unsafe { IOSurfaceIsInUse(self.raw.as_ptr()) != 0 }
    }

    /// Marks the surface volatile or non-volatile; returns its previous state (`None` on error).
    pub fn set_purgeable(&self, volatile: bool) -> Option<Purgeable> {
        let mut old = 0u32;
        // SAFETY: `raw` is a live IOSurface. 0: non-volatile, 1: volatile, 2: empty.
        if unsafe { IOSurfaceSetPurgeable(self.raw.as_ptr(), volatile as u32, &mut old) } != 0 {
            return None;
        }
        Some(match old {
            0 => Purgeable::Kept,
            1 => Purgeable::Volatile,
            _ => Purgeable::Emptied,
        })
    }

    /// Grants pixel access for the duration of `f`: `h` rows of `stride` bytes (second argument),
    /// using the first `w * 4` bytes per row. If locking fails, `f` is not called.
    pub fn with_pixels(&mut self, f: impl FnOnce(&mut [u8], usize)) {
        let raw = self.raw.as_ptr();
        // SAFETY: surface memory is exclusively accessible between Lock and Unlock; `new` verified
        // that `h` rows of `stride` bytes fit, and `&mut self` prevents concurrent access.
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

    /// Creates a Metal texture backed by this surface: GPU rendering to the texture appears on
    /// any layer using the surface as contents (wait for GPU completion before assigning). The
    /// texture retains the surface.
    pub fn texture(&self, device: &ProtocolObject<dyn MTLDevice>) -> Option<Retained<ProtocolObject<dyn MTLTexture>>> {
        // SAFETY: pointer-free constructor; Metal validates format and dimensions on texture creation.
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
        // SAFETY: `raw` is a live IOSurface (`IOSurfaceRef` is the same pointer), matching the
        // `w`×`h` BGRA descriptor; the borrow does not outlive `self`.
        let surface = unsafe { &*self.raw.as_ptr().cast::<objc2_io_surface::IOSurfaceRef>() };
        device.newTextureWithDescriptor_iosurface_plane(&desc, surface, 0)
    }

    /// Assigns this surface as `layer`'s contents.
    pub fn show_in(&self, layer: &CALayer) {
        // SAFETY: an IOSurface is a valid ObjC object (class `IOSurface`) accepted as layer
        // contents.
        unsafe { layer.setContents(Some(&*self.raw.as_ptr().cast::<AnyObject>())) };
    }
}

/// Clears the layer's contents.
pub fn clear_contents(layer: &CALayer) {
    // SAFETY: passing `None` clears contents.
    unsafe { layer.setContents(None) };
}
