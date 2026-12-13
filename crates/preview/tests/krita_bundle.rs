//! Bundles built by hand: the manifest and meta rules Krita follows, lazy
//! preset reads and tip lookup.

mod common;

use brushkit_preview::krita::{
    Bundle, BundleResource, KritaError, Preset, TipSource, MAX_MANIFEST_BYTES, MAX_META_BYTES,
};
use common::{declare_size, gray_png, kpp_file, zip_with};

const MANIFEST_OPEN: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0" manifest:version="1.2">
 <manifest:file-entry manifest:media-type="application/x-krita-resourcebundle" manifest:full-path="/"/>
"#;
const MANIFEST_CLOSE: &str = "</manifest:manifest>";

const META: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<meta:meta xmlns:meta="urn:oasis:names:tc:opendocument:xmlns:meta:1.0" xmlns:dc="http://purl.org/dc/elements/1.1">
 <meta:generator>Krita (5.3.1)</meta:generator>
 <dc:title>Test &amp; set</dc:title>
 <dc:title>Second title</dc:title>
 <meta:meta-userdefined meta:name="tag" meta:value="Ink"/>
 <meta:meta-userdefined meta:name="license" meta:value="CC-0"/>
</meta:meta>"#;

fn entry(media_type: &str, path: &str, md5: &str) -> String {
    format!(
        r#" <manifest:file-entry manifest:media-type="{media_type}" manifest:full-path="{path}" manifest:md5sum="{md5}"/>
"#
    )
}

fn manifest(entries: &[String]) -> String {
    format!("{MANIFEST_OPEN}{}{MANIFEST_CLOSE}", entries.concat())
}

fn file_tip_preset(name: &str, file_name: &str, md5: &str) -> String {
    format!(
        r#"<Preset name="{name}" paintopid="paintbrush"><param name="brush_definition"><![CDATA[<Brush type="png_brush" filename="{file_name}" md5sum="{md5}" BrushVersion="2"/>]]></param></Preset>"#
    )
}

const MYB: &str = r#"{"version": 3, "settings": {"opaque": {"base_value": 1, "inputs": {}}}}"#;

/// A bundle with a linked preset, a preset whose tip only Krita ships, an
/// auto-tip preset, a MyPaint preset with its thumbnail, and manifest entries
/// Krita skips.
fn bundle() -> Vec<u8> {
    let tip = gray_png(2, 2, 9);
    let other_tip = gray_png(1, 1, 1);
    let linked = kpp_file("2.2", &file_tip_preset("Linked", "tip.png", "aa11"));
    let by_name = kpp_file("2.2", &file_tip_preset("By_Name", "other.png", "ffff"));
    let missing = kpp_file("2.2", &file_tip_preset("Missing", "default.png", "eeee"));
    let auto = kpp_file(
        "2.2",
        r#"<Preset name="Auto" paintopid="paintbrush"><param name="brush_definition"><![CDATA[<Brush type="auto_brush"/>]]></param></Preset>"#,
    );
    let manifest = manifest(&[
        entry("paintoppresets", "paintoppresets/Linked.kpp", "01"),
        entry("paintoppresets", "paintoppresets/By_Name.kpp", "02"),
        entry("paintoppresets", "paintoppresets/Missing.kpp", "03"),
        entry("paintoppresets", "paintoppresets/Auto.kpp", "04"),
        entry("paintoppresets", "paintoppresets/Pen.myb", "05"),
        entry("brushes", "brushes/tip.png", "AA11"),
        entry("brushes", "brushes/other.png", "0000"),
        entry("brushes", "brushes/tip.png", "aa11"),
        entry("brushes", "brushes/gone.png", "06"),
        r#" <manifest:file-entry manifest:media-type="brushes" manifest:full-path="brushes/tip.png"/>
"#
        .to_string(),
    ]);
    zip_with(&[
        ("mimetype", b"application/x-krita-resourcebundle".as_slice()),
        ("META-INF/manifest.xml", manifest.as_bytes()),
        ("meta.xml", META.as_bytes()),
        ("preview.png", &tip),
        ("paintoppresets/Linked.kpp", &linked),
        ("paintoppresets/By_Name.kpp", &by_name),
        ("paintoppresets/Missing.kpp", &missing),
        ("paintoppresets/Auto.kpp", &auto),
        ("paintoppresets/Pen.myb", MYB.as_bytes()),
        ("paintoppresets/Pen_prev.png", &tip),
        ("paintoppresets/Unlisted.kpp", &auto),
        ("brushes/tip.png", &tip),
        ("brushes/other.png", &other_tip),
    ])
}

fn kpp(bundle: &mut Bundle, path: &str) -> brushkit_preview::krita::KppPreset {
    match bundle.read_preset(path).unwrap() {
        Preset::Kpp(preset) => preset,
        preset => panic!("{path}: {preset:?}"),
    }
}

#[test]
fn lists_resources_as_krita_does() {
    let bytes = bundle();
    let bundle = Bundle::open(&bytes).unwrap();
    let listed: Vec<_> = bundle
        .resources()
        .iter()
        .map(|r| (r.resource_type.as_str(), r.path.as_str(), r.md5.as_str()))
        .collect();
    assert_eq!(
        listed,
        [
            ("paintoppresets", "paintoppresets/Linked.kpp", "01"),
            ("paintoppresets", "paintoppresets/By_Name.kpp", "02"),
            ("paintoppresets", "paintoppresets/Missing.kpp", "03"),
            ("paintoppresets", "paintoppresets/Auto.kpp", "04"),
            ("paintoppresets", "paintoppresets/Pen.myb", "05"),
            ("brushes", "brushes/tip.png", "aa11"),
            ("brushes", "brushes/other.png", "0000"),
        ]
    );
    let presets: Vec<_> = bundle.presets().map(|r| r.path.as_str()).collect();
    assert_eq!(presets.len(), 5);
    assert!(!presets.contains(&"paintoppresets/Unlisted.kpp"));
}

#[test]
fn reads_meta_as_krita_does() {
    let bytes = bundle();
    let bundle = Bundle::open(&bytes).unwrap();
    let meta = bundle.meta();
    assert_eq!(meta.elements["dc:title"], "Test & set");
    assert_eq!(meta.elements["meta:generator"], "Krita (5.3.1)");
    assert_eq!(
        meta.user_defined,
        [
            ("tag".to_string(), "Ink".to_string()),
            ("license".to_string(), "CC-0".to_string())
        ]
    );
}

#[test]
fn reads_presets_one_at_a_time() {
    let bytes = bundle();
    let mut bundle = Bundle::open(&bytes).unwrap();
    let linked = kpp(&mut bundle, "paintoppresets/Linked.kpp");
    assert_eq!(linked.name, "Linked");
    assert!(linked.thumbnail.starts_with(b"\x89PNG"));
    let Preset::MyPaint(pen) = bundle.read_preset("paintoppresets/Pen.myb").unwrap() else {
        panic!("MyPaint preset");
    };
    assert_eq!(pen.name, "Pen");
    assert_eq!(pen.thumbnail, Some(gray_png(2, 2, 9)));
    assert_eq!(pen.settings["opaque"].base_value, 1.0);
    let unlisted = kpp(&mut bundle, "paintoppresets/Unlisted.kpp");
    assert_eq!(unlisted.name, "Auto");
    assert_eq!(
        bundle.read_member("preview.png").unwrap(),
        Some(gray_png(2, 2, 9))
    );
    assert_eq!(bundle.read_member("nothing.png").unwrap(), None);
    assert!(matches!(
        bundle.read_preset("paintoppresets/Nope.kpp"),
        Err(KritaError::MissingMember(_))
    ));
    assert!(matches!(
        bundle.read_preset("brushes/tip.png"),
        Err(KritaError::Unsupported(_))
    ));
}

