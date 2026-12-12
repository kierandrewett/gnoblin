//! The EGL calls that import a session's frame in a GPU buffer (a dmabuf) into the window's GL context.
//!
//! eframe draws with GL through glutin's EGL and hands the window a `glow` context, not the EGL display. The import needs
//! four entry points glutin does not expose: `eglCreateImageKHR` with `EGL_LINUX_DMA_BUF_EXT`, `eglDestroyImageKHR`,
//! `glEGLImageTargetTexture2DOES`, and `eglQueryDmaBufModifiersEXT`, which says the format and modifier pairs the session
//! may draw its frames into. They are loaded from `libEGL.so.1` at run time, as glutin loads EGL, and called on the
//! window's thread with eframe's context current, against the display that context is on (`eglGetCurrentDisplay`).
//! Every call is `unsafe` (a C function through a pointer), so this module alone allows `unsafe_code` (the crate denies
//! it).
#![allow(unsafe_code)]

use std::ffi::{CStr, c_char, c_void};
use std::os::fd::AsRawFd as _;

use gnoblin_devkit::display::GpuFrame;

type Display = *mut c_void;
type RawImage = *mut c_void;

const EGL_NO_DISPLAY: Display = std::ptr::null_mut();
const EGL_NO_IMAGE: RawImage = std::ptr::null_mut();
const EGL_EXTENSIONS: i32 = 0x3055;
const EGL_NONE: i32 = 0x3038;
const EGL_WIDTH: i32 = 0x3057;
const EGL_HEIGHT: i32 = 0x3056;
const EGL_LINUX_DMA_BUF_EXT: u32 = 0x3270;
const EGL_LINUX_DRM_FOURCC_EXT: i32 = 0x3271;
const EGL_DMA_BUF_PLANE0_FD_EXT: i32 = 0x3272;
const EGL_DMA_BUF_PLANE0_OFFSET_EXT: i32 = 0x3273;
const EGL_DMA_BUF_PLANE0_PITCH_EXT: i32 = 0x3274;
const EGL_DMA_BUF_PLANE0_MODIFIER_LO_EXT: i32 = 0x3443;
const EGL_DMA_BUF_PLANE0_MODIFIER_HI_EXT: i32 = 0x3444;
const GL_TEXTURE_2D: u32 = 0x0DE1;

/// The DRM modifier of a linear buffer, which every driver that imports dmabufs reads.
const LINEAR: u64 = 0;

/// The formats a session's frame comes in: `argb8888` and `xrgb8888`, the 32-bit colour formats every renderer draws.
const FOURCCS: [u32; 2] = [u32::from_le_bytes(*b"AR24"), u32::from_le_bytes(*b"XR24")];

/// The attribute list `eglCreateImageKHR` imports `frame` with: its size, layout, fd, offset, stride and modifier.
pub fn import_attributes(frame: &GpuFrame) -> Vec<i32> {
    let int = |value: u32| i32::from_ne_bytes(value.to_ne_bytes());
    let [low, high] = [frame.modifier as u32, (frame.modifier >> 32) as u32];
    vec![
        EGL_WIDTH,
        int(frame.width),
        EGL_HEIGHT,
        int(frame.height),
        EGL_LINUX_DRM_FOURCC_EXT,
        int(frame.fourcc),
        EGL_DMA_BUF_PLANE0_FD_EXT,
        frame.fd.as_raw_fd(),
        EGL_DMA_BUF_PLANE0_OFFSET_EXT,
        int(frame.offset),
        EGL_DMA_BUF_PLANE0_PITCH_EXT,
        int(frame.stride),
        EGL_DMA_BUF_PLANE0_MODIFIER_LO_EXT,
        int(low),
        EGL_DMA_BUF_PLANE0_MODIFIER_HI_EXT,
        int(high),
        EGL_NONE,
    ]
}

/// The EGL entry points the import needs, for the display of the context current when they were loaded.
pub struct Egl {
    display: Display,
    create_image: unsafe extern "C" fn(Display, *mut c_void, u32, *mut c_void, *const i32) -> RawImage,
    destroy_image: unsafe extern "C" fn(Display, RawImage) -> u32,
    image_target_texture: unsafe extern "C" fn(u32, RawImage),
    query_modifiers: unsafe extern "C" fn(Display, i32, i32, *mut u64, *mut u32, *mut i32) -> u32,
    // Declared last, so it is dropped after the functions above that point into it.
    _library: libloading::Library,
}

impl std::fmt::Debug for Egl {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("Egl").finish_non_exhaustive()
    }
}

