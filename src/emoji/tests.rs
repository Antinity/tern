use super::pack::{Colours, Pack, colours, find_apple, fitted, plain, windows_fonts};
use super::*;

fn key(i: u16) -> Key {
    Key { set: EmojiSet::Apple, emoji: "😀".into(), px: i }
}

/// Every emoji in every skin tone.
fn everything() -> Vec<&'static emojis::Emoji> {
    emojis::iter().flat_map(|e| e.skin_tones().map_or_else(|| vec![e], |t| t.collect())).collect()
}

#[test]
fn old_pictures_make_room_for_new_ones() {
    let mut shelf = Shelf::new(16);
    for i in 0..16 {
        assert!(shelf.put(key(i), i).is_empty());
    }
    assert_eq!(shelf.get(&key(0)), Some(0));
    let mut gone = shelf.put(key(16), 16);
    gone.sort_unstable();
    assert_eq!(gone, [1, 2, 3], "the ones that were not wanted for longest, not the one just used");
    for i in 17..500 {
        shelf.put(key(i), i);
        assert!(shelf.items.len() <= 16);
    }
    assert_eq!(shelf.near(&key(1000)), Some(499));
    assert_eq!(shelf.forget(EmojiSet::Twemoji).len(), 0);
    assert!(!shelf.forget(EmojiSet::Apple).is_empty() && shelf.items.is_empty());
}

#[test]
fn the_built_in_set_draws_nearly_everything() {
    let pack = ready(EmojiSet::Twemoji).unwrap();
    let all = everything();
    let (has, lacks): (Vec<_>, Vec<_>) = all.iter().copied().partition(|e| pack.has(e.as_str()));
    let old: Vec<_> = lacks.iter().filter(|e: &&&emojis::Emoji| e.unicode_version() <= emojis::UnicodeVersion::new(14, 0)).map(|e| e.as_str()).collect();
    println!("Twemoji draws {} of {} emoji; {} without tones of {}; missing up to Unicode 14: {old:?}",
        has.len(), all.len(), emojis::iter().filter(|e| pack.has(e.as_str())).count(), emojis::iter().count());
    assert!(old.is_empty());
    for e in ["😶‍🌫️", "👨‍👩‍👧", "🇳🇱", "🏴󠁧󠁢󠁥󠁮󠁧󠁿", "👍🏽", "❤", "❤️", "#️⃣", "🧑🏿‍❤️‍💋‍🧑🏻"] {
        assert!(pack.has(e), "{e}");
    }
    // Two emoji, something that is no emoji, and a sequence nobody has.
    for e in ["😀😀", "ab", "👨‍🍕"] {
        assert!(!pack.has(e), "{e}");
    }
    assert!(!pack.has("🫩"), "newer than the set, so it must not show as a box");
}

#[test]
fn artwork_is_square_in_its_font() {
    let (_, _, frame) = ready(EmojiSet::Twemoji).unwrap().outline("😀").unwrap();
    assert!((frame.x - 0.5).abs() < 0.02 && (frame.side - 1.).abs() < 0.05, "{frame:?}");
}

#[test]
fn what_is_written_is_the_glyph_that_was_found() {
    let font = crate::assets::Assets::get("fonts/TwemojiMozilla.ttf").unwrap().data;
    let old = ttf_parser::Face::parse(&font, 0).unwrap().glyph_index('😀');
    let (pack, own) = Pack::from_memory(font.clone()).unwrap();
    let own = own.unwrap();
    let face = ttf_parser::Face::parse(&own, 0).unwrap();
    let glyph = |e: &str| {
        let (text, family, _) = pack.outline(e).unwrap();
        assert!(face.names().into_iter().filter_map(|n| n.to_string()).all(|n| n == family.as_ref()));
        let mut letters = text.chars();
        let one = face.glyph_index(letters.next().unwrap()).unwrap();
        assert!(letters.next().is_none(), "one character for {e}");
        one
    };
    assert_eq!(Some(glyph("😀")), old);
    let whole = ["😶‍🌫️", "😶", "🌫️", "🏴", "🏴󠁧󠁢󠁥󠁮󠁧󠁿"].map(glyph);
    assert!((0..5).all(|i| (0..i).all(|k| whole[i] != whole[k])), "each has artwork of its own");
}

#[test]
fn places_in_text() {
    assert_eq!(family("😀"), BLANK);
    assert_eq!(family("👨‍"), BLANK, "a sequence that was cut off");
    assert_eq!(family("👨‍🍕"), TWEMOJI, "drawn as its parts");
    assert_eq!(family("🫩"), BLANK, "has no parts either");
}

