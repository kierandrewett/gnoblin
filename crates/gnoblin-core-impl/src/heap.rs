//! The allocator policy of the compositor process: pictures and render targets go back to the system when they are freed.
//!
//! The compositor and the plugins in its process hold a picture for each surface a plugin draws, and a plugin that draws at
//! a supersampled output makes them big (one picture of a 5120x2880 output is 56 MiB; a wallpaper cut into tiles is nine of
//! 6 MiB). They are made and dropped whenever a plugin redraws, an output changes size or supersample, or a plugin
//! reloads. glibc's malloc raises its mmap threshold to the size of every block it frees (up to 32 MiB), so after the
//! first tile is freed every later block of that size comes from the arenas, and a block freed from the middle of an
//! arena is not given back. Measured on a headless session at 2560x1440 with a full plugin set, the resident anonymous
//! memory after three supersample changes was 1.04 GiB, of which 0.43 GiB was freed memory the arenas kept; with the
//! threshold fixed it was 0.64 GiB and did not grow with the changes.
//!
//! Setting the threshold fixes it (glibc then stops adjusting it) and makes each picture its own mapping, which `free`
//! unmaps at once. The trim threshold is fixed too, so the top of the main arena is not given back and taken again with
//! each small free.
#![allow(unsafe_code)]

/// A block of at least this many bytes is a mapping of its own.
///
/// Larger than the pictures of a panel and a toolbar (each a few hundred KiB at most, redrawn often, so a mapping each time
/// would cost a page fault for every page of every redraw) and smaller than the picture of a wallpaper tile, a render
/// target or a full-height panel.
pub const MMAP_THRESHOLD: usize = 4 << 20;

/// The top of the main arena is given back when it is at least this big.
pub const TRIM_THRESHOLD: usize = 16 << 20;

/// Sets the policy for the whole process, plugins included: they use the same allocator. Call it once, before the session's
/// threads start allocating. It does nothing on a C library that is not glibc, whose allocator does not grow resident memory
/// this way.
pub fn tune() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        // SAFETY: `mallopt` only sets allocator parameters; any value is accepted or refused with 0.
        unsafe {
            libc::mallopt(libc::M_MMAP_THRESHOLD, MMAP_THRESHOLD as libc::c_int);
            libc::mallopt(libc::M_TRIM_THRESHOLD, TRIM_THRESHOLD as libc::c_int);
        }
    }
}

#[cfg(all(test, target_os = "linux", target_env = "gnu"))]
mod tests {
    use super::*;

    /// The bytes the allocator holds in mappings of their own right now.
    fn mapped() -> usize {
        // SAFETY: `mallinfo2` only reads the allocator's counters.
        unsafe { libc::mallinfo2() }.hblkhd
    }

    /// Frees a block of `size` bytes after touching it: what raises glibc's mmap threshold when nothing fixes it.
    fn make_and_drop(size: usize) {
        let mut block = vec![0u8; size];
        block[size / 2] = 1;
        std::hint::black_box(&block);
    }

    #[test]
    fn a_picture_is_a_mapping_of_its_own_whatever_was_freed_before() {
        tune();
        // Without the policy this raises the threshold to 16 MiB, and the next 8 MiB block comes from an arena.
        make_and_drop(16 << 20);
        let before = mapped();
        let picture = vec![7u8; 8 << 20];
        let during = mapped();
        std::hint::black_box(&picture);
        assert!(
            during >= before + (8 << 20),
            "an 8 MiB block is in an arena, so freeing it returns nothing: {before} -> {during}"
        );
        drop(picture);
        assert!(
            mapped() < during,
            "the mapping of a freed picture is still held: {during} -> {}",
            mapped()
        );
    }
}