impl Egl {
    /// Loads the entry points for the display of the EGL context current on this thread, if that display imports
    /// dmabufs with modifiers (`EGL_EXT_image_dma_buf_import` and `EGL_EXT_image_dma_buf_import_modifiers`).
    ///
    /// # Errors
    ///
    /// Why the window cannot import a GPU buffer: no `libEGL`, no current display, or a missing extension or entry
    /// point. The casts then take shared memory.
    pub fn load() -> Result<Self, String> {
        // SAFETY: libEGL's initialisers have no requirements; glutin has loaded the same library already.
        let library =
            unsafe { libloading::Library::new("libEGL.so.1") }.map_err(|error| format!("no libEGL: {error}"))?;
        // SAFETY: the symbols are EGL 1.4's, with these C signatures.
        let (get_proc_address, get_current_display, query_string) = unsafe {
            (
                *library
                    .get::<unsafe extern "C" fn(*const c_char) -> *mut c_void>(b"eglGetProcAddress\0")
                    .map_err(|error| format!("no eglGetProcAddress: {error}"))?,
                *library
                    .get::<unsafe extern "C" fn() -> Display>(b"eglGetCurrentDisplay\0")
                    .map_err(|error| format!("no eglGetCurrentDisplay: {error}"))?,
                *library
                    .get::<unsafe extern "C" fn(Display, i32) -> *const c_char>(b"eglQueryString\0")
                    .map_err(|error| format!("no eglQueryString: {error}"))?,
            )
        };
        // SAFETY: a plain query of this thread's state.
        let display = unsafe { get_current_display() };
        if display == EGL_NO_DISPLAY {
            return Err("the window has no current EGL display".to_owned());
        }
        // SAFETY: `display` is the current, initialised display; the answer is a NUL-terminated string EGL owns.
        let extensions = unsafe { query_string(display, EGL_EXTENSIONS) };
        if extensions.is_null() {
            return Err("the EGL display lists no extensions".to_owned());
        }
        // SAFETY: as above.
        let extensions = unsafe { CStr::from_ptr(extensions) }.to_string_lossy();
        let listed = |name: &str| extensions.split_ascii_whitespace().any(|extension| extension == name);
        for needed in ["EGL_EXT_image_dma_buf_import", "EGL_EXT_image_dma_buf_import_modifiers"] {
            if !listed(needed) {
                return Err(format!("the EGL display does not have {needed}"));
            }
        }
        let address = |name: &CStr| {
            // SAFETY: `eglGetProcAddress` takes a NUL-terminated name and answers null for one it does not know.
            let pointer = unsafe { get_proc_address(name.as_ptr()) };
            (!pointer.is_null())
                .then_some(pointer)
                .ok_or_else(|| format!("no {}", name.to_string_lossy()))
        };
        let create = address(c"eglCreateImageKHR")?;
        let destroy = address(c"eglDestroyImageKHR")?;
        let target = address(c"glEGLImageTargetTexture2DOES")?;
        let query = address(c"eglQueryDmaBufModifiersEXT")?;
        // SAFETY: the pointers EGL answered for these names, which have these signatures (EGL_KHR_image_base,
        // GL_OES_EGL_image and EGL_EXT_image_dma_buf_import_modifiers).
        let (create_image, destroy_image, image_target_texture, query_modifiers) = unsafe {
            (
                std::mem::transmute::<
                    *mut c_void,
                    unsafe extern "C" fn(Display, *mut c_void, u32, *mut c_void, *const i32) -> RawImage,
                >(create),
                std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Display, RawImage) -> u32>(destroy),
                std::mem::transmute::<*mut c_void, unsafe extern "C" fn(u32, RawImage)>(target),
                std::mem::transmute::<
                    *mut c_void,
                    unsafe extern "C" fn(Display, i32, i32, *mut u64, *mut u32, *mut i32) -> u32,
                >(query),
            )
        };
        Ok(Self {
            display,
            create_image,
            destroy_image,
            image_target_texture,
            query_modifiers,
            _library: library,
        })
    }

    /// The format and modifier pairs the session may draw its frames into for this display to import: the modifiers the
    /// driver lists for `argb8888` and `xrgb8888` (those it can only sample as external images left out), and linear,
    /// which every importer reads.
    #[must_use]
    pub fn formats(&self) -> Vec<(u32, u64)> {
        let mut formats = Vec::new();
        for fourcc in FOURCCS {
            let code = i32::from_ne_bytes(fourcc.to_ne_bytes());
            let mut count = 0i32;
            // SAFETY: the display is the loading context's; a zero-length query only writes the count.
            let asked = unsafe {
                (self.query_modifiers)(
                    self.display,
                    code,
                    0,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &raw mut count,
                )
            };
            let length = usize::try_from(count).unwrap_or(0);
            let mut modifiers = vec![0u64; length];
            let mut external = vec![0u32; length];
            let mut written = 0i32;
            // SAFETY: both arrays hold `count` entries, which is the most the call writes.
            let listed = asked != 0
                && length > 0
                && unsafe {
                    (self.query_modifiers)(
                        self.display,
                        code,
                        count,
                        modifiers.as_mut_ptr(),
                        external.as_mut_ptr(),
                        &raw mut written,
                    )
                } != 0;
            if listed {
                let written = usize::try_from(written).unwrap_or(0).min(length);
                formats.extend(
                    modifiers[..written]
                        .iter()
                        .zip(&external[..written])
                        .filter(|(_, external)| **external == 0)
                        .map(|(modifier, _)| (fourcc, *modifier)),
                );
            }
            if !formats.contains(&(fourcc, LINEAR)) {
                formats.push((fourcc, LINEAR));
            }
        }
        formats
    }

    /// Imports `frame`'s buffer as an image, which stays the buffer's until [`Egl::release`] gives it up.
    ///
    /// # Errors
    ///
    /// When the driver does not import the buffer.
    pub fn import(&self, frame: &GpuFrame) -> Result<Image, String> {
        let attributes = import_attributes(frame);
        // SAFETY: the display is the one the loading context is on, which the window keeps current on this thread; the
        // attribute list is EGL_NONE-terminated and its fd is open for the call.
        let image = unsafe {
            (self.create_image)(
                self.display,
                std::ptr::null_mut(),
                EGL_LINUX_DMA_BUF_EXT,
                std::ptr::null_mut(),
                attributes.as_ptr(),
            )
        };
        if image == EGL_NO_IMAGE {
            return Err("the driver did not import the session's GPU buffer".to_owned());
        }
        Ok(Image(image))
    }

    /// Makes `image` the storage of the texture bound to `GL_TEXTURE_2D`. Called again for each frame the session drew
    /// into the buffer: GL is told the buffer's contents changed outside it only when a texture is bound to its image
    /// (`GL_OES_EGL_image`), which costs no new import.
    pub fn bind(&self, image: &Image) {
        // SAFETY: the caller binds a texture to GL_TEXTURE_2D on the current context, and `image` is a live image of
        // this display (only `release` ends it, and it takes the image).
        unsafe { (self.image_target_texture)(GL_TEXTURE_2D, image.0) }
    }

    /// Gives `image` up; a texture bound to it keeps the buffer while the texture exists.
    pub fn release(&self, image: Image) {
        // SAFETY: `image` is a live image of this display, made by `import`, and is given up once.
        unsafe {
            (self.destroy_image)(self.display, image.0);
        }
    }
}

