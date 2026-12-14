//! Xcursor themes: `<search root>/<theme>/cursors/<shape>` files, read through
//! [`CursorFiles`], following the `Inherits=` links of `index.theme`.
//!
//! The file format is parsed by the `xcursor` crate. Frames are kept at the
//! nominal size [`nominal_for`] picks for the physical size, then resampled per
//! axis to it, so an animated cursor keeps every frame and its delay. Themes
//! are searched in inheritance order, breadth first, and within a theme the
//! shape names are tried in the order [`candidates`] gives.

use std::collections::VecDeque;

use crate::{
    CursorFiles, CursorFrame, CursorImages, CursorProvider, CursorRequest, FileError, Lookup, MAX_FRAMES, ProviderKind,
    SearchPath, candidates, is_contained, nominal_for, premultiplied, scale_hotspot, scale_length,
};

/// The deepest `Inherits=` chain followed from the requested theme.
const MAX_INHERIT_DEPTH: usize = 8;

/// The most themes one lookup visits, counting the requested theme.
const MAX_THEMES: usize = 32;

/// The Xcursor provider.
#[derive(Clone, Copy, Debug, Default)]
pub struct Xcursor;

impl CursorProvider for Xcursor {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Xcursor
    }

    fn lookup(&self, request: &CursorRequest<'_>, files: &dyn CursorFiles) -> Lookup {
        if !is_contained(request.theme) {
            return Lookup::Miss;
        }
        let themes = match inheritance(files, request.theme) {
            Ok(themes) => themes,
            Err(reason) => return Lookup::Failed(reason),
        };
        let names = candidates(request.shape);
        for theme in &themes {
            for name in &names {
                let relative = format!("cursors/{name}");
                let label = format!("{theme}/{relative}");
                match files.read(SearchPath::Xcursor, theme, &relative) {
                    Ok(None) => {}
                    Ok(Some(bytes)) => {
                        return match load(&bytes, request.physical, &label) {
                            Ok(images) => Lookup::Found(images),
                            Err(reason) => Lookup::Failed(reason),
                        };
                    }
                    Err(error) => return Lookup::Failed(file_failure(&label, &error)),
                }
            }
        }
        Lookup::Miss
    }
}

/// The requested theme followed by every theme it inherits from, breadth first.
/// A name that is not a plain relative path, or one already listed, is skipped,
/// which breaks cycles. The walk stops at [`MAX_INHERIT_DEPTH`] and [`MAX_THEMES`].
fn inheritance(files: &dyn CursorFiles, theme: &str) -> Result<Vec<String>, String> {
    let mut order = vec![theme.to_owned()];
    let mut frontier = VecDeque::from([(theme.to_owned(), 0_usize)]);
    while let Some((current, depth)) = frontier.pop_front() {
        if depth >= MAX_INHERIT_DEPTH {
            continue;
        }
        let index = match files.read(SearchPath::Xcursor, &current, "index.theme") {
            Ok(Some(bytes)) => bytes,
            Ok(None) => continue,
            Err(error) => return Err(file_failure(&format!("{current}/index.theme"), &error)),
        };
        for parent in inherits(&index) {
            if order.len() >= MAX_THEMES {
                return Ok(order);
            }
            if !is_contained(&parent) || order.contains(&parent) {
                continue;
            }
            order.push(parent.clone());
            frontier.push_back((parent, depth + 1));
        }
    }
    Ok(order)
}

