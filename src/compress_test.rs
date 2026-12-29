use super::*;

fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("stb-compress-{name}-{}", std::process::id()));
    _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn minifies_text() {
    let js = "/*! keep */\n// drop\nfunction add(first, second) {\n  return first + second;\n}\n";
    let out = minify_js(js, true).unwrap();
    assert!(out.contains("keep") && !out.contains("drop") && out.contains("function add("));
    assert!(!out.contains("first"), "{out}");
    assert!(!minify_js(js, false).unwrap().contains("keep"));
    assert!(
        minify_js("var a = ;\n", true)
            .unwrap_err()
            .starts_with("第 1 行")
    );

    let css = "/*! keep */\nbody {\n  color: #ff0000;\n}\n";
    assert!(minify_css(css, true).unwrap().contains("keep"));
    assert_eq!(minify_css(css, false).unwrap(), "body{color:red}");

    let html = "<html>\n <body>\n  <!-- c -->\n  <p>a   b</p>\n </body>\n</html>\n";
    let out = minify_html(html, false);
    assert!(out.contains("<p>a b</p>") && !out.contains("<!--"), "{out}");

    let svg = "<?xml version=\"1.0\"?>\n<svg>\n  <!-- c -->\n  <text> a <b/> </text>\n</svg>\n";
    let out = minify_svg(svg, false).unwrap();
    assert!(out.starts_with("<?xml") && !out.contains("<!--"), "{out}");
    assert!(out.contains("<text> a <b/>"), "{out}");
    assert!(minify_svg("<svg>", false).is_err());

    let json = minify_text(b"\xEF\xBB\xBF{ \"b\": 1,\n \"a\": [ 2 ] }", "json", true).unwrap();
    assert_eq!(json, b"\xEF\xBB\xBF{\"b\":1,\"a\":[2]}");
    let gbk = encode_text("[ \"中文\" ]", Charset::Gbk);
    assert_eq!(
        minify_text(&gbk, "json", true).unwrap(),
        encode_text("[\"中文\"]", Charset::Gbk)
    );
}

#[test]
fn recompresses_images() {
    let dir = folder("images");
    let image = image::RgbaImage::from_fn(64, 64, |x, y| {
        image::Rgba([(x * 4) as u8, (y * 4) as u8, 128, 255])
    });
    let png = dir.join("a.png");
    image.save(&png).unwrap();
    let done = compress(&png, false, true, 80).unwrap();
    assert_eq!(done.output, dir.join("a.min.png"));
    assert_eq!(
        image::open(&done.output).unwrap().into_rgba8().dimensions(),
        (64, 64)
    );
    // A second run must not replace the first .min file
    let again = compress(&png, false, true, 80).unwrap();
    assert!(again.renamed && again.output == dir.join("a.min (1).png"));

    let jpg = dir.join("b.jpg");
    image::DynamicImage::ImageRgba8(image)
        .into_rgb8()
        .save(&jpg)
        .unwrap();
    let done = compress(&jpg, true, true, 30).unwrap();
    assert!(done.kept && done.after < done.before && done.output == jpg);
    _ = fs::remove_dir_all(&dir);
}

#[test]
fn packs_and_extracts() {
    let dir = folder("zip");
    let source = dir.join("src");
    fs::create_dir_all(source.join("empty")).unwrap();
    fs::write(source.join("a.txt"), "hello").unwrap();
    fs::write(dir.join("a.txt"), "one").unwrap();
    let target = dir.join("out.zip");
    let sources = [source, dir.join("a.txt"), dir.join("a.txt")];
    let (count, size) = pack(&sources, &target, Level::Normal).unwrap();
    assert!(count == 3 && size > 0);
    assert_eq!(declared_size(&target).unwrap(), 11);
    let first = extract(&target, &dir).unwrap();
    assert_eq!((first.files, first.skipped), (3, 0));
    assert_eq!(first.folder, dir.join("out"));
    assert!(first.folder.join("src/empty").is_dir());
    assert!(first.folder.join("a (1).txt").is_file());
    assert_eq!(extract(&target, &dir).unwrap().folder, dir.join("out (1)"));

    let evil = dir.join("evil.zip");
    let mut zip = zip::ZipWriter::new(File::create(&evil).unwrap());
    zip.start_file("../escaped.txt", zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.finish().unwrap();
    assert_eq!(extract(&evil, &dir).unwrap().skipped, 1);
    assert!(!dir.join("escaped.txt").exists());
    _ = fs::remove_dir_all(&dir);
}