#[test]
fn resolves_tips_by_md5_then_file_name() {
    let bytes = bundle();
    let mut bundle = Bundle::open(&bytes).unwrap();
    let linked = kpp(&mut bundle, "paintoppresets/Linked.kpp");
    assert_eq!(
        bundle.resolve_tip(&linked).unwrap(),
        Some(TipSource::Bundled {
            path: "brushes/tip.png".into(),
            bytes: gray_png(2, 2, 9)
        })
    );
    let by_name = kpp(&mut bundle, "paintoppresets/By_Name.kpp");
    assert_eq!(
        bundle.resolve_tip(&by_name).unwrap(),
        Some(TipSource::Bundled {
            path: "brushes/other.png".into(),
            bytes: gray_png(1, 1, 1)
        })
    );
    let missing = kpp(&mut bundle, "paintoppresets/Missing.kpp");
    assert_eq!(
        bundle.resolve_tip(&missing).unwrap(),
        Some(TipSource::Missing)
    );
    let auto = kpp(&mut bundle, "paintoppresets/Auto.kpp");
    assert_eq!(bundle.resolve_tip(&auto).unwrap(), None);
}

#[test]
fn embedded_tips_win_over_the_bundle() {
    let preset = r#"<Preset paintopid="paintbrush"><param name="brush_definition"><![CDATA[<Brush type="png_brush" filename="tip.png" md5sum="0cb988d042a7f28dd5fe2b55b3f5ac7a"/>]]></param><resources><resource type="brushes" md5sum="0cb988d042a7f28dd5fe2b55b3f5ac7a" name="tip" filename="tip.png">AQI=</resource></resources></Preset>"#;
    let embedded = kpp_file("5.0", preset);
    let manifest = manifest(&[
        entry("paintoppresets", "paintoppresets/E.kpp", "01"),
        entry(
            "brushes",
            "brushes/tip.png",
            "0cb988d042a7f28dd5fe2b55b3f5ac7a",
        ),
    ]);
    let bytes = zip_with(&[
        ("META-INF/manifest.xml", manifest.as_bytes()),
        ("meta.xml", META.as_bytes()),
        ("paintoppresets/E.kpp", &embedded),
        ("brushes/tip.png", b"bundled".as_slice()),
    ]);
    let mut bundle = Bundle::open(&bytes).unwrap();
    let preset = kpp(&mut bundle, "paintoppresets/E.kpp");
    let Some(TipSource::Embedded(resource)) = bundle.resolve_tip(&preset).unwrap() else {
        panic!("embedded tip");
    };
    assert_eq!(resource.bytes, [1, 2]);
}

#[test]
fn rejects_bundles_krita_rejects() {
    let manifest_ok = manifest(&[]);
    type Members<'a> = Vec<(&'a str, &'a [u8])>;
    let cases: [(&str, Members); 5] = [
        ("no manifest", vec![("meta.xml", META.as_bytes())]),
        (
            "no meta",
            vec![("META-INF/manifest.xml", manifest_ok.as_bytes())],
        ),
        (
            "manifest without its namespace",
            vec![
                (
                    "META-INF/manifest.xml",
                    b"<manifest:manifest><manifest:file-entry/></manifest:manifest>".as_slice(),
                ),
                ("meta.xml", META.as_bytes()),
            ],
        ),
        (
            "meta with another root",
            vec![
                ("META-INF/manifest.xml", manifest_ok.as_bytes()),
                ("meta.xml", b"<meta/>".as_slice()),
            ],
        ),
        (
            "unclosed manifest",
            vec![
                ("META-INF/manifest.xml", MANIFEST_OPEN.as_bytes()),
                ("meta.xml", META.as_bytes()),
            ],
        ),
    ];
    for (case, members) in cases {
        let bytes = zip_with(&members);
        let err = Bundle::open(&bytes).expect_err(case);
        let expected = match case {
            "no manifest" | "no meta" => matches!(err, KritaError::MissingMember(_)),
            _ => matches!(err, KritaError::Malformed(_)),
        };
        assert!(expected, "{case}: {err:?}");
    }
    assert!(matches!(
        Bundle::open(b"not a zip"),
        Err(KritaError::Malformed(_))
    ));
}

#[test]
fn an_oversize_manifest_is_rejected_before_it_is_read() {
    let manifest = manifest(&[]);
    let bytes = zip_with(&[
        ("META-INF/manifest.xml", manifest.as_bytes()),
        ("meta.xml", META.as_bytes()),
    ]);
    let bytes = declare_size(bytes, MAX_MANIFEST_BYTES as u32 + 1);
    assert!(matches!(
        Bundle::open(&bytes),
        Err(KritaError::TooLarge { .. })
    ));
}

#[test]
fn resources_carry_their_tags() {
    let manifest = format!(
        r#"{MANIFEST_OPEN} <manifest:file-entry manifest:media-type="brushes" manifest:full-path="brushes/a.png" manifest:md5sum="01"><manifest:tags><manifest:tag>Ink</manifest:tag><manifest:tag>Wet</manifest:tag></manifest:tags></manifest:file-entry>
{MANIFEST_CLOSE}"#
    );
    let bytes = zip_with(&[
        ("META-INF/manifest.xml", manifest.as_bytes()),
        ("meta.xml", META.as_bytes()),
        ("brushes/a.png", b"a".as_slice()),
    ]);
    let bundle = Bundle::open(&bytes).unwrap();
    assert_eq!(
        bundle.resources(),
        [BundleResource {
            resource_type: "brushes".into(),
            path: "brushes/a.png".into(),
            md5: "01".into(),
            tags: vec!["Ink".into(), "Wet".into()],
        }]
    );
}

