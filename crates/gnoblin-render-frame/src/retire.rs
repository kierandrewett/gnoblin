/// How far the GPU has got through the work a renderer submitted.
///
/// Both counts only grow while the device lives, and a submission is counted whatever it drew. A client's buffer that
/// any submission up to `submitted` may have read is safe to release once `retired` reaches that count. Everything
/// zero, the default, is a renderer with nothing outstanding. GLES counts frames across every context of the process,
/// Vulkan the submissions on its device's timeline.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Retirement {
    /// The number of the last submission, counted from one.
    pub submitted: u64,
    /// The number of the last submission the GPU has finished, and every one before it.
    pub retired: u64,
}
