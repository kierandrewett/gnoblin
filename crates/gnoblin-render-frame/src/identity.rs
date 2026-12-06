//! What draws an output, as its driver names it: the renderer kind, the graphics API version and the driver's own
//! names for the device and for itself. Each renderer reads these once, when it is made; nothing here is interpreted,
//! so a status line or a bug report shows what the driver said. A value the driver does not report is empty.

/// What draws one output.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RendererIdentity {
    /// `gles`, `vulkan` or `software`.
    pub kind: &'static str,
    /// The version of the graphics API the context or device offers: `3.2` for OpenGL ES (`GL_MAJOR_VERSION` and
    /// `GL_MINOR_VERSION`), `1.4.311` for Vulkan (the device's `apiVersion`). Empty for the software renderer.
    pub api_version: String,
    /// The device as the driver names it: `GL_RENDERER`, or the Vulkan device's `deviceName`. Empty for the software
    /// renderer.
    pub device: String,
    /// The driver's name for itself: `eglGetDisplayDriverName` (`EGL_MESA_query_driver`) for OpenGL ES, empty when
    /// the display does not offer it; the Vulkan driver's `driverName`; `pixman` for the software renderer.
    pub driver: String,
    /// What the driver says of its own version: the vendor-specific part of `GL_VERSION` after `OpenGL ES N.M`, or
    /// the Vulkan driver's `driverInfo`. Empty when the driver says nothing.
    pub driver_info: String,
}

impl RendererIdentity {
    /// The software renderer's: Pixman on the CPU, with no device and no graphics API.
    #[must_use]
    pub fn software() -> Self {
        Self {
            kind: "software",
            driver: "pixman".to_owned(),
            ..Self::default()
        }
    }
}

/// The vendor-specific part of an OpenGL ES `GL_VERSION` string, which the specification shapes as
/// `OpenGL ES N.M <vendor-specific information>`: what follows the version number, or empty when there is nothing.
#[must_use]
pub fn gles_driver_info(version: &str) -> &str {
    let Some(rest) = version.strip_prefix("OpenGL ES ") else {
        return "";
    };
    // The version number is the first word after the prefix (`3.2`, or `3.2-something` for a few drivers).
    rest.split_once(' ').map_or("", |(_, info)| info.trim())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_vendor_part_of_a_gles_version_is_what_follows_the_number() {
        assert_eq!(gles_driver_info("OpenGL ES 3.2 Mesa 25.1.3"), "Mesa 25.1.3");
        assert_eq!(gles_driver_info("OpenGL ES 3.2 NVIDIA 575.64"), "NVIDIA 575.64");
        assert_eq!(gles_driver_info("OpenGL ES 3.2"), "");
        assert_eq!(gles_driver_info("4.6 (Core Profile) Mesa 25.1.3"), "");
    }
}