/// Each expected result comes from Qt 5.15.7's `QDomDocument::setContent` on
/// the same text, with namespace processing for the manifest and without it
/// for meta, as Krita 5 reads them.
#[test]
fn a_manifest_and_meta_end_at_their_first_u_fffe_or_u_ffff_as_qdom_reads_them() {
    let manifest = |path: &str, tag: &str| {
        format!(
            r#"{MANIFEST_OPEN} <manifest:file-entry manifest:media-type="brushes" manifest:full-path="{path}" manifest:md5sum="01"><manifest:tags><manifest:tag>{tag}</manifest:tag></manifest:tags></manifest:file-entry>
{MANIFEST_CLOSE}"#
        )
    };
    let meta = |title: &str, value: &str| {
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<meta:meta xmlns:meta="urn:oasis:names:tc:opendocument:xmlns:meta:1.0" xmlns:dc="http://purl.org/dc/elements/1.1">
 <dc:title>{title}</dc:title>
 <meta:meta-userdefined meta:name="tag" meta:value="{value}"/>
</meta:meta>"#
        )
    };
    let open = |manifest: &str, meta: &str| {
        let bytes = zip_with(&[
            ("META-INF/manifest.xml", manifest.as_bytes()),
            ("meta.xml", meta.as_bytes()),
            ("brushes/a.png", b"a".as_slice()),
        ]);
        Bundle::open(&bytes).map(|b| (b.resources().len(), b.meta().elements["dc:title"].clone()))
    };
    let (plain_manifest, plain_meta) = (manifest("brushes/a.png", "Ink"), meta("T", "Ink"));
    for end in ["\u{fffe}", "\u{ffff}"] {
        let comment = format!("<!--{end}-->");
        for (manifest, meta) in [
            (
                manifest(&format!("brushes/a{end}.png"), "Ink"),
                plain_meta.clone(),
            ),
            (
                manifest("brushes/a.png", &format!("I{end}nk")),
                plain_meta.clone(),
            ),
            (
                plain_manifest.replacen(
                    "<manifest:manifest",
                    &format!("{comment}<manifest:manifest"),
                    1,
                ),
                plain_meta.clone(),
            ),
            (plain_manifest.clone(), meta("T", &format!("I{end}nk"))),
            (plain_manifest.clone(), meta(&format!("T{end}U"), "Ink")),
            (
                plain_manifest.clone(),
                plain_meta.replacen("<meta:meta", &format!("{comment}<meta:meta"), 1),
            ),
        ] {
            assert!(
                matches!(open(&manifest, &meta), Err(KritaError::Malformed(_))),
                "{manifest:?} {meta:?}"
            );
        }
        let latin1 = |text: &str| {
            text.replacen("UTF-8", "ISO-8859-1", 1)
                .replacen("?>", &format!("?>{comment}"), 1)
        };
        for (manifest, meta) in [
            (format!("{plain_manifest}{end}"), plain_meta.clone()),
            (plain_manifest.clone(), format!("{plain_meta}{end}")),
            (format!("{plain_manifest}{end}<junk"), plain_meta.clone()),
            (plain_manifest.clone(), format!("{plain_meta}{end}<junk")),
            (latin1(&plain_manifest), plain_meta.clone()),
            (plain_manifest.clone(), latin1(&plain_meta)),
        ] {
            assert_eq!(
                open(&manifest, &meta).unwrap(),
                (1, "T".to_string()),
                "{manifest:?} {meta:?}"
            );
        }
    }
}

/// Each expected result comes from Qt 5.15.7's `QDomDocument::setContent` on
/// the same member text, read from a file with namespace processing for the
/// manifest and without it for meta, as Krita 5 reads them.
#[test]
fn content_after_a_manifest_or_meta_root_fails_as_qdom_fails_it() {
    let full_manifest = format!(
        r#"{MANIFEST_OPEN} <manifest:file-entry manifest:media-type="brushes" manifest:full-path="brushes/a.png" manifest:md5sum="01"><manifest:tags><manifest:tag>Ink</manifest:tag></manifest:tags></manifest:file-entry>
{MANIFEST_CLOSE}"#
    );
    let full_meta = r#"<?xml version="1.0" encoding="UTF-8"?>
<meta:meta xmlns:meta="urn:oasis:names:tc:opendocument:xmlns:meta:1.0" xmlns:dc="http://purl.org/dc/elements/1.1">
 <dc:title>T</dc:title>
 <meta:meta-userdefined meta:name="tag" meta:value="Ink"/>
</meta:meta>"#;
    let empty_manifest = r#"<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0"/>"#;
    let open = |manifest: &str, meta: &str| {
        Bundle::open(&zip_with(&[
            ("META-INF/manifest.xml", manifest.as_bytes()),
            ("meta.xml", meta.as_bytes()),
            ("brushes/a.png", b"a".as_slice()),
        ]))
        .map(|_| ())
    };
    let declare = |text: &str, encoding: &str| text.replacen("UTF-8", encoding, 1);
    for (root, close, empty) in [
        (full_manifest.as_str(), MANIFEST_CLOSE, empty_manifest),
        (empty_manifest, MANIFEST_CLOSE, empty_manifest),
        (full_meta, "</meta:meta>", "<meta:meta/>"),
        ("<meta:meta/>", "</meta:meta>", "<meta:meta/>"),
    ] {
        let manifest_member = close == MANIFEST_CLOSE;
        let with = |text: String| match manifest_member {
            true => open(&text, full_meta),
            false => open(&full_manifest, &text),
        };
        for after in [
            "x",
            " x",
            "<!-- c -->x",
            "<!-- a--b -->",
            "<!-- c",
            "<?xml version=\"1.0\"?>",
            "<?XML x?>",
            "<?pi x",
            "&#120;",
            "&#32;",
            "&amp;",
            "<![CDATA[x]]>",
            "<![CDATA[]]>",
            "<!DOCTYPE x>",
            "<!x>",
            close,
            "<",
            ">",
            "\u{200b}",
            "\u{a0}x",
            "\u{a0}",
            empty,
            "x\u{fffe}",
            "x\u{fffe}<broken",
            "x<broken",
        ] {
            assert!(
                matches!(
                    with(format!("{root}{after}")),
                    Err(KritaError::Malformed(_))
                ),
                "{root:?} {after:?}"
            );
        }
        for after in [
            " ",
            "<!-- c -->",
            "<!-- c --> <!-- d -->",
            "<?pi x?>",
            "<?pi?>",
            r#"<?xml-stylesheet href="a"?>"#,
            "<?a:b x?>",
            "<?a:?>",
            "\u{fffe}x",
            "<!-- c -->\u{fffe}x",
        ] {
            assert_eq!(with(format!("{root}{after}")), Ok(()), "{root:?} {after:?}");
        }
        for (offset, reads) in [
            (1021, false),
            (1022, true),
            (1023, true),
            (1024, true),
            (1025, false),
            (2046, true),
            (2048, true),
            (2049, false),
        ] {
            let text = format!("{root:<offset$}\u{feff}<?pi?>");
            assert_eq!(with(text).is_ok(), reads, "{root:?} {offset}");
        }
        for text in [
            format!("{root:<1024}\u{feff}\u{feff}"),
            format!("\u{feff}{root:<1021}\u{feff}<?pi?>"),
            format!("{:<1023}\u{feff}<?pi?>", format!("{root}<!--\u{e9}-->")),
            format!("{:<2046}\u{feff}<?pi?>", format!("{root:<1024}\u{feff}")),
        ] {
            assert!(matches!(with(text), Err(KritaError::Malformed(_))));
        }
        if root.starts_with("<?xml") {
            for text in [
                format!("{}\u{fffe}", declare(root, "UTF8")),
                format!("{}<?\u{b2}?>", declare(root, "ISO-8859-1")),
                format!("{}<!-- c -->", declare(root, "ISO-8859-1")),
            ] {
                assert_eq!(with(text), Ok(()));
            }
        }
    }
}