#[test]
fn the_blank_font_keeps_one_place_for_any_emoji() {
    use harfrust::{FontRef, ShaperData, UnicodeBuffer};
    let data = crate::assets::Assets::get("fonts/TernBlank.ttf").unwrap().data;
    let font = FontRef::from_index(&data, 0).unwrap();
    let shaper = ShaperData::new(&font);
    let width = |text: &str| {
        let mut buffer = UnicodeBuffer::new();
        buffer.push_str(text);
        buffer.guess_segment_properties();
        let shaped = shaper.shaper(&font).build().shape(buffer, Default::default());
        assert!(shaped.glyph_infos().iter().all(|g| g.glyph_id != 0), "{text} has a character the font lacks");
        shaped.glyph_positions().iter().map(|p| p.x_advance).sum::<i32>()
    };
    let one = width("😀");
    assert_eq!(one, (PLACE * 2048.).round() as i32);
    for e in everything() {
        assert_eq!(width(e.as_str()), one, "{}", e.as_str());
        assert_eq!(width(&format!("{0}{0}{0}", e.as_str())), 3 * one, "{} three times", e.as_str());
    }
}

#[test]
fn fonts_are_told_apart_by_their_tables() {
    fn font(tables: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
        let mut out = vec![0, 1, 0, 0, 0, tables.len() as u8, 0, 0, 0, 0, 0, 0];
        let mut at = 12 + 16 * tables.len() as u32;
        for (tag, data) in tables {
            out.extend(*tag);
            for v in [0, at, data.len() as u32] {
                out.extend(v.to_be_bytes());
            }
            at += data.len() as u32;
        }
        tables.iter().for_each(|(_, data)| out.extend(*data));
        out
    }
    let kind = |tables: &[(&[u8; 4], &[u8])]| colours(&font(tables));
    assert_eq!(kind(&[(b"COLR", &[0, 0, 0, 9]), (b"CPAL", &[0])]), Some(Colours::Outlines));
    assert_eq!(kind(&[(b"COLR", &[0, 1, 0, 0]), (b"CPAL", &[0])]), Some(Colours::Foreign));
    assert_eq!(kind(&[(b"COLR", &[0, 1, 0, 3]), (b"CPAL", &[0])]), Some(Colours::Outlines), "both forms in one font");
    assert_eq!(kind(&[(b"CBDT", &[0]), (b"CBLC", &[0])]), Some(Colours::Pictures));
    assert_eq!(kind(&[(b"sbix", &[0])]), Some(Colours::Pictures));
    assert_eq!(kind(&[(b"SVG ", &[0])]), Some(Colours::Foreign));
    assert_eq!(kind(&[(b"glyf", &[0])]), Some(Colours::None));
    assert_eq!(colours(b"no font at all"), None);
}

