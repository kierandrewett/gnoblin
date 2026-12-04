//! The hints of a `Notify`: what the agent keeps of the `a{sv}` an application sent.
//!
//! `urgency`, `resident`, `transient`, `desktop-entry` and the image (`image-data`, or the file `image-path` names) are read; every
//! other hint is only listed by name, so a plugin can tell that an application asked for something (a sound, a category) it may want to
//! honour. A hint of a type the specification does not give it is ignored, as a server must (it must not refuse the notification).

use std::collections::HashMap;
use std::fs::File;
use std::io::Read as _;
use std::path::Path;
use std::sync::Arc;

use zbus::{OwnedVariant, Variant};

use crate::model::{Hints, Urgency};

/// The most bytes an image may have, as a PNG or as a file.
pub const MAX_IMAGE: usize = 8 * 1024 * 1024;

/// The hints `hints` holds, read as the module says.
pub fn parse(hints: &HashMap<String, OwnedVariant>) -> Hints {
    let mut names: Vec<String> = hints.keys().cloned().collect();
    names.sort();
    let flag = |name: &str| matches!(hints.get(name).map(|value| &**value), Some(Variant::Bool(true)));
    let urgency = hints
        .get("urgency")
        .and_then(|value| number(value))
        .map_or(Urgency::Normal, Urgency::from_hint);
    let desktop_entry = match hints.get("desktop-entry").map(|value| &**value) {
        Some(Variant::Str(entry)) => entry.to_string(),
        _ => String::new(),
    };
    // The specification's order: the pixels, then a path; the icon of the notification is the plugin's to draw.
    let image = ["image-data", "image_data", "icon_data"]
        .iter()
        .find_map(|name| hints.get(*name).and_then(|value| raw_image(value)))
        .and_then(|raw| crate::image::png(&raw))
        .or_else(|| {
            ["image-path", "image_path"]
                .iter()
                .find_map(|name| match hints.get(*name).map(|value| &**value) {
                    Some(Variant::Str(path)) => read_file(path),
                    _ => None,
                })
        })
        .map(Arc::from);
    Hints {
        urgency,
        resident: flag("resident"),
        transient: flag("transient"),
        desktop_entry,
        image,
        names,
    }
}

/// An integer hint, whatever width the application used.
fn number(value: &Variant<'_>) -> Option<i64> {
    match value {
        Variant::U8(number) => Some(i64::from(*number)),
        Variant::I16(number) => Some(i64::from(*number)),
        Variant::U16(number) => Some(i64::from(*number)),
        Variant::I32(number) => Some(i64::from(*number)),
        Variant::U32(number) => Some(i64::from(*number)),
        Variant::I64(number) => Some(*number),
        _ => None,
    }
}

/// The struct `(iiibiiay)` of `image-data`.
fn raw_image(value: &Variant<'_>) -> Option<crate::image::Raw> {
    let Variant::Structure(structure) = value else {
        return None;
    };
    let [
        Variant::I32(width),
        Variant::I32(height),
        Variant::I32(rowstride),
        Variant::Bool(alpha),
        Variant::I32(bits),
        Variant::I32(channels),
        Variant::Array(pixels),
    ] = structure.fields()
    else {
        return None;
    };
    let mut data = Vec::with_capacity(pixels.len());
    for pixel in pixels.iter() {
        let Variant::U8(byte) = pixel else {
            return None;
        };
        data.push(*byte);
    }
    Some(crate::image::Raw {
        width: *width,
        height: *height,
        rowstride: *rowstride,
        alpha: *alpha,
        bits: *bits,
        channels: *channels,
        data,
    })
}

/// The bytes of the file an `image-path` names: an absolute path or a `file://` address. An icon name, or a file that is missing or
/// larger than [`MAX_IMAGE`], is no image.
fn read_file(path: &str) -> Option<Vec<u8>> {
    let path = path.strip_prefix("file://").unwrap_or(path);
    if !Path::new(path).is_absolute() {
        return None;
    }
    let mut bytes = Vec::new();
    File::open(path)
        .ok()?
        .take(MAX_IMAGE as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() <= MAX_IMAGE && !bytes.is_empty()).then_some(bytes)
}