fn bundle_with_xml(manifest: &[u8], meta: &[u8]) -> Vec<u8> {
    zip_with(&[
        ("META-INF/manifest.xml", manifest),
        ("meta.xml", meta),
        ("brushes/a", b"a".as_slice()),
    ])
}

/// Qt 5.15.7 reads the manifest with namespace processing and meta without it.
#[test]
fn invalid_utf_8_in_a_manifest_or_meta_reads_as_u_fffd_as_qdom_reads_it() {
    let root = br#"<m:manifest xmlns:m="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0""#;
    let empty_manifest = [root.as_slice(), b"/>"].concat();
    let manifest = |md5: &[u8]| {
        let entry = br#"><m:file-entry m:media-type="brushes" m:full-path="brushes/a" m:md5sum="x"#;
        [root.as_slice(), entry, md5, br#"y"/></m:manifest>"#].concat()
    };
    let meta = |title: &[u8]| {
        [
            b"<meta:meta><dc:title>x".as_slice(),
            title,
            b"y</dc:title></meta:meta>",
        ]
        .concat()
    };
    let plain_meta = meta(b"");
    let open = |manifest: &[u8], meta: &[u8]| {
        Bundle::open(&bundle_with_xml(manifest, meta)).map(|b| {
            let md5: Vec<_> = b.resources().iter().map(|r| r.md5.clone()).collect();
            (md5, b.meta().clone())
        })
    };
    let md5 = |manifest: &[u8]| open(manifest, &plain_meta).unwrap().0;
    let title = |meta: &[u8]| open(&empty_manifest, meta).unwrap().1.elements["dc:title"].clone();
    for (bytes, read) in [
        (b"\xff".as_slice(), "x\u{fffd}y"),
        (b"\xe2\x82", "x\u{fffd}\u{fffd}y"),
        ("é".as_bytes(), "xéy"),
    ] {
        assert_eq!(md5(&manifest(bytes)), [read]);
        assert_eq!(title(&meta(bytes)), read);
    }
    let invalid = meta(b"\xff");
    for prolog in [
        &b"\xef\xbb\xbf"[..],
        br#"<?xml version="1.0" encoding="UTF-8"?>"#,
        b"<!--\xff-->",
        b"<?target \xff?>",
    ] {
        assert_eq!(title(&[prolog, &invalid].concat()), "x\u{fffd}y");
    }
    let user_defined =
        b"<meta:meta><meta:meta-userdefined meta:name=\"x\xffy\" meta:value=\"a\"/></meta:meta>";
    assert_eq!(
        open(&empty_manifest, user_defined).unwrap().1.user_defined,
        [("x\u{fffd}y".to_string(), "a".to_string())]
    );
    for end in ["\u{fffe}", "\u{ffff}"] {
        let suffix = [end.as_bytes(), b"\xff"].concat();
        assert!(md5(&[empty_manifest.as_slice(), &suffix].concat()).is_empty());
        assert_eq!(title(&[plain_meta.as_slice(), &suffix].concat()), "xy");
    }
    let mut padded = plain_meta.clone();
    padded.resize(1024, b' ');
    assert_eq!(
        title(&[padded.as_slice(), b"\xef\xbb\xbf<!--\xff-->"].concat()),
        "xy"
    );
    let mut padded_invalid = invalid.clone();
    padded_invalid.resize(1024, b' ');
    let latin1 = br#"<?xml version="1.0" encoding="ISO-8859-1"?>"#.as_slice();
    for (manifest, meta) in [
        (
            empty_manifest.clone(),
            [plain_meta.as_slice(), b"\xff"].concat(),
        ),
        (empty_manifest.clone(), [invalid.as_slice(), b"x"].concat()),
        (
            empty_manifest.clone(),
            [padded_invalid.as_slice(), b"\xef\xbb\xbf"].concat(),
        ),
        (empty_manifest.clone(), meta(b"\xff\xef\xbf\xbe")),
        // Qt reads these two as Latin-1. brushkit reads UTF-8 only (#377).
        ([latin1, &manifest(b"\xe9")].concat(), plain_meta.clone()),
        (empty_manifest.clone(), [latin1, &meta(b"\xe9")].concat()),
    ] {
        assert!(
            matches!(open(&manifest, &meta), Err(KritaError::Malformed(_))),
            "{:?} {:?}",
            String::from_utf8_lossy(&manifest),
            String::from_utf8_lossy(&meta)
        );
    }
}

#[test]
fn invalid_utf_8_in_xml_names_or_before_the_root_fails() {
    let manifest = br#"<m:manifest xmlns:m="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0"/>"#;
    let meta = b"<meta:meta/>";
    let rejects = |manifest: &[u8], meta: &[u8]| {
        let bytes = bundle_with_xml(manifest, meta);
        assert!(
            matches!(Bundle::open(&bytes), Err(KritaError::Malformed(_))),
            "{manifest:?} {meta:?}"
        );
    };
    rejects(&[b"\xff".as_slice(), manifest].concat(), meta);
    for bad in [
        b"\xff<meta:meta/>".as_slice(),
        b"<?ta\xffrget d?><meta:meta/>",
        b"<meta:meta><dc:ti\xfftle/></meta:meta>",
        b"<meta:meta><meta:meta-userdefined meta:na\xffme=\"tag\" meta:value=\"a\"/></meta:meta>",
    ] {
        rejects(manifest, bad);
    }
    for attribute in [b"m:md5\xffsum=\"x\"".as_slice(), b"m:md5sum=\"x\xff<y\""] {
        let bad = [
            &manifest[..manifest.len() - 2],
            br#"><m:file-entry m:media-type="brushes" m:full-path="brushes/a" "#,
            attribute,
            b"/></m:manifest>",
        ]
        .concat();
        rejects(&bad, meta);
    }
}

#[test]
fn the_decoded_size_limit_counts_only_text_before_the_xml_end_marker() {
    let manifest = manifest(&[]);
    let open = |meta: &[u8]| Bundle::open(&bundle_with_xml(manifest.as_bytes(), meta)).map(|_| ());
    let bytes = vec![0xff; MAX_META_BYTES / 3 + 1];
    let inside = [b"<meta:meta><!--".as_slice(), &bytes, b"--></meta:meta>"].concat();
    assert!(matches!(open(&inside), Err(KritaError::TooLarge { .. })));
    let after = ["<meta:meta/>\u{fffe}".as_bytes(), &bytes].concat();
    assert_eq!(open(&after), Ok(()));
}

#[test]
fn incomplete_utf_8_at_eof_is_ignored_in_both_bundle_members() {
    let manifest = br#"<m:manifest xmlns:m="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0"/>"#;
    let meta = b"<meta:meta><dc:title>xy</dc:title></meta:meta>";
    for suffix in [
        b"\xc2".as_slice(),
        b"\xe2\x82",
        b"\xe0\x80",
        b"\xf0\x9f\x98",
        b"\xff",
    ] {
        let after = |xml: &[u8]| [xml, suffix].concat();
        for bytes in [
            bundle_with_xml(&after(manifest), meta),
            bundle_with_xml(manifest, &after(meta)),
        ] {
            let opened = Bundle::open(&bytes);
            if suffix == b"\xff" {
                assert!(matches!(opened, Err(KritaError::Malformed(_))));
            } else {
                assert_eq!(
                    opened.unwrap().meta().elements["dc:title"],
                    "xy",
                    "{suffix:x?}"
                );
            }
        }
    }
}

#[test]
fn incomplete_utf_8_across_qt_reads_in_a_checksum_and_title() {
    let checksum = br#"<m:manifest xmlns:m="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0"><m:file-entry m:media-type="brushes" m:full-path="brushes/a" m:md5sum="x"#;
    let title = b"<meta:meta><dc:title>x";
    for (offset, raw, expected) in [
        (1022, b"\xe2\x82".as_slice(), "\u{fffd}"),
        (1023, b"\xe2\x82", "\u{fffd}\u{fffd}"),
        (2046, b"\xe2\x82", "\u{fffd}"),
        (1021, b"\xf0\x9f\x98", "\u{fffd}"),
        (1022, b"\xf0\x9f\x98", "\u{fffd}\u{fffd}"),
        (1022, "€".as_bytes(), "€"),
        (1021, "😀".as_bytes(), "😀"),
        (1022, b"\xe2\x82\xef\xbb\xbf\xac", "\u{fffd}\u{fffd}"),
    ] {
        let field = |head: &[u8], tail: &[u8]| {
            let padding = " ".repeat(offset - head.len());
            [head, padding.as_bytes(), raw, tail].concat()
        };
        let manifest = field(checksum, br#"y"/></m:manifest>"#);
        let meta = field(title, b"y</dc:title></meta:meta>");
        let bytes = bundle_with_xml(&manifest, &meta);
        let bundle = Bundle::open(&bytes).unwrap();
        let value = |head: &[u8]| format!("x{}{expected}y", " ".repeat(offset - head.len()));
        assert_eq!(
            bundle.resources()[0].md5,
            value(checksum),
            "{offset} {raw:x?}"
        );
        assert_eq!(
            bundle.meta().elements["dc:title"],
            value(title),
            "{offset} {raw:x?}"
        );
    }
}

/// Brushkit follows arm64 Qt 5.15.7 on all targets. The x86_64 build
/// rejected the first three inputs with a delayed BOM (#421).
#[test]
fn a_delayed_bom_after_invalid_utf_8_depends_on_the_ascii_tail() {
    let manifest = br#"<m:manifest xmlns:m="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0"/>"#;
    let separated = b"               \xffaaaaaaaaa\xff";
    let title = "x               \u{fffd}aaaaaaaaa\u{fffd}y";
    for (raw, bom, expected) in [
        (b"\xe2\x82".as_slice(), true, Some("x\u{fffd}\u{fffd}y")),
        (b"x\xff", true, Some("xx\u{fffd}y")),
        (separated, true, Some(title)),
        (separated, false, Some(title)),
        (b" \xe2\x82", true, None),
        (b"\xff", true, None),
        (b" \xff", true, Some("x \u{fffd}y")),
        (b"\xf0\x9f\x98", true, None),
        (b"       \xff \xff", true, None),
        ("é".as_bytes(), true, None),
    ] {
        let mut meta = [
            b"<meta:meta><dc:title>x".as_slice(),
            raw,
            b"y</dc:title></meta:meta>",
        ]
        .concat();
        meta.resize(1024, b' ');
        if bom {
            meta.extend_from_slice(b"\xef\xbb\xbf");
        }
        meta.extend_from_slice(b"<?pi?>");
        let bytes = zip_with(&[
            ("META-INF/manifest.xml", manifest.as_slice()),
            ("meta.xml", &meta),
        ]);
        let opened = Bundle::open(&bytes);
        match expected {
            Some(title) => assert_eq!(opened.unwrap().meta().elements["dc:title"], title),
            None => assert!(matches!(opened, Err(KritaError::Malformed(_))), "{raw:x?}"),
        }
    }
}

/// Each expected result comes from Qt 5.15.7's `QDomDocument::setContent` on
/// the same `meta.xml`, read from a file without namespace processing, as
/// Krita 5 reads it.
#[test]
fn a_repeated_user_defined_attribute_keeps_its_last_value_as_qdom_reads_it() {
    let open = |attributes: &str| {
        let meta = format!("<meta:meta><meta:meta-userdefined {attributes}/></meta:meta>");
        Bundle::open(&bundle_with_xml(manifest(&[]).as_bytes(), meta.as_bytes()))
            .map(|b| b.meta().user_defined.clone())
    };
    for (attributes, name) in [
        (r#"meta:name="tag" meta:value="a""#, "tag"),
        (
            r#"meta:name="tag" meta:name="other" meta:value="a""#,
            "other",
        ),
        (
            r#"meta:name="tag"meta:name="other" meta:value="a""#,
            "other",
        ),
        (
            "meta:name = \"tag\"\nmeta:name = 'other' meta:value=\"a\"",
            "other",
        ),
        (r#"meta:name="tag" meta:value="ink" meta:value="a""#, "tag"),
        (
            r#"meta:name="tag" meta:name="a&lt;b" meta:value="a""#,
            "a<b",
        ),
    ] {
        assert_eq!(
            open(attributes).unwrap(),
            [(name.to_string(), "a".to_string())],
            "{attributes}"
        );
    }
    for attributes in [
        r#"meta:name="tag" meta:name="other"/meta:value="a""#,
        r#"meta:name/="tag" meta:name/="other" meta:value="a""#,
        r#"meta:name="tag" meta:name=other meta:value="a""#,
        r#"meta:name="tag" meta:name meta:value="a""#,
        r#"meta:name="tag" meta:name="other meta:value="a""#,
        r#"meta:name="a&b" meta:name="other" meta:value="a""#,
        r#"meta:name="a<b" meta:name="other" meta:value="a""#,
        r#"meta:name="tag" meta:name="a<b" meta:value="a""#,
        r#"meta:name="a<b" meta:value="a""#,
    ] {
        assert!(
            matches!(open(attributes), Err(KritaError::Malformed(_))),
            "{attributes}"
        );
    }
}

fn manifest_listing_a(attributes: &str) -> String {
    format!(
        r#"<m:manifest xmlns:m="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0"><m:file-entry m:media-type="brushes" m:full-path="brushes/a" {attributes}/></m:manifest>"#
    )
}

/// QDomDocument resolves each attribute with the bindings in effect when
/// it reads it, even when a later declaration changes the same prefix.
#[test]
fn a_file_entry_resolves_attributes_in_order() {
    let ns = "urn:oasis:names:tc:opendocument:xmlns:manifest:1.0";
    let late = format!(r#"n:md5sum="a" xmlns:n="{ns}""#);
    let early = format!(r#"xmlns:n="{ns}" n:md5sum="b""#);
    let escaped = ns.replacen(':', "&#58;", 1);
    let escaped_binding = format!(r#"n:md5sum="a" xmlns:n="{escaped}" n:md5sum="b""#);
    for (inherited, attributes, md5) in [
        (ns, r#"n:md5sum="a" xmlns:n="x""#, Some("a")),
        (ns, r#"n:md5sum="a" xmlns:n="x" n:md5sum="b""#, Some("a")),
        (ns, r#"n:md5sum="a" n:md5sum="b""#, Some("b")),
        (ns, r#"xmlns:n="x" n:md5sum="b""#, None),
        ("x", &late, None),
        ("x", &early, Some("b")),
        (&escaped, &late, Some("a")),
        (ns, &escaped_binding, Some("b")),
    ] {
        let manifest = format!(
            r#"<m:manifest xmlns:m="{ns}" xmlns:n="{inherited}"><m:file-entry m:media-type="brushes" m:full-path="brushes/a" {attributes}/></m:manifest>"#
        );
        let bytes = bundle_with_xml(manifest.as_bytes(), META.as_bytes());
        let bundle = Bundle::open(&bytes).unwrap();
        let checksums = bundle.resources().iter().map(|r| r.md5.as_str());
        assert!(checksums.eq(md5), "{manifest}");
    }
}

/// Each expected result comes from Qt 5.15.7's `QDomDocument::setContent` on
/// the same manifest, read from a file with namespace processing, as Krita 5
/// reads it.
#[test]
fn a_character_reference_in_a_namespace_declaration_names_manifest_elements() {
    let ns = "urn:oasis:names:tc:opendocument:xmlns:manifest:1.0";
    let encoded = ns.replacen(':', "&#58;", 1);
    let foreign = ns.replacen(':', "&#59;", 1);
    let fields = r#"m:media-type="brushes" m:full-path="brushes/a" m:md5sum="a""#;
    let open = |manifest: &str| {
        let meta = b"<meta:meta><dc:title>xy</dc:title></meta:meta>";
        Bundle::open(&bundle_with_xml(manifest.as_bytes(), meta)).map(|b| b.resources().to_vec())
    };
    let expected = [BundleResource {
        resource_type: "brushes".into(),
        path: "brushes/a".into(),
        md5: "a".into(),
        tags: Vec::new(),
    }];
    for manifest in [
        format!(r#"<m:manifest xmlns:m="{encoded}"><m:file-entry {fields}/></m:manifest>"#),
        format!(
            r#"<m:manifest xmlns:m="{ns}"><n:file-entry xmlns:n="{encoded}" n:media-type="brushes" n:full-path="brushes/a" n:md5sum="a"/></m:manifest>"#
        ),
        format!(r#"<manifest xmlns:m="{ns}" xmlns="{encoded}"><file-entry {fields}/></manifest>"#),
        format!(
            r#"<m:manifest xmlns:m="{ns}"><file-entry xmlns="{encoded}" {fields}/></m:manifest>"#
        ),
        format!(
            r#"<m:manifest xmlns:m="{ns}"><n:file-entry {fields} xmlns:n="{encoded}"/></m:manifest>"#
        ),
    ] {
        assert_eq!(open(&manifest).unwrap(), expected, "{manifest}");
    }
    for manifest in [
        format!(
            r#"<m:manifest xmlns:m="{encoded}"><m:file-entry {fields} xmlns:m="x"/></m:manifest>"#
        ),
        format!(
            r#"<m:manifest xmlns:m="{ns}"><n:file-entry xmlns:n="{foreign}" {fields}/></m:manifest>"#
        ),
    ] {
        assert!(open(&manifest).unwrap().is_empty(), "{manifest}");
    }
    let manifest =
        format!(r#"<m:manifest xmlns:m="{foreign}"><m:file-entry {fields}/></m:manifest>"#);
    assert!(matches!(open(&manifest), Err(KritaError::Malformed(_))));
}

#[test]
fn declarations_of_reserved_prefixes_read_as_qdom_reads_them() {
    let ns = "urn:oasis:names:tc:opendocument:xmlns:manifest:1.0";
    let fields = r#"m:media-type="brushes" m:full-path="brushes/a" m:md5sum="a""#;
    let root = format!(
        r#"<m:manifest xmlns:m="{ns}" xmlns:xml="x"><m:file-entry {fields}/></m:manifest>"#
    );
    let entry = format!(
        r#"<m:manifest xmlns:m="{ns}"><m:file-entry xmlns:xmlns="x" {fields}/></m:manifest>"#
    );
    let open = |manifest: &str| {
        let bytes = zip_with(&[
            ("META-INF/manifest.xml", manifest.as_bytes()),
            (
                "meta.xml",
                b"<meta:meta><dc:title>xy</dc:title></meta:meta>",
            ),
            ("brushes/a", b"x"),
        ]);
        Bundle::open(&bytes).map(|b| b.resources().to_vec())
    };
    for manifest in [&root, &entry] {
        assert_eq!(
            open(manifest).unwrap(),
            [BundleResource {
                resource_type: "brushes".into(),
                path: "brushes/a".into(),
                md5: "a".into(),
                tags: Vec::new(),
            }],
            "{manifest}"
        );
    }
    let foreign = root.replace("m:md5sum", "xml:md5sum");
    assert!(open(&foreign).unwrap().is_empty());
    for manifest in [
        root.replace(ns, "urn:other"),
        root.replacen("xmlns:m=", "xmlns:w=", 1),
        entry.replace(r#"m:md5sum="a""#, r#"m:md5sum="a&x""#),
        root.replace(r#"xmlns:xml="x""#, r#"xmlns:xml="&a""#),
    ] {
        assert!(
            matches!(open(&manifest), Err(KritaError::Malformed(_))),
            "{manifest}"
        );
    }
}

/// Each expected result comes from Qt 5.15.7's `QDomDocument::setContent` on
/// the same manifest, read from a file with namespace processing, as Krita 5
/// reads it.
#[test]
fn a_repeated_file_entry_attribute_keeps_its_last_value_as_qdom_reads_it() {
    let open = |attributes: &str| {
        let manifest = manifest_listing_a(attributes);
        let meta = b"<meta:meta><dc:title>xy</dc:title></meta:meta>";
        Bundle::open(&bundle_with_xml(manifest.as_bytes(), meta)).map(|b| b.resources().to_vec())
    };
    for (attributes, md5) in [
        (r#"m:md5sum="a" m:md5sum="b""#, "b"),
        (r#"m:md5sum="a" x="1" x="2""#, "a"),
    ] {
        assert_eq!(
            open(attributes).unwrap(),
            [BundleResource {
                resource_type: "brushes".into(),
                path: "brushes/a".into(),
                md5: md5.into(),
                tags: Vec::new(),
            }],
            "{attributes}"
        );
    }
    for attributes in [
        r#"m:md5sum="a" x=1"#,
        r#"m:md5sum="a" x="a&b""#,
        r#"m:md5sum="a" x="a&b" x="good""#,
        r#"m:md5sum="a" x="1" x="&1bad;""#,
    ] {
        assert!(
            matches!(open(attributes), Err(KritaError::Malformed(_))),
            "{attributes}"
        );
    }
}

/// Each expected result comes from Qt 5.15.7's `QDomDocument::setContent` on
/// the same member text, read from a file with namespace processing for the
/// manifest and without it for meta, as Krita 5 reads them.
#[test]
fn a_malformed_reference_in_an_unused_attribute_fails_as_qdom_fails_it() {
    let open = |root: &str, title: &str| {
        let manifest = format!(
            r#"<m:manifest xmlns:m="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0"{root}><m:file-entry m:media-type="brushes" m:full-path="brushes/a" m:md5sum="a"/></m:manifest>"#
        );
        let meta = format!("<meta:meta><dc:title{title}>xy</dc:title></meta:meta>");
        Bundle::open(&bundle_with_xml(manifest.as_bytes(), meta.as_bytes()))
            .map(|b| (b.resources().len(), b.meta().elements["dc:title"].clone()))
    };
    let (bad, good) = (r#" x="a&b""#, r#" x="a&amp;b""#);
    for (root, title) in [(bad, ""), ("", bad)] {
        assert!(
            matches!(open(root, title), Err(KritaError::Malformed(_))),
            "{root:?} {title:?}"
        );
    }
    assert_eq!(open(good, good).unwrap(), (1, "xy".to_string()));
}

#[test]
fn an_unused_reference_crossing_a_qt_read_boundary() {
    let root = r#"<m:manifest xmlns:m="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0""#;
    let title = "<meta:meta><dc:title";
    let reads = |manifest: &str, meta: &str| {
        Bundle::open(&bundle_with_xml(manifest.as_bytes(), meta.as_bytes())).is_ok()
    };
    for offset in 1021..=1025 {
        let attribute = |tag: &str| {
            let prefix = format!("{tag} x=\"");
            let width = offset - 1;
            format!("{prefix:a<width$}&\u{feff}amp;\"")
        };
        let expected = (1022..=1024).contains(&offset);
        assert_eq!(
            reads(&format!("{}/>", attribute(root)), "<meta:meta/>"),
            expected,
            "{offset}"
        );
        assert_eq!(
            reads(
                &format!("{root}/>"),
                &format!("{}>xy</dc:title></meta:meta>", attribute(title))
            ),
            expected,
            "{offset}"
        );
    }
}

#[test]
fn unused_reference_names_depend_on_the_declared_encoding() {
    let manifest = br#"<m:manifest xmlns:m="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0"/>"#;
    for (encoding, expected) in [("ISO-8859-1", true), ("UTF-8", false)] {
        let meta = format!(
            r#"<?xml version="1.0" encoding="{encoding}"?><meta:meta><dc:title x="&²;">xy</dc:title></meta:meta>"#
        );
        assert_eq!(
            Bundle::open(&bundle_with_xml(manifest, meta.as_bytes())).is_ok(),
            expected,
            "{encoding}"
        );
    }
}

#[test]
fn content_before_a_manifest_or_meta_root_fails_as_qdom_fails_it() {
    let manifest = manifest_listing_a(r#"m:md5sum="a""#);
    let meta = "<meta:meta><dc:title>xy</dc:title></meta:meta>";
    let open = |manifest: &str, meta: &str| {
        Bundle::open(&bundle_with_xml(manifest.as_bytes(), meta.as_bytes())).map(|b| {
            assert_eq!(
                b.resources(),
                [BundleResource {
                    resource_type: "brushes".into(),
                    path: "brushes/a".into(),
                    md5: "a".into(),
                    tags: Vec::new(),
                }]
            );
            b.meta().elements["dc:title"].clone()
        })
    };
    let prefixed = |prefix: &str| {
        [
            (format!("{prefix}{manifest}"), meta.to_string()),
            (manifest.clone(), format!("{prefix}{meta}")),
        ]
    };
    for prefix in [
        "<![CDATA[x]]>",
        "&amp;",
        "\u{c}",
        "<!-- c --><?xml version=\"1.0\"?>",
        r#"<!DOCTYPE x [<!ENTITY e "a > b & c">]>"#,
        r#"<!DOCTYPE x [<!ENTITY % a "<!--"> %a; ok --> %a; <!ENTITY e 'v'> --> <!ENTITY x "a & b">]>"#,
        r#"<!DOCTYPE x [<!ELEMENT x ">">]>"#,
        r#"<!DOCTYPE x [<!ATTLIST x ">">]>"#,
        r#"<!DOCTYPE x [<!NOTATION x ">">]>"#,
    ] {
        for (manifest, meta) in prefixed(prefix) {
            assert!(
                matches!(open(&manifest, &meta), Err(KritaError::Malformed(_))),
                "{manifest:?} {meta:?}"
            );
        }
    }
    for prefix in [
        " \r\n\t",
        "<!-- c -->",
        "<?xml version=\"1.0\"?>",
        r#"<!DOCTYPE x [<!ENTITY e "a > b &amp; c">]>"#,
        r#"<!DOCTYPE x [<!ELEMENT x ANY><!ATTLIST x a CDATA "v"><!NOTATION n SYSTEM "s">]>"#,
        r#"<!DOCTYPE x [<!ENTITY % a "<!--"> %a; ok --> %a; <!ELEMENT x ANY> -->]>"#,
        r#"<!DOCTYPE x [<!ATTLIST x a CDATA "a>b">]>"#,
        r#"<!DOCTYPE x [<!NOTATION n SYSTEM "a>b">]>"#,
        r#"<!DOCTYPE x [<!NOTATION n PUBLIC "p">]>"#,
        r#"<!DOCTYPE x [<!ATTLIST x a (one|two) #IMPLIED>]>"#,
        r#"<!DOCTYPE x [<!NOTATION n SYSTEM "s"><!ATTLIST x a NOTATION (n) #IMPLIED>]>"#,
        r#"<!DOCTYPE x [<!ELEMENT x (a,b)?>]>"#,
        r#"<!DOCTYPE x [<!ELEMENT x (a,b)*>]>"#,
        r#"<!DOCTYPE x [<!ELEMENT x (a,b)+>]>"#,
        r#"<!DOCTYPE x [<!ENTITY % a "<!--"> %a; ok --> %a; <!ENTITY e 'v'> --> <!ELEMENT x ANY>]>"#,
        r#"<!DOCTYPE x [<!ENTITY % a "<!--"> %a; ok --> %a; <!ENTITY e 'v'> --> <!ELEMENT x EMPTY>]>"#,
        r#"<!DOCTYPE x [<!ENTITY % a "<!--"> %a; ok --> %a; <!ENTITY e 'v'> --> <!ELEMENT x (a,b)>]>"#,
    ] {
        for (manifest, meta) in prefixed(prefix) {
            assert_eq!(
                open(&manifest, &meta).unwrap(),
                "xy",
                "{manifest:?} {meta:?}"
            );
        }
    }
}

#[test]
fn a_parameter_entity_can_open_two_comments_before_the_root() {
    let manifest = r#"<m:manifest xmlns:m="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0"><m:file-entry m:media-type="brushes" m:full-path="brushes/test.png" m:md5sum="01"/></m:manifest>"#;
    let meta = "<meta:meta><dc:title>P</dc:title></meta:meta>";
    let zip = |manifest: &str, meta: &str| {
        zip_with(&[
            ("META-INF/manifest.xml", manifest.as_bytes()),
            ("meta.xml", meta.as_bytes()),
            ("brushes/test.png", b"x".as_slice()),
        ])
    };
    let bundles = |after: &str| {
        let xml = |root: &str, body: &str| {
            format!(
                r#"<!DOCTYPE {root} [<!ENTITY % a "<!--"> %a; ok --> %a; <!ENTITY e 'v'> -->]>{body}{after}"#
            )
        };
        [
            zip(&xml("m:manifest", manifest), meta),
            zip(manifest, &xml("meta:meta", meta)),
        ]
    };
    for bytes in bundles("") {
        let bundle = Bundle::open(&bytes).unwrap();
        assert_eq!(bundle.meta().elements["dc:title"], "P");
        assert_eq!(
            bundle.resources(),
            [BundleResource {
                resource_type: "brushes".into(),
                path: "brushes/test.png".into(),
                md5: "01".into(),
                tags: Vec::new(),
            }]
        );
    }
    for bytes in bundles("text") {
        assert!(matches!(
            Bundle::open(&bytes),
            Err(KritaError::Malformed(_))
        ));
    }
}

#[test]
fn a_reference_reads_as_empty_only_if_the_name_is_undeclared() {
    let manifest = |md5: &str| manifest_listing_a(&format!(r#"m:md5sum="{md5}""#));
    let meta = |inside: &str| format!("<meta:meta>{inside}</meta:meta>");
    let title = |text: &str| meta(&format!("<dc:title>{text}</dc:title>"));
    let (plain_manifest, plain_meta) = (manifest("a"), title("xy"));
    let open = |manifest: &str, meta: &str| {
        Bundle::open(&bundle_with_xml(manifest.as_bytes(), meta.as_bytes())).map(|b| {
            assert_eq!(b.resources().len(), 1);
            (b.resources()[0].md5.clone(), b.meta().clone())
        })
    };
    let fields = |prolog: &str, reference: &str| {
        let user_defined =
            format!(r#"<meta:meta-userdefined meta:name="t" meta:value="{reference}"/>"#);
        [
            open(&format!("{prolog}{}", manifest(reference)), &plain_meta).map(|(md5, _)| md5),
            open(&plain_manifest, &format!("{prolog}{}", title(reference)))
                .map(|(_, meta)| meta.elements["dc:title"].clone()),
            open(&plain_manifest, &format!("{prolog}{}", meta(&user_defined)))
                .map(|(_, meta)| meta.user_defined[0].1.clone()),
        ]
    };
    for (prolog, reference, read) in [
        ("", "a&foo;b", "ab"),
        ("", "a&amp;b", "a&b"),
        (r#"<!DOCTYPE x [<!ENTITY bar "F">]>"#, "a&foo;b", "ab"),
        (
            r#"<!DOCTYPE x [<!ENTITY % a "<!-- ok -->"> %a;]>"#,
            "a&foo;b",
            "ab",
        ),
        (r#"<!DOCTYPE x [<!ENTITY % a " "> %a;]>"#, "a&foo;b", "ab"),
        (
            r#"<!DOCTYPE x [<!ENTITY % a "<!--"> %a; ok --> %a; <!ENTITY e 'v'> -->]>"#,
            "a&foo;b",
            "ab",
        ),
    ] {
        for field in fields(prolog, reference) {
            assert_eq!(field.unwrap(), read, "{prolog}{reference}");
        }
    }
    for (prolog, reference) in [
        ("", "a&b"),
        (r#"<!DOCTYPE x [<!ENTITY foo "F">]>"#, "a&foo;b"),
        (
            r#"<!DOCTYPE x [<!ENTITY % a "<!ENTITY bar 'F'>"> %a;]>"#,
            "a&foo;b",
        ),
        (
            r#"<!DOCTYPE x [<!ENTITY % a SYSTEM "x.dtd"><!ENTITY % a "<!-- ok -->"> %a;]>"#,
            "a&foo;b",
        ),
    ] {
        for field in fields(prolog, reference) {
            assert!(
                matches!(field, Err(KritaError::Malformed(_))),
                "{prolog}{reference}"
            );
        }
    }
    assert!(matches!(
        open(&plain_manifest, &title("]]>&foo;")),
        Err(KritaError::Malformed(_))
    ));
    let repeated =
        meta(r#"<meta:meta-userdefined meta:name="&foo;" meta:name="c" meta:value="v"/>"#);
    assert_eq!(
        open(&plain_manifest, &repeated).unwrap().1.user_defined,
        [("c".to_string(), "v".to_string())]
    );
    // QDom ends a text node at the reference and drops one of only
    // whitespace.
    for (text, read) in [("x&foo; ", "x"), (" &foo;y", "y"), ("x &foo; y", "x  y")] {
        let meta = open(&plain_manifest, &title(text)).unwrap().1;
        assert_eq!(meta.elements["dc:title"], read, "{text:?}");
    }
}

/// Each expected result comes from Qt 5.15.7's `QDomDocument::setContent` on
/// the same member text, read from a file with namespace processing for the
/// manifest and without it for meta, as Krita 5 reads them.
#[test]
fn character_references_read_as_qdom_utf16_units_in_every_field() {
    let read = |field: &str, text: &str| -> Result<String, KritaError> {
        let value = |name: &str| if name == field { text } else { "z" };
        let manifest = format!(
            r#"<m:manifest xmlns:m="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0"><m:file-entry m:media-type="brushes" m:full-path="brushes/a" m:md5sum="{}"><m:tags><m:tag>{}</m:tag></m:tags></m:file-entry></m:manifest>"#,
            value("md5sum"),
            value("tag"),
        );
        let meta = format!(
            r#"<meta:meta><dc:title>{}</dc:title><meta:meta-userdefined meta:name="t" meta:value="{}"/></meta:meta>"#,
            value("dc:title"),
            value("meta:value"),
        );
        let bytes = bundle_with_xml(manifest.as_bytes(), meta.as_bytes());
        let bundle = Bundle::open(&bytes)?;
        let (resource, meta) = (&bundle.resources()[0], bundle.meta());
        Ok(match field {
            "md5sum" => resource.md5.clone(),
            "tag" => resource.tags[0].clone(),
            "dc:title" => meta.elements["dc:title"].clone(),
            _ => meta.user_defined[0].1.clone(),
        })
    };
    let fields = ["md5sum", "meta:value", "dc:title", "tag"];
    for (reference, text) in [
        ("&#65;", "A"),
        ("&#x41;", "A"),
        ("&#0;", "\0"),
        ("&#xD800;", "\u{fffd}"),
        ("&#xDFFF;", "\u{fffd}"),
        ("&#4294967295;", "\u{d7bf}\u{fffd}"),
        ("&#x1F600;", "\u{1f600}"),
        ("&#xD83D;&#xDE00;", "\u{1f600}"),
        ("&amp;#0;&#0;&lt;", "&#0;\0<"),
    ] {
        for field in fields {
            assert_eq!(
                read(field, &format!("a{reference}b")).unwrap(),
                format!("a{text}b"),
                "{field} {reference}"
            );
        }
    }
    for reference in ["&#4294967296;", "&#x;"] {
        for field in fields {
            assert!(
                matches!(
                    read(field, &format!("a{reference}b")),
                    Err(KritaError::Malformed(_))
                ),
                "{field} {reference}"
            );
        }
    }
}