/// A GPU buffer the window imported ([`Egl::import`]), until [`Egl::release`] gives it up.
#[derive(Debug)]
pub struct Image(RawImage);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_is_imported_with_its_layout_fd_and_modifier_split_in_halves() {
        let fd = std::fs::File::open("/dev/null").expect("an fd");
        let frame = GpuFrame {
            fd: fd.into(),
            width: 2560,
            height: 1440,
            stride: 10240,
            offset: 64,
            modifier: 0x0100_0000_0000_0002,
            fourcc: FOURCCS[0],
        };
        let attributes = import_attributes(&frame);
        let raw = frame.fd.as_raw_fd();
        assert_eq!(
            attributes,
            [
                EGL_WIDTH,
                2560,
                EGL_HEIGHT,
                1440,
                EGL_LINUX_DRM_FOURCC_EXT,
                0x3432_5241,
                EGL_DMA_BUF_PLANE0_FD_EXT,
                raw,
                EGL_DMA_BUF_PLANE0_OFFSET_EXT,
                64,
                EGL_DMA_BUF_PLANE0_PITCH_EXT,
                10240,
                EGL_DMA_BUF_PLANE0_MODIFIER_LO_EXT,
                2,
                EGL_DMA_BUF_PLANE0_MODIFIER_HI_EXT,
                0x0100_0000,
                EGL_NONE,
            ]
        );
        assert_eq!(FOURCCS[1], 0x3432_5258, "xrgb8888 is 'XR24'");
    }
}