/// The theme names on the `Inherits=` lines of an `index.theme` file.
fn inherits(index: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(index);
    text.lines()
        .filter_map(|line| line.trim().strip_prefix("Inherits")?.trim_start().strip_prefix('='))
        .flat_map(|value| value.split([',', ';']))
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Parses one Xcursor file and builds its images at `physical` pixels.
fn load(bytes: &[u8], physical: u32, label: &str) -> Result<CursorImages, String> {
    let images = xcursor::parser::parse_xcursor(bytes).ok_or_else(|| format!("{label}: not an Xcursor file"))?;
    let nominal = nominal_for(physical, images.iter().map(|image| image.size))
        .ok_or_else(|| format!("{label}: the file has no images"))?;
    let chosen: Vec<_> = images.iter().filter(|image| image.size == nominal).collect();
    if chosen.len() > MAX_FRAMES {
        return Err(format!("{label}: {} frames, more than {MAX_FRAMES}", chosen.len()));
    }
    let Some(&first) = chosen.first() else {
        return Err(format!("{label}: the file has no images"));
    };

    let mut frames = Vec::with_capacity(chosen.len());
    for image in &chosen {
        // Each pixel is one little-endian ARGB word, so its bytes are B, G, R, A. The
        // crate's `pixels_rgba` holds those raw bytes; its `pixels_argb` is rotated.
        let pixels = image
            .pixels_rgba
            .as_chunks::<4>()
            .0
            .iter()
            .map(|px| premultiplied(px[2], px[1], px[0], px[3]))
            .collect();
        let frame = CursorFrame::new(image.width, image.height, pixels, image.delay)
            .map_err(|error| format!("{label}: {error}"))?;
        frames.push(frame);
    }
    let native = CursorImages::new((0, 0), frames).map_err(|error| format!("{label}: {error}"))?;

    let (width, height) = (first.width, first.height);
    let (target_width, target_height) = (
        scale_length(width, nominal, physical),
        scale_length(height, nominal, physical),
    );
    let resized = native
        .resampled(target_width, target_height)
        .map_err(|error| format!("{label}: {error}"))?;
    let hotspot = (
        i64::from(scale_hotspot(first.xhot, width, target_width)),
        i64::from(scale_hotspot(first.yhot, height, target_height)),
    );
    CursorImages::new(hotspot, resized.frames().to_vec()).map_err(|error| format!("{label}: {error}"))
}

/// The reason a file could not be read, naming the file.
fn file_failure(label: &str, error: &FileError) -> String {
    format!("{label}: {error}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inherits_splits_comma_and_semicolon_lists() {
        let index = b"[Icon Theme]\nName=Test\nInherits=Adwaita, hicolor;core\n";
        assert_eq!(inherits(index), vec!["Adwaita", "hicolor", "core"]);
    }

    #[test]
    fn inherits_ignores_absent_or_empty_keys() {
        assert!(inherits(b"[Icon Theme]\nName=Test\n").is_empty());
        assert!(inherits(b"Inherits=\n").is_empty());
    }

    /// The Xcursor chunk type of an image.
    const IMAGE: u32 = 0xfffd_0002;

    /// An Xcursor file of `frames` frames at each nominal size of `sizes`, as a stock animated cursor is laid out:
    /// every frame a square of its size, filled with its frame number, shown for 20 ms.
    fn animated(sizes: &[u32], frames: u32) -> Vec<u8> {
        let images: Vec<(u32, u32)> = sizes
            .iter()
            .flat_map(|&size| (0..frames).map(move |frame| (size, frame)))
            .collect();
        let count = u32::try_from(images.len()).expect("a test file's image count");
        let mut file = Vec::new();
        let word = |file: &mut Vec<u8>, value: u32| file.extend_from_slice(&value.to_le_bytes());
        file.extend_from_slice(b"Xcur");
        for value in [16, 0x1_0000, count] {
            word(&mut file, value);
        }
        let mut position = 16 + 12 * count;
        for &(size, _) in &images {
            for value in [IMAGE, size, position] {
                word(&mut file, value);
            }
            position += 36 + size * size * 4;
        }
        for &(size, frame) in &images {
            for value in [36, IMAGE, size, 1, size, size, size / 2, size / 2, 20] {
                word(&mut file, value);
            }
            for _ in 0..size * size {
                word(&mut file, 0xff00_0000 | frame);
            }
        }
        file
    }

    fn request(physical: u32) -> CursorRequest<'static> {
        CursorRequest {
            theme: "Stock",
            shape: "progress",
            physical,
        }
    }

    #[test]
    fn a_stock_animated_cursor_past_a_megabyte_loads_every_frame() {
        // Adwaita's `progress`: 60 frames at six sizes, about 4.5 MiB.
        let file = animated(&[24, 30, 36, 48, 72, 96], 60);
        assert!(
            file.len() as u64 > crate::MAX_FILE_BYTES,
            "the file is past the old limit"
        );
        let files = crate::MemoryFiles::new().with_file(SearchPath::Xcursor, "Stock/cursors/progress", file);
        let Lookup::Found(images) = Xcursor.lookup(&request(24), &files) else {
            panic!("a stock animated cursor loads");
        };
        assert_eq!(images.frames().len(), 60, "every frame of the size drawn");
        assert_eq!(images.width(), 24, "drawn at the size asked for");
    }

    #[test]
    fn an_xcursor_file_past_its_limit_is_a_named_failure() {
        let limit = crate::MAX_XCURSOR_FILE_BYTES;
        let oversized = vec![0; usize::try_from(limit + 1).expect("the limit fits memory")];
        let files = crate::MemoryFiles::new().with_file(SearchPath::Xcursor, "Stock/cursors/progress", oversized);
        assert_eq!(
            Xcursor.lookup(&request(24), &files),
            Lookup::Failed(format!("Stock/cursors/progress: larger than {limit} bytes"))
        );
    }

    #[test]
    fn the_installed_adwaita_progress_cursor_loads() {
        // The real file, when the machine has the theme; the synthetic one above runs everywhere.
        let path = std::path::Path::new("/usr/share/icons/Adwaita/cursors/progress");
        if !path.is_file() {
            eprintln!("skipped: {} is not installed", path.display());
            return;
        }
        let files = crate::FsFiles::from_environment();
        let request = CursorRequest {
            theme: "Adwaita",
            shape: "progress",
            physical: 24,
        };
        match Xcursor.lookup(&request, &files) {
            Lookup::Found(images) => assert!(images.frames().len() > 1, "the busy pointer is animated"),
            other => panic!("Adwaita's progress cursor does not load: {other:?}"),
        }
    }
}