#[cfg(test)]
mod tests {
    use zbus::Structure;

    use super::*;

    fn owned(value: Variant<'_>) -> OwnedVariant {
        OwnedVariant::try_from(value).expect("a value without file descriptors")
    }

    fn pixels(width: i32, height: i32) -> Variant<'static> {
        let bytes = vec![0x80_u8; usize::try_from(width * height * 4).expect("a size")];
        Variant::from(Structure::from((width, height, width * 4, true, 8_i32, 4_i32, bytes)))
    }

    #[test]
    fn the_hints_the_agent_keeps_are_read_and_the_rest_are_listed_by_name() {
        let mut hints = HashMap::new();
        hints.insert("urgency".to_owned(), owned(Variant::U8(2)));
        hints.insert("resident".to_owned(), owned(Variant::Bool(true)));
        hints.insert("transient".to_owned(), owned(Variant::Bool(false)));
        hints.insert("desktop-entry".to_owned(), owned(Variant::from("firefox")));
        hints.insert("sound-name".to_owned(), owned(Variant::from("message")));
        let parsed = parse(&hints);
        assert_eq!(parsed.urgency, Urgency::Critical);
        assert!(parsed.resident && !parsed.transient);
        assert_eq!(parsed.desktop_entry, "firefox");
        assert_eq!(
            parsed.names,
            ["desktop-entry", "resident", "sound-name", "transient", "urgency"]
        );
        assert!(parsed.image.is_none());
    }

    #[test]
    fn a_hint_of_the_wrong_type_is_ignored_not_refused() {
        let mut hints = HashMap::new();
        hints.insert("urgency".to_owned(), owned(Variant::from("loud")));
        hints.insert("resident".to_owned(), owned(Variant::from("yes")));
        hints.insert("desktop-entry".to_owned(), owned(Variant::U8(1)));
        let parsed = parse(&hints);
        assert_eq!(parsed.urgency, Urgency::Normal);
        assert!(!parsed.resident);
        assert_eq!(parsed.desktop_entry, "");
        assert_eq!(parsed.names.len(), 3, "it is still listed");
    }

    #[test]
    fn image_data_becomes_a_png() {
        let mut hints = HashMap::new();
        hints.insert("image-data".to_owned(), owned(pixels(2, 2)));
        let image = parse(&hints).image.expect("the pixels are an image");
        assert_eq!(&image[..8], b"\x89PNG\r\n\x1a\n");
    }

    #[test]
    fn image_path_reads_an_absolute_file_and_not_an_icon_name() {
        let directory = tempfile::tempdir().expect("a directory");
        let file = directory.path().join("picture.png");
        std::fs::write(&file, b"png bytes").expect("written");
        let mut hints = HashMap::new();
        hints.insert(
            "image-path".to_owned(),
            owned(Variant::from(file.to_str().expect("utf-8"))),
        );
        assert_eq!(parse(&hints).image.as_deref(), Some(&b"png bytes"[..]));
        hints.insert(
            "image-path".to_owned(),
            owned(Variant::from(format!("file://{}", file.display()))),
        );
        assert_eq!(parse(&hints).image.as_deref(), Some(&b"png bytes"[..]));
        hints.insert("image-path".to_owned(), owned(Variant::from("dialog-information")));
        assert!(parse(&hints).image.is_none());
        hints.insert(
            "image-path".to_owned(),
            owned(Variant::from("/nonexistent/picture.png")),
        );
        assert!(parse(&hints).image.is_none());
    }

    #[test]
    fn image_data_wins_over_image_path() {
        let directory = tempfile::tempdir().expect("a directory");
        let file = directory.path().join("picture.png");
        std::fs::write(&file, b"png bytes").expect("written");
        let mut hints = HashMap::new();
        hints.insert(
            "image-path".to_owned(),
            owned(Variant::from(file.to_str().expect("utf-8"))),
        );
        hints.insert("image-data".to_owned(), owned(pixels(1, 1)));
        let image = parse(&hints).image.expect("an image");
        assert_eq!(&image[..4], b"\x89PNG");
    }
}
