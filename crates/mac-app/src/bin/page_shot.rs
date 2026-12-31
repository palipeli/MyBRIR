//! `page-shot HTML CSS[,CSS...] FOLDER FONTS WIDTH HEIGHT dark|light OUT.rgba`: draws a page, 2 device
//! pixels to a CSS pixel, for `tests/mac-page-compare.py`. Times the parts of a frame, too.
use std::time::Instant;

use blitz_paint::paint_scene;
use kurbo::Rect;
use mac_app::{frame::Frame, page::{load, Size}, screen::{picture, Resources}};

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let read = |p: &str| std::fs::read_to_string(p).unwrap_or_else(|e| panic!("{p}: {e}"));
    let css: String = a[1].split(',').map(read).collect();
    let html = read(&a[0]).replacen("</head>", &format!("<style>{css}</style></head>"), 1);
    let fonts: Vec<Vec<u8>> = ["regular", "bold"].iter().map(|n| std::fs::read(format!("{}/meslo-{n}.ttf", a[3])).unwrap()).collect();
    let (width, height) = (a[4].parse().unwrap(), a[5].parse().unwrap());
    let mut doc = load(&html, a[2].clone().into(), &fonts, Size { width, height, scale: 2.0, dark: a[6] == "dark" });
    let (w, h) = ((width * 2.0) as usize, (height * 2.0) as usize);
    let all = Rect::new(0.0, 0.0, w as f64, h as f64);
    let ms = |t: Instant| t.elapsed().as_secs_f64() * 1e3;
    let mut res = Resources::default();
    let t = Instant::now();
    let frame = Frame::record(|s| paint_scene(s, &mut doc, 1.0, w as u32, h as u32, 0, 0));
    println!("recorded {} commands in {:.1} ms", frame.len(), ms(t));
    for _ in 0..2 {
        let t = Instant::now();
        let data = picture(w, h, &mut res, |s| frame.draw(s, all));
        println!("drawn in {:.1} ms", ms(t));
        std::fs::write(&a[7], data).unwrap();
    }
    if std::env::var_os("TIMES").is_some() {
        let mut times = Vec::new();
        picture(w, h, &mut res, |s| frame.draw_timed(s, all, mac_app::frame::Which::All, Some(&mut times)));
        times.sort_by(|a, b| b.0.total_cmp(&a.0));
        println!("sum {:.1} ms", times.iter().map(|t| t.0).sum::<f64>());
        for (ms, r, what) in times.iter().take(16) {
            println!("{ms:6.2} ms {:.0}x{:.0} {what}", r.width(), r.height());
        }
    }
    // The pointer comes to a button: how much of the picture is made again?
    let t = Instant::now();
    doc.set_hover_to(1238.0, 30.0);
    doc.resolve_frame(blitz_traits::time::Timestamp::from_duration(std::time::Duration::from_secs(1)));
    doc.resolve_frame(blitz_traits::time::Timestamp::from_duration(std::time::Duration::from_secs(2)));
    let styled = ms(t);
    let t = Instant::now();
    let next = Frame::record(|s| paint_scene(s, &mut doc, 1.0, w as u32, h as u32, 0, 0));
    let dirty = next.changed_from(&frame);
    let found = ms(t);
    let r = dirty.iter().fold(None, |a: Option<Rect>, r| Some(a.map_or(*r, |a| a.union(*r)))).unwrap_or(Rect::ZERO);
    let t = Instant::now();
    picture(r.width().max(1.0) as usize, r.height().max(1.0) as usize, &mut res, |s| s.shifted(-r.x0, -r.y0, |s| next.draw(s, r)));
    println!("hover: styled {styled:.2} ms, compared {found:.2} ms, dirty {dirty:?}, drawn {:.2} ms", ms(t));
}