#[test]
fn a_folder_of_pictures_is_a_set() {
    let dir = std::env::temp_dir().join(format!("tern-emoji-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("big")).unwrap();
    let save = |name: &str, side: u32| {
        let picture = image::RgbaImage::from_pixel(side, side, image::Rgba([side as u8, 0, 0, 255]));
        picture.save(dir.join(name)).unwrap();
    };
    for name in ["1f600.png", "1F468-200D-1F469-200D-1F467.png", "emoji_u1f601.png", "emoji_u1f1f3_1f1f1.png", "u2764-fe0f.png", "263a.png",
        "1f602_64.png", "1f44d-1f3fd.png", "U+1F525.png", "0023-20e3.png", "notes.png"] {
        save(name, 20);
    }
    save("big/1f600.png", 200);
    let svg = gpui::SvgRenderer::new(Arc::new(crate::assets::Assets));
    let (pack, font) = Pack::open(&dir).unwrap();
    assert!(font.is_none() && pack.is_pictures());
    for e in ["😀", "👨‍👩‍👧", "😁", "🇳🇱", "❤️", "❤", "☺️", "😂", "👍🏽", "🔥", "#️⃣"] {
        assert!(pack.has(e), "{e}");
    }
    assert!(!pack.has("👍") && !pack.has("😍"));
    let picture = pack.picture("😀", 16, &svg).unwrap();
    assert_eq!((picture.dimensions(), picture.get_pixel(8, 8).0), ((16, 16), [0, 0, 200, 255]), "the larger file, in the colour order of the screen");
    std::fs::remove_dir_all(dir.join("big")).unwrap();
    std::fs::remove_file(dir.join("1f600.png")).unwrap();
    std::fs::remove_file(dir.join("1f602_64.png")).unwrap();
    assert!(Pack::open(&dir).is_err_and(|why| why.contains("1f600.png")));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn pictures_keep_their_shape_and_clean_edges() {
    // A wide red picture whose transparent half hides green.
    let picture = image::RgbaImage::from_fn(80, 40, |x, _| if x < 40 { image::Rgba([255, 0, 0, 255]) } else { image::Rgba([0, 255, 0, 0]) });
    let small = fitted(&picture, 20);
    assert_eq!(small.dimensions(), (20, 20));
    assert_eq!(small.get_pixel(5, 2).0[3], 0);
    assert_eq!(small.get_pixel(5, 10).0, [0, 0, 255, 255]);
    assert!(small.pixels().all(|p| p.0[3] == 0 || p.0[1] == 0), "no green at the edge");
    assert_eq!(plain("❤️"), "❤");
}

/// Counts what a set draws and decodes a few, as a look at real fonts.
fn look(name: &str, pack: &Pack) -> usize {
    let svg = gpui::SvgRenderer::new(Arc::new(crate::assets::Assets));
    let all = everything();
    let lacks: Vec<_> = all.iter().filter(|e| !pack.has(e.as_str())).map(|e| e.as_str()).collect();
    println!("{name} draws {} of {} emoji; the first it lacks: {:?}", all.len() - lacks.len(), all.len(), &lacks[..lacks.len().min(20)]);
    if pack.is_pictures() {
        for e in ["😀", "👨‍👩‍👧", "🇳🇱", "👍🏽", "❤️"].iter().filter(|e| pack.has(e)) {
            for px in [17, 26, 83] {
                let p = pack.picture(e, px, &svg).unwrap_or_else(|| panic!("{e} at {px}"));
                assert!(p.pixels().filter(|p| p.0[3] > 200).count() > usize::from(px) * usize::from(px) / 4, "{e} at {px} is nearly empty");
            }
        }
    }
    all.len() - lacks.len()
}

#[test]
#[ignore = "needs Apple's emoji font on this computer"]
fn apples_font() {
    let path = find_apple().expect("no such font here");
    let (pack, _) = Pack::open(&path).unwrap();
    assert!(look("Apple", &pack) > 3000);
    let start = std::time::Instant::now();
    let svg = gpui::SvgRenderer::new(Arc::new(crate::assets::Assets));
    let n = emojis::iter().take(200).filter_map(|e| pack.picture(e.as_str(), 26, &svg)).count();
    println!("{n} pictures in {:?}", start.elapsed());
}

#[test]
#[ignore = "needs the emoji font of Windows"]
fn windows_own_font() {
    let (pack, font) = Pack::open(&windows_fonts().join("seguiemj.ttf")).unwrap();
    let renamed = font.unwrap();
    let face = ttf_parser::Face::parse(&renamed, 0).unwrap();
    assert!(face.names().into_iter().filter_map(|n| n.to_string()).all(|n| n.starts_with("Tern Emoji")));
    assert!(look("Windows", &pack) > 1000);
}

/// Goes through the real download, but keeps the fonts in memory only.
#[test]
#[ignore = "fetches 13 MB"]
fn the_fonts_on_offer_are_the_pinned_ones() {
    for (name, set) in [("Noto", EmojiSet::Noto), ("OpenMoji", EmojiSet::OpenMoji)] {
        let source = source(set).unwrap();
        let mut last = 0.;
        let data = fetch(source, |p| last = p).unwrap();
        assert_eq!((last, data.len() as u64), (1., source.bytes));
        let (pack, _) = Pack::from_memory(data.into()).unwrap();
        assert!(look(name, &pack) > 3000);
    }
}

#[test]
fn an_emoji_can_be_part_of_a_drawing() {
    let renderer = gpui::SvgRenderer::new(Arc::new(crate::assets::Assets));
    let colours = |inner: &str| {
        let svg = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="60" height="60" viewBox="-60 -60 120 120">{inner}</svg>"#);
        let image = renderer.render_parsed(&renderer.parse_svg(svg.as_bytes()).unwrap(), 0.5).unwrap();
        let bytes = image.as_bytes(0).unwrap().to_vec();
        let at = |x: usize, y: usize| <[u8; 4]>::try_from(&bytes[(y * 60 + x) * 4..][..4]).unwrap();
        (at(30, 12), at(1, 1))
    };
    // The yellow of a face, blue first, and nothing beside it.
    let (face, beside) = colours(&ready(EmojiSet::Twemoji).unwrap().drawing("😀", &renderer).unwrap());
    assert!(face[0] < 120 && face[1] > 170 && face[2] > 230 && face[3] == 255 && beside[3] == 0, "{face:?} {beside:?}");
    // The same from a set of pictures.
    let folder = std::env::temp_dir().join(format!("tern-emoji-drawing-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    for i in 0..12 {
        image::RgbaImage::from_pixel(72, 72, image::Rgba([10, 200, 30, 255])).save(folder.join(format!("1f60{i:x}.png"))).unwrap();
    }
    let (pack, _) = Pack::open(&folder).unwrap();
    let (green, beside) = colours(&pack.drawing("😀", &renderer).unwrap());
    std::fs::remove_dir_all(&folder).unwrap();
    assert!(green[1] > 190 && green[2] < 20 && green[3] == 255 && beside[3] == 0, "{green:?} {beside:?}");
}
