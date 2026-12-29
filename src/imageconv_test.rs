use image::{DynamicImage, GenericImageView, Rgba, RgbaImage};

use super::{FORMATS, Options, Resize, convert, load, mime, resize};

fn picture(width: u32, height: u32) -> DynamicImage {
    RgbaImage::from_pixel(width, height, Rgba([200, 30, 30, 255])).into()
}

#[test]
fn converts_to_every_format_without_overwriting() {
    let dir = std::env::temp_dir().join(format!("stb-image-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let source = dir.join("a.png");
    std::fs::write(&source, super::png(&picture(40, 20)).unwrap()).unwrap();
    let mut options = Options {
        format: "PNG",
        quality: 90,
        resize: Resize::None,
        rotate: 90,
        flip_h: false,
        flip_v: false,
        auto_orient: true,
        strip: true,
        folder: None,
    };
    for format in FORMATS {
        options.format = format;
        let done = convert(&source, &options).unwrap();
        assert_ne!(done.output, source);
        let image = load(&std::fs::read(&done.output).unwrap()).unwrap().image;
        let expected = if format == "ICO" { (32, 32) } else { (20, 40) };
        assert_eq!(image.dimensions(), expected, "{format}");
    }
    assert!(dir.join("a (1).png").is_file());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn resizes() {
    let size = |mode| resize(picture(400, 200), mode).unwrap().dimensions();
    assert_eq!(size(Resize::LongestSide(100)), (100, 50));
    assert_eq!(size(Resize::LongestSide(1000)), (400, 200));
    assert_eq!(size(Resize::Percent(50.)), (200, 100));
    let boxed = |width, height, keep_ratio| Resize::Box {
        width,
        height,
        keep_ratio,
    };
    assert_eq!(size(boxed(100, 100, true)), (100, 50));
    assert_eq!(size(boxed(0, 100, true)), (200, 100));
    assert_eq!(size(boxed(30, 30, false)), (30, 30));
}

#[test]
fn names_types_by_signature() {
    assert_eq!(mime(b"\x89PNG\r\n"), Some("image/png"));
    assert_eq!(mime(b"<?xml?><svg/>"), Some("image/svg+xml"));
    assert_eq!(mime(b"hello"), None);
}
